//! Schema scope resolution — readable names in, identity hashes out.
//!
//! # Why this module exists
//!
//! A caller says `--schema Card`. The index stores rows under a 64-hex identity
//! hash. Something has to turn one into the other, and until this module
//! existed nothing did: the scope term was looked up directly against the
//! store's interned schema list, a miss was silently dropped from the filter,
//! and the query returned `Ok(vec![])`. A caller could not tell "you spelled
//! the schema differently than the ingest wrote it" from "that schema has no
//! rows yet" — both were an empty hit list.
//!
//! That is the same confident-but-wrong answer the embedder boundary in
//! `index::Searcher::new` refuses one axis over, and it was live in the
//! predecessor: `search query … --schema Card` returned zero hits while the
//! identical query scoped by the hash returned correctly ranked results.
//!
//! # Where the table comes from
//!
//! The LastDB node's schema catalog — the `schemas` action of the app API.
//! Each row carries names, an identity hash and field classifications. Online
//! indexing requires the full metadata reply. Refresh with `lastseek schema-table`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::LastSeekError;

/// One catalog entry, in the shape the node's schema list serves.
///
/// Names and policy are retained; unrelated metadata may grow without changing
/// the local projection format.
#[derive(Debug, Clone, Deserialize)]
struct CatalogEntry {
    #[serde(default)]
    descriptive_name: Option<String>,
    name: String,
    #[serde(default)]
    identity_hash: Option<String>,
    /// Legacy/offline input: absent leaves indexing unspecified; empty opts out.
    /// Current LastDB full schema metadata has no searchable_fields producer.
    #[serde(default)]
    searchable_fields: Option<Vec<String>>,
    /// The schema manifest calls this `field_classifications`. Accept the
    /// shorter catalog spelling too, so either catalog representation carries
    /// the owner policy through online ingestion.
    #[serde(default, alias = "classifications")]
    field_classifications: Option<BTreeMap<String, Vec<String>>>,
}

#[derive(Debug, Deserialize)]
struct CatalogEnvelope {
    #[serde(default)]
    schemas: Vec<CatalogEntry>,
}

/// The resolution table, as persisted. Flat and explicit rather than the
/// derived maps, so a human can read the cache file and see exactly what the
/// resolver will do with a given term.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SchemaTable {
    /// Where it came from — a socket path, or a file path for an offline load.
    #[serde(default)]
    pub source: String,
    /// Catalog `name` → node `identity_hash`. The ingest-side translation.
    #[serde(default)]
    by_name: BTreeMap<String, String>,
    /// Catalog `name` → the field policy the owner declared for indexing.
    #[serde(default)]
    policies_by_name: BTreeMap<String, IndexPolicy>,
    /// Readable `descriptive_name` → every identity hash carrying it.
    ///
    /// Set-valued on purpose. `Card` is six distinct identities on a live
    /// catalog and `Reference` is three; resolving to one of them would be a
    /// quieter version of the bug this module closes.
    #[serde(default)]
    by_descriptive: BTreeMap<String, BTreeSet<String>>,
    /// Every identity hash the table knows, so an identity-hash scope term can
    /// be told apart from a typo.
    #[serde(default)]
    identities: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IndexPolicy {
    pub searchable_fields: Option<Vec<String>>,
    pub classifications: Option<BTreeMap<String, Vec<String>>>,
}

/// What resolved a scope term. Reported by `doctor` so a table that has gone
/// stale against the node catalog is visible as a tier shift rather than as
/// silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeTier {
    /// A readable `descriptive_name` known to the node catalog.
    Descriptive,
    /// A catalog `identity_hash`.
    Identity,
    /// A catalog `name` known to the node.
    RegistryName,
    /// Not in the catalog table, but interned in this store — a schema whose
    /// definition the node has not listed. Indexed and searchable by the key
    /// ingest saw, and counted separately so the gap stays visible.
    StoreLocal,
}

/// One resolved scope term: the identity keys to filter on, and which tier
/// produced them.
#[derive(Debug, Clone)]
pub struct ResolvedScope {
    pub term: String,
    pub tier: ScopeTier,
    pub identities: Vec<String>,
}

impl SchemaTable {
    pub(crate) fn include_scope(&mut self, name: &str, identity: &str) {
        self.by_name.insert(name.into(), identity.into());
        self.identities.insert(identity.into());
    }

    /// Build from a schema list body (`{"schemas": [...]}`).
    ///
    /// Accepts either the bare catalog object or the UDS envelope that wraps
    /// it under `data`. Entries with no `identity_hash` fall back to their
    /// `name` as the identity key so a missing hash does not silently drop
    /// the entry from the table.
    pub fn from_catalog_json(
        bytes: &[u8],
        source: impl Into<String>,
    ) -> Result<Self, LastSeekError> {
        let root: serde_json::Value = serde_json::from_slice(bytes)?;
        let catalog = root.get("data").cloned().unwrap_or(root);
        let env: CatalogEnvelope = serde_json::from_value(catalog)?;
        let mut table = SchemaTable {
            source: source.into(),
            ..Default::default()
        };
        for e in env.schemas {
            let identity = e
                .identity_hash
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| e.name.clone());
            table.by_name.insert(e.name.clone(), identity.clone());
            table.policies_by_name.insert(
                e.name,
                IndexPolicy {
                    searchable_fields: e.searchable_fields,
                    classifications: e.field_classifications,
                },
            );
            if let Some(d) = e.descriptive_name.filter(|d| !d.is_empty()) {
                table
                    .by_descriptive
                    .entry(d)
                    .or_default()
                    .insert(identity.clone());
            }
            table.identities.insert(identity);
        }
        Ok(table)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, LastSeekError> {
        let bytes = std::fs::read(path.as_ref())?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Write atomically: the table is read on every query, so a half-written
    /// file would turn a refresh into an outage of the whole query surface.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), LastSeekError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.lastseek-tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Default cache location under the LastSeek home (beside `apps/` and
    /// the older `index/`), because the table survives an index rebuild.
    ///
    /// Order: `$LASTSEEK_SCHEMA_TABLE`, then `$LASTSEEK_HOME/schema-table.json`,
    /// then `$LASTDB_APP_DATA/schema-table.json` when the launcher set it and
    /// `LASTSEEK_HOME` is unset, then `schema-table.json` under the LastSeek
    /// home of this LastDB node (`crate::lastseek_home_dir`).
    pub fn default_path() -> std::path::PathBuf {
        if let Ok(v) = std::env::var("LASTSEEK_SCHEMA_TABLE") {
            return v.into();
        }
        if std::env::var_os("LASTSEEK_HOME")
            .filter(|value| !value.is_empty())
            .is_some()
        {
            return crate::lastseek_home_dir().join("schema-table.json");
        }
        if let Some(data) = crate::app_data_dir() {
            return data.join("schema-table.json");
        }
        crate::lastseek_home_dir().join("schema-table.json")
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn descriptive_names(&self) -> usize {
        self.by_descriptive.len()
    }

    /// Ingest-side translation: the catalog `name` a host batch carries →
    /// the identity key the index should intern.
    ///
    /// `None` means the cached catalog does not know this schema. The caller
    /// must not invent a key: it indexes under the catalog `name` and reports
    /// the schema as catalog-unknown, which keeps "any app can search its own
    /// records" true for schemas the table has not yet listed while still
    /// naming the gap.
    pub fn identity_for_name(&self, name: &str) -> Option<&str> {
        self.by_name.get(name).map(String::as_str)
    }

    pub(crate) fn index_policy_for_name(&self, name: &str) -> Option<IndexPolicy> {
        self.policies_by_name.get(name).cloned()
    }

    /// Query-side resolution of one caller-facing scope term.
    ///
    /// Tried in the order a caller is most likely to have meant: the readable
    /// name first (`Card`), then an identity hash, then a catalog `name`.
    /// `None` means the catalog table has never heard of this term — the
    /// caller must then decide between a store-local schema and a loud error,
    /// which `resolve_all` does.
    pub fn resolve(&self, term: &str) -> Option<ResolvedScope> {
        if let Some(ids) = self.by_descriptive.get(term) {
            return Some(ResolvedScope {
                term: term.to_string(),
                tier: ScopeTier::Descriptive,
                identities: ids.iter().cloned().collect(),
            });
        }
        if self.identities.contains(term) {
            return Some(ResolvedScope {
                term: term.to_string(),
                tier: ScopeTier::Identity,
                identities: vec![term.to_string()],
            });
        }
        if let Some(id) = self.by_name.get(term) {
            return Some(ResolvedScope {
                term: term.to_string(),
                tier: ScopeTier::RegistryName,
                identities: vec![id.clone()],
            });
        }
        None
    }

    /// Resolve every scope term, consulting `interned` for terms the catalog
    /// table does not know.
    ///
    /// A term that resolves nowhere is an `UnknownSchema` error, **never** an
    /// empty filter. A term that resolves to identities the store happens to
    /// hold no rows for resolves fine and yields no hits — that is a legitimate
    /// empty answer, and the whole point is that the two are distinguishable.
    pub fn resolve_all(
        &self,
        terms: &[String],
        interned: &[String],
    ) -> Result<Vec<ResolvedScope>, LastSeekError> {
        let mut out = Vec::with_capacity(terms.len());
        for term in terms {
            if let Some(r) = self.resolve(term) {
                out.push(r);
                continue;
            }
            if interned.iter().any(|s| s == term) {
                out.push(ResolvedScope {
                    term: term.clone(),
                    tier: ScopeTier::StoreLocal,
                    identities: vec![term.clone()],
                });
                continue;
            }
            return Err(LastSeekError::UnknownSchema {
                name: term.clone(),
                known: self.suggestions(term),
            });
        }
        Ok(out)
    }

    /// A short, useful `known:` list for an `UnknownSchema` error. Prefers
    /// readable names whose lowercase form shares a prefix with the term —
    /// `card` should surface `Card` — and falls back to a stable sample so the
    /// error always shows the caller what shape of thing is accepted.
    ///
    /// The anagram tier is what makes this useful rather than decorative. On a
    /// large catalog the alphabetical fallback opens with names that tell a
    /// caller who typed `Crad` precisely nothing. Comparing sorted characters
    /// catches transpositions and most single-key slips for the price of a
    /// sort.
    fn suggestions(&self, term: &str) -> Vec<String> {
        let lower = term.to_lowercase();
        let sorted = |s: &str| {
            let mut c: Vec<char> = s.to_lowercase().chars().collect();
            c.sort_unstable();
            c
        };
        let key = sorted(term);

        let mut near: Vec<String> = self
            .by_descriptive
            .keys()
            .filter(|k| {
                let kl = k.to_lowercase();
                kl.starts_with(&lower) || lower.starts_with(&kl) || kl.contains(&lower)
            })
            .take(8)
            .cloned()
            .collect();
        if near.is_empty() {
            near = self
                .by_descriptive
                .keys()
                .filter(|k| sorted(k) == key)
                .take(8)
                .cloned()
                .collect();
        }
        if near.is_empty() {
            near = self.by_descriptive.keys().take(8).cloned().collect();
        }
        near
    }

    /// Readable name for an identity key, when the catalog knows one. Used to
    /// label query output, so a hit reads as `Card` rather than 64 hex
    /// characters.
    pub fn label_for_identity(&self, identity: &str) -> Option<&str> {
        self.by_descriptive
            .iter()
            .find(|(_, ids)| ids.contains(identity))
            .map(|(d, _)| d.as_str())
    }
}
