# TuskDB agent instructions

Before starting any task in this repository, all agents must read
[CONTRIBUTOR.md](./CONTRIBUTOR.md) in full and follow its applicable requirements
throughout the task.

## Scalability

Consider growth in tenant count, live data, retained versions and concurrent requests
in every design, implementation and review. Identify what stays resident, what each
operation reads or writes, and what happens on cold open and recovery. Document
material limits and check them with representative tests or measurements.

Persistent providers must use database-native transactions, indexes and queries.
Keep history on disk. Opening a tenant or serving an ordinary request must never
replay or materialize its full history in application memory. Push selection,
ordering and pagination into the database, bound intermediate data and caches,
and account for file handles and connections across tenants. There is one metadata
implementation: every database is a driver under it, and tests and simulation run
that implementation, never a separate in-memory copy. Run the shared conformance
suite and test cold reopen, historical reads and rollback on each affected driver.
