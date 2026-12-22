# TuskDB

TuskDB is a database in development for wikis maintained by LLMs. It’s designed to link each claim to the exact passage and source revision that supports it.

Suppose a wiki says Northwind plans to ship new battery cells in 2028. When Northwind revises its report and moves the target to 2029, TuskDB would flag the citation because the original quote no longer matches. The wiki decides whether to update the claim or keep it as a historical record.

**Current status** — The Rust workspace includes API definitions, shared types and tests. The database can’t yet serve requests or persist data.

## Build and test

With stable Rust and Cargo installed, run

```sh
cargo build --locked --workspace
cargo test --locked --workspace --all-features
```

[Design overview](designs/01%20TuskDB%20design%20overview.md) · [All design documents](designs/README.md) · [CI checks](.github/workflows/ci.yml)
