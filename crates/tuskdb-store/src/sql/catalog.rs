//! Every write is checked against the current catalog, which changes rarely. A lookup reads
//! only the stored identity and reuses the decoded image, so a change still applies to the
//! next lookup.

use std::sync::{Arc, Mutex, PoisonError};

use hashlink::LruCache;
use tuskdb_common::model::{CommitId, TenantId};

use super::{Result, Sql, broken, decode};
use crate::model::Catalog;

/// Encoded bytes of the images kept for all tenants. A larger catalog is decoded per read.
const BUDGET: usize = 32 << 20;

// Commit IDs are immutable, while a restored database can reuse a revision number.
type Key = (TenantId, CommitId);

struct Images {
    recent: LruCache<Key, (Arc<Catalog>, usize)>,
    bytes: usize,
}

/// Recently used catalogs of all tenants.
pub(super) struct Catalogs {
    images: Mutex<Images>,
    budget: usize,
}

/// Read the encoded image of a revision that is known to exist.
pub(super) fn stored_catalog(db: &dyn Sql, revision: &str) -> Result<String> {
    let image = db.one(
        "SELECT payload FROM catalogs WHERE tenant_id = ?1 AND revision = CAST(?2 AS BIGINT)",
        &[revision],
    )?;
    image.ok_or_else(|| broken())
}

impl Default for Catalogs {
    fn default() -> Self {
        Self::new(BUDGET)
    }
}

impl Catalogs {
    fn new(budget: usize) -> Self {
        Self {
            images: Mutex::new(Images {
                recent: LruCache::new_unbounded(),
                bytes: 0,
            }),
            budget,
        }
    }

    /// Return the latest catalog, or the empty one before the first change.
    pub(super) fn current(&self, db: &dyn Sql, tenant: TenantId) -> Result<Arc<Catalog>> {
        let stored = db.one(
            "SELECT CAST(revision AS TEXT) || ':' || commit_id FROM catalogs WHERE tenant_id = ?1
             ORDER BY revision DESC LIMIT 1",
            &[],
        )?;
        let Some(stored) = stored else {
            return Ok(Arc::default());
        };
        let (revision, id) = stored.split_once(':').ok_or_else(|| broken())?;
        self.load(db, tenant, revision, id)
    }

    fn load(
        &self,
        db: &dyn Sql,
        tenant: TenantId,
        revision: &str,
        id: &str,
    ) -> Result<Arc<Catalog>> {
        let key = (tenant, CommitId(id.parse().map_err(|_| broken())?));
        if let Some(catalog) = self.get(&key) {
            return Ok(catalog);
        }
        let payload = stored_catalog(db, revision)?;
        let catalog: Arc<Catalog> = decode(&payload)?;
        self.insert(key, catalog.clone(), payload.len());
        Ok(catalog)
    }

    fn images(&self) -> std::sync::MutexGuard<'_, Images> {
        self.images.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, key: &Key) -> Option<Arc<Catalog>> {
        self.images()
            .recent
            .get(key)
            .map(|(image, _)| image.clone())
    }

    fn insert(&self, key: Key, catalog: Arc<Catalog>, bytes: usize) {
        let mut images = self.images();
        images.bytes += bytes;
        if let Some((_, replaced)) = images.recent.insert(key, (catalog, bytes)) {
            images.bytes -= replaced;
        }
        while images.bytes > self.budget {
            let Some((_, (_, evicted))) = images.recent.remove_lru() else {
                break;
            };
            images.bytes -= evicted;
        }
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn least_recently_used_catalogs_leave_when_the_budget_is_exceeded() {
        let catalogs = Catalogs::new(10);
        let [a, b, c, large] =
            [1, 2, 3, 4].map(|n| (TenantId(Uuid::from_u128(1)), CommitId(Uuid::from_u128(n))));
        catalogs.insert(a, Arc::default(), 4);
        catalogs.insert(b, Arc::default(), 4);
        // Two readers can miss together and insert the same catalog twice.
        catalogs.insert(b, Arc::default(), 4);
        assert!(catalogs.get(&a).is_some());

        catalogs.insert(c, Arc::default(), 4);
        assert!(catalogs.get(&b).is_none());
        assert!(catalogs.get(&a).is_some() && catalogs.get(&c).is_some());

        catalogs.insert(large, Arc::default(), 11);
        assert!(catalogs.get(&large).is_none());
        assert_eq!(catalogs.images().bytes, 0);
    }
}
