//! `lastseek follow`: keep every app index current from the LastDB changes list.
//!
//! LastDB starts this command as LastSeek's background follower (the
//! `background` list in `lastdb-app.json`) and starts it again when it exits.
//! A search no longer has to be the thing that moves an index forward: before
//! this, an index only advanced inside a search, 200 changes at a time, and
//! fell 136,000 changes behind while Brain could not run LastSeek.
//!
//! One follower runs per LastSeek home (`follow.lock`), which is one for
//! each LastDB node. Each pass reads one
//! filtered page of the changes list for every published app index, starting
//! where the last quiet page ended. LastDB applies the page limit before the
//! schema filter, so a page can end with no entries for this app while the
//! node wrote other schemas; the follower remembers how far it looked so the
//! next page starts there instead of at the saved position. It runs
//! the same bounded catch-up a search runs when that page holds a change, or
//! at least every [`FULL_PASS`] so the saved position keeps up with the list
//! when only other schemas change. It waits [`MIN_WAIT`] after a pass that
//! found work, doubling to [`MAX_WAIT`] while nothing changes. When LastDB
//! cannot be reached for [`GIVE_UP`], it exits non-zero so LastDB starts it
//! again on a fresh socket.
//!
//! An index that needs a rebuild gets one started here. While the same
//! published index stays in place, the next attempt waits [`MIN_RETRY`],
//! doubling to [`MAX_RETRY`].

use super::catch_up;
use lastdb_app_client::{CallOptions, ChangesRequest};
use lastseek::online;
use lastseek::store::{self, VectorStore};
use lastseek::LastSeekError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MIN_WAIT: Duration = Duration::from_secs(2);
const MAX_WAIT: Duration = Duration::from_secs(30);
const FULL_PASS: Duration = Duration::from_secs(600);
const GIVE_UP: Duration = Duration::from_secs(300);
const MIN_RETRY: Duration = Duration::from_secs(60);
const MAX_RETRY: Duration = Duration::from_secs(3600);
/// Changes one catch-up applies before the follower looks at the next app.
const BATCH: usize = 2000;
/// Entries one quiet check looks at. LastDB caps a page at its own maximum.
const PROBE: usize = 1000;

pub(super) fn run() -> Result<(), LastSeekError> {
    let root = lastseek::lastseek_home_dir().join("apps");
    store::ensure_private_dir(&root)?;
    lastseek::note_lastdb_home();
    let Some(_single) = single_follower(&root)? else {
        eprintln!(
            "lastseek follow: another follower already runs for {}",
            root.display()
        );
        return Ok(());
    };
    eprintln!(
        "lastseek follow: following the app indexes in {}",
        root.display()
    );
    let mut embedders: BTreeMap<String, Box<dyn lastseek::embed::Embedder>> = BTreeMap::new();
    let mut last_full: BTreeMap<String, Instant> = BTreeMap::new();
    let mut looked: BTreeMap<String, u64> = BTreeMap::new();
    let mut retries: BTreeMap<String, Retry> = BTreeMap::new();
    let mut wait = MIN_WAIT;
    let mut unreachable_since: Option<Instant> = None;
    loop {
        let mut worked = false;
        let mut reached = true;
        for (app, dir) in app_dirs(&root)? {
            match follow_one(
                &app,
                &dir,
                &mut embedders,
                &mut last_full,
                &mut looked,
                &mut retries,
            ) {
                Ok(Pass::Moved) => worked = true,
                Ok(Pass::Quiet) => {}
                Err(error) if unreachable(&error) => reached = false,
                Err(error) => eprintln!("lastseek follow: {app}: {}", super::one_line(&error)),
            }
        }
        if reached {
            unreachable_since = None;
        } else if unreachable_since.get_or_insert_with(Instant::now).elapsed() >= GIVE_UP {
            return Err(LastSeekError::Online(
                "LastDB was unreachable for 5 minutes; exiting so LastDB starts the follower again"
                    .into(),
            ));
        }
        wait = if worked {
            MIN_WAIT
        } else {
            (wait * 2).min(MAX_WAIT)
        };
        std::thread::sleep(wait);
    }
}

enum Pass {
    Moved,
    Quiet,
}

/// A rebuild asked for while `slot` was the published index. A finished
/// rebuild publishes the other slot, which ends the wait.
struct Retry {
    slot: PathBuf,
    at: Instant,
    delay: Duration,
}

fn waiting(retries: &BTreeMap<String, Retry>, app: &str, slot: &Path) -> bool {
    retries
        .get(app)
        .is_some_and(|retry| retry.slot == slot && Instant::now() < retry.at)
}

fn note_attempt(retries: &mut BTreeMap<String, Retry>, app: &str, slot: &Path) {
    let delay = retries
        .get(app)
        .filter(|retry| retry.slot == slot)
        .map_or(MIN_RETRY, |retry| (retry.delay * 2).min(MAX_RETRY));
    retries.insert(
        app.to_owned(),
        Retry {
            slot: slot.to_owned(),
            at: Instant::now() + delay,
            delay,
        },
    );
}

fn follow_one(
    app: &str,
    dir: &Path,
    embedders: &mut BTreeMap<String, Box<dyn lastseek::embed::Embedder>>,
    last_full: &mut BTreeMap<String, Instant>,
    looked: &mut BTreeMap<String, u64>,
    retries: &mut BTreeMap<String, Retry>,
) -> Result<Pass, LastSeekError> {
    if online::build_running(dir)? {
        return Ok(Pass::Quiet);
    }
    let Some(published) = online::published(dir)? else {
        return Ok(Pass::Quiet);
    };
    if waiting(retries, app, &published.dir) {
        return Ok(Pass::Quiet);
    }
    if published.checkpoint.needs_rebuild() {
        note_attempt(retries, app, &published.dir);
        catch_up::schedule_rebuild(app, dir, &published)?;
        return Ok(Pass::Quiet);
    }
    let before = published.checkpoint.cursor();
    let due = last_full
        .get(app)
        .is_none_or(|at| at.elapsed() >= FULL_PASS);
    if !due {
        let saved = position(&before)?;
        let from = looked.get(app).copied().unwrap_or(0).max(saved);
        match next_change(from, published.checkpoint.names())? {
            Probe::Found => {}
            Probe::Quiet(through) => {
                looked.insert(app.to_owned(), through);
                return Ok(Pass::Quiet);
            }
        }
    }
    let id = VectorStore::open(&published.dir)?.embedder_id().to_owned();
    if !embedders.contains_key(&id) {
        embedders.insert(id.clone(), super::super::embedder_for(&id)?);
    }
    let embedder = embedders.get_mut(&id).expect("embedder inserted above");
    let (_, after) = match catch_up::run(app, dir, &published, embedder.as_mut(), BATCH) {
        Ok(done) => done,
        // A changed field policy starts its own rebuild and reports the error.
        Err(error @ LastSeekError::IndexPolicyChanged) => {
            note_attempt(retries, app, &published.dir);
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    retries.remove(app);
    last_full.insert(app.to_owned(), Instant::now());
    looked.remove(app);
    Ok(if after == before {
        Pass::Quiet
    } else {
        Pass::Moved
    })
}

enum Probe {
    Found,
    /// No entry for this app's schemas through this position.
    Quiet(u64),
}

fn position(cursor: &str) -> Result<u64, LastSeekError> {
    cursor
        .parse()
        .map_err(|_| LastSeekError::Online(format!("saved position {cursor:?} is not a number")))
}

/// One filtered page of the changes list after `after`. The limit counts
/// every schema's entries, so a quiet page still says how far it looked.
fn next_change(after: u64, schemas: &[String]) -> Result<Probe, LastSeekError> {
    let client = lastseek::connect(None)?;
    let mut request = ChangesRequest::new();
    request.after = Some(after);
    request.limit = Some(PROBE);
    request.schemas = Some(schemas.to_vec());
    let page = client
        .changes(&request, &CallOptions::NONE)
        .map_err(|error| LastSeekError::Unreachable(error.to_string()))?;
    if page.gap || !page.changes.is_empty() {
        return Ok(Probe::Found);
    }
    Ok(Probe::Quiet(page.through.max(after)))
}

fn unreachable(error: &LastSeekError) -> bool {
    matches!(error, LastSeekError::Io(_) | LastSeekError::Unreachable(_))
}

/// Every app directory that holds an online index.
pub(super) fn app_dirs(root: &Path) -> Result<Vec<(String, PathBuf)>, LastSeekError> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if super::valid_app_name(&name) && entry.file_type()?.is_dir() {
            dirs.push((name, entry.path()));
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// The follower lock. `None` when another follower holds it.
fn single_follower(root: &Path) -> Result<Option<std::fs::File>, LastSeekError> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(root.join("follow.lock"))?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error.into()),
    }
}
