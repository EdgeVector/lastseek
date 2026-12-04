//! The schemas one index covers.
//!
//! The app that wants search names its schemas (`lastseek rebuild --schema`).
//! LastSeek keeps no list of its own and reads nothing the caller did not
//! name, so a schema no app asked for is never indexed. Every field of a named
//! schema is embedded, subject to its declared field policy.

use std::collections::BTreeMap;

use crate::live_source::{invalid, Projection};
use crate::schema::SchemaTable;
use crate::LastSeekError;

pub(crate) fn projections(
    names: &[String],
    table: &SchemaTable,
) -> Result<BTreeMap<String, Projection>, LastSeekError> {
    if names.is_empty() {
        return Err(invalid(
            "name the schemas to index: lastseek rebuild --schema NAME...",
        ));
    }
    names
        .iter()
        .map(|name| {
            let identity = table
                .identity_for_name(name)
                .ok_or_else(|| invalid(format!("missing full schema metadata for {name}")))?
                .to_string();
            let policy = table
                .index_policy_for_name(name)
                .ok_or_else(|| invalid(format!("missing index policy for schema {name}")))?;
            Ok((
                name.clone(),
                Projection {
                    identity,
                    searchable_fields: policy.searchable_fields,
                    classifications: policy.classifications,
                },
            ))
        })
        .collect()
}
