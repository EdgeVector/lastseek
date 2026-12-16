//! Turn LastDB record fields into indexable records.
//!
//! Online rebuild and drain construct a [`Batch`] in memory from
//! `POST /app/v6/read` results and the change feed. There is no file inbox: LastDB
//! removed the Search outbox sink (EdgeVector/lastdb#1754).

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::schema::SchemaTable;
use crate::store::Record;

/// Per-run change-event cap for online `drain`.
pub const DEFAULT_MAX_FILES: usize = 2000;

/// Fields whose classification bars them from an index. Mirrors the host's
/// native-index classifications, so a field the node considers secret does not
/// become searchable prose just because it travelled through a different app.
const BLOCKED_CLASSIFICATIONS: &[&str] = &["secret", "no_index", "no-index"];

#[derive(Debug, Clone, Deserialize)]
pub struct KeyValue {
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub range: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IndexChange {
    #[serde(default)]
    pub mutation_id: Option<String>,
    /// `upsert` or `tombstone`. Anything else is treated as an upsert only if
    /// it carries fields; see `Batch::records`.
    #[serde(default)]
    pub kind: String,
    pub key_value: KeyValue,
    #[serde(default)]
    pub record_fields: Option<BTreeMap<String, serde_json::Value>>,
}

/// One batch of changes for a single schema.
///
/// `schema_name` is the registry `name`, **not** an identity hash — that is
/// measured, not assumed (see `crate::schema`). Translating it is the whole
/// job of `Batch::records`.
#[derive(Debug, Clone, Deserialize)]
pub struct Batch {
    pub schema_name: String,
    #[serde(default)]
    pub searchable_fields: Option<Vec<String>>,
    #[serde(default)]
    pub classifications: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub changes: Vec<IndexChange>,
}

/// True when a field's classifications permit indexing.
///
/// No classifications means allow: the host omits them for most schemas, and
/// defaulting to deny would empty the index. `searchable_fields`, when set,
/// is the narrower gate.
pub(crate) fn field_is_indexable(classes: Option<&Vec<String>>) -> bool {
    let Some(classes) = classes else {
        return true;
    };
    if classes.is_empty() {
        return true;
    }
    let lower: Vec<String> = classes.iter().map(|c| c.to_lowercase()).collect();
    if lower
        .iter()
        .any(|c| BLOCKED_CLASSIFICATIONS.contains(&c.as_str()))
    {
        return false;
    }
    lower.iter().any(|c| c == "word")
}

/// Render a record's indexable fields as the text that gets embedded.
///
/// Values are joined by newline in key order. Key order — rather than the map's
/// arrival order — because the same record re-ingested must produce the same
/// text and therefore the same vector; an order that varies would make
/// re-embedding produce spurious diffs.
fn fields_to_text(
    fields: &BTreeMap<String, serde_json::Value>,
    searchable: Option<&Vec<String>>,
    classifications: Option<&BTreeMap<String, Vec<String>>>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (k, v) in fields {
        if let Some(allow) = searchable {
            // `Some([])` is the host's explicit "this schema has no
            // searchable fields" signal. Treating it like `None` indexed
            // every field of internal bookkeeping schemas instead.
            if !allow.contains(k) {
                continue;
            }
        }
        if !field_is_indexable(classifications.and_then(|c| c.get(k))) {
            continue;
        }
        match v {
            serde_json::Value::Null => {}
            serde_json::Value::String(s) => parts.push(s.clone()),
            serde_json::Value::Bool(b) => parts.push(b.to_string()),
            serde_json::Value::Number(n) => parts.push(n.to_string()),
            other => parts.push(other.to_string()),
        }
    }
    parts.join("\n")
}

/// Why a batch produced no records. Reported rather than swallowed: a drain that
/// silently skipped everything looks exactly like a drain with nothing to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// The cached node catalog does not know this batch's registry `name`.
    SchemaUnknownToCatalog,
}

#[derive(Debug, Clone)]
pub struct BatchRecords {
    pub records: Vec<Record>,
    pub tombstones: Vec<Record>,
    pub skipped: Option<SkipReason>,
    /// Upserts suppressed because the owner declared zero searchable fields.
    pub non_searchable_records_skipped: usize,
}

impl Batch {
    /// Translate this batch into records keyed on a canonical identity.
    ///
    /// The catalog `name` becomes the node's `identity_hash`. When the cached
    /// catalog does not know the schema, the batch is still indexed — under the
    /// catalog `name` — and reported as `SchemaUnknownToCatalog`. Dropping it
    /// would make "any app can search its own records" false for schemas the
    /// table has not yet listed.
    pub fn records(&self, table: &SchemaTable) -> BatchRecords {
        let (identity, skipped) = match table.identity_for_name(&self.schema_name) {
            Some(id) => (id.to_string(), None),
            None => (
                self.schema_name.clone(),
                Some(SkipReason::SchemaUnknownToCatalog),
            ),
        };

        let mut records = Vec::new();
        let mut tombstones = Vec::new();
        let mut non_searchable_records_skipped = 0usize;
        let schema_is_non_searchable = self
            .searchable_fields
            .as_ref()
            .is_some_and(|fields| fields.is_empty());
        for change in &self.changes {
            let base = Record {
                schema_identity: identity.clone(),
                key_hash: change.key_value.hash.clone(),
                key_range: change.key_value.range.clone(),
                // One vector per record. `fragment_key` exists so a future
                // per-field or per-chunk split does not need a new identity
                // scheme; "body" is the whole record, which is what the
                // predecessor also wrote.
                fragment_key: "body".to_string(),
                text: String::new(),
                mutation_id: change.mutation_id.clone(),
                deleted: false,
            };
            if change.kind == "tombstone" {
                tombstones.push(Record {
                    deleted: true,
                    ..base
                });
                continue;
            }
            if schema_is_non_searchable {
                // Delete any copy indexed before the owner applied the
                // policy. Replaying an upsert may therefore clean old corpus
                // state without a LastDB scan or a LastSeek-wide rebuild.
                tombstones.push(Record {
                    deleted: true,
                    ..base
                });
                non_searchable_records_skipped += 1;
                continue;
            }
            let Some(fields) = change.record_fields.as_ref() else {
                if change.kind == "upsert" {
                    tombstones.push(Record {
                        deleted: true,
                        ..base
                    });
                }
                continue;
            };
            let text = fields_to_text(
                fields,
                self.searchable_fields.as_ref(),
                self.classifications.as_ref(),
            );
            if text.trim().is_empty() {
                // A complete replacement can remove all searchable content.
                // Retire its previous vector when there is nothing to embed.
                tombstones.push(Record {
                    deleted: true,
                    ..base
                });
                continue;
            }
            records.push(Record { text, ..base });
        }
        BatchRecords {
            records,
            tombstones,
            skipped,
            non_searchable_records_skipped,
        }
    }
}
