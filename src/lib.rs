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

use std::path::{Path, PathBuf};
use thiserror::Error;

/// App data directory the launcher names. Empty is the same as unset.
pub fn app_data_dir() -> Option<PathBuf> {
    let value = std::env::var_os("LASTDB_APP_DATA")?;
    if value.is_empty() {
        return None;
    }
    Some(PathBuf::from(value))
}

/// A launch of LastSeek on a database other than the node's own.
pub struct BoundDatabase {
    /// The database id: 64 lowercase hex digits.
    pub id: String,
    /// LastSeek's install data folder, the one a launch on the node's own
    /// database names. It holds what every database shares, such as the model.
    pub install_data: PathBuf,
}

/// The database this launch is bound to, when it is not the node's own.
///
/// `lastdb --db DATABASE app run ...` binds LastSeek's socket to that
/// database and names the database's own data folder in `LASTDB_APP_DATA`:
/// `<install data>/databases/<database id>`. A launch on the node's own
/// database names `<install data>`, and this is `None`.
///
/// Only LastSeek's own launch counts (`LASTDB_APP` is `lastseek`). Another
/// app's `LASTDB_APP_DATA` is that app's folder: it says nothing about the
/// database LastSeek reads, because LastSeek does not use that app's socket.
pub fn bound_database() -> Option<BoundDatabase> {
    if std::env::var("LASTDB_APP").as_deref() != Ok(live_source::APP_ID) {
        return None;
    }
    bound_database_of(&app_data_dir()?)
}

fn bound_database_of(data: &Path) -> Option<BoundDatabase> {
    let id = data.file_name()?.to_str()?;
    let is_id = id.len() == 64
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    let scopes = data.parent()?;
    if !is_id || scopes.file_name()? != "databases" {
        return None;
    }
    Some(BoundDatabase {
        id: id.to_owned(),
        install_data: scopes.parent()?.to_path_buf(),
    })
}

/// LastSeek's install data folder: `LASTDB_APP_DATA` on the node's own
/// database, and the folder above `databases/<database id>` on another one.
pub fn install_data_dir() -> Option<PathBuf> {
    match bound_database() {
        Some(database) => Some(database.install_data),
        None => app_data_dir(),
    }
}

/// LastSeek's own home. App indexes, the schema table, and declared source
/// counts all live under this directory. It is one directory for each LastDB
/// node and each database, so two of them never share an index.
///
/// 1. `$LASTSEEK_HOME` when set and non-empty.
/// 2. `~/.lastseek` when this process uses the default LastDB home.
/// 3. `~/.lastseek/nodes/<key>` for any other LastDB home. `<key>` comes from
///    that home's path. A dev node once built the index of its two records
///    over the index of the user's own node, because both used `~/.lastseek`.
///
/// A launch bound to another database (`bound_database`) adds
/// `databases/<database id>` to that directory. Without it, a search in an
/// organization database would catch up and rebuild the index of the node's
/// own database from the other database's records.
pub fn lastseek_home_dir() -> PathBuf {
    let node = node_home_dir();
    match bound_database() {
        Some(database) => node.join("databases").join(database.id),
        None => node,
    }
}

/// The LastSeek home of this LastDB node, before the database is counted.
fn node_home_dir() -> PathBuf {
    if let Some(value) = std::env::var_os("LASTSEEK_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(value);
    }
    let base = user_home().join(".lastseek");
    match other_lastdb_home() {
        Some(home) => base.join("nodes").join(node_key(&home)),
        None => base,
    }
}

fn user_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()))
}

/// The LastDB home this process uses, when it is not the default home.
///
/// This is the home rule of every LastDB client (`lastdb_api::SOCKET_RULE`):
/// non-empty `LASTDB_HOME`, else `~/.lastdb`. The launcher always sets
/// `LASTDB_HOME`, also for the default home, so the paths are compared after
/// symbolic links are resolved.
pub fn other_lastdb_home() -> Option<PathBuf> {
    let rule = lastdb_api::SOCKET_RULE;
    let named = std::env::var_os(rule.home_env).filter(|value| !value.is_empty())?;
    let named = PathBuf::from(named);
    let named = match named.strip_prefix("~") {
        Ok(rest) => user_home().join(rest),
        Err(_) => named,
    };
    let named = resolved(named);
    (named != resolved(user_home().join(rule.default_home))).then_some(named)
}

fn resolved(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// Directory name for one LastDB home: 64-bit FNV-1a of its path, in hex. The
/// value must stay the same across builds, so it is not `DefaultHasher`.
fn node_key(home: &std::path::Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in home.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Record which LastDB home a `nodes/<key>` directory belongs to, in its
/// `lastdb-home` file. Nothing reads the file back: it lets a person or a
/// cleanup remove the directory of a node that is gone. Does nothing for
/// `$LASTSEEK_HOME` and for the default LastDB home.
///
/// The file is a note, so a failure to write it never stops a build or the
/// follower. Two processes can write it at the same time on a node's first
/// use; both write the same line, and the one that loses the rename finds
/// the file in place.
pub fn note_lastdb_home() {
    if std::env::var_os("LASTSEEK_HOME").is_some_and(|value| !value.is_empty()) {
        return;
    }
    let Some(home) = other_lastdb_home() else {
        return;
    };
    let note = node_home_dir().join("lastdb-home");
    if note.exists() {
        return;
    }
    let mut line = home.as_os_str().as_encoded_bytes().to_vec();
    line.push(b'\n');
    if let Err(error) = store::write_private_file(&note, &line) {
        if !note.exists() {
            eprintln!("lastseek: could not write {}: {error}", note.display());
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
