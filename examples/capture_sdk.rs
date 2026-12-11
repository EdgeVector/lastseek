//! CI-only operator over the same pinned public SDK as the app.
//! The request file is the contract request type of the operation, and the
//! output is the contract reply type the generated client returned, not a raw
//! HTTP response or status.
use lastdb_app_client::{
    ApiError, CallOptions, Client, DatabasesRequest, ReadRequest, WriteItem, WriteRequest,
};
use serde_json::{json, Value};
use std::{env, fs, path::Path};

fn api_error(error: &ApiError) -> Value {
    json!({"http_status": error.status, "error": error.error, "retry_after": error.retry_after})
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
    let request = fs::read(&args[3])?;
    match args[1].as_str() {
        "read" => {
            let request: ReadRequest = serde_json::from_slice(&request)?;
            let reply = client.read(&request, &CallOptions::NONE)?;
            Ok(serde_json::to_value(reply.results)?)
        }
        "write" => {
            let request: WriteRequest = serde_json::from_slice(&request)?;
            if !request
                .mutations
                .iter()
                .all(|item| matches!(item, WriteItem::Create(_)))
            {
                return Err("capture writes require create with an actual record object".into());
            }
            Ok(serde_json::to_value(
                client.write(&request, &CallOptions::NONE)?,
            )?)
        }
        "databases" => {
            let request: DatabasesRequest = serde_json::from_slice(&request)?;
            Ok(serde_json::to_value(
                client.databases(&request, &CallOptions::NONE)?,
            )?)
        }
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
