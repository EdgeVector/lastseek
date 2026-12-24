---
name: lastseek-search-records
description: "Run LastSeek semantic search within an app's index and hydrate the ranked LastDB record keys."
---

# Search records

1. Identify the app whose corpus should answer the question. `lastseek status` lists the app indexes on this node in `apps`, with each one's `app`, `state` and `schemas`. Run `lastseek status --app "$app_id"` to read one.
2. Run `lastseek search --app "$app_id" "$query" --k 5`. Add `--schema NAME` to narrow to schemas the index holds.
3. Read the records behind the hits before quoting them, through their owning app or authorized LastDB access.

## Reply

Each command prints one JSON object on stdout. A search reply:

```json
{
  "ok": true,
  "hits": 1,
  "results": [
    {
      "score": 0.71,
      "schema": "brain/Decision",
      "schema_identity": "<64 hex characters>",
      "key_hash": "decision-example",
      "key_range": null,
      "fragment_key": "body"
    }
  ],
  "applied_through": "764279",
  "stale": false
}
```

`hits` is the number of entries in `results`. `schema` is the name the index was built with. `stale: true` means the answer may miss recent changes: more changes remain than `--max-changes` applies, another process was updating the index, the changes list could not be read, or a rebuild was started. Verify current claims with a keyed read.

| Exit | Meaning |
|---|---|
| 0 | The reply is the answer. `status` exits 0 for every index state. |
| 1 | The command failed (`code: "error"`). |
| 2 | Bad input: `code` names it, such as `missing_text`, `bad_flag` or `unknown_schema`. Fix the command. |
| 3 | `code: "index_not_ready"`. Report `state`; a search does not start a build. |

## Hydrate a hit

A hit is a reference to a record. The index does not hold its body, and access restrictions still apply. Read it by key with the hit's `schema`, `key_hash` and, only when it is not null, `key_range` as `key.range`:

```sh
printf '%s' '{"reads":[{"kind":"key","schema":"brain/Decision","key":{"hash":"decision-example"}}]}' | lastdb read
```

One request takes up to 64 reads. When the owning app has its own read command, such as `brain get <key_hash>` for Brain records, prefer it.
