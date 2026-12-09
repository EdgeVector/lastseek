---
name: lastseek-manage-index
description: "Create, inspect, and recover the LastSeek index for an app's declared schema set."
---

# Manage index

Use the app's intended schema set. Read local index state with `lastseek status --app "$app_id"`. To request indexing, run `lastseek index --app "$app_id" --schema "$schema_a" --schema "$schema_b"` with one flag per schema. This command declares the app's entire index scope. Repeating it with fewer schemas can replace that scope.

Use `--wait` when the task requires readiness before proceeding. Otherwise report building and check status before a dependent search. When LastDB refuses a schema or its field policy, check the app's declared access and classification before any retry. Keep secrets and no-index fields excluded.

Verify availability with `lastseek status --app "$app_id"` and a small search against a known eligible record. Treat rebuilds as index maintenance. The owning app remains the source of the record.
