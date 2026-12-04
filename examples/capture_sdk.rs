//! CI-only operator over the same pinned public SDK as the app.
//! Output serializes typed SDK results, not a raw HTTP response or status.
use lastdb_app_client::{Answer, ApiError, Client, Key, Read, Write, Written};
use serde_json::{json, Value};
use std::{env, fs, path::Path};

fn api_error(error: &ApiError) -> Value {
    json!({"http_status": error.status, "code": error.code, "message": error.message,
        "index": error.index, "reason": error.reason, "retry_after": error.retry_after})
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    value[field]
        .as_str()
        .ok_or_else(|| format!("missing string {field}").into())
}

fn key(value: &Value) -> Result<Key, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(value["key"].clone())?)
}

fn execute() -> Result<Value, Box<dyn std::error::Error>> {
    if env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return Err("this operator runs only in CI".into());
    }
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 {
        return Err("usage: capture_sdk read|write|databases SOCKET REQUEST_FILE".into());
    }
    if env::var_os("LASTDB_APP").is_some() {
        return Err("owner maintenance must not inherit an app identity".into());
    }
    let client = Client::at(Path::new(&args[2]), "lastseek-ci-owner-capture");
    let request: Value = serde_json::from_slice(&fs::read(&args[3])?)?;
    match args[1].as_str() {
        "read" => {
            let items = request["reads"].as_array().ok_or("missing reads array")?;
            let reads = items
                .iter()
                .map(|item| Ok(Read::key(text(item, "schema")?, key(item)?)))
                .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
            let answers = client.read(&reads)?;
            Ok(Value::Array(answers.into_iter().map(|answer| match answer {
                Answer::Records(page) => json!({"kind": "records", "next_cursor": page.next_cursor,
                    "records": page.records.into_iter().map(|row| json!({"key": row.key,
                        "revision": row.revision, "record": row.record,
                        "created_by": row.created_by, "updated_by": row.updated_by})).collect::<Vec<_>>()}),
                Answer::Keys(page) => json!({"kind": "keys", "keys": page.keys, "next_cursor": page.next_cursor}),
                Answer::Error(error) => json!({"kind": "error", "error": api_error(&error)}),
            }).collect()))
        }
        "write" => {
            let items = request["mutations"]
                .as_array()
                .ok_or("missing mutations array")?;
            let writes = items
                .iter()
                .map(|item| {
                    if text(item, "op")? != "create" || !item["record"].is_object() {
                        return Err(
                            "capture writes require create with an actual record object".into()
                        );
                    }
                    Ok(Write::create(
                        text(item, "schema")?,
                        key(item)?,
                        item["record"].clone(),
                    ))
                })
                .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
            Ok(match client.write(&writes, None)? {
                Written::Applied { revisions } => {
                    json!({"status": "applied", "revisions": revisions})
                }
                Written::Pending {
                    mutation_id,
                    submission_sequence,
                } => {
                    json!({"status": "pending", "mutation_id": mutation_id, "submission_sequence": submission_sequence})
                }
            })
        }
        "databases" => Ok(client.databases(&request)?),
        _ => Err("unsupported SDK operation".into()),
    }
}

fn main() {
    match execute() {
        Ok(value) => println!("{value}"),
        Err(error) => {
            let sdk = error.downcast_ref::<lastdb_app_client::Error>();
            println!(
                "{}",
                json!({"error": {"message": error.to_string(),
                "api": sdk.and_then(lastdb_app_client::Error::api).map(api_error)}})
            );
            std::process::exit(1);
        }
    }
}
