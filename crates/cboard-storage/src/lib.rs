//! SQLite storage: connection setup, migrations, typed database errors.

pub mod db;
pub mod graph;
pub mod migrate;

pub use db::{Db, DbError};
