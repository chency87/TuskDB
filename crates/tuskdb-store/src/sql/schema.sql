-- One database holds every tenant. Each key and index leads with tenant_id, so a
-- statement filtered on one tenant seeks within that tenant's rows.
-- Overlay checks compare the owner columns without decoding the payload.
CREATE TABLE IF NOT EXISTS commits (
    tenant_id TEXT NOT NULL, seq BIGINT NOT NULL, commit_id TEXT NOT NULL,
    session_id TEXT NOT NULL, principal TEXT NOT NULL, credential TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, seq), UNIQUE (tenant_id, commit_id)
);
CREATE INDEX IF NOT EXISTS session_commits ON commits (tenant_id, session_id, seq);
-- What a request answered, for its retries. A commit has the answer in its own payload, and
-- a request that changed nothing has it here.
CREATE TABLE IF NOT EXISTS outcomes (
    tenant_id TEXT NOT NULL, requester TEXT NOT NULL, request_key TEXT NOT NULL,
    seq BIGINT, payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, requester, request_key)
);
CREATE TABLE IF NOT EXISTS outbox (
    tenant_id TEXT NOT NULL, seq BIGINT NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, seq)
);
CREATE TABLE IF NOT EXISTS catalogs (
    tenant_id TEXT NOT NULL, revision BIGINT NOT NULL, commit_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, revision)
);
-- Current grants per principal. Reads at any commit use the latest value.
CREATE TABLE IF NOT EXISTS principals (
    tenant_id TEXT NOT NULL, principal_id TEXT NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, principal_id)
);
-- One row per credential, so issuing one does not touch the others.
CREATE TABLE IF NOT EXISTS credentials (
    tenant_id TEXT NOT NULL, credential_id TEXT NOT NULL, principal_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, credential_id)
);
-- The operator's list of tenants, kept in the operator's own tenant. A tenant that is being
-- deleted has no name here, so another can take it.
CREATE TABLE IF NOT EXISTS tenants (
    tenant_id TEXT NOT NULL, managed_id TEXT NOT NULL, name TEXT,
    active TEXT NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, managed_id), UNIQUE (tenant_id, name)
);
-- Closing a session deletes it. Opening one deletes a few that expired, given here in
-- milliseconds since 1970.
CREATE TABLE IF NOT EXISTS sessions (
    tenant_id TEXT NOT NULL, session_id TEXT NOT NULL, expires BIGINT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, session_id)
);
CREATE INDEX IF NOT EXISTS sessions_by_expiry ON sessions (tenant_id, expires);
CREATE TABLE IF NOT EXISTS blobs (
    tenant_id TEXT NOT NULL, digest TEXT NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, digest)
);
-- The name of uploaded bytes in requests. Bytes that are uploaded again keep it.
CREATE TABLE IF NOT EXISTS uploads (
    tenant_id TEXT NOT NULL, digest TEXT NOT NULL, upload_id TEXT NOT NULL,
    PRIMARY KEY (tenant_id, digest), UNIQUE (tenant_id, upload_id)
);
CREATE TABLE IF NOT EXISTS cursors (
    tenant_id TEXT NOT NULL, principal TEXT NOT NULL, consumer TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, principal, consumer)
);

-- A version shadows every earlier value of its key, even if it is a tombstone.
-- An empty payload denotes deletion. Entries and aliases share the names table.
-- The target column holds an entry ID, or the digest of the raw bytes for a revision and
-- for a representation made from them.
-- The kind column holds an entry kind, a relation type, a citation state
-- or a match status. Revision numbers are padded, so they sort as text.
-- The payload comes last so lookup columns stay on the row's first page.
CREATE TABLE IF NOT EXISTS versions (
    tenant_id TEXT NOT NULL, row_key TEXT NOT NULL, seq BIGINT NOT NULL,
    category TEXT NOT NULL, source_id TEXT NOT NULL, target_id TEXT NOT NULL,
    kind TEXT NOT NULL, slug TEXT NOT NULL, label TEXT NOT NULL,
    anchor_id TEXT NOT NULL, representation_id TEXT NOT NULL, revision TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, row_key, seq)
);
CREATE INDEX IF NOT EXISTS source_versions
    ON versions (tenant_id, source_id, category, seq, row_key);
CREATE INDEX IF NOT EXISTS outgoing_versions
    ON versions (tenant_id, source_id, category, kind, target_id, seq);
CREATE INDEX IF NOT EXISTS incoming_versions
    ON versions (tenant_id, target_id, category, kind, source_id, seq);
CREATE INDEX IF NOT EXISTS representation_versions
    ON versions (tenant_id, representation_id, row_key, seq);
-- Scalars of entry properties and of the properties an extractor found.
CREATE TABLE IF NOT EXISTS properties (
    tenant_id TEXT NOT NULL, row_key TEXT NOT NULL, seq BIGINT NOT NULL, prop TEXT NOT NULL,
    scalar_type TEXT NOT NULL, scalar TEXT NOT NULL,
    PRIMARY KEY (tenant_id, row_key, seq, prop)
);
-- A name gets a row only when its owner changes, so listings walk names, not versions.
CREATE TABLE IF NOT EXISTS names (
    tenant_id TEXT NOT NULL, name TEXT NOT NULL, seq BIGINT NOT NULL, owner TEXT NOT NULL,
    PRIMARY KEY (tenant_id, name, seq)
);
-- The current binding of each name. The key rejects a second live owner.
CREATE TABLE IF NOT EXISTS live_names (
    tenant_id TEXT NOT NULL, name TEXT NOT NULL, owner TEXT NOT NULL,
    PRIMARY KEY (tenant_id, name)
);
-- The version of each live citation. A commit that changes a body compares all of its entry's
-- citations, however many versions and removed citations there are.
CREATE TABLE IF NOT EXISTS live_citations (
    tenant_id TEXT NOT NULL, row_key TEXT NOT NULL, seq BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, row_key)
);
-- The current kind and label of each entry, live or deleted. They decide who may read any
-- version of it.
CREATE TABLE IF NOT EXISTS entry_access (
    tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL, kind TEXT NOT NULL, label TEXT NOT NULL,
    PRIMARY KEY (tenant_id, entry_id)
);
CREATE INDEX IF NOT EXISTS entries_by_label ON entry_access (tenant_id, label);
CREATE TABLE IF NOT EXISTS erased (
    tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
    PRIMARY KEY (tenant_id, entry_id)
);
CREATE TABLE IF NOT EXISTS conflicts (
    tenant_id TEXT NOT NULL, conflict_key TEXT NOT NULL, seq BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, conflict_key, seq)
);
-- The commits of an entry's history. A relation or a citation names the entry at its other
-- end, which decides who may see that commit there.
CREATE TABLE IF NOT EXISTS touches (
    tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL, seq BIGINT NOT NULL,
    other_id TEXT NOT NULL,
    PRIMARY KEY (tenant_id, entry_id, seq, other_id)
);
CREATE TABLE IF NOT EXISTS replacements (
    tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL, seq BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, entry_id, seq)
);
-- The payload is empty for a new version, which the versions table has under the same key.
CREATE TABLE IF NOT EXISTS row_changes (
    tenant_id TEXT NOT NULL, seq BIGINT NOT NULL, ordinal BIGINT NOT NULL,
    row_key TEXT NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY (tenant_id, seq, ordinal)
);
