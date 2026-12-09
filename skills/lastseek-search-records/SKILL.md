---
name: lastseek-search-records
description: "Run LastSeek semantic search within an app's index and hydrate the ranked LastDB record keys."
---

# Search records

1. Identify the app whose corpus should answer the question. Run `lastseek status --app "$app_id"` and read its state. Use the app's registered index and schema scope.
2. Run `lastseek search --app "$app_id" "$query" --k 5`. Use the ranked keys and scores to select records. Read the underlying records through their owning app or authorized LastDB access before quoting them.
3. If the index reports `index_not_ready` or is rebuilding, report that state. A search can return stale results during some rebuilds. Mark the answer accordingly and use keyed reads to verify current record claims.

A hit is a reference to a record. The index does not supply that record's body, and access restrictions still apply to hydration.
