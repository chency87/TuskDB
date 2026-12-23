//! Translate entry paths without querying a catalog or guessing the meaning of a name.

use std::collections::BTreeSet;
use std::fmt::Write;

use pbjson_types::Value;
use thiserror::Error;
use tuskdb_contracts::v1::{
    CommitSelector, EntryQuery, Field, FileOptions, Filter, Follow, QueryStep, commit_selector::At,
    query_step::Step,
};

/// A malformed logical path or client configuration.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum PathError {
    /// The component has no unambiguous canonical interpretation.
    #[error("invalid entry path or file options")]
    InvalidQuery,
    /// The path or layout exceeds the v1 request budget.
    #[error("entry path exceeds a query limit")]
    TooLarge,
}

use PathError::{InvalidQuery, TooLarge};

/// A path translator borrowing the options pinned for a file or directory handle.
#[derive(Debug)]
pub struct Codec<'a> {
    options: &'a FileOptions,
}

impl<'a> Codec<'a> {
    /// Check short-name syntax, uniqueness and layout shape before handling paths.
    /// Invalid mappings fail even if no visible entry uses them.
    pub fn new(options: &'a FileOptions) -> Result<Self, PathError> {
        if options.layout.len() > 8 {
            return Err(TooLarge);
        }
        let mut seen = BTreeSet::new();
        for (name, field) in &options.short_names {
            if name == "kind"
                || !matches!(
                    name.as_bytes().first(),
                    Some(b'a'..=b'z' | b'A'..=b'Z' | b'_')
                )
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                || !matches!(
                    field.namespace.as_str(),
                    "property" | "outgoing" | "incoming"
                )
                || !valid_field(field)
                || !seen.insert((&field.namespace, &field.name))
            {
                return Err(InvalidQuery);
            }
        }
        for (i, field) in options.layout.iter().enumerate() {
            if !valid_field(field) || options.layout[..i].contains(field) {
                return Err(InvalidQuery);
            }
        }
        Ok(Self { options })
    }

    /// Expand an absolute live or historical entry path to an unbound wire query.
    /// Reject malformed syntax and positional values outside the configured layout.
    /// The service still checks the complete query and authorizes every step.
    pub fn entry_query(&self, path: &str) -> Result<EntryQuery, PathError> {
        let relative = path.strip_prefix('/').ok_or(InvalidQuery)?;
        let mut parts = relative
            .strip_suffix('/')
            .unwrap_or(relative)
            .split('/')
            .peekable();
        let mut query = EntryQuery::default();
        if let Some(seq) = parts.peek().and_then(|part| part.strip_prefix("@c")) {
            let number: u64 = seq.parse().map_err(|_| InvalidQuery)?;
            if seq != number.to_string() {
                return Err(InvalidQuery);
            }
            query.at = Some(CommitSelector {
                at: Some(At::Seq(number)),
            });
            parts.next();
        }
        if parts.next() != Some("entries") {
            return Err(InvalidQuery);
        }
        // One bit per configured field. A hop or a non-layout filter permanently
        // ends positional binding. Named filters may complete a prefix in any order.
        let mut layout_mask = Some(0u16);
        let mut filters = 0;
        let mut hops = 0;
        while let Some(raw) = parts.next() {
            if raw.is_empty() {
                return Err(InvalidQuery);
            }
            if raw == ".fields" {
                if let Some(name) = parts.next() {
                    query.select = Some("values".into());
                    query.group_by = Some(self.field(name)?.ok_or(InvalidQuery)?);
                    if parts.next().is_some() {
                        return Err(InvalidQuery);
                    }
                } else {
                    query.select = Some("fields".into());
                }
                return Ok(query);
            }
            let step = if let Some(action) = self.action(raw)? {
                action
            } else if let Some(slug) = raw.strip_suffix(".md") {
                if parts.peek().is_some()
                    || path.ends_with('/')
                    || slug.is_empty()
                    || !slug
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                {
                    return Err(InvalidQuery);
                }
                query.member_slug = Some(slug.to_owned());
                return Ok(query);
            } else {
                let mask = layout_mask.ok_or(InvalidQuery)?;
                let prefix = mask.trailing_ones() as usize;
                if mask >> prefix != 0 {
                    return Err(InvalidQuery);
                }
                let field = self.options.layout.get(prefix).ok_or(InvalidQuery)?;
                self.filter(field.clone(), raw, true)?
            };
            match &step {
                Step::Follow(_) => {
                    hops += 1;
                    layout_mask = None;
                }
                Step::Filter(filter) => {
                    filters += 1;
                    layout_mask = layout_mask.and_then(|mask| {
                        self.options
                            .layout
                            .iter()
                            .position(|f| f.namespace == filter.namespace && f.name == filter.name)
                            .map(|index| mask | (1 << index))
                    });
                }
            }
            if filters > 8 || hops > 4 {
                return Err(TooLarge);
            }
            query.steps.push(QueryStep { step: Some(step) });
        }
        query.select = Some("children".into());
        query.layout.clone_from(&self.options.layout);
        Ok(query)
    }

    /// Resolve a descriptor file to its field listing and the requested action.
    /// Reject a mismatched action or malformed path. The adapter must check that
    /// the authorized listing actually offers the action before rendering it.
    pub fn descriptor(&self, path: &str) -> Result<(EntryQuery, QueryStep), PathError> {
        let (directory, name) = path.rsplit_once('/').ok_or(InvalidQuery)?;
        let (parent, field) = directory.rsplit_once('/').ok_or(InvalidQuery)?;
        if !parent.ends_with("/.fields") || name.split('=').next() != Some(field) {
            return Err(InvalidQuery);
        }
        let listing = self.entry_query(directory)?;
        let step = self.action(name)?.ok_or(InvalidQuery)?;
        Ok((listing, QueryStep { step: Some(step) }))
    }

    fn action(&self, raw: &str) -> Result<Option<Step>, PathError> {
        if let Some((key, value)) = raw.split_once('=') {
            let field = self.field(key)?.ok_or(InvalidQuery)?;
            return self.filter(field, value, false).map(Some);
        }
        let Some(field) = self.field(raw)? else {
            return Ok(None);
        };
        if !matches!(field.namespace.as_str(), "outgoing" | "incoming") {
            return Err(InvalidQuery);
        }
        Ok(Some(Step::Follow(Follow {
            direction: field.namespace,
            name: field.name.ok_or(InvalidQuery)?,
        })))
    }

    fn field(&self, raw: &str) -> Result<Option<Field>, PathError> {
        if raw == "kind" {
            return Ok(Some(Field {
                namespace: "kind".into(),
                name: None,
            }));
        }
        if let Some((namespace, name)) = raw.split_once(':') {
            let field = Field {
                namespace: namespace.into(),
                name: Some(self.decode(name, false)?),
            };
            if !valid_field(&field) {
                return Err(InvalidQuery);
            }
            return Ok(Some(field));
        }
        Ok(self.options.short_names.get(raw).cloned())
    }

    fn filter(&self, field: Field, raw: &str, positional: bool) -> Result<Step, PathError> {
        let property = matches!(field.namespace.as_str(), "property" | "extracted");
        let value: Value = match raw.strip_prefix('~') {
            None => self.decode(raw, positional)?.into(),
            Some("") if property => "".into(),
            Some("true") if property => true.into(),
            Some("false") if property => false.into(),
            Some(token) if property => {
                let n = token.parse::<f64>().map_err(|_| InvalidQuery)?;
                if !n.is_finite()
                    || n.abs() >= 9_007_199_254_740_992.0
                    || token == "-0"
                    || n.to_string() != token
                {
                    return Err(InvalidQuery);
                }
                n.into()
            }
            Some(_) => return Err(InvalidQuery),
        };
        Ok(Step::Filter(Filter {
            namespace: field.namespace,
            name: field.name,
            value: Some(value),
        }))
    }

    /// Encode one string value for a layout directory or the right side of an equality.
    /// A NUL has no legal spelling. An empty string uses the reserved tilde token.
    pub fn encode(&self, value: &str, positional: bool) -> Result<String, PathError> {
        if value.contains('\0') {
            return Err(InvalidQuery);
        }
        if value.is_empty() {
            return Ok("~".into());
        }
        if value == ".." {
            return Ok("%2E%2E".into());
        }
        let reserved =
            positional && (value == "kind" || self.options.short_names.contains_key(value));
        let mut encoded = String::with_capacity(value.len());
        for (i, b) in value.bytes().enumerate() {
            if (i == 0 && (reserved || b == b'.'))
                || (positional && b == b'.' && &value[i..] == ".md")
                || !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            {
                write!(encoded, "%{b:02X}").expect("writing to a String cannot fail");
            } else {
                encoded.push(char::from(b));
            }
        }
        Ok(encoded)
    }

    fn decode(&self, raw: &str, positional: bool) -> Result<String, PathError> {
        if raw.is_empty() {
            return Err(InvalidQuery);
        }
        let mut bytes = raw.bytes();
        let mut decoded = Vec::with_capacity(raw.len());
        while let Some(b) = bytes.next() {
            if b == b'%' {
                let mut digit = || char::from(bytes.next()?).to_digit(16);
                decoded
                    .push((digit().ok_or(InvalidQuery)? * 16 + digit().ok_or(InvalidQuery)?) as u8);
            } else {
                decoded.push(b);
            }
        }
        let value = String::from_utf8(decoded).map_err(|_| InvalidQuery)?;
        if self.encode(&value, positional)? != raw {
            return Err(InvalidQuery);
        }
        Ok(value)
    }
}

fn valid_field(field: &Field) -> bool {
    match (field.namespace.as_str(), field.name.as_deref()) {
        ("kind", None) => true,
        ("property" | "extracted" | "outgoing" | "incoming", Some(name)) => {
            !name.is_empty() && !name.contains('\0')
        }
        ("system", Some(name)) => matches!(
            name,
            "access_label"
                | "cited_source_id"
                | "citation_state"
                | "anchor_status"
                | "missing_embedding"
        ),
        _ => false,
    }
}
