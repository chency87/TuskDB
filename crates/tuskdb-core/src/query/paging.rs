//! Pages of one listing. A cursor holds the snapshot of the first page, so pages never mix
//! two states, and a digest of the request, so it continues nothing else.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tuskdb_common::model::{Caller, Deadline};
use tuskdb_common::query::page_limit;
use tuskdb_contracts::v1::{EntryQuery, ErrorKind, HistoryRequest, ProvenanceRequest, ReadOptions};
use tuskdb_store::model::PageRequest;

use crate::Metadata;
use crate::failure::Failure;
use crate::history::digest;
use crate::snapshot::{Pinned, Token};

/// A request that is answered in pages.
pub(super) trait Paged: Serialize {
    const OPERATION: &str;

    fn take_cursor(&mut self) -> Option<String>;
    fn page_size(&self) -> Option<u32>;
    fn options(&self) -> ReadOptions;
}

macro_rules! paged {
    ($($request:ty, $operation:literal);+) => {$(
        impl Paged for $request {
            const OPERATION: &str = $operation;

            fn take_cursor(&mut self) -> Option<String> {
                self.cursor.take()
            }

            fn page_size(&self) -> Option<u32> {
                self.page_size
            }

            fn options(&self) -> ReadOptions {
                self.options.clone().unwrap_or_default()
            }
        }
    )+};
}

paged!(ProvenanceRequest, "provenance"; HistoryRequest, "history");

impl Paged for EntryQuery {
    const OPERATION: &str = "query";

    fn take_cursor(&mut self) -> Option<String> {
        self.cursor.take()
    }

    fn page_size(&self) -> Option<u32> {
        self.page_size
    }

    fn options(&self) -> ReadOptions {
        ReadOptions {
            at: self.at.clone(),
            session: self.session.clone(),
            min_commit: self.min_commit.clone(),
            snapshot: self.snapshot.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Cursor<K> {
    snapshot: Token,
    request: [u8; 32],
    after: K,
}

/// Where one page of a listing starts.
pub(super) struct Paging<K> {
    pub pinned: Pinned,
    pub page: PageRequest<K>,
    request: [u8; 32],
}

impl<K: Serialize + DeserializeOwned + Send> Paging<K> {
    /// Start a listing, or go on where the cursor says.
    pub(super) async fn start<R: Paged + Send>(
        store: &impl Metadata,
        caller: &Caller,
        request: &mut R,
        d: Deadline,
    ) -> Result<Self, Failure> {
        let cursor = request.take_cursor();
        let limit = page_limit(request.page_size())?;
        let digest = digest(R::OPERATION, request)?;
        let options = request.options();
        let (pinned, after) = match cursor {
            Some(cursor) => {
                let cursor: Cursor<K> = decode(&cursor).ok_or(ErrorKind::InvalidCursor)?;
                if cursor.request != digest {
                    return Err(ErrorKind::InvalidCursor.into());
                }
                cursor.snapshot.verify(store, caller, d).await?;
                let pinned = Pinned::known(store, caller.tenant, cursor.snapshot, d).await?;
                (pinned, Some(cursor.after))
            }
            None => (Pinned::choose(store, caller, options, d).await?, None),
        };
        Ok(Self {
            pinned,
            page: PageRequest { after, limit },
            request: digest,
        })
    }

    /// The cursor of the next page, if there is one.
    pub(super) fn next(&self, after: Option<K>) -> Option<String> {
        let cursor = Cursor {
            snapshot: self.pinned.token.clone(),
            request: self.request,
            after: after?,
        };
        let json = serde_json::to_vec(&cursor).expect("a cursor has only plain fields");
        Some(URL_SAFE_NO_PAD.encode(json))
    }
}

fn decode<K: DeserializeOwned>(text: &str) -> Option<Cursor<K>> {
    let json = URL_SAFE_NO_PAD.decode(text).ok()?;
    serde_json::from_slice(&json).ok()
}
