//! Encode the stable row order once at write time. SQL can then seek past a
//! continuation key without reconstructing Rust values for preceding versions.

use crate::model::{Row, RowChange, RowKey, VersionedRow};
use serde_json::Value;
use tuskdb_common::model::Seq;
use tuskdb_common::query::Scalar;

use super::{Result, Sql, broken, json};

// The first character of a row key is its type. Statements that build or range over keys use
// these too.
pub(super) const ENTRY: char = '0';
pub(super) const CITATION: char = '4';
pub(super) const COMPARISON: char = '5';
pub(super) const REVISION: char = '7';
pub(super) const REPRESENTATION: char = '8';
pub(super) const ANCHOR: char = '9';

// Keep this byte order identical to the derived Ord on RowKey. UUIDs are fixed
// width. A delimiter below every hex digit terminates a variable-length block.
pub(super) fn row_key(key: &RowKey) -> String {
    match key {
        RowKey::Entry(id) => format!("{ENTRY}{}", id.0),
        RowKey::Alias(name) => format!("1{}", name.as_str()),
        RowKey::Redirect(id) => format!("2{}", id.0),
        RowKey::Relation(id) => format!("3{}", id.0),
        RowKey::Citation(id, block, anchor) => {
            format!(
                "{CITATION}{}!{}!{}",
                id.0,
                hex::encode(block.0.as_str()),
                anchor.0
            )
        }
        RowKey::Comparison(key) => format!(
            "{COMPARISON}{}{}{}{}{}",
            key.source.0,
            key.anchor.0,
            padded(key.revision),
            key.representation.0,
            key.matcher.as_str()
        ),
        RowKey::Source(origin) => format!("6{}", origin.as_str()),
        RowKey::Revision(source, number) => format!("{REVISION}{}{}", source.0, padded(*number)),
        RowKey::Representation(key) => format!(
            "{REPRESENTATION}{}{}!{}!{}",
            hex::encode(key.input),
            hex::encode(key.producer.as_str()),
            hex::encode(key.version.as_str()),
            key.config.as_str()
        ),
        RowKey::Anchor(id) => format!("{ANCHOR}{}", id.0),
    }
}

// Text of equal width sorts like the number.
pub(super) fn padded(revision: u64) -> String {
    format!("{revision:020}")
}

#[derive(Default)]
struct Columns<'a> {
    category: &'static str,
    source: String,
    target: String,
    kind: &'a str,
    slug: &'a str,
    label: &'a str,
    anchor: String,
    representation: String,
    revision: String,
}

impl<'a> Columns<'a> {
    fn new(key: &'a RowKey, row: Option<&'a Row>) -> Self {
        let mut fields = Self::default();
        fields.category = match key {
            RowKey::Entry(id) => {
                fields.source = id.0.to_string();
                "entry"
            }
            RowKey::Alias(name) => {
                fields.slug = name.as_str();
                "alias"
            }
            RowKey::Redirect(id) => {
                fields.source = id.0.to_string();
                "redirect"
            }
            RowKey::Relation(_) => "relation",
            RowKey::Citation(id, _, anchor) => {
                fields.source = id.0.to_string();
                fields.anchor = anchor.0.to_string();
                "citation"
            }
            RowKey::Comparison(k) => {
                fields.source = k.source.0.to_string();
                fields.anchor = k.anchor.0.to_string();
                fields.representation = k.representation.0.to_string();
                fields.revision = padded(k.revision);
                "comparison"
            }
            RowKey::Anchor(id) => {
                fields.anchor = id.0.to_string();
                "anchor"
            }
            RowKey::Source(_) => "source",
            RowKey::Revision(source, number) => {
                fields.source = source.0.to_string();
                fields.revision = padded(*number);
                "revision"
            }
            // Raw bytes link a representation to every revision that holds them.
            RowKey::Representation(key) => {
                fields.target = hex::encode(key.input);
                "representation"
            }
        };
        match row {
            Some(Row::Entry(entry)) => {
                fields.kind = entry.kind.as_str();
                fields.slug = entry.slug.as_str();
                fields.label = entry.label.as_str();
            }
            Some(Row::Alias(_, owner)) => fields.source = owner.0.to_string(),
            Some(Row::Redirect(_, target)) => fields.target = target.0.to_string(),
            Some(Row::Citation(citation)) => {
                fields.kind = citation.state.as_str();
                fields.target = citation.source.0.to_string();
            }
            Some(Row::Relation(relation)) => {
                fields.kind = relation.kind.0.as_str();
                fields.source = relation.from.0.to_string();
                fields.target = relation.to.0.to_string();
            }
            Some(Row::Source(source)) => fields.source = source.entry.0.to_string(),
            Some(Row::Revision(revision)) => fields.target = hex::encode(revision.blob.sha256),
            Some(Row::Representation(made)) => fields.representation = made.id.0.to_string(),
            Some(Row::Comparison(comparison)) => fields.kind = comparison.status.as_str(),
            Some(Row::Anchor(anchor)) => {
                fields.source = anchor.source.0.to_string();
                fields.revision = padded(anchor.revision);
                fields.representation = anchor
                    .representation
                    .map(|id| id.0.to_string())
                    .unwrap_or_default();
            }
            None => {}
        }
        fields
    }
}

/// Type and text of a value, as stored and as searched for. Equal numbers have equal texts.
pub(super) fn text(value: Scalar<'_>) -> (&'static str, String) {
    match value {
        Scalar::String(text) => ("string", text.to_owned()),
        Scalar::Boolean(value) => ("boolean", value.to_string()),
        // Negative zero is zero.
        Scalar::Number(0.0) => ("number", "0".to_owned()),
        Scalar::Number(number) => ("number", number.to_string()),
    }
}

/// Type and text of a property, if filters can match its value.
pub(super) fn scalar(value: &Value) -> Result<Option<(&'static str, String)>> {
    Ok(Some(text(match value {
        Value::String(text) => Scalar::String(text),
        Value::Bool(value) => Scalar::Boolean(*value),
        Value::Number(number) => Scalar::Number(number.as_f64().ok_or_else(|| broken())?),
        Value::Null | Value::Array(_) | Value::Object(_) => return Ok(None),
    })))
}

pub(super) fn save_version(
    db: &dyn Sql,
    key: &RowKey,
    seq: Seq,
    version: Option<&VersionedRow>,
) -> Result<()> {
    let row = version.map(|v| v.row.as_ref());
    let c = Columns::new(key, row);
    let key = row_key(key);
    let seq = seq.0.to_string();
    db.execute(
        "INSERT INTO versions (tenant_id, row_key, seq, payload, category, source_id,
            target_id, kind, slug, label, anchor_id, representation_id, revision)
         VALUES (?1, ?2, CAST(?3 AS BIGINT), ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        &[
            &key,
            &seq,
            &version.map(json).transpose()?.unwrap_or_default(),
            c.category,
            &c.source,
            &c.target,
            c.kind,
            c.slug,
            c.label,
            &c.anchor,
            &c.representation,
            &c.revision,
        ],
    )?;
    let properties = match row {
        Some(Row::Entry(entry)) => &entry.properties,
        Some(Row::Representation(made)) => &made.extracted,
        _ => return Ok(()),
    };
    for (prop, value) in properties {
        if let Some((kind, scalar)) = scalar(value)? {
            db.execute(
                "INSERT INTO properties (tenant_id, row_key, seq, prop, scalar_type, scalar)
                 VALUES (?1, ?2, CAST(?3 AS BIGINT), ?4, ?5, ?6)",
                &[&key, &seq, prop, kind, &scalar],
            )?;
        }
    }
    Ok(())
}

pub(super) fn scrub_version(db: &dyn Sql, version: &VersionedRow) -> Result<()> {
    let key = row_key(&version.row.key());
    let seq = version.at.seq.0.to_string();
    db.execute(
        "UPDATE versions SET payload = ?2
         WHERE tenant_id = ?1 AND row_key = ?3 AND seq = CAST(?4 AS BIGINT)",
        &[&json(version)?, &key, &seq],
    )?;
    db.execute(
        "UPDATE row_changes SET payload = ?2
         WHERE tenant_id = ?1 AND row_key = ?3 AND seq = CAST(?4 AS BIGINT)",
        &[&json(&RowChange::Put(version.row.clone()))?, &key, &seq],
    )?;
    db.execute(
        "DELETE FROM properties WHERE tenant_id = ?1 AND row_key = ?2 AND seq = CAST(?3 AS BIGINT)",
        &[&key, &seq],
    )
}
