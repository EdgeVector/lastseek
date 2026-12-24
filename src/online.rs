//! Build a private projection, then publish its index and feed checkpoint together.

use crate::embed::Embedder;
use crate::ingest::{Batch, IndexChange, KeyValue};
use crate::live_source::{
    changed_keys, invalid, page_break, FeedPage, FeedPosition, Key, Projection, Source,
    SourceIdentity, FEED_PAGE, READ_BATCH,
};
use crate::metrics::{self, LastDrain};
use crate::schema::SchemaTable;
use crate::search_catalog;
use crate::store::{
    create_private_dir_all, private_open_options, sync_dir, write_private_atomic, PendingOp,
    VectorStore,
};
use crate::LastSeekError;
use lastdb_app_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ONLINE: &str = ".lastseek-online";
const ACTIVE: &str = "active";
const STATE: &str = "checkpoint.json";
const COMPACT_AT: usize = 4096;
const REBUILD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    socket: PathBuf,
    source: SourceIdentity,
    names: Vec<String>,
    projections: BTreeMap<String, Projection>,
    #[serde(flatten)]
    position: FeedPosition,
    needs_rebuild: bool,
    #[serde(default)]
    recovery: Recovery,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Recovery {
    resumed_restarts: u64,
    gap_rebuilds: u64,
    blocked_by: Option<Block>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Block {
    FeedGap,
    SchemaChanged,
    ListChanged,
}

impl Block {
    fn error(self) -> LastSeekError {
        match self {
            Self::FeedGap => LastSeekError::OnlineFeedGap,
            Self::SchemaChanged => LastSeekError::IndexPolicyChanged,
            Self::ListChanged => LastSeekError::ChangesListReplaced,
        }
    }
}

impl Checkpoint {
    /// Confirm current owner policy before any query can use saved vectors.
    pub fn require_policy(&self, table: &SchemaTable) -> Result<(), LastSeekError> {
        if search_catalog::projections(&self.names, table)? != self.projections {
            return Err(LastSeekError::IndexPolicyChanged);
        }
        Ok(())
    }

    pub fn needs_rebuild(&self) -> bool {
        self.needs_rebuild
    }

    pub fn cursor(&self) -> String {
        self.position.through.to_string()
    }

    pub fn recovery_status(&self) -> Value {
        json!({
            "list_id": self.source.id,
            "resumed_restarts": self.recovery.resumed_restarts,
            "gap_rebuilds": self.recovery.gap_rebuilds,
            "blocked_by": self.recovery.blocked_by,
        })
    }

    pub fn require_ready(&self) -> Result<(), LastSeekError> {
        if self.needs_rebuild {
            return Err(self.recovery.blocked_by.unwrap_or(Block::FeedGap).error());
        }
        Ok(())
    }

    fn block(&mut self, dir: &Path, reason: Block) -> Result<LastSeekError, LastSeekError> {
        self.needs_rebuild = true;
        self.recovery.blocked_by = Some(reason);
        self.save(dir)?;
        Ok(reason.error())
    }

    pub fn covers(&self, schemas: &[String]) -> bool {
        schemas
            .iter()
            .all(|schema| self.projections.contains_key(schema))
    }

    pub fn include_scopes(&self, table: &mut SchemaTable) {
        for (name, projection) in &self.projections {
            table.include_scope(name, &projection.identity);
        }
    }

    /// The schema name this index was built with for a row's identity.
    ///
    /// The names come from the checkpoint, so a hit is labelled without the
    /// on-disk schema table. The first name in order answers when two names
    /// share one identity.
    pub fn name_for_identity(&self, identity: &str) -> Option<&str> {
        self.projections
            .iter()
            .find(|(_, projection)| projection.identity == identity)
            .map(|(name, _)| name.as_str())
    }

    /// Schema names this index was built from, in order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// True when `schemas` is the same set this index was built from.
    ///
    /// Order and repeated names do not matter. A superset or a subset does
    /// not match: the app named the whole set.
    pub fn same_schemas(&self, schemas: &[String]) -> bool {
        let have: BTreeSet<&str> = self.names.iter().map(String::as_str).collect();
        let want: BTreeSet<&str> = schemas.iter().map(String::as_str).collect();
        have == want
    }

    /// True when `schema` is one of the names the index was built from, or
    /// the identity those names resolved to.
    pub fn holds(&self, schema: &str) -> bool {
        self.names.iter().any(|name| name == schema)
            || self
                .projections
                .values()
                .any(|projection| projection.identity == schema)
    }

    fn save(&self, dir: &Path) -> Result<(), LastSeekError> {
        write_private_atomic(&dir.join(STATE), &serde_json::to_vec(self)?)?;
        sync_dir(dir)
    }
}

pub struct Selection {
    pub dir: PathBuf,
    pub checkpoint: Option<Checkpoint>,
    _guard: File,
}

fn lock(root: &Path, name: &str, exclusive: bool) -> Result<File, LastSeekError> {
    let control = root.join(ONLINE);
    create_private_dir_all(&control)?;
    let lock = private_open_options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(control.join(name))?;
    if exclusive {
        fs2::FileExt::lock_exclusive(&lock)?;
    } else {
        fs2::FileExt::lock_shared(&lock)?;
    }
    Ok(lock)
}

pub fn lock_updates(root: &Path) -> Result<File, LastSeekError> {
    lock(root, "updates.lock", true)
}

fn lock_contended(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock
}

/// Take the update lock when nobody else holds it.
///
/// `None` means another process holds it, or this root has no online index
/// yet. The caller then skips the catch-up instead of waiting.
pub fn try_lock_updates(root: &Path) -> Result<Option<File>, LastSeekError> {
    let control = root.join(ONLINE);
    if !control.is_dir() {
        return Ok(None);
    }
    let file = private_open_options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(control.join("updates.lock"))?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(file)),
        Err(error) if lock_contended(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Exclusive lock held for the whole of an app-interface build.
///
/// This is not `rebuild.lock`. `rebuild` takes that itself, and a status
/// check has to be able to see that a build is in progress without taking
/// the rebuild lock or waiting on it.
pub fn lock_build(root: &Path) -> Result<File, LastSeekError> {
    lock(root, "build.lock", true)
}

/// True while a build holds `build.lock`.
///
/// A missing lock file means no build has started. Taking the lock and
/// releasing it is how a dead build is told apart from a live one: the file
/// can still say `building` after the process is gone.
pub fn build_running(root: &Path) -> Result<bool, LastSeekError> {
    let path = root.join(ONLINE).join("build.lock");
    if !path.exists() {
        return Ok(false);
    }
    let file = private_open_options().read(true).write(true).open(&path)?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {
            fs2::FileExt::unlock(&file)?;
            Ok(false)
        }
        Err(error) if lock_contended(&error) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// The published slot, without creating directories or taking a lock.
pub struct Published {
    pub dir: PathBuf,
    pub checkpoint: Checkpoint,
}

pub fn published(root: &Path) -> Result<Option<Published>, LastSeekError> {
    let Some(slot) = active(root)? else {
        return Ok(None);
    };
    let dir = root.join(ONLINE).join(slot);
    let checkpoint = read_checkpoint(&dir)?;
    Ok(Some(Published { dir, checkpoint }))
}

pub fn read_checkpoint(dir: &Path) -> Result<Checkpoint, LastSeekError> {
    Ok(serde_json::from_slice(&fs::read(dir.join(STATE))?)?)
}

fn active(root: &Path) -> Result<Option<&'static str>, LastSeekError> {
    match fs::read_to_string(root.join(ONLINE).join(ACTIVE)) {
        Ok(slot) => match slot.trim() {
            "a" => Ok(Some("a")),
            "b" => Ok(Some("b")),
            _ => Err(invalid("invalid online index selection")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn select(root: &Path) -> Result<Selection, LastSeekError> {
    let guard = lock(root, "selection.lock", false)?;
    let (dir, checkpoint) = match active(root)? {
        Some(slot) => {
            let dir = root.join(ONLINE).join(slot);
            let checkpoint = serde_json::from_slice(&fs::read(dir.join(STATE))?)?;
            (dir, Some(checkpoint))
        }
        None => (root.to_owned(), None),
    };
    Ok(Selection {
        dir,
        checkpoint,
        _guard: guard,
    })
}

pub fn ensure_current(dir: &Path) -> Result<(), LastSeekError> {
    let checkpoint: Checkpoint = serde_json::from_slice(&fs::read(dir.join(STATE))?)?;
    checkpoint.require_ready()
}

fn require_scope(
    current: &Path,
    projections: &BTreeMap<String, Projection>,
) -> Result<(), LastSeekError> {
    let identities: BTreeSet<_> = projections.values().map(|p| &p.identity).collect();
    if VectorStore::open(current)?
        .schema_row_counts()
        .keys()
        .any(|schema| !identities.contains(schema))
    {
        return Err(invalid(
            "rebuild would drop an indexed schema outside its scope; select a separate --home",
        ));
    }
    Ok(())
}

#[derive(Default, Serialize)]
struct Applied {
    records: usize,
    tombstones: usize,
}

impl Applied {
    fn include(&mut self, other: Self) {
        self.records += other.records;
        self.tombstones += other.tombstones;
    }
}

struct Importer<'a> {
    source: Source<'a>,
    table: &'a SchemaTable,
    projections: &'a BTreeMap<String, Projection>,
    store: &'a mut VectorStore,
    embedder: &'a mut dyn Embedder,
}

impl Importer<'_> {
    fn read(&mut self, schema: &str, keys: &[Key]) -> Result<Applied, LastSeekError> {
        let ops = self.read_ops(schema, keys)?;
        self.apply(&ops)
    }

    fn read_ops(&mut self, schema: &str, keys: &[Key]) -> Result<Vec<PendingOp>, LastSeekError> {
        let projection = self
            .projections
            .get(schema)
            .ok_or_else(|| invalid(format!("missing index policy for schema {schema}")))?;
        let mut ops = Vec::new();
        for keys in keys.chunks(READ_BATCH) {
            let mut rows = self.source.records(schema, keys)?;
            let batch = Batch {
                schema_name: schema.to_owned(),
                searchable_fields: projection.searchable_fields.clone(),
                classifications: projection.classifications.clone(),
                changes: keys
                    .iter()
                    .map(|key| {
                        let fields = rows.remove(key);
                        IndexChange {
                            mutation_id: None,
                            kind: if fields.is_some() {
                                "upsert"
                            } else {
                                "tombstone"
                            }
                            .into(),
                            key_value: KeyValue {
                                hash: Some(key.hash.clone()),
                                range: key.range.clone(),
                            },
                            record_fields: fields,
                        }
                    })
                    .collect(),
            };
            let batch = batch.records(self.table);
            let texts: Vec<_> = batch
                .records
                .iter()
                .map(|record| record.text.clone())
                .collect();
            let vectors = if texts.is_empty() {
                Vec::new()
            } else {
                self.embedder.embed(&texts)?
            };
            if vectors.len() != texts.len() {
                return Err(invalid("embedder returned an incomplete vector batch"));
            }
            ops.extend(
                batch
                    .records
                    .into_iter()
                    .zip(vectors)
                    .map(|(record, vector)| PendingOp {
                        record,
                        vector: Some(vector),
                    })
                    .chain(batch.tombstones.into_iter().map(|record| PendingOp {
                        record,
                        vector: None,
                    })),
            );
        }
        Ok(ops)
    }

    fn apply(&mut self, ops: &[PendingOp]) -> Result<Applied, LastSeekError> {
        self.store.append(ops)?;
        let records = ops.iter().filter(|op| op.vector.is_some()).count();
        Ok(Applied {
            records,
            tombstones: ops.len() - records,
        })
    }

    fn replay(
        &mut self,
        page: &FeedPage,
        projections: &BTreeMap<String, Projection>,
        list_id: &str,
    ) -> Result<Applied, LastSeekError> {
        let schema_names: Vec<String> = projections.keys().cloned().collect();
        let mut ops = Vec::new();
        for (schema, keys) in changed_keys(page, projections)? {
            let keys: Vec<_> = keys.into_iter().collect();
            ops.extend(self.read_ops(&schema, &keys)?);
        }
        // A restore between the feed read and hydration must not append
        // records from a different changes list to the active generation.
        let check = self.source.changes_head(&schema_names)?;
        if check.id != list_id {
            return Err(LastSeekError::ChangesListReplaced);
        }
        self.apply(&ops)
    }
}

fn within_budget(started: Instant) -> Result<(), LastSeekError> {
    if started.elapsed() >= REBUILD_TIMEOUT {
        return Err(invalid("online rebuild exceeded its 30 minute budget"));
    }
    Ok(())
}

/// What the caller is allowed to do to the schema set already published.
enum PreviousScope<'a> {
    /// `lastseek rebuild`. Refuse to drop a schema from a shared home.
    Preserve,
    /// Gap recovery. The schema set has to be the one already published.
    Recover(&'a BTreeMap<String, Projection>),
    /// `lastseek index`. The app named the whole set, including a smaller one.
    Replace,
}

pub fn rebuild(
    root: &Path,
    client: &Client,
    names: &[String],
    table: &SchemaTable,
    embedder: &mut dyn Embedder,
) -> Result<Value, LastSeekError> {
    let _rebuild = lock(root, "rebuild.lock", true)?;
    let recovery = select(root)?
        .checkpoint
        .map(|state| state.recovery)
        .unwrap_or_default();
    rebuild_locked(
        root,
        client,
        names,
        table,
        embedder,
        recovery,
        PreviousScope::Preserve,
    )
}

/// Rebuild the index an app owns, replacing its schema set when the app
/// named a different one.
///
/// `rebuild` refuses to drop a schema so one shared `--home` cannot be
/// narrowed by accident. An app directory belongs to one app, and `index`
/// is that app naming the whole set.
pub fn rebuild_app(
    root: &Path,
    client: &Client,
    names: &[String],
    table: &SchemaTable,
    embedder: &mut dyn Embedder,
) -> Result<Value, LastSeekError> {
    let _rebuild = lock(root, "rebuild.lock", true)?;
    let recovery = select(root)?
        .checkpoint
        .map(|state| state.recovery)
        .unwrap_or_default();
    rebuild_locked(
        root,
        client,
        names,
        table,
        embedder,
        recovery,
        PreviousScope::Replace,
    )
}

pub fn recover(
    root: &Path,
    client: &Client,
    table: &SchemaTable,
    embedder: &mut dyn Embedder,
) -> Result<Value, LastSeekError> {
    let _rebuild = lock(root, "rebuild.lock", true)?;
    let state = select(root)?
        .checkpoint
        .ok_or_else(|| invalid("online index is missing"))?;
    if !state.needs_rebuild {
        return Ok(json!({"ok":true, "source":"lastdb-change-feed",
            "applied_through":state.cursor(), "recovery":state.recovery_status()}));
    }
    if state.recovery.blocked_by == Some(Block::SchemaChanged) {
        state.require_ready()?;
    }
    rebuild_locked(
        root,
        client,
        &state.names,
        table,
        embedder,
        state.recovery,
        PreviousScope::Recover(&state.projections),
    )
}

fn rebuild_locked(
    root: &Path,
    client: &Client,
    names: &[String],
    table: &SchemaTable,
    embedder: &mut dyn Embedder,
    mut recovery: Recovery,
    scope: PreviousScope<'_>,
) -> Result<Value, LastSeekError> {
    let started = Instant::now();
    let source = Source(client);
    let projections = search_catalog::projections(names, table)?;
    let previous_projections = match scope {
        PreviousScope::Recover(previous) => Some(previous),
        PreviousScope::Preserve | PreviousScope::Replace => None,
    };
    if previous_projections.is_some_and(|previous| *previous != projections) {
        return Err(invalid("indexed schemas changed; run lastseek rebuild"));
    }
    // A shared `--home` must not lose a schema because a later rebuild named
    // fewer of them. An app index may: `index --schema` is the whole set.
    if !matches!(scope, PreviousScope::Replace) {
        require_scope(&select(root)?.dir, &projections)?;
    }
    let schema_names: Vec<String> = projections.keys().cloned().collect();
    // Head only. `after: 0` sets gap once retention has trimmed the list, and
    // that gap does not remove the current head.
    let opening = source.changes_head(&schema_names)?;
    let list_id = opening.id.clone();
    let mut position = opening.head;

    let control = root.join(ONLINE);
    let slot = if active(root)? == Some("a") { "b" } else { "a" };
    let stage = control.join(slot);
    match fs::remove_dir_all(&stage) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let mut store = VectorStore::open(&stage)?;
    store.bind_embedder(embedder)?;
    let mut base = Applied::default();
    let mut tail = Applied::default();
    let mut key_pages = 0;
    let mut feed_events = 0;
    {
        let mut importer = Importer {
            source,
            table,
            projections: &projections,
            store: &mut store,
            embedder,
        };
        for schema in projections.keys() {
            eprintln!("lastseek rebuild: reading {schema}");
            let mut after = None;
            let mut seen = BTreeSet::new();
            loop {
                within_budget(started)?;
                let page = importer.source.keys(schema, after.as_deref())?;
                base.include(importer.read(schema, &page.keys)?);
                key_pages += 1;
                if importer.store.pending_ops() >= COMPACT_AT {
                    importer.store.compact()?;
                }
                if page.next_cursor.is_none() {
                    break;
                }
                after = page.next_cursor;
                if !seen.insert(after.clone()) {
                    return Err(invalid("LastDB repeated a primary key page cursor"));
                }
            }
        }
        let saved = SourceIdentity {
            id: list_id.clone(),
        };
        loop {
            within_budget(started)?;
            let page = importer
                .source
                .changes(position, FEED_PAGE, &schema_names)?;
            if page_break(&page, &saved).is_some() {
                return Err(invalid(
                    "LastDB changes list changed during the build; retry the rebuild",
                ));
            }
            feed_events += page.changes.len();
            tail.include(importer.replay(&page, &projections, &list_id)?);
            position = page.through;
            if importer.store.pending_ops() >= COMPACT_AT {
                importer.store.compact()?;
            }
            if page.caught_up() {
                break;
            }
        }
    }
    store.compact()?;
    let committed = store.committed_rows();
    let source = Source(client);
    let saved = SourceIdentity {
        id: list_id.clone(),
    };
    // Verify the next page is still available after compaction. Later changes
    // remain for drain, which starts at the exact published position.
    let check = source.changes(position, 1, &schema_names)?;
    if page_break(&check, &saved).is_some() {
        return Err(invalid(
            "LastDB changes list changed during the build; retry the rebuild",
        ));
    }
    recovery.blocked_by = None;
    if previous_projections.is_some() {
        recovery.gap_rebuilds = recovery.gap_rebuilds.saturating_add(1);
    }
    let checkpoint = Checkpoint {
        socket: client.socket().to_owned(),
        source: saved,
        names: schema_names,
        projections,
        position: FeedPosition { through: position },
        needs_rebuild: false,
        recovery,
    };
    checkpoint.save(&stage)?;
    sync_dir(&control)?;
    let _selection = lock(root, "selection.lock", true)?;
    let current = active(root)?.map_or_else(|| root.to_owned(), |slot| control.join(slot));
    if !matches!(scope, PreviousScope::Replace) {
        require_scope(&current, &checkpoint.projections)?;
    }
    write_private_atomic(&control.join(ACTIVE), slot.as_bytes())?;
    sync_dir(&control)?;
    sync_dir(root)?;
    Ok(json!({
        "ok":true, "schemas":checkpoint.projections.keys().collect::<Vec<_>>(),
        "key_pages":key_pages, "indexed":base, "replayed":tail, "feed_events":feed_events,
        "source":"lastdb-change-feed", "applied_through":checkpoint.cursor(), "committed_rows":committed,
        "recovery":checkpoint.recovery_status(),
    }))
}

pub fn drain(
    dir: &Path,
    mut checkpoint: Checkpoint,
    client: &Client,
    table: &SchemaTable,
    embedder: &mut dyn Embedder,
    mut remaining_budget: usize,
) -> Result<Value, LastSeekError> {
    checkpoint.require_ready()?;
    checkpoint.socket = client.socket().to_owned();
    let source = Source(client);
    let projections = search_catalog::projections(&checkpoint.names, table)?;
    if projections != checkpoint.projections {
        return Err(checkpoint.block(dir, Block::SchemaChanged)?);
    }
    let schema_names: Vec<String> = projections.keys().cloned().collect();
    let mut store = VectorStore::open(dir)?;
    store.bind_embedder(embedder)?;
    let mut importer = Importer {
        source,
        table,
        projections: &projections,
        store: &mut store,
        embedder,
    };
    let mut applied = Applied::default();
    let mut events = 0;
    let mut has_more = true;
    while remaining_budget > 0 && has_more {
        let after = checkpoint.position.through;
        let page =
            importer
                .source
                .changes(after, remaining_budget.min(FEED_PAGE), &schema_names)?;
        if let Some(error) = page_break(&page, &checkpoint.source) {
            let reason = match error {
                LastSeekError::ChangesListReplaced => Block::ListChanged,
                _ => Block::FeedGap,
            };
            return Err(checkpoint.block(dir, reason)?);
        }
        match importer.replay(&page, &checkpoint.projections, &checkpoint.source.id) {
            Err(LastSeekError::ChangesListReplaced) => {
                return Err(checkpoint.block(dir, Block::ListChanged)?);
            }
            result => applied.include(result?),
        }
        let advanced = page.changes.len();
        // A page of other schemas still moves `through`. Count it so the cap
        // bounds the walk when none of our schemas changed.
        let consumed = if advanced == 0 { 1 } else { advanced };
        remaining_budget = remaining_budget.saturating_sub(consumed);
        events += advanced;
        has_more = !page.caught_up();
        checkpoint.position.through = page.through;
        checkpoint.save(dir)?;
    }
    let compacted = store.pending_ops() >= COMPACT_AT;
    if compacted {
        store.compact()?;
    }
    metrics::save_last_drain(
        dir,
        &LastDrain {
            files: 0,
            records: applied.records as u64,
            tombstones: applied.tombstones as u64,
            compacted,
        },
    )?;
    Ok(json!({
        "ok":true, "source":"lastdb-change-feed", "files":0, "events":events,
        "records":applied.records, "tombstones":applied.tombstones,
        "remaining":usize::from(has_more), "has_more":has_more, "unreadable":[],
        "applied_through":checkpoint.cursor(), "pending_ops":store.pending_ops(),
        "recovery":checkpoint.recovery_status(),
    }))
}
