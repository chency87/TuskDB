//! Decode the parts that requests of several services share.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use pbjson_types::value::Kind;
use pbjson_types::{Struct, Timestamp};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value};
use tuskdb_common::model::{CommitId, CommitRef, EntryId, Name, Seq, SessionId, UploadId};
use tuskdb_common::query::MAX_NUMBER;
use tuskdb_contracts::v1::{self, ErrorKind, commit_selector, entry_ref};
use tuskdb_store::model::EntryRef;
use uuid::Uuid;

use crate::failure::Failure;
use crate::quotes::SourceRevision;

/// A commit named by sequence or by ID.
#[derive(Clone, Copy, Debug)]
pub(crate) enum At {
    Seq(Seq),
    Id(CommitId),
}

pub(crate) fn invalid(hint: impl Into<String>) -> Failure {
    Failure::from(ErrorKind::InvalidUpdate).hint(hint)
}

/// Read the hash that an upload states, with or without the name of the hash.
pub(crate) fn sha256(text: &str) -> Result<[u8; 32], Failure> {
    let hex = text.strip_prefix("sha256:").unwrap_or(text);
    let mut sha256 = [0; 32];
    hex::decode_to_slice(hex, &mut sha256).map_err(|_| invalid("malformed blob"))?;
    Ok(sha256)
}

/// Read the ID of an upload. Any other text, such as a hash, names no upload.
pub(crate) fn upload(text: &str) -> Result<UploadId, Failure> {
    let missing = |_| Failure::from(ErrorKind::BlobMissing).hint(format!("no upload {text:?}"));
    text.parse().map(UploadId).map_err(missing)
}

/// Write a blob address as the interface does.
pub(crate) fn address(sha256: &[u8; 32]) -> String {
    format!("sha256:{}", hex::encode(sha256))
}

pub(crate) fn written(text: &str) -> Result<SourceRevision, Failure> {
    SourceRevision::parse(text).ok_or_else(|| invalid("a revision is written <source>/r<number>"))
}

pub(crate) fn entry(input: Option<v1::EntryRef>) -> Result<EntryRef, Failure> {
    let target = input.and_then(|entry| entry.target);
    match target.ok_or_else(|| invalid("an entry is required"))? {
        entry_ref::Target::EntryId(id) => Ok(EntryRef::Id(EntryId(uuid(&id)?))),
        entry_ref::Target::Name(text) => Ok(EntryRef::Name(name(&text)?)),
    }
}

pub(crate) fn selector(input: Option<v1::CommitSelector>) -> Result<At, Failure> {
    let at = input.and_then(|selector| selector.at);
    match at.ok_or_else(|| invalid("a commit is required"))? {
        commit_selector::At::Seq(seq) => Ok(At::Seq(Seq(seq))),
        commit_selector::At::Id(id) => Ok(At::Id(CommitId(uuid(&id)?))),
    }
}

// An ID the server never issued names nothing.
pub(crate) fn uuid(text: &str) -> Result<Uuid, Failure> {
    text.parse()
        .map_err(|_| Failure::from(ErrorKind::NotFound).hint(format!("unknown ID {text:?}")))
}

pub(crate) fn name(text: &str) -> Result<Name, Failure> {
    Name::new(text).map_err(|error| invalid(error.to_string()))
}

pub(crate) fn object(input: pbjson_types::Struct) -> Result<Map<String, Value>, Failure> {
    let fields = input.fields.into_iter().map(|(key, value)| {
        name(&key)?;
        Ok((key, json(value)?))
    });
    fields.collect()
}

/// Numbers keep one spelling: whole numbers without a fraction, as other clients read them.
pub(crate) fn json(input: pbjson_types::Value) -> Result<Value, Failure> {
    // The JSON form of null decodes to an absent kind.
    let Some(kind) = input.kind else {
        return Ok(Value::Null);
    };
    Ok(match kind {
        Kind::NullValue(_) => Value::Null,
        Kind::BoolValue(value) => value.into(),
        // PostgreSQL cannot store it, and no query could ask for it.
        Kind::StringValue(value) if value.contains('\0') => {
            return Err(invalid("a string must not contain NUL"));
        }
        Kind::StringValue(value) => value.into(),
        #[allow(clippy::cast_possible_truncation)] // Whole and within the limit.
        Kind::NumberValue(n) if n.fract() == 0.0 && n.abs() < MAX_NUMBER => (n as i64).into(),
        Kind::NumberValue(n) => Number::from_f64(n)
            .filter(|_| n.abs() < MAX_NUMBER)
            .map(Value::Number)
            .ok_or_else(|| invalid("a number must be finite and below 2^53"))?,
        Kind::StructValue(value) => {
            let fields = value.fields.into_iter();
            let fields = fields.map(|(key, value)| Ok((key, json(value)?)));
            Value::Object(fields.collect::<Result<_, Failure>>()?)
        }
        Kind::ListValue(list) => Value::Array(
            list.values
                .into_iter()
                .map(json)
                .collect::<Result<_, _>>()?,
        ),
    })
}

pub(crate) fn revision(source: &str, text: &str) -> Result<SourceRevision, Failure> {
    let source = EntryId(uuid(source)?);
    let revision = written(text)?;
    if revision.source == source {
        Ok(revision)
    } else {
        Err(invalid("the revision belongs to another source"))
    }
}

pub(crate) fn session(text: &str) -> Result<SessionId, Failure> {
    let id = text.parse().map_err(|_| ErrorKind::SessionExpired)?;
    Ok(SessionId(id))
}

pub(crate) fn timestamp(time: SystemTime) -> Result<Timestamp, Failure> {
    // Protobuf timestamps, and their JSON form, end with the year 9999.
    const LAST: u64 = 253_402_300_799;
    let since = time.duration_since(UNIX_EPOCH).ok();
    let since = since.filter(|since| since.as_secs() <= LAST);
    let since = since.ok_or(ErrorKind::Internal)?;
    Ok(Timestamp {
        seconds: i64::try_from(since.as_secs()).map_err(|_| ErrorKind::Internal)?,
        nanos: i32::try_from(since.subsec_nanos()).map_err(|_| ErrorKind::Internal)?,
    })
}

pub(crate) fn quote(text: String) -> Result<String, Failure> {
    if text.trim().is_empty() {
        return Err(invalid("the quote is empty"));
    }
    Ok(text)
}

/// Write a value as text that a caller hands back unread.
pub(crate) fn seal(value: &impl Serialize) -> String {
    let json = serde_json::to_vec(value).expect("tokens and cursors have only plain fields");
    URL_SAFE_NO_PAD.encode(json)
}

/// Read such text. Returns None for any other text.
pub(crate) fn unseal<T: DeserializeOwned>(text: &str) -> Option<T> {
    let json = URL_SAFE_NO_PAD.decode(text).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Name a commit as the interface does.
pub(crate) fn commit(at: CommitRef) -> v1::CommitRef {
    v1::CommitRef {
        seq: at.seq.0,
        id: at.id.0.to_string(),
    }
}

/// Write stored properties.
pub(crate) fn fields(properties: &BTreeMap<String, Value>) -> Result<Struct, Failure> {
    let json = serde_json::to_value(properties).and_then(serde_json::from_value);
    json.map_err(|_| ErrorKind::Internal.into())
}
