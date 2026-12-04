//! LastSeek — memory-mapped semantic vector search for LastDB.
//!
//! Runs **outside** Mini, so a default `lastdbd` still ships no model weights
//! or inference runtime. That boundary is a product commitment, not an
//! accident: see the `north-star-search-native-semantic-parity` record.
//!
//! The index is regenerable from LastDB at any time, which is what lets the
//! on-disk format stay simple and unreplicated.

pub mod cli;
pub mod coverage;
pub mod embed;
pub mod index;
pub mod ingest;
mod live_source;
pub use live_source::{connect, retain_own_launcher_env};

/// The node schema catalog as `{"schemas": [...]}` JSON, and its source.
pub fn live_catalog(
    client: &lastdb_app_client::Client,
) -> Result<(Vec<u8>, String), LastSeekError> {
    live_source::catalog(client)
}

/// Validate every requested online scope against confirmed full metadata.
pub fn require_index_schemas(
    schemas: &[String],
    table: &schema::SchemaTable,
) -> Result<(), LastSeekError> {
    search_catalog::projections(schemas, table).map(|_| ())
}
pub mod metrics;
pub mod online;
pub mod schema;
mod search_catalog;
pub mod source_counts;
pub mod store;

use std::path::PathBuf;
use thiserror::Error;

/// App data directory the launcher names. Empty is the same as unset.
pub fn app_data_dir() -> Option<PathBuf> {
    let value = std::env::var_os("LASTDB_APP_DATA")?;
    if value.is_empty() {
        return None;
    }
    Some(PathBuf::from(value))
}

/// LastSeek's own home: `$LASTSEEK_HOME` when set and non-empty, otherwise
/// `~/.lastseek`. App indexes, the schema table, and declared source counts
/// all live under this directory. `LASTDB_APP_DATA` does not move it.
pub fn lastseek_home_dir() -> PathBuf {
    match std::env::var_os("LASTSEEK_HOME").filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => {
            let base = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
            PathBuf::from(base).join(".lastseek")
        }
    }
}

#[derive(Debug, Error)]
pub enum LastSeekError {
    #[error("online index: {0}")]
    Online(String),
    /// LastDB did not answer: no socket, a broken connection or a server error.
    #[error("online index: {0}")]
    Unreachable(String),
    #[error("full schema metadata was refused for LastSeek's read grants; use LastDB with scoped schema metadata support, then check the app's read grants: {0}")]
    SchemaMetadataRefused(#[source] lastdb_app_client::Error),
    #[error("the LastDB change feed has a gap; the online drain can rebuild the index")]
    OnlineFeedGap,
    #[error(
        "the LastDB changes list changed; the saved position is void and the index must be rebuilt"
    )]
    ChangesListReplaced,
    #[error("indexed schema policy changed; rebuild the index before querying it")]
    IndexPolicyChanged,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported store version {0}")]
    UnsupportedVersion(u32),
    #[error("dimension mismatch: expected {expected}, got {got}")]
    DimensionMismatch { expected: usize, got: usize },
    #[error("embedder: {0}")]
    Embedder(String),
    #[error("corrupt generation: {0}")]
    CorruptGeneration(String),
    #[error("embedder boundary: {0}")]
    EmbedderBoundary(String),
    /// A scope term that resolves to no schema at all.
    ///
    /// Deliberately an error rather than an empty filter. A caller who
    /// mistypes a schema, or names one under a convention the ingest never
    /// wrote, must not receive the same answer as a caller who correctly
    /// named a schema that legitimately holds no rows. The predecessor
    /// returned `Ok(vec![])` for both, live, on brain's and kanban's own
    /// corpora.
    #[error("unknown schema {name:?}; known names include: {}", known.join(", "))]
    UnknownSchema { name: String, known: Vec<String> },
    /// A flag the verb does not read.
    ///
    /// Deliberately an error rather than a silent skip, and deliberately
    /// modelled on the same distinction as `UnknownSchema`: a caller who
    /// mistypes a flag must not receive the answer a caller who omitted it
    /// would get. The scanning parser this replaced ignored the flag, ran the
    /// verb, and exited 0 — which on `drain --help` meant applying 1,234 batch
    /// files to the primary index instead of printing usage.
    #[error(
        "flag is not accepted by {verb}: {flag}. Run 'lastseek {verb} --help' for the flags this \
         verb accepts ({})",
        known.join(", ")
    )]
    UnknownFlag {
        flag: String,
        verb: String,
        known: Vec<String>,
    },
    #[error("{flag} needs a value; run 'lastseek {verb} --help'")]
    MissingFlagValue { flag: String, verb: String },
    #[error("{verb} takes no argument {arg:?}; run 'lastseek {verb} --help'")]
    UnexpectedArgument { arg: String, verb: String },
}
