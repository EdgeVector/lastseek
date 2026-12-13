//! Read LastDB through the app API, with the `lastdb_app_client` crate.
//!
//! The live feed is `POST /app/x/changes`. Current records are `POST /app/read`.
//! A rebuild lists a schema's keys with a `keys_only` read that names no key,
//! because the changes list keeps only its newest entries and so does not
//! yield every live key.

use crate::ingest::KeyValue;
use crate::LastSeekError;
use lastdb_api::{
    DatabasesSchemasRequest, KeyInput, OnlyTrue, ReadByKey, ReadKeyList, ReadKeysPage,
    ReadRecordsPage, SchemaName,
};
use lastdb_app_client::{
    ApiError, CallOptions, ChangesRequest, Client, Error as ClientError, ReadItem, ReadRequest,
    ReadResult, Retry,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::time::Duration;

pub(crate) const KEY_PAGE: usize = 32;
pub(crate) const READ_BATCH: usize = 64;
pub(crate) const FEED_PAGE: usize = 500;

pub(crate) fn invalid(message: impl Into<String>) -> LastSeekError {
    LastSeekError::Online(message.into())
}

pub(crate) struct Source<'a>(pub &'a Client);

/// Identity of one changes list. A different `id` means a restore replaced
/// the database and any saved position is void. This replaces the owner
/// boot-identity check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SourceIdentity {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Projection {
    pub identity: String,
    #[serde(default)]
    pub searchable_fields: Option<Vec<String>>,
    #[serde(default)]
    pub classifications: Option<BTreeMap<String, Vec<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub(crate) struct Key {
    pub hash: String,
    #[serde(default)]
    pub range: Option<String>,
}

impl Key {
    fn normalized(mut self) -> Self {
        self.range = self.range.filter(|range| !range.is_empty());
        self
    }

    fn wire(&self) -> KeyInput {
        KeyInput {
            hash: self.hash.clone(),
            range: self.range.clone(),
        }
    }
}

/// One page of a schema's primary keys.
pub(crate) struct Keys {
    pub keys: Vec<Key>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Change {
    pub seq: u64,
    pub schema: String,
    pub key: KeyValue,
    /// The following read decides whether the key is still live.
    #[serde(default)]
    #[allow(dead_code)]
    pub deleted: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FeedPage {
    pub id: String,
    pub head: u64,
    pub through: u64,
    pub gap: bool,
    pub changes: Vec<Change>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct FeedPosition {
    pub through: u64,
}

impl FeedPage {
    pub(crate) fn caught_up(&self) -> bool {
        !self.gap && self.through >= self.head
    }
}

/// This binary's app id. It matches `app_id` in `lastdb-app.json`. The
/// launcher sets `LASTDB_APP` to this value.
pub const APP_ID: &str = "lastseek";

enum AppEnv {
    /// No app id. A developer or CI run talks to the socket it named, or
    /// the owner socket, and sends no app id.
    Unset,
    /// The launcher started LastSeek.
    Own,
    /// Another app started LastSeek and left its own id in the environment.
    Foreign,
}

/// An app id is 1 to 40 characters of lowercase letters, digits, and `-`.
fn valid_app_id(value: &str) -> bool {
    (1..=40).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn classify_app_env() -> Result<AppEnv, LastSeekError> {
    match std::env::var("LASTDB_APP") {
        Err(std::env::VarError::NotPresent) => Ok(AppEnv::Unset),
        Err(std::env::VarError::NotUnicode(_)) => Err(invalid(
            "LASTDB_APP must be 1 to 40 characters of lowercase letters, digits, and '-'",
        )),
        Ok(value) if value.is_empty() => Ok(AppEnv::Unset),
        Ok(value) if !valid_app_id(&value) => Err(invalid(
            "LASTDB_APP must be 1 to 40 characters of lowercase letters, digits, and '-'",
        )),
        Ok(value) if value == APP_ID => Ok(AppEnv::Own),
        Ok(_) => Ok(AppEnv::Foreign),
    }
}

/// The detached build is this same binary, so it keeps LastSeek's app id
/// and socket. Another app's `LASTDB_APP` and `LASTDB_SOCKET_PATH` are
/// removed. LastSeek does not start another app's command.
pub fn retain_own_launcher_env(command: &mut Command) -> Result<(), LastSeekError> {
    if matches!(classify_app_env()?, AppEnv::Foreign) {
        command.env_remove("LASTDB_APP");
        command.env_remove("LASTDB_SOCKET_PATH");
    }
    Ok(())
}

/// The client for this process.
///
/// `--lastdb-socket PATH` names a socket. Otherwise the crate finds it
/// (`LASTDB_SOCKET_PATH`, then the node home). Another app's `LASTDB_APP` and
/// `LASTDB_SOCKET_PATH` are not LastSeek's: they are removed from this
/// process first, so the client sends no foreign app id and uses no foreign
/// socket. The caller's `LASTDB_APP` equal to `lastseek`, or unset, stays.
pub fn connect(socket: Option<&str>) -> Result<Client, LastSeekError> {
    if matches!(classify_app_env()?, AppEnv::Foreign) {
        std::env::remove_var("LASTDB_APP");
        std::env::remove_var("LASTDB_SOCKET_PATH");
    }
    let client = match socket {
        Some(path) => Client::at(std::path::Path::new(path), "lastseek"),
        None => Client::connect("lastseek").map_err(lastdb)?,
    };
    Ok(client.with_timeout(Duration::from_secs(30)))
}

/// A LastDB failure as LastSeek's error. A socket that is missing, a broken
/// connection and a node that refuses with a server error are the node being
/// unreachable: a search keeps its saved position then.
pub(crate) fn lastdb(error: ClientError) -> LastSeekError {
    let unreachable = match &error {
        ClientError::NoSocket(_) | ClientError::Transport(_) => true,
        other => other.api().is_some_and(|api| api.status >= 500),
    };
    if unreachable {
        LastSeekError::Unreachable(format!("LastDB request failed: {error}"))
    } else {
        invalid(format!("LastDB request failed: {error}"))
    }
}

/// The node's schema catalog as the JSON `{"schemas": [...]}` that
/// `SchemaTable::from_catalog_json` reads, and where it came from.
pub(crate) fn catalog(client: &Client) -> Result<(Vec<u8>, String), LastSeekError> {
    // Only the full definitions carry current field classifications. This
    // read uses the app's existing schema read grants, never administration.
    let request = DatabasesSchemasRequest {
        include_full: Some(true),
        ..DatabasesSchemasRequest::default()
    };
    let catalog = client
        .databases_schemas_action(&request, &CallOptions::NONE)
        .map_err(|error| match error.api() {
            Some(api) if api.is_permission_denied() => LastSeekError::SchemaMetadataRefused(error),
            _ => lastdb(error),
        })?;
    if !catalog.ok || !catalog.full_included {
        return Err(invalid("LastDB did not confirm full schema metadata"));
    }
    if catalog.count != catalog.schemas.len() {
        return Err(invalid(
            "LastDB returned an incomplete schema metadata list",
        ));
    }
    let entries: Vec<Value> = catalog
        .schemas
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    for entry in &entries {
        if !entry.is_object()
            || entry
                .get("name")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            || entry
                .get("identity_hash")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        {
            return Err(invalid(
                "LastDB returned incomplete schema identity metadata",
            ));
        }
        if entry
            .get("field_classifications")
            .is_some_and(|value| !value.is_object())
        {
            return Err(invalid("LastDB returned malformed field classifications"));
        }
    }
    let bytes = serde_json::to_vec(&serde_json::json!({ "schemas": entries }))?;
    Ok((
        bytes,
        format!("unix://{}:schemas", client.socket().display()),
    ))
}

impl Source<'_> {
    /// One read list. The generated client sends a retryable refusal of the
    /// whole request again; a read item refused with a retryable code (a busy
    /// node) is answered inside HTTP 200, so the list is sent again here with
    /// the same policy.
    fn read(&self, reads: Vec<ReadItem>) -> Result<Vec<ReadResult>, LastSeekError> {
        let request = ReadRequest { reads };
        let retry = Retry::DEFAULT;
        let mut run = 1u32;
        loop {
            let results = self
                .0
                .read(&request, &CallOptions::NONE)
                .map_err(lastdb)?
                .results;
            let retryable = results.iter().any(|result| {
                matches!(result, ReadResult::Error(envelope) if ApiError::item(envelope).retryable())
            });
            if !retryable || run >= retry.attempts {
                return Ok(results);
            }
            std::thread::sleep(retry.first_delay.saturating_mul(1u32 << (run - 1).min(3)));
            run += 1;
        }
    }

    /// One page of a schema's primary keys. The last page has no cursor.
    pub(crate) fn keys(&self, schema: &str, cursor: Option<&str>) -> Result<Keys, LastSeekError> {
        let read = ReadItem::KeyList(ReadKeyList {
            database: None,
            schema: SchemaName(schema.to_owned()),
            keys_only: OnlyTrue,
            limit: Some(KEY_PAGE),
            cursor: cursor.map(str::to_owned),
        });
        let mut answers = self.read(vec![read])?.into_iter();
        let (Some(answer), None) = (answers.next(), answers.next()) else {
            return Err(invalid("LastDB returned a key list of the wrong length"));
        };
        let page: ReadKeysPage = match answer {
            ReadResult::Keys(page) => page,
            ReadResult::Records(_) => {
                return Err(invalid(format!(
                    "LastDB answered a key list of {schema} with records"
                )))
            }
            ReadResult::Error(envelope) => {
                return Err(invalid(format!(
                    "LastDB refused a key list of {schema} ({})",
                    envelope.error.code.as_str()
                )))
            }
        };
        let mut keys = Vec::with_capacity(page.keys.len());
        for key in page.keys {
            let hash = key.hash.unwrap_or_default();
            if hash.is_empty() {
                return Err(invalid("LastDB returned an invalid primary key page"));
            }
            keys.push(
                Key {
                    hash,
                    range: key.range,
                }
                .normalized(),
            );
        }
        if keys.len() > KEY_PAGE
            || (page.next_cursor.is_some() && page.next_cursor.as_deref() == cursor)
        {
            return Err(invalid("LastDB returned an invalid primary key page"));
        }
        Ok(Keys {
            keys,
            next_cursor: page.next_cursor,
        })
    }

    pub(crate) fn records(
        &self,
        schema: &str,
        keys: &[Key],
    ) -> Result<BTreeMap<Key, BTreeMap<String, Value>>, LastSeekError> {
        if keys.is_empty() {
            return Ok(BTreeMap::new());
        }
        if keys.len() > READ_BATCH {
            return Err(invalid("a record read exceeds 64 keys"));
        }
        let reads: Vec<ReadItem> = keys
            .iter()
            .map(|key| {
                ReadItem::ByKey(ReadByKey {
                    database: None,
                    schema: SchemaName(schema.to_owned()),
                    key: key.wire(),
                    via: None,
                    limit: None,
                    cursor: None,
                    keys_only: None,
                    file: None,
                    file_dir: None,
                })
            })
            .collect();
        let answers = self.read(reads)?;
        if answers.len() != keys.len() {
            return Err(invalid(
                "LastDB returned a record batch of the wrong length",
            ));
        }
        let mut records = BTreeMap::new();
        for (key, answer) in keys.iter().zip(answers) {
            let page: ReadRecordsPage = match answer {
                ReadResult::Records(page) => page,
                ReadResult::Keys(_) => {
                    return Err(invalid("LastDB answered a record read with keys"))
                }
                ReadResult::Error(envelope) => {
                    return Err(invalid(format!(
                        "LastDB refused a record read ({})",
                        envelope.error.code.as_str()
                    )))
                }
            };
            if page.records.is_empty() {
                continue;
            }
            if page.records.len() != 1 {
                return Err(invalid("LastDB returned more than one record for a key"));
            }
            let row = page.records.into_iter().next().expect("one record");
            let found = Key {
                hash: row.key.hash.unwrap_or_default(),
                range: row.key.range,
            }
            .normalized();
            let fields: BTreeMap<String, Value> = row.record.0.into_iter().collect();
            if &found != key || records.contains_key(&found) {
                return Err(invalid(
                    "LastDB returned an unexpected or repeated primary key",
                ));
            }
            records.insert(found, fields);
        }
        Ok(records)
    }

    /// One page of the changes list. `gap` stays on the page so the caller
    /// can tell a replaced list (`id`) from a trimmed window.
    pub(crate) fn changes(
        &self,
        after: u64,
        limit: usize,
        schemas: &[String],
    ) -> Result<FeedPage, LastSeekError> {
        if schemas.is_empty() {
            return Err(invalid("a changes read needs the schemas LastSeek indexes"));
        }
        let request = ChangesRequest {
            after: Some(after),
            limit: Some(limit),
            schemas: Some(schemas.to_vec()),
            ..ChangesRequest::default()
        };
        let reply = self
            .0
            .changes(&request, &CallOptions::NONE)
            .map_err(lastdb)?;
        let page = FeedPage {
            id: reply.id,
            head: reply.head,
            through: reply.through,
            gap: reply.gap,
            changes: reply
                .changes
                .into_iter()
                .map(|change| Change {
                    seq: change.seq,
                    schema: change.schema,
                    key: KeyValue {
                        hash: change.key.hash,
                        range: change.key.range,
                    },
                    deleted: change.deleted,
                })
                .collect(),
        };
        if page.id.is_empty() {
            return Err(invalid("LastDB returned a changes list with no id"));
        }
        if page.gap {
            return Ok(page);
        }
        if page.through < after {
            return Err(invalid(
                "LastDB returned a changes position before the request",
            ));
        }
        if limit == 0 {
            if page.through != after || !page.changes.is_empty() {
                return Err(invalid("LastDB returned changes for a head-only read"));
            }
            return Ok(page);
        }
        let mut prior = after;
        for change in &page.changes {
            if change.seq <= prior || change.schema.is_empty() {
                return Err(invalid("LastDB returned a change outside the page"));
            }
            if change.key.hash.as_deref().unwrap_or("").is_empty() {
                return Err(invalid("a change has no primary hash"));
            }
            prior = change.seq;
        }
        if page.through == after && page.through < page.head {
            return Err(invalid(
                "LastDB returned no progress toward the changes head",
            ));
        }
        Ok(page)
    }

    /// `limit: 0` reads `id` and `head` without entries. `gap` on `after: 0`
    /// is normal once retention has trimmed the list; `head` is still current.
    pub(crate) fn changes_head(&self, schemas: &[String]) -> Result<FeedPage, LastSeekError> {
        self.changes(0, 0, schemas)
    }
}

/// Coalesce the latest keys. Each key is read from LastDB after the page arrived.
pub(crate) fn changed_keys(
    page: &FeedPage,
    projections: &BTreeMap<String, Projection>,
) -> Result<BTreeMap<String, BTreeSet<Key>>, LastSeekError> {
    let mut keys: BTreeMap<String, BTreeSet<Key>> = BTreeMap::new();
    for change in &page.changes {
        if !projections.contains_key(&change.schema) {
            continue;
        }
        let hash = change
            .key
            .hash
            .clone()
            .filter(|hash| !hash.is_empty())
            .ok_or_else(|| invalid("a Brain change has no primary hash"))?;
        let key = Key {
            hash,
            range: change.key.range.clone(),
        }
        .normalized();
        keys.entry(change.schema.clone()).or_default().insert(key);
    }
    Ok(keys)
}

/// A saved position is void when the list id changed. A gap means entries
/// were dropped. Call this only after comparing `id`.
pub(crate) fn page_break(page: &FeedPage, saved: &SourceIdentity) -> Option<LastSeekError> {
    if page.id != saved.id {
        return Some(LastSeekError::ChangesListReplaced);
    }
    if page.gap {
        return Some(LastSeekError::OnlineFeedGap);
    }
    None
}
