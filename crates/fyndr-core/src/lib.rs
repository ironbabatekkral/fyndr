//! fyndr-core: instant file-name search index shared by the CLI, MCP server and GUI.

pub mod db;
pub mod live;
pub mod paths;
pub mod query;
pub mod shard;
pub mod timeutil;

pub use db::{Database, EntryRef, Hit, SearchOpts, SearchResult, SortKey};
pub use live::Live;
pub use query::{Query, QueryError, QueryOpts};
