//! Native install helpers: shared model selection and the actual restricted probe.

use lastseek::{embed, schema::SchemaTable, LastSeekError};
use serde_json::{json, Value};

pub(super) fn handles(command: &str) -> bool {
    matches!(
        command,
        "--registry-model-dir" | "--registry-check-model" | "--registry-probe"
    )
}

pub(super) fn run(args: &[String]) -> Result<(), LastSeekError> {
    if args.len() != 1 {
        return Err(LastSeekError::Online(
            "registry helper takes no arguments".into(),
        ));
    }
    let result = match args[0].as_str() {
        "--registry-model-dir" => json!({
            "model_dir": embed::default_model_dir(), "model_id": embed::BGE_MODEL_ID,
        }),
        "--registry-check-model" => check_model()?,
        "--registry-probe" => {
            if std::env::var("LASTDB_APP").as_deref() != Ok("lastseek")
                || std::env::var_os("LASTDB_SOCKET_PATH").is_none_or(|value| value.is_empty())
            {
                return Err(LastSeekError::Online(
                    "registry probe requires LastSeek's restricted app launch context".into(),
                ));
            }
            let manifest: Value = serde_json::from_slice(&std::fs::read("lastdb-app.json")?)?;
            let reads = manifest["access"]["read"]
                .as_array()
                .ok_or_else(|| LastSeekError::Online("manifest has no named read grants".into()))?;
            let names: Vec<String> = reads
                .iter()
                .map(|value| {
                    value.as_str().map(str::to_owned).ok_or_else(|| {
                        LastSeekError::Online("manifest has an invalid read grant".into())
                    })
                })
                .collect::<Result<_, _>>()?;
            let client = lastseek::connect(None)?;
            let (bytes, source) = lastseek::live_catalog(&client)?;
            let table = SchemaTable::from_catalog_json(&bytes, source)?;
            lastseek::require_index_schemas(&names, &table)?;
            json!({"ok": true, "schema_count": names.len(), "full_metadata": true,
                   "model": check_model()?})
        }
        _ => unreachable!(),
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

#[cfg(feature = "neural")]
fn check_model() -> Result<Value, LastSeekError> {
    let directory = embed::default_model_dir();
    let _model = embed::BgeSmallEmbedder::load(&directory)?;
    Ok(json!({"ok": true, "model_id": embed::BGE_MODEL_ID,
              "model_dir": directory, "dimensions": embed::BgeSmallEmbedder::DIMENSIONS}))
}

#[cfg(not(feature = "neural"))]
fn check_model() -> Result<Value, LastSeekError> {
    Err(LastSeekError::Embedder(
        "registry model probe requires the neural build".into(),
    ))
}
