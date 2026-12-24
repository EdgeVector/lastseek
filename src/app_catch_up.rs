//! Bounded catch-up with current schema policy checked before serving saved vectors.

use super::{one_line, rfc3339_now, spawn_build, write_state, IndexState, BUILDING, FAILED};
use lastseek::{
    online::{self, Published},
    LastSeekError,
};
use serde_json::Value;
use std::path::Path;

pub(super) fn run(
    app: &str,
    root: &Path,
    published: &Published,
    embedder: &mut dyn lastseek::embed::Embedder,
    max_changes: usize,
) -> Result<(bool, String), LastSeekError> {
    let fallback = published.checkpoint.cursor();
    let (table, _) = super::super::fetch_schema_table_from_node(&[])?;
    if let Err(error) = published.checkpoint.require_policy(&table) {
        schedule_rebuild(app, root, published)?;
        return Err(error);
    }
    let Some(_guard) = online::try_lock_updates(root)? else {
        return Ok((true, fallback));
    };
    let drained = lastseek::connect(None).and_then(|client| {
        online::drain(
            &published.dir,
            published.checkpoint.clone(),
            &client,
            &table,
            embedder,
            max_changes,
        )
    });
    drop(_guard);
    match drained {
        Ok(value) => {
            let stale = value
                .get("has_more")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let applied = value
                .get("applied_through")
                .and_then(Value::as_str)
                .unwrap_or(&fallback)
                .to_string();
            Ok((stale, applied))
        }
        Err(error) if feed_needs_rebuild(&error) => {
            schedule_rebuild(app, root, published)?;
            if matches!(error, LastSeekError::IndexPolicyChanged) {
                return Err(error);
            }
            Ok((true, cursor_of(&published.dir, &fallback)))
        }
        Err(error) if lastdb_unreachable(&error) => {
            Ok((true, cursor_of(&published.dir, &fallback)))
        }
        Err(error) => Err(error),
    }
}

fn feed_needs_rebuild(error: &LastSeekError) -> bool {
    matches!(
        error,
        LastSeekError::OnlineFeedGap
            | LastSeekError::ChangesListReplaced
            | LastSeekError::IndexPolicyChanged
    )
}

fn lastdb_unreachable(error: &LastSeekError) -> bool {
    matches!(error, LastSeekError::Io(_) | LastSeekError::Unreachable(_))
}

fn cursor_of(slot: &Path, fallback: &str) -> String {
    online::read_checkpoint(slot)
        .map(|checkpoint| checkpoint.cursor())
        .unwrap_or_else(|_| fallback.to_string())
}

pub(super) fn schedule_rebuild(
    app: &str,
    root: &Path,
    published: &Published,
) -> Result<(), LastSeekError> {
    if !online::build_running(root)? {
        let schemas = published.checkpoint.names().to_vec();
        eprintln!("lastseek: the changes list needs a rebuild; indexing {app} in the background");
        if let Err(error) = write_state(
            root,
            &IndexState {
                state: BUILDING.into(),
                schemas: schemas.clone(),
                started_at: rfc3339_now(),
                finished_at: None,
                error: None,
            },
        ) {
            eprintln!("lastseek: could not record the rebuild: {error}");
        }
        if let Err(error) = spawn_build(root, app, &schemas) {
            let line = one_line(&error);
            eprintln!("lastseek: could not start the rebuild: {error}");
            if let Err(error) = write_state(
                root,
                &IndexState {
                    state: FAILED.into(),
                    schemas,
                    started_at: rfc3339_now(),
                    finished_at: Some(rfc3339_now()),
                    error: Some(line),
                },
            ) {
                eprintln!("lastseek: could not record the rebuild failure: {error}");
            }
        }
    }
    Ok(())
}
