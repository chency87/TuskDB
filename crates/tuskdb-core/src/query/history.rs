//! Who changed what, and when.

use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{CommitRef, Deadline, Seq};
use tuskdb_contracts::v1::{
    CommitRange, CommitSelector, ErrorKind, HistoryItem, HistoryRequest, HistoryResponse,
    history_request::Subject,
};
use tuskdb_store::model::{Described, Page, PageRequest};

use super::paging::Paging;
use super::service::Service;
use crate::Metadata;
use crate::failure::Failure;
use crate::guard::Permit;
use crate::snapshot::{Token, position};
use crate::wire::{commit, entry, invalid, selector, timestamp};

impl<M: Metadata, B: BlobStore, C: Clock> Service<M, B, C> {
    pub(super) async fn commits(
        &self,
        permit: Permit<HistoryRequest>,
        d: Deadline,
    ) -> Result<HistoryResponse, Failure> {
        let (caller, mut request) = permit.into_parts();
        let paging: Paging<Seq> = Paging::start(&*self.store, &caller, &mut request, d).await?;
        let read = paging.pinned.read(&caller);
        let subject = request.subject;
        let page = match subject.ok_or_else(|| invalid("an entry or a range is required"))? {
            Subject::Entry(input) => {
                let found = self.find(read, &entry(Some(input))?, d).await?;
                let page = self.store.entry_history(read, found.entry, paging.page, d);
                let page = page.await?;
                Page {
                    items: page.items.into_iter().map(|at| at.seq).collect(),
                    next: page.next,
                }
            }
            Subject::Range(CommitRange { first, last }) => {
                let end = async |end: Option<CommitSelector>, open: Seq| match end {
                    None => Ok::<_, Failure>(open),
                    end => {
                        let at = position(&*self.store, caller.tenant, selector(end)?, d);
                        Ok(at.await?.map_or(Seq(0), |at| at.seq))
                    }
                };
                let token = &paging.pinned.token;
                let first = end(first, Seq(1)).await?;
                let last = end(last, token.newest()).await?;
                range(token, (first, last), &paging.page)
            }
        };
        let commits = self.store.describe(read, &page.items, d).await?;
        Ok(HistoryResponse {
            commits: commits.into_iter().map(item).collect::<Result<_, _>>()?,
            next_cursor: paging.next(page.next),
            at: paging.pinned.at,
        })
    }
}

/// One page of the commits that a snapshot sees, newest first.
fn range(token: &Token, (first, last): (Seq, Seq), page: &PageRequest<Seq>) -> Page<Seq, Seq> {
    let before = page.after.map_or(u64::MAX, |after| after.0);
    let below = (first.0.max(1)..=last.0.min(token.base.0).min(before.saturating_sub(1))).rev();
    let own = token.own.iter().rev().map(|seq| seq.0);
    let own = own.filter(|seq| (first.0..=last.0).contains(seq) && *seq < before);
    let mut items: Vec<_> = own.chain(below).take(page.limit + 1).map(Seq).collect();
    let more = items.len() > page.limit;
    items.truncate(page.limit);
    Page {
        next: items.last().copied().filter(|_| more),
        items,
    }
}

fn item(commit_made: Described) -> Result<HistoryItem, Failure> {
    let Described { record, open } = commit_made;
    let at: CommitRef = record.outcome.commit.ok_or(ErrorKind::Internal)?;
    Ok(HistoryItem {
        commit: Some(commit(at)),
        principal: record.principal.0.to_string(),
        credential_id: record.credential.0.to_string(),
        created_at: Some(timestamp(record.created)?),
        message: record.message.filter(|_| open),
        truncated: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_holds_only_what_the_snapshot_sees() {
        let token = Token {
            base: Seq(5),
            own: vec![Seq(8), Seq(9)],
            ..Token::at(None)
        };
        let list = |first, last, after: Option<u64>, limit| {
            let after = after.map(Seq);
            let page = range(
                &token,
                (Seq(first), Seq(last)),
                &PageRequest { after, limit },
            );
            let items: Vec<_> = page.items.iter().map(|seq| seq.0).collect();
            (items, page.next.map(|seq| seq.0))
        };
        assert_eq!(list(1, 9, None, 3), (vec![9, 8, 5], Some(5)));
        assert_eq!(list(1, 9, Some(5), 4), (vec![4, 3, 2, 1], None));
        assert_eq!(list(0, 8, None, 9), (vec![8, 5, 4, 3, 2, 1], None));
        assert_eq!(list(4, 7, None, 9), (vec![5, 4], None));
        assert_eq!(list(9, 4, None, 9), (vec![], None));
        assert_eq!(list(0, 0, None, 9), (vec![], None));
    }
}
