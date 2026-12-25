//! Where a member gets its values from. A filter tests these rows and a listing counts them,
//! so both agree on what a value is.
//!
//! All citation filters of one run have to match the same citation, and all filters on
//! extracted properties the same representation. A value counted next to them comes from
//! that same row.

use tuskdb_common::anchoring::MATCHER;
use tuskdb_common::model::{Name, RelationType};
use tuskdb_common::query::{Field, System};

use crate::model::Catalog;
use crate::sql::versions::{ANCHOR, COMPARISON, ENTRY};
use crate::traits::StoreError;

use super::{Query, Result, View};

/// A relation type and the columns of its ends in traversal order. Following an edge moves
/// a member from `from` to `to`. An edge filter keeps `from` when `to` matches.
pub(super) struct Hop {
    from: &'static str,
    to: &'static str,
    kind: String,
}

impl Hop {
    pub(super) fn new(field: Field<'_>) -> Result<Self> {
        let (from, to, kind) = match field {
            Field::Outgoing(kind) => ("source_id", "target_id", kind),
            Field::Incoming(kind) => ("target_id", "source_id", kind),
            _ => return Err(StoreError::UnsupportedQuery),
        };
        Ok(Self {
            from,
            to,
            kind: kind.to_owned(),
        })
    }

    /// Columns to read an edge in. A symmetric relation is stored once, in the order of its
    /// IDs, and has no direction, so it is read both ways.
    fn sides(&self, catalog: &Catalog) -> Vec<(&'static str, &'static str)> {
        let kind = Name::new(self.kind.as_str()).ok().map(RelationType);
        let known = kind.and_then(|kind| catalog.relations.get(&kind));
        let mut sides = vec![(self.from, self.to)];
        if known.is_some_and(|known| known.symmetric) {
            sides.push((self.to, self.from));
        }
        sides
    }

    /// Versions of this relation from `start` to `reached`, either of which can be fixed.
    pub(super) fn versions(
        &self,
        query: &mut Query,
        catalog: &Catalog,
        start: Option<&str>,
        reached: Option<&str>,
    ) -> String {
        let kind = query.bind(self.kind.as_str());
        let sides = self.sides(catalog).into_iter().map(|(from, to)| {
            let fixed = [(from, start), (to, reached)];
            let fixed = fixed
                .into_iter()
                .filter_map(|(column, id)| Some((column, id?)));
            let fixed: String = fixed
                .map(|(column, id)| format!(" AND {column} = {id}"))
                .collect();
            format!(
                "SELECT {from} AS start, {to} AS reached, row_key, seq FROM versions
                 WHERE tenant_id = ?1 AND category = 'relation' AND kind = {kind}{fixed}"
            )
        });
        sides.collect::<Vec<_>>().join(" UNION ALL ")
    }

    /// Row keys of the entries that a visible edge leads to from any of those in `stage`.
    /// The caller checks that they are readable.
    pub(super) fn reached(
        &self,
        view: &View<'_>,
        query: &mut Query,
        catalog: &Catalog,
        stage: &str,
    ) -> String {
        let kind = query.bind(self.kind.as_str());
        let latest = view.version(query, "g.row_key");
        let sides = self.sides(catalog).into_iter().map(|(from, to)| {
            format!(
                "SELECT '{ENTRY}' || g.{to} AS row_key FROM {stage} near CROSS JOIN versions g
                 WHERE g.tenant_id = ?1 AND g.{from} = near.id AND g.category = 'relation'
                 AND g.kind = {kind} AND g.seq = {latest}"
            )
        });
        sides.collect::<Vec<_>>().join(" UNION ALL ")
    }
}

/// Conditions on one citation of a member.
#[derive(Clone, Default)]
pub(super) struct Cites {
    pub state: Option<String>,
    pub source: Option<String>,
    /// How the cited words compare with the newest revision of their source.
    pub status: Option<String>,
}

impl Cites {
    /// Predicate that version `c` is a visible citation by `id` that meets the conditions.
    pub(super) fn matches(&self, view: &View<'_>, query: &mut Query, c: &str, id: &str) -> String {
        let latest = view.version(query, &format!("{c}.row_key"));
        let cited = view.readable(query, &format!("'{ENTRY}' || {c}.target_id"), false);
        let mut terms = vec![format!(
            "{c}.tenant_id = ?1 AND {c}.source_id = {id} AND {c}.category = 'citation'"
        )];
        for (column, value) in [("kind", &self.state), ("target_id", &self.source)] {
            if let Some(value) = value {
                terms.push(format!("{c}.{column} = {}", query.bind(value.as_str())));
            }
        }
        terms.push(format!("{c}.seq = {latest} AND {cited}"));
        if let Some(status) = &self.status {
            let compared = compared(view, query, c);
            let wanted = query.bind(status.as_str());
            let compared =
                format!("EXISTS (SELECT 1 FROM versions k WHERE {compared} AND k.kind = {wanted})");
            terms.push(if status == "exact" {
                format!("({} OR {compared})", unrevised(view, query, c))
            } else {
                compared
            });
        }
        terms.join(" AND ")
    }
}

/// A column of the newest visible revision of a source.
fn newest(view: &View<'_>, query: &mut Query, source: &str, column: &str) -> String {
    let sees = view.sees(query, "v");
    format!(
        "(SELECT v.{column} FROM versions v WHERE v.tenant_id = ?1 AND v.source_id = {source}
          AND v.category = 'revision' AND {sees} ORDER BY v.seq DESC LIMIT 1)"
    )
}

/// Predicate that citation `c` quotes the newest revision, which has the words by definition.
fn unrevised(view: &View<'_>, query: &mut Query, c: &str) -> String {
    let newest = newest(view, query, &format!("{c}.target_id"), "revision");
    format!(
        "(SELECT a.revision FROM versions a WHERE a.tenant_id = ?1
          AND a.row_key = '{ANCHOR}' || {c}.anchor_id ORDER BY a.seq DESC LIMIT 1) = {newest}"
    )
}

/// Predicate that `k` is a comparison of citation `c` with some text of the newest revision.
/// An older revision never stands in for it.
fn compared(view: &View<'_>, query: &mut Query, c: &str) -> String {
    let newest = newest(view, query, &format!("{c}.target_id"), "revision");
    let prefix = format!("'{COMPARISON}' || {c}.target_id || {c}.anchor_id || {newest}");
    let matcher = query.bind(MATCHER);
    let sees = view.sees(query, "k");
    format!(
        "k.tenant_id = ?1 AND k.row_key > {prefix} AND k.row_key < {prefix} || '~'
         AND k.row_key = {prefix} || k.representation_id || {matcher} AND {sees}"
    )
}

/// A property with the type and text of its value, as stored.
#[derive(Clone)]
pub(super) struct Property {
    pub name: String,
    pub scalar_type: &'static str,
    pub value: String,
}

impl Property {
    /// Predicate that version `row` has the property.
    pub(super) fn matches(&self, query: &mut Query, row: &str) -> String {
        format!(
            "EXISTS (SELECT 1 FROM properties p
                     WHERE p.tenant_id = ?1 AND p.row_key = {row}.row_key AND p.seq = {row}.seq
                     AND p.prop = {} AND p.scalar_type = {} AND p.scalar = {})",
            query.bind(self.name.as_str()),
            query.bind(self.scalar_type),
            query.bind(self.value.as_str())
        )
    }
}

/// Properties that an extractor found in one representation of a member.
#[derive(Clone, Default)]
pub(super) struct Extracts(pub Vec<Property>);

impl Extracts {
    /// Predicate that version `x` is a visible text of the newest revision of `id` and has
    /// the properties.
    pub(super) fn matches(&self, view: &View<'_>, query: &mut Query, x: &str, id: &str) -> String {
        let input = newest(view, query, id, "target_id");
        let mut terms = vec![format!(
            "{x}.tenant_id = ?1 AND {x}.target_id = {input}
             AND {x}.category = 'representation' AND {}",
            view.sees(query, x)
        )];
        terms.extend(self.0.iter().map(|property| property.matches(query, x)));
        terms.join(" AND ")
    }
}

/// A field whose values are listed.
pub(super) enum Valued {
    Kind,
    Label,
    Property(String),
    Extracted(String),
    Relation(Hop),
    CitedSource,
    CitationState,
    AnchorStatus,
}

/// Conditions of the last run that a listed value has to meet in the same row.
#[derive(Default)]
pub(super) struct Together {
    pub cites: Cites,
    pub extracts: Extracts,
}

/// Rows that give a member `m`, a version of an entry, its values.
pub(super) struct Supply {
    /// Tables to join to `m`. Empty if `m` has the value itself.
    pub from: String,
    pub condition: String,
    pub scalar_type: &'static str,
    pub value: String,
}

impl Supply {
    /// The rows of a value that `m` or a joined table holds as text.
    fn text(from: &str, condition: String, value: impl Into<String>) -> Self {
        Self {
            from: from.to_owned(),
            condition,
            scalar_type: "'string'",
            value: value.into(),
        }
    }

    /// Predicate that `m` has a value.
    pub(super) fn exists(&self) -> String {
        if self.from.is_empty() {
            return self.condition.clone();
        }
        format!(
            "EXISTS (SELECT 1 FROM {} WHERE {})",
            self.from, self.condition
        )
    }

    /// The `FROM` and `WHERE` of all values of all `members`. SQLite joins in this order.
    pub(super) fn of_members(&self) -> String {
        let join = if self.from.is_empty() {
            ""
        } else {
            " CROSS JOIN "
        };
        format!("FROM members m{join}{} WHERE {}", self.from, self.condition)
    }
}

impl Valued {
    pub(super) fn new(field: Field<'_>) -> Result<Self> {
        Ok(match field {
            Field::Kind => Self::Kind,
            Field::Property(name) => Self::Property(name.to_owned()),
            Field::Extracted(name) => Self::Extracted(name.to_owned()),
            Field::Outgoing(_) | Field::Incoming(_) => Self::Relation(Hop::new(field)?),
            Field::System(System::AccessLabel) => Self::Label,
            Field::System(System::CitedSourceId) => Self::CitedSource,
            Field::System(System::CitationState) => Self::CitationState,
            Field::System(System::AnchorStatus) => Self::AnchorStatus,
            Field::System(_) => return Err(StoreError::UnsupportedQuery),
        })
    }

    pub(super) fn supplies(
        &self,
        (view, catalog): (&View<'_>, &Catalog),
        query: &mut Query,
        together: &Together,
    ) -> Vec<Supply> {
        const ID: &str = "m.source_id";
        let Together { cites, extracts } = together;
        match self {
            Self::Kind => vec![Supply::text("", "1 = 1".to_owned(), "m.kind")],
            Self::Label => vec![Supply::text("", "1 = 1".to_owned(), "m.label")],
            Self::Property(name) => vec![Supply {
                from: "properties p".to_owned(),
                condition: format!(
                    "p.tenant_id = ?1 AND p.row_key = m.row_key AND p.seq = m.seq AND p.prop = {}",
                    query.bind(name.as_str())
                ),
                scalar_type: "p.scalar_type",
                value: "p.scalar".to_owned(),
            }],
            Self::Extracted(name) => vec![Supply {
                from: "versions x CROSS JOIN properties p".to_owned(),
                condition: format!(
                    "{} AND p.tenant_id = ?1 AND p.row_key = x.row_key AND p.seq = x.seq
                     AND p.prop = {}",
                    extracts.matches(view, query, "x", ID),
                    query.bind(name.as_str())
                ),
                scalar_type: "p.scalar_type",
                value: "p.scalar".to_owned(),
            }],
            Self::Relation(hop) => {
                let kind = query.bind(hop.kind.as_str());
                let latest = view.version(query, "g.row_key");
                let sides = hop.sides(catalog).into_iter().map(|(from, to)| {
                    let key = format!("'{ENTRY}' || g.{to}");
                    let condition = format!(
                        "g.tenant_id = ?1 AND g.{from} = {ID} AND g.category = 'relation'
                         AND g.kind = {kind} AND g.seq = {latest} AND {}",
                        view.readable(query, &key, false)
                    );
                    // Only a listing looks up the name at the other end.
                    let slug = format!(
                        "(SELECT t.slug FROM versions t
                          WHERE t.tenant_id = ?1 AND t.row_key = {key} AND t.seq = {})",
                        view.version(query, &key)
                    );
                    Supply::text("versions g", condition, slug)
                });
                sides.collect()
            }
            Self::CitedSource | Self::CitationState => {
                let value = if matches!(self, Self::CitedSource) {
                    "c.target_id"
                } else {
                    "c.kind"
                };
                let condition = cites.matches(view, query, "c", ID);
                vec![Supply::text("versions c", condition, value)]
            }
            Self::AnchorStatus => {
                let cited = cites.matches(view, query, "c", ID);
                let same = format!("{cited} AND {}", unrevised(view, query, "c"));
                let later = format!("{cited} AND {}", compared(view, query, "c"));
                vec![
                    Supply::text("versions c", same, "'exact'"),
                    Supply::text("versions c CROSS JOIN versions k", later, "k.kind"),
                ]
            }
        }
    }
}
