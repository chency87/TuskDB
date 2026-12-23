//! Everything about who may do what, and every secret TuskDB handles. Other crates call
//! these modules and hold no permission rule or credential check of their own.
//!
//! - [policy] decides permissions. It is pure and never sees a secret.
//! - [auth] turns a presented credential into a caller.

pub mod auth;
pub mod policy;
