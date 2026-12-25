//! Write the SQL of a selection. Each run of filters is one stage, which starts from the
//! entries that the hop before it reached. The first stage starts from a filter on a relation
//! target or a cited source, which an index answers, or else walks the names in slug order.
//! The last stage gives the page, so a page without hops stops after its last row.
//! Names and values are always bound parameters. Both ends of each traversal are checked
//! against the same access view.
//!
//! Counting and discovery first collect the members, once per statement, and then join them
//! to the rows that give them values. Exact counts need every member.

use std::ops::Range;

use serde_json::{Number, Value};
use tuskdb_common::model::Name;
use tuskdb_common::query::{EntryQuery, Field, Selection, Step, System};

use crate::model::{
    Catalog, CountedValue, EntryRef, FieldName, Page, PageRequest, Row, VersionedRow,
};
use crate::sql::broken;
use crate::sql::versions::{ENTRY, scalar};
use crate::traits::StoreError;

use super::plan::{Op, Steps, Test};
use super::values::{Cites, Supply, Together, Valued};
use super::{Query, Result, View};

pub(super) struct SelectionPlan {
    steps: Steps,
    shape: Shape,
}

/// What to return about the members.
enum Shape {
    Entries {
        member_slug: Option<String>,
        descending: bool,
    },
    Fields(Discovery),
    Values(Valued),
    /// Groups by value, and members without one.
    Children(Valued),
}

/// Fields that the next step can still use.
struct Discovery {
    namespace: Option<String>,
    /// Fields that every member has or may have, as far as the run left them free.
    fixed: Vec<(&'static str, &'static str, Valued)>,
    filters: bool,
    relations: bool,
    /// Properties and extracted properties that the run has tested.
    used: Vec<(&'static str, String)>,
}

impl Test {
    fn sql(&self, query: &mut Query, alias: &str) -> String {
        match self {
            Self::Kind(kind) => format!("{alias}.kind = {}", query.bind(kind.as_str())),
            Self::Label(label) => format!("{alias}.label = {}", query.bind(label.as_str())),
            Self::Property(property) => property.matches(query, alias),
        }
    }
}

impl Discovery {
    fn new(query: &EntryQuery<'_>, namespace: Option<&str>) -> Result<Self> {
        // Nothing is embedded yet, so nothing lacks an embedding.
        let system = System::ALL.into_iter();
        let system = system.filter(|field| *field != System::MissingEmbedding);
        let fixed = std::iter::once(Field::Kind).chain(system.map(Field::System));
        let mut free = Vec::with_capacity(System::ALL.len());
        for field in fixed.filter(|field| query.actions(*field).0) {
            let (space, name) = field.name();
            free.push((space, name.unwrap_or_default(), Valued::new(field)?));
        }
        let used = query.run().iter().filter_map(|step| match step {
            Step::Filter(Field::Property(name), _) => Some(("property", (*name).to_owned())),
            Step::Filter(Field::Extracted(name), _) => Some(("extracted", (*name).to_owned())),
            _ => None,
        });
        let (filters, hops) = query.remaining();
        Ok(Self {
            namespace: namespace.map(str::to_owned),
            fixed: free,
            filters: filters > 0,
            relations: filters > 0 || hops > 0,
            used: used.collect(),
        })
    }

    fn wants(&self, namespace: &str) -> bool {
        self.namespace.as_ref().is_none_or(|only| only == namespace)
    }

    /// Statements that give the namespace and name of each field with a visible value.
    fn branches(
        &self,
        context: (&View<'_>, &Catalog),
        query: &mut Query,
        together: &Together,
    ) -> Vec<String> {
        let (view, catalog) = context;
        let mut branches = Vec::new();
        for (space, name, field) in &self.fixed {
            if self.wants(space) {
                let supplies = field.supplies(context, query, together);
                branches.extend(supplies.iter().map(|supply| {
                    format!(
                        "SELECT '{space}' AS namespace, '{name}' AS name
                         WHERE EXISTS (SELECT 1 {})",
                        supply.of_members()
                    )
                }));
            }
        }
        for space in ["property", "extracted"] {
            if !self.filters || !self.wants(space) {
                continue;
            }
            let used = self.used.iter().filter(|(used, _)| *used == space);
            let used: Vec<_> = used.map(|(_, name)| query.bind(name.as_str())).collect();
            let unused = if used.is_empty() {
                String::new()
            } else {
                format!(" AND p.prop NOT IN ({})", used.join(","))
            };
            let (texts, row) = if space == "property" {
                (String::new(), "m")
            } else {
                let text = together.extracts.matches(view, query, "x", "m.source_id");
                (format!(" JOIN versions x ON {text}"), "x")
            };
            branches.push(format!(
                "SELECT '{space}' AS namespace, p.prop AS name
                 FROM members m{} JOIN properties p
                   ON p.tenant_id = ?1 AND p.row_key = {row}.row_key AND p.seq = {row}.seq{unused}",
                texts
            ));
        }
        let relations = [
            ("incoming", "target_id", "source_id"),
            ("outgoing", "source_id", "target_id"),
        ];
        for (space, from, to) in relations {
            if !self.relations || !self.wants(space) {
                continue;
            }
            let mut sides = vec![(from, to, String::new())];
            let symmetric = catalog
                .relations
                .iter()
                .filter(|(_, known)| known.symmetric);
            let symmetric: Vec<_> = symmetric
                .map(|(kind, _)| query.bind(kind.0.as_str()))
                .collect();
            if !symmetric.is_empty() {
                let kinds = format!(" AND g.kind IN ({})", symmetric.join(","));
                sides.push((to, from, kinds));
            }
            for (from, to, kinds) in sides {
                branches.push(format!(
                    "SELECT '{space}' AS namespace, g.kind AS name
                     FROM members m CROSS JOIN versions g
                     WHERE g.tenant_id = ?1 AND g.{from} = m.source_id
                     AND g.category = 'relation'{kinds} AND g.seq = {} AND {}",
                    view.version(query, "g.row_key"),
                    view.readable(query, &format!("'{ENTRY}' || g.{to}"), false)
                ));
            }
        }
        branches
    }
}

/// What every part of one statement refers to.
#[derive(Clone, Copy)]
struct Scope<'a> {
    view: &'a View<'a>,
    catalog: &'a Catalog,
    /// Entries that the relation filters name, by operation.
    targets: &'a [Option<String>],
}

impl<'a> Scope<'a> {
    /// The entry that the relation filter at `step` names.
    fn target(self, step: usize) -> Result<&'a str> {
        self.targets[step].as_deref().ok_or_else(|| broken())
    }
}

/// The tables and conditions that give each member `m` once, with its live name `n`.
struct Members {
    /// Stages before the last one, as common table expressions.
    stages: Vec<String>,
    from: String,
    terms: Vec<String>,
}

impl SelectionPlan {
    pub(super) fn compile(query: &EntryQuery<'_>) -> Result<Self> {
        let shape = match query.selection() {
            Selection::Entries {
                member_slug,
                descending,
            } => Shape::Entries {
                member_slug: member_slug.map(str::to_owned),
                descending: *descending,
            },
            Selection::Fields { namespace } => Shape::Fields(Discovery::new(query, *namespace)?),
            Selection::Values(field) => Shape::Values(Valued::new(*field)?),
            Selection::Children(_) => match query.grouping_field() {
                Some(field) => Shape::Children(Valued::new(field)?),
                None => Shape::Entries {
                    member_slug: None,
                    descending: false,
                },
            },
        };
        Ok(Self {
            steps: Steps::compile(query.steps())?,
            shape,
        })
    }

    /// Predicate that the member `m` passes the filter at `step`. Aliases carry the step so
    /// that nested scopes stay distinct.
    fn passes(&self, scope: Scope<'_>, query: &mut Query, step: usize) -> Result<String> {
        const ID: &str = "m.source_id";
        let view = scope.view;
        Ok(match &self.steps.ops()[step] {
            Op::Test(test) => test.sql(query, "m"),
            Op::Edge(hop, _) => {
                let target = query.bind(scope.target(step)?);
                let versions = hop.versions(query, scope.catalog, Some(ID), Some(&target));
                let alias = format!("r{step}");
                let latest = view.version(query, &format!("{alias}.row_key"));
                format!("EXISTS (SELECT 1 FROM ({versions}) {alias} WHERE {alias}.seq = {latest})")
            }
            Op::Cites(cites) => {
                let alias = format!("c{step}");
                let cited = cites.matches(view, query, &alias, ID);
                format!("EXISTS (SELECT 1 FROM versions {alias} WHERE {cited})")
            }
            Op::Extracts(extracts) => {
                let alias = format!("x{step}");
                let found = extracts.matches(view, query, &alias, ID);
                format!("EXISTS (SELECT 1 FROM versions {alias} WHERE {found})")
            }
            Op::Follow(_) => return Err(StoreError::UnsupportedQuery),
        })
    }

    /// Whether the plan depends on how relation types are defined.
    pub(super) fn uses_relations(&self) -> bool {
        let mut ops = self.steps.ops().iter();
        let shape = match &self.shape {
            Shape::Entries { .. } => false,
            Shape::Fields(_) => true,
            Shape::Values(field) | Shape::Children(field) => matches!(field, Valued::Relation(_)),
        };
        shape || ops.any(|op| matches!(op, Op::Follow(_) | Op::Edge(..)))
    }

    /// Row keys of every entry that some version of a relation or citation joins to the target
    /// of the filter at `seed`. The filters of the run decide which of them qualify.
    fn seeded(&self, scope: Scope<'_>, query: &mut Query, seed: usize) -> Result<String> {
        match &self.steps.ops()[seed] {
            Op::Edge(hop, _) => {
                let target = query.bind(scope.target(seed)?);
                let versions = hop.versions(query, scope.catalog, None, Some(&target));
                Ok(format!(
                    "SELECT '{ENTRY}' || start AS row_key FROM ({versions}) edges"
                ))
            }
            Op::Cites(Cites {
                source: Some(source),
                ..
            }) => {
                let source = query.bind(source.as_str());
                Ok(format!(
                    "SELECT '{ENTRY}' || source_id AS row_key FROM versions
                     WHERE tenant_id = ?1 AND target_id = {source} AND category = 'citation'"
                ))
            }
            _ => Err(StoreError::UnsupportedQuery),
        }
    }

    /// Conditions of the last run on the row that a listed value comes from.
    fn together(&self) -> Together {
        let mut together = Together::default();
        let (_, last) = self.steps.runs();
        for op in &self.steps.ops()[last] {
            match op {
                Op::Cites(cites) => together.cites = cites.clone(),
                Op::Extracts(extracts) => together.extracts = extracts.clone(),
                _ => {}
            }
        }
        together
    }

    /// Resolve the names in relation filters. Returns None if one leads nowhere, because
    /// then nothing matches.
    fn targets(&self, view: &View<'_>) -> Result<Option<Vec<Option<String>>>> {
        let mut targets = Vec::with_capacity(self.steps.ops().len());
        for op in self.steps.ops() {
            targets.push(match op {
                Op::Edge(_, target) => {
                    let Some(id) = view.resolve(&EntryRef::Name(target.clone()))? else {
                        return Ok(None);
                    };
                    Some(id.entry.0.to_string())
                }
                _ => None,
            });
        }
        Ok(Some(targets))
    }

    fn members(&self, scope: Scope<'_>, query: &mut Query) -> Result<Members> {
        let (runs, last) = self.steps.runs();
        let mut stages = Vec::with_capacity(runs.len());
        let mut reached = None;
        for run in runs {
            let Op::Follow(hop) = &self.steps.ops()[run.end] else {
                return Err(StoreError::UnsupportedQuery);
            };
            let name = format!("stage{}", run.end);
            let (from, terms) = self.stage(scope, query, run, reached)?;
            stages.push(format!(
                "{name} AS MATERIALIZED (SELECT m.source_id AS id FROM {from} WHERE {})",
                terms.join(" AND ")
            ));
            reached = Some(hop.reached(scope.view, query, scope.catalog, &name));
        }
        let (from, terms) = self.stage(scope, query, last, reached)?;
        Ok(Members {
            stages,
            from,
            terms,
        })
    }

    /// The tables and conditions of one run, among the entries whose row keys `reached`
    /// selects. The first run has none yet.
    fn stage(
        &self,
        scope: Scope<'_>,
        query: &mut Query,
        run: Range<usize>,
        reached: Option<String>,
    ) -> Result<(String, Vec<String>)> {
        let view = scope.view;
        let links = match (reached, self.steps.seed(&run)) {
            (None, Some(seed)) => Some(self.seeded(scope, query, seed)?),
            (reached, _) => reached,
        };
        // SQLite joins in the written order.
        let (from, key) = match links {
            Some(links) => (
                format!(
                    "(SELECT DISTINCT row_key FROM ({links}) links) found
                     CROSS JOIN versions m CROSS JOIN names n"
                ),
                "found.row_key".to_owned(),
            ),
            None => (
                "names n CROSS JOIN versions m".to_owned(),
                format!("'{ENTRY}' || n.owner"),
            ),
        };
        let version = view.version(query, &key);
        // Names grow with renames only, while versions grow with every edit. A released
        // name has an empty owner, and an alias differs from its owner's slug.
        // The overlay can claim a name whose former owner's rename lies outside the base,
        // so the winning binding decides.
        let binding = view.latest(query, "names", "name", "n.name", "");
        let mut terms = vec![
            format!("m.tenant_id = ?1 AND m.row_key = {key} AND m.seq = {version}"),
            "n.tenant_id = ?1 AND n.owner = m.source_id AND m.slug = n.name".to_owned(),
            format!("n.owner <> '' AND n.seq = {binding}"),
            view.readable(query, "m.row_key", false),
        ];
        for step in run {
            terms.push(self.passes(scope, query, step)?);
        }
        Ok((from, terms))
    }

    /// All members, for a statement that needs each of them more than once.
    fn collected(&self, scope: Scope<'_>, query: &mut Query) -> Result<String> {
        let Members {
            mut stages,
            from,
            terms,
        } = self.members(scope, query)?;
        stages.push(format!(
            "members AS MATERIALIZED (
                 SELECT m.source_id, m.row_key, m.seq, m.kind, m.label
                 FROM {from} WHERE {})",
            terms.join(" AND ")
        ));
        Ok(stages.join(", "))
    }

    /// Members in the order of their slugs. Of grouped children, those outside all groups.
    pub(super) fn run(
        &self,
        view: &View<'_>,
        catalog: &Catalog,
        page: PageRequest<Name>,
    ) -> Result<Page<VersionedRow, Name>> {
        let (slug, descending, group) = match &self.shape {
            Shape::Entries {
                member_slug,
                descending,
            } => (member_slug.as_ref(), *descending, None),
            Shape::Children(field) => (None, false, Some(field)),
            Shape::Fields(_) | Shape::Values(_) => return Err(StoreError::UnsupportedQuery),
        };
        let Some(targets) = self.targets(view)? else {
            return Ok(empty());
        };
        let context = (view, catalog);
        let scope = Scope {
            view,
            catalog,
            targets: &targets,
        };
        let mut query = Query::default();
        let Members {
            stages,
            from,
            mut terms,
        } = self.members(scope, &mut query)?;
        if let Some(slug) = slug {
            terms.push(format!("n.name = {}", query.bind(slug.as_str())));
        }
        if let Some(after) = &page.after {
            let bound = if descending { "<" } else { ">" };
            terms.push(format!("n.name {bound} {}", query.bind(after.as_str())));
        }
        if let Some(field) = group {
            let supplies = field.supplies(context, &mut query, &self.together());
            terms.extend(supplies.iter().map(|has| format!("NOT ({})", has.exists())));
        }
        let order = if descending { " DESC" } else { "" };
        let with = if stages.is_empty() {
            String::new()
        } else {
            format!("WITH {} ", stages.join(", "))
        };
        let sql = format!(
            "{with}SELECT m.payload FROM {from} WHERE {} ORDER BY n.name{order}",
            terms.join(" AND ")
        );
        let rows = view.rows(query, &sql, page.limit)?;
        super::page(
            rows,
            page.limit,
            super::decode,
            |row: &VersionedRow| match row.row.as_ref() {
                Row::Entry(entry) => Ok(entry.slug.clone()),
                _ => Err(broken()),
            },
        )
    }

    pub(super) fn values(
        &self,
        view: &View<'_>,
        catalog: &Catalog,
        page: PageRequest<Value>,
    ) -> Result<Page<CountedValue, Value>> {
        let (Shape::Values(field) | Shape::Children(field)) = &self.shape else {
            return Err(StoreError::UnsupportedQuery);
        };
        let Some(targets) = self.targets(view)? else {
            return Ok(empty());
        };
        let context = (view, catalog);
        let scope = Scope {
            view,
            catalog,
            targets: &targets,
        };
        let mut query = Query::default();
        let members = self.collected(scope, &mut query)?;
        let supplies = field.supplies(context, &mut query, &self.together());
        let found = supplies.iter().map(|supply: &Supply| {
            format!(
                "SELECT m.source_id AS id, {} AS scalar_type, {} AS scalar {}",
                supply.scalar_type,
                supply.value,
                supply.of_members()
            )
        });
        let found = found.collect::<Vec<_>>().join(" UNION ALL ");
        let after = match &page.after {
            None => String::new(),
            Some(after) => {
                let (scalar_type, text) = scalar(after)?.ok_or(StoreError::InvalidQuery)?;
                let place = ["boolean", "number"].iter().position(|t| *t == scalar_type);
                let amount = if scalar_type == "number" { &text } else { "0" };
                format!(
                    "WHERE (place, amount, scalar)
                         > ({}, CAST({} AS DOUBLE PRECISION), {})",
                    place.unwrap_or(2),
                    query.bind(amount),
                    query.bind(text.as_str())
                )
            }
        };
        // Numbers are stored as text and sort by their value.
        let sql = format!(
            "WITH {members}, found AS ({found}),
             counted AS (
                 SELECT CASE scalar_type WHEN 'boolean' THEN 0 WHEN 'number' THEN 1 ELSE 2 END
                            AS place,
                        CASE WHEN scalar_type = 'number' THEN CAST(scalar AS DOUBLE PRECISION)
                             ELSE 0 END AS amount,
                        scalar_type, scalar, COUNT(DISTINCT id) AS total
                 FROM found GROUP BY scalar_type, scalar)
             SELECT scalar_type || ':' || CAST(total AS TEXT) || ':'
                    || CAST((SELECT COUNT(*) FROM members) AS TEXT) || ':' || scalar
             FROM counted {after} ORDER BY place, amount, scalar"
        );
        let rows = view.rows(query, &sql, page.limit)?;
        super::page(rows, page.limit, counted, |last: &CountedValue| {
            Ok(last.value.clone())
        })
    }

    pub(super) fn fields(
        &self,
        view: &View<'_>,
        catalog: &Catalog,
        page: PageRequest<FieldName>,
    ) -> Result<Page<FieldName, FieldName>> {
        let Shape::Fields(discovery) = &self.shape else {
            return Err(StoreError::UnsupportedQuery);
        };
        let Some(targets) = self.targets(view)? else {
            return Ok(empty());
        };
        let context = (view, catalog);
        let scope = Scope {
            view,
            catalog,
            targets: &targets,
        };
        let mut query = Query::default();
        let members = self.collected(scope, &mut query)?;
        let branches = discovery.branches(context, &mut query, &self.together());
        if branches.is_empty() {
            return Ok(empty());
        }
        let after = page.after.as_ref().map_or(String::new(), |after| {
            format!(
                "WHERE (namespace, name) > ({}, {})",
                query.bind(after.namespace.as_str()),
                query.bind(after.name.as_deref().unwrap_or_default())
            )
        });
        let sql = format!(
            "WITH {members}, found AS ({})
             SELECT namespace || ':' || name FROM found {after}
             GROUP BY namespace, name ORDER BY namespace, name",
            branches.join(" UNION ALL ")
        );
        let field = |row: &str| {
            let (namespace, name) = row.split_once(':').ok_or_else(|| broken())?;
            Ok(FieldName {
                namespace: namespace.to_owned(),
                name: (!name.is_empty()).then(|| name.to_owned()),
            })
        };
        let rows = view.rows(query, &sql, page.limit)?;
        super::page(rows, page.limit, field, |last: &FieldName| Ok(last.clone()))
    }
}

fn empty<T, K>() -> Page<T, K> {
    Page {
        items: vec![],
        next: None,
    }
}

/// Decode `type:count:members:value`.
fn counted(row: &str) -> Result<CountedValue> {
    let mut parts = row.splitn(4, ':');
    let mut part = || parts.next().ok_or_else(|| broken());
    let (scalar_type, count, members, text) = (part()?, part()?, part()?, part()?);
    let number = |text: &str| text.parse::<u64>().map_err(|_| broken());
    let count = number(count)?;
    let value = match scalar_type {
        "boolean" => Value::Bool(text == "true"),
        "number" => {
            let number = text.parse().ok().and_then(Number::from_f64);
            Value::Number(number.ok_or_else(|| broken())?)
        }
        _ => text.into(),
    };
    Ok(CountedValue {
        value,
        count,
        narrows: count < number(members)?,
    })
}
