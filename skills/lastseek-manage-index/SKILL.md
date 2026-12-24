---
name: lastseek-manage-index
description: "Create, inspect, and recover the LastSeek index for an app's declared schema set."
---

# Manage index

Use the app's intended schema set. `lastseek status` lists the app indexes on this node in `apps`; an app's name is the `--app` value its index was built with. Read one index with `lastseek status --app "$app_id"`: `state` is `absent`, `building`, `ready`, `failed` or `rebuild_required`, and the command exits 0 for each. To request indexing, run `lastseek index --app "$app_id" --schema "$schema_a" --schema "$schema_b"` with one flag per schema. This command declares the app's entire index scope. Repeating it with fewer schemas can replace that scope.

Use `--wait` when the task requires readiness before proceeding. Otherwise report building and check status before a dependent search. When LastDB refuses a schema or its field policy, check the app's declared access and classification before any retry. Keep secrets and no-index fields excluded.

Exit codes: 1 means the command or a `--wait` build failed; 2 means bad input, such as `missing_schema`, `bad_app_name` or `bad_flag`; 3 is a search of an index that is not ready. A background build writes its progress to `index.log` in the app's index directory.

Verify availability with `lastseek status --app "$app_id"` and a small search against a known eligible record. Treat rebuilds as index maintenance. The owning app remains the source of the record.
