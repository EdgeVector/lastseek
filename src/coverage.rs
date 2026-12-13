//! Corpus coverage: vectors held compared with the live records that exist.
//!
//! Coverage joins the node catalog to the index the same way ingest does:
//!
//! `node catalog.name -> node identity_hash -> LastSeek schema id`
//!
//! # The denominator is declared, not counted here
//!
//! LastDB has no scan and no count. The schema list once carried a
//! `record_count` (rows in the partition, superseded versions included), and
//! dividing by it reported `degraded` on a fully-covered corpus: `Reference`
//! measured 1,788 vectors over a catalog count of 2,835 (63%) when brain's own
//! census is 1,788 — 100%. See `crate::source_counts` for the measurement and
//! the rule it enforces.
//!
//! So a schema is **tracked** only when its owning app has declared a live
//! count. Tracked schemas are rated against the floor and drive `state`.
//! Everything else is reported with what is held and labelled `not_tracked` —
//! visible, but never red. A signal that is always red is not a signal, and the
//! thing this report exists to make visible (a stopped drain) would go straight
//! back to being invisible.
//!
//! # The node reports no count
//!
//! App API 3 removed `record_count` from the schema list row. Coverage never
//! divided by it; it was only shown, as `partition_rows`, and the node already
//! sent it as null. So the report no longer carries `partition_rows`,
//! `partition_rows_note` or `uncounted_schemas`, and says so once in
//! `source_record_counts`. LastSeek does not page a schema's keys to count it:
//! that is one cursor walk per schema on every `--coverage` call, for a number
//! no rating uses. Every schema the catalog lists is reported.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::schema::SchemaTable;
use crate::source_counts::SourceCounts;
use crate::LastSeekError;

pub const DEFAULT_COVERAGE_FLOOR: f64 = 0.95;

/// Per-schema verdict. Only `Healthy`/`Degraded` are rated; the rest describe
/// why no ratio was computed, so an unrated schema is never mistaken for a
/// covered one.
pub const STATE_HEALTHY: &str = "healthy";
pub const STATE_DEGRADED: &str = "degraded";
/// No app has declared a live count for this schema, so there is nothing
/// honest to divide by. Reported, not rated.
pub const STATE_NOT_TRACKED: &str = "not_tracked";
/// Vectors exist for an identity the source catalog does not know. A real
/// anomaly worth surfacing, but not a coverage shortfall.
pub const STATE_UNKNOWN_SOURCE: &str = "unknown_source";

#[derive(Debug, Deserialize)]
struct CatalogEnvelope {
    #[serde(default)]
    schemas: Vec<CatalogEntry>,
}

#[derive(Debug, Deserialize)]
struct CatalogEntry {
    #[serde(default)]
    descriptive_name: Option<String>,
    name: String,
}

#[derive(Debug, Default)]
struct JoinedSchema {
    label: Option<String>,
    registry_names: BTreeSet<String>,
}

/// `source_record_counts` of every report: LastDB reports no record count for a
/// schema, so the report carries none (see the module doc).
pub const SOURCE_RECORD_COUNTS_NOT_REPORTED: &str = "not_reported";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SchemaCoverage {
    pub schema: String,
    pub identity: String,
    pub registry_names: Vec<String>,
    pub vectors_held: u64,
    /// The declared live-record count — the ONLY thing `ratio` divides by.
    /// `None` means no app has declared one, and then `ratio` is `None` too.
    pub live_records: Option<u64>,
    /// Where the declared count came from, in the declaring app's own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_by: Option<String>,
    pub ratio: Option<f64>,
    pub state: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CoverageReport {
    pub available: bool,
    pub source: String,
    pub floor: f64,
    /// Schemas with a declared live count — the population the floor applies to.
    pub tracked_schemas: usize,
    pub degraded_schemas: usize,
    /// Schemas holding vectors with no declaration. Not a fault; a to-do for
    /// whoever owns them.
    pub untracked_schemas: usize,
    /// Identities holding vectors that the source catalog does not know.
    pub unknown_source_schemas: usize,
    /// Always `"not_reported"`: LastDB has no count of a schema's records, so
    /// the report holds no catalog count. Ratios divide by declared counts only.
    pub source_record_counts: &'static str,
    pub schemas: Vec<SchemaCoverage>,
}

impl CoverageReport {
    pub fn from_catalog_json(
        bytes: &[u8],
        source: impl Into<String>,
        table: &SchemaTable,
        vectors_by_identity: &BTreeMap<String, usize>,
        declared: &SourceCounts,
        floor: f64,
    ) -> Result<Self, LastSeekError> {
        let root: serde_json::Value = serde_json::from_slice(bytes)?;
        let catalog = root.get("data").cloned().unwrap_or(root);
        let catalog: CatalogEnvelope = serde_json::from_value(catalog)?;

        let mut joined: BTreeMap<String, JoinedSchema> = BTreeMap::new();
        for entry in catalog.schemas {
            let identity = table
                .identity_for_name(&entry.name)
                .unwrap_or(&entry.name)
                .to_string();
            let row = joined.entry(identity.clone()).or_default();
            row.registry_names.insert(entry.name);
            if row.label.is_none() {
                row.label = table
                    .label_for_identity(&identity)
                    .map(str::to_string)
                    .or(entry.descriptive_name);
            }
        }

        let mut schemas = Vec::new();
        for (identity, row) in &joined {
            let vectors = vectors_by_identity.get(identity).copied().unwrap_or(0) as u64;
            let decl = declared.get(identity);

            // The whole fix in four lines: divide by what the owning app
            // declared, or do not divide at all.
            let (live_records, ratio, state) = match decl {
                Some(d) if d.live_records > 0 => {
                    let r = vectors as f64 / d.live_records as f64;
                    let s = if r < floor {
                        STATE_DEGRADED
                    } else {
                        STATE_HEALTHY
                    };
                    (Some(d.live_records), Some(r), s)
                }
                // Declared zero: nothing to hold, so holding nothing is correct
                // and holding something is not a shortfall either.
                Some(_) => (Some(0), None, STATE_HEALTHY),
                None => (None, None, STATE_NOT_TRACKED),
            };

            schemas.push(SchemaCoverage {
                schema: row.label.clone().unwrap_or_else(|| identity.clone()),
                identity: identity.clone(),
                registry_names: row.registry_names.iter().cloned().collect(),
                vectors_held: vectors,
                live_records,
                declared_by: decl.map(|d| d.source.clone()).filter(|s| !s.is_empty()),
                ratio,
                state,
            });
        }

        // A vector identity absent from the source catalog is a real anomaly —
        // something was indexed under a key the catalog cannot account for. Keep
        // it visible under its own state. It does NOT force the overall verdict
        // red: previously this failed closed, which meant one orphan identity
        // pinned `state` to degraded forever and buried the schemas that matter.
        for (identity, vectors) in vectors_by_identity {
            if *vectors == 0 || joined.contains_key(identity) {
                continue;
            }
            schemas.push(SchemaCoverage {
                schema: table
                    .label_for_identity(identity)
                    .unwrap_or(identity)
                    .to_string(),
                identity: identity.clone(),
                registry_names: Vec::new(),
                vectors_held: *vectors as u64,
                live_records: None,
                declared_by: None,
                ratio: None,
                state: STATE_UNKNOWN_SOURCE,
            });
        }

        schemas.sort_by(|a, b| a.schema.cmp(&b.schema).then(a.identity.cmp(&b.identity)));
        let count_of = |want: &str| schemas.iter().filter(|s| s.state == want).count();
        let degraded_schemas = count_of(STATE_DEGRADED);
        let tracked_schemas = degraded_schemas + count_of(STATE_HEALTHY);
        Ok(Self {
            available: true,
            source: source.into(),
            floor,
            tracked_schemas,
            degraded_schemas,
            untracked_schemas: count_of(STATE_NOT_TRACKED),
            unknown_source_schemas: count_of(STATE_UNKNOWN_SOURCE),
            source_record_counts: SOURCE_RECORD_COUNTS_NOT_REPORTED,
            schemas,
        })
    }

    /// Overall verdict, over the tracked population only.
    ///
    /// `unknown` when nothing has opted in — deliberately not `healthy`, because
    /// "no schema declared a denominator" and "every schema is covered" are
    /// different facts and the first must not read as the second.
    pub fn state(&self) -> &'static str {
        if self.tracked_schemas == 0 {
            "unknown"
        } else if self.degraded_schemas == 0 {
            STATE_HEALTHY
        } else {
            STATE_DEGRADED
        }
    }
}
