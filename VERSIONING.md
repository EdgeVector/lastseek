# LastSeek compatibility contract

LastSeek remains experimental at 0.x. Its index lifecycle, model/configuration choices and machine-readable result envelopes are not yet a reviewed 1.0 compatibility commitment. Promotion requires the review and upgrade evidence in the [common LastDB app versioning policy](https://github.com/EdgeVector/lastdb/blob/main/docs/app-versioning.md).

A `stable` registry channel is a distribution lane. It does not change the app's declared stability or compatibility promise.

## Supported public surface

The current surface includes the documented `index`, `search`, `status`, `rebuild`, `query` and `drain` commands, their options, exit behavior and JSON output. Preserve the configured app index directory under `LASTSEEK_HOME` and the distinction between a ready, building, absent, failed or rebuild-required index.

LastSeek runs outside Mini. Its indexes are local-only and regenerable; LastDB retains the original records. A compatible upgrade must preserve access to the source records and the documented index/rebuild behavior. A change to a local index format must be explicit and must not delete LastDB data. Version0.3.6 changes no index format, schema, model, SDK or ONNX Runtime pin. It reduces the app grant to schema reads plus changes, provisions the existing pinned model at the runtime-selected path, and updates the locked TLS dependency. The actual restricted metadata probe requires a LastDB node supporting schema metadata through read grants; the installer refuses activation on an older node. Version 0.3.7 changes no index format, schema, model, SDK or ONNX Runtime pin; it triggers a clean signed S3 tarball release and updates the vendored `scripts/check-app-versioning.py` guard. Version 0.3.10 changes no index format, schema, model, SDK or ONNX Runtime pin; it adds `lastseek follow` and declares it in `install.background`, so LastDB keeps it running and app indexes stay current without a search. That field needs a LastDB build with background followers (EdgeVector/lastdb#2443); an older `lastdb` refuses the manifest. Version 0.3.11 changes no index format, schema, model, SDK or ONNX Runtime pin; the follower's quiet check reads up to 1000 entries and remembers how far it looked, because LastDB applies the page limit before the schema filter. Version 0.4.0 changes no index format, schema, model or ONNX Runtime pin; it moves to the strict LastDB API contract: the manifest declares `app_api_version` 2 and drops `field_data_classifications` and the retired `outbox_format_version`, and the app uses `lastdb_app_client` 1.0.0 with the `lastdb_api` 1.0.0 contract types. It needs a LastDB that serves app API version 2; an older node refuses it.

Online searches require confirmed current full field metadata. A restrictive field-policy change or unavailable metadata refuses use of old vectors until a replacement generation is ready. This corrects the earlier fail-open behavior; it does not promise offline availability for an online index. Legacy/offline supplied searchable_fields remains supported, while current LastDB metadata expresses exclusions through field_classifications.

An incompatible public change increments the experimental minor version after compatibility review. Compatible fixes, documentation and release tooling increment the patch. Experimental status does not permit data loss.

## Version sources and release evidence

`lastdb-app.json` and `Cargo.toml`'s package version produce the release. `--version` derives from `CARGO_PKG_VERSION`. `Cargo.lock` repeats the root package version as generated resolution metadata; it is updated with the package rather than defining an independent release. Vendored library versions, LastDB compatibility metadata and index format versions are separate contracts.

The existing required source gate runs the canonical vendored checker. Real CI builds the default and neural programs, then runs index, search, status and the manifest's prepare/probe steps on an isolated `lastdb dev` node. The accepted-main package path remains required before publication. Source alignment does not prove those operations or a future 1.0 promotion.
