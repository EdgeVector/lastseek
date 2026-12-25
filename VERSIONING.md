# LastSeek compatibility contract

LastSeek remains experimental at 0.x. Its index lifecycle, model/configuration choices and machine-readable result envelopes are not yet a reviewed 1.0 compatibility commitment. Promotion requires the review and upgrade evidence in the [common LastDB app versioning policy](https://github.com/EdgeVector/lastdb/blob/main/docs/app-versioning.md).

A `stable` registry channel is a distribution lane. It does not change the app's declared stability or compatibility promise.

## Supported public surface

The current surface includes the documented `index`, `search`, `status`, `rebuild`, `query` and `drain` commands, their options, exit behavior and JSON output. Preserve the configured app index directory under `LASTSEEK_HOME` and the distinction between a ready, building, absent, failed or rebuild-required index.

LastSeek runs outside Mini. Its indexes are local-only and regenerable; LastDB retains the original records. A compatible upgrade must preserve access to the source records and the documented index/rebuild behavior. A change to a local index format must be explicit and must not delete LastDB data. Version0.3.6 changes no index format, schema, model, SDK or ONNX Runtime pin. It reduces the app grant to schema reads plus changes, provisions the existing pinned model at the runtime-selected path, and updates the locked TLS dependency. The actual restricted metadata probe requires a LastDB node supporting schema metadata through read grants; the installer refuses activation on an older node. Version 0.3.7 changes no index format, schema, model, SDK or ONNX Runtime pin; it triggers a clean signed S3 tarball release and updates the vendored `scripts/check-app-versioning.py` guard. Version 0.3.10 changes no index format, schema, model, SDK or ONNX Runtime pin; it adds `lastseek follow` and declares it in `install.background`, so LastDB keeps it running and app indexes stay current without a search. That field needs a LastDB build with background followers (EdgeVector/lastdb#2443); an older `lastdb` refuses the manifest. Version 0.3.11 changes no index format, schema, model, SDK or ONNX Runtime pin; the follower's quiet check reads up to 1000 entries and remembers how far it looked, because LastDB applies the page limit before the schema filter. Version 0.4.0 changes no index format, schema, model or ONNX Runtime pin; it moves to the strict LastDB API contract: the manifest declares `app_api_version` 2 and drops `field_data_classifications` and the retired `outbox_format_version`, and the app uses `lastdb_app_client` 2.0.0 with the `lastdb_api` 2.0.0 contract types (LastDB API 62). It needs a LastDB that serves app API version 2 and API 62; an older node refuses it. Version 0.5.0 changes no index format, schema, model or ONNX Runtime pin; it moves to `lastdb_app_client` 2.0.3 with the `lastdb_api` 2.0.3 contract types (LastDB API 65, one schema id per definition). It needs a LastDB that serves API 65; an SDK 2.0.0 client refuses an API 65 node, so 0.4.0 cannot run there. Version 0.6.0 is an incompatible change for the node it runs on and for readers of `status --coverage`: the manifest declares `app_api_version` 3, its declared schemas carry no `owner_app_id` (app API 3 refuses it in a declaration; the `brain/` name carries the namespace), and the app uses `lastdb_app_client` 3.0.0 and `lastdb_api` 3.0.0, so it needs a LastDB that serves app API version 3. App API 3 removed `record_count` from the schema list, so the coverage report drops `partition_rows`, `partition_rows_note` and `uncounted_schemas` and carries `source_record_counts: "not_reported"`; no rating ever used that count. Index format, schemas, model and ONNX Runtime pin do not change.

Online searches require confirmed current full field metadata. A restrictive field-policy change or unavailable metadata refuses use of old vectors until a replacement generation is ready. This corrects the earlier fail-open behavior; it does not promise offline availability for an online index. Legacy/offline supplied searchable_fields remains supported, while current LastDB metadata expresses exclusions through field_classifications.

An incompatible public change increments the experimental minor version after compatibility review. Compatible fixes, documentation and release tooling increment the patch. Experimental status does not permit data loss.

## Version sources and release evidence

`lastdb-app.json` and `Cargo.toml`'s package version produce the release. `--version` derives from `CARGO_PKG_VERSION`. `Cargo.lock` repeats the root package version as generated resolution metadata; it is updated with the package rather than defining an independent release. Vendored library versions, LastDB compatibility metadata and index format versions are separate contracts.

The existing required source gate runs the canonical vendored checker. Real CI builds the default and neural programs, then runs index, search, status and the manifest's prepare/probe steps on an isolated `lastdb dev` node. The accepted-main package path remains required before publication. Source alignment does not prove those operations or a future 1.0 promotion.

## 0.8.1

A compatible fix. The index of an app on a LastDB home other than the default
`~/.lastdb` moves from `~/.lastseek/apps/NAME` to
`~/.lastseek/nodes/KEY/apps/NAME`. Before this, every LastDB node on a machine
shared `~/.lastseek`, and a dev node's build replaced the index of the user's
own node. The default home and `LASTSEEK_HOME` keep their directories, so an
existing install needs no rebuild. No index format, schema, model or SDK pin
changes.

## 0.8.2

A compatible fix to 0.8.1. Writing the `lastdb-home` note can no longer stop a
build or the follower when two processes first use a node at the same time.

## 0.8.6

A compatible fix. A launch bound to another database (`lastdb --db`, which is
how an organization database is reached) keeps its app indexes in
`databases/ID/apps/NAME` under the LastSeek home, where `ID` is the database's
id. Before this, every database of a node shared `apps/NAME`: a search in an
organization database would have caught up and rebuilt the index of the node's
own database from the other database's records. The same launch now finds the
model in LastSeek's install data folder; before, it looked in the database's
data folder, which holds no model. The node's own database keeps its
directory, so an existing install needs no rebuild. Each other database needs
its own `index` once. No index format, schema, model or SDK pin changes.

## 0.7.0

This release requires LastDB app API 5. Nodes on earlier app APIs must use the previous compatible release.

## 0.8.0 (proposed)

This experimental minor release requires LastDB app API 6 and pins both `lastdb_app_client` and `lastdb_api` to 7.8.0. Keep 0.7.3 on nodes that serve app API 5.

LastSeek keeps its schema read grants, changes feed, indexing policy and index format. Searches require complete schema metadata. The binary package declares the same app API as the install manifest. The historical 0.3.5 upgrade capture still needs a compatible node for its original binary before the candidate can run on an upgraded node.

## 0.8.3

A compatible installation fix. Published native packages include the five
unchanged SHA256-pinned model files. A source install obtains those same files
from LastSeek's retained public model release, without GitHub credentials or a
Hugging Face request. Only the explicit publisher operation acquires upstream
files. Existing model locations and mismatched files remain untouched; index
format, schema, SDK, model and inference runtime pins do not change.

## 0.8.4

A compatible packaging fix. The artifact producer's model destination cannot
be selected as its own input bundle. Source installs and native packages keep
the same pinned model bytes and existing-location preservation. Version 0.8.3
was bound to its source during DEV qualification; 0.8.4 gives this correction
a new immutable source/version identity. No index, schema, SDK or runtime pin
changes.

## 0.8.5

A compatible fix. A search hit's `schema` is the schema name the index was
built with; it repeated the identity hash. `schema_identity` does not change.
A refused flag or argument of `index`, `search` or `status --app` prints the
JSON error object and exits 2; it printed only text on stderr and exited 1. A
published index is no longer reported `failed` when a later build process is
gone, and `follow` starts a needed rebuild again with a doubling delay.
`status` without `--home` adds `apps` and `apps_dir` to the older report. No
index format, schema, model, SDK or runtime pin changes.
