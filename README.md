# LastSeek

An app names itself and the schemas it wants indexed. LastSeek keeps no list
of its own: a schema no app named is never read and never indexed. Every field
of a named schema is embedded.

```sh
lastseek index  --app brain --schema brain/Design --schema brain/Decision
lastseek search --app brain "durable compaction"
lastseek status --app brain
```

Each of those commands prints one JSON object on stdout. Progress and
diagnostics go to stderr. The app does not name a directory. The index for
`NAME` is `$LASTSEEK_HOME/apps/NAME`, or `~/.lastseek/apps/NAME` when
`LASTSEEK_HOME` is unset. `NAME` is 1–64 characters of `[a-z0-9_-]`. LastSeek
owns that directory. `LASTDB_APP_DATA` does not move it.

`index` returns immediately. It prints `state` `ready` when the published
index is already exactly that schema set and does not need a rebuild, and it
builds nothing. It prints `state` `building` when a build is already running,
or when it just started one in the background. `--wait` runs that build in
the foreground and exits non-zero when the build fails. `search` answers from
a ready index after catching up from the LastDB changes list. It does not
start a first build: an index that is not ready prints `index_not_ready` and
exits 3. `status` reports `absent`, `building`, `ready`, `failed`, or
`rebuild_required`, and exits 0 for every state.

The older commands still work and still take `--home`. `query` reads the
index in that directory. It does not pick a different directory because the
schema names start with `brain/`.

```sh
lastseek rebuild --home DIR --schema brain/Design --schema brain/Decision
```

LastSeek lists each schema's primary keys with a `keys_only` `POST /v1/read`
that names no key, reads the current records with `POST /v1/read` (up to 64
keys at a time), and catches up on `POST /v1/x/changes`. The key list is
needed because the changes list keeps only its newest 250,000 entries. It
builds the replacement separately and publishes the vectors and the changes
position (`through`, plus the list `id`) together. The existing
`lastseek drain` command then follows that position, including updates and
deletions. A changed list `id` voids the position. A gap, or a changed `id`,
starts a replacement index while LastDB stays online. A socket failure can be
retried from the same checkpoint. `lastseek status` reports the list id,
resumed restarts and completed gap rebuilds for the online store. `search`
does not rebuild inside the command: a gap starts the same background `index`
and the answer comes from the index already published, with `stale` set.

As a restricted app, LastSeek can read only the schemas on `access.read` in
`lastdb-app.json`. A request for any other schema is refused by LastDB.

The launcher sets `LASTDB_APP` to `lastseek` and `LASTDB_SOCKET_PATH` to the
app socket. LastSeek then sends `X-LastDB-App: lastseek`. With `LASTDB_APP`
unset, it sends no app id and talks to the owner socket. An id of another
app is not used, and that app's socket path is not used either.

This workflow covers ordinary local writes. The online drain compacts when
its pending log reaches the store threshold.

Use `rebuild --home DIR --schema brain/Reference` for a separate scoped index
outside the app commands. The rebuild refuses to replace an index that
contains vectors outside its scope. `index --app` is the app naming its whole
set, so that command may replace a narrower set. Shared peer replay and
concurrent schema maintenance are outside this workflow because the app
change feed does not account for those paths.

### File inbox

LastDB Search delivery is off by default. Start LastDB with `lastdbd --enable-search` when this store needs its change feed.
The live producer stops delivery at its queue limit and records `apps/search/inbox/.rebuild-required`.
Database writes continue. LastSeek reports `needs_rebuild` and refuses queries and drains for that inbox until recovery completes.
The marker can also indicate database writes while Search delivery was disabled.
Each drain saves its absolute source inbox in the store. Queries and status use that same source by default.
Use `--inbox DIR` on a query or drain to select a source explicitly. An unreadable saved source returns an error.

After a feed gap, stop database writes and rebuild a fresh LastSeek store from all current LastDB records.
Do not clear the marker or resume old queued batches into that rebuilt store before a complete rebuild succeeds.
Unseen deletes can leave old Search records, so a partial drain or count match is not sufficient.
The owner clears the old queue and removes the marker last, then resumes LastDB with Search enabled.
Use an explicit export inbox for recovery so the live inbox remains blocked.
The offline exporter is `lastdb admin search-rebuild --json`. It refuses a running daemon and
writes the current records to `LASTDB_HOME/apps/search/inbox`. Keep the old queue separate
from this export. Drain the export explicitly into a fresh store with `lastseek drain --home DIR
--inbox EXPORT --max-files 500`; a fresh neural store also requires `LASTSEEK_EMBEDDER=bge`.
Repeat bounded drains until `remaining` is zero, check that no batch was unreadable, then compact
and verify the fresh store before promoting it. Promotion must restore the store's saved source
inbox to the live inbox. Stopping or restarting a shared database requires its owner's approval.

Memory-mapped semantic vector search for LastDB. Canonical remote
`https://github.com/EdgeVector/lastseek` (GitHub, public).

LastSeek runs **outside Mini**, so a default `lastdbd` ships no model weights
and no inference runtime. The index is **local-only and regenerable** from
LastDB — it is not CloudSync product data, and losing it costs a rebuild, not
data.

## Why it exists

The predecessor (the TypeScript Search app) held the entire index in the heap
and re-serialised all of it on every flush. Two costs followed, and both scaled
with corpus size instead of with work done:

- **Residency** — 108 MB of payload cost 373 MB of heap, and one query required
  loading every byte first.
- **Write amplification** — a flush rewrote the whole snapshot. On 2026-08-07
  that wrote 549.80 GB in 20 minutes and took the machine down.

LastSeek separates the two things those costs came from.

## Design

| | |
|---|---|
| `vectors.f32` | one contiguous `f32` slab, memory-mapped, never parsed or copied |
| `meta.jsonl` | record identity (schema, key, fragment), touched **only for rows that make the result set** |
| `pending.jsonl` | append-only log; a flush costs O(changed), not O(corpus) |
| `manifest.json` | dims, embedder id, row count |

Keeping identity out of the scan is the load-bearing split: scoring reads a
32-byte row per candidate, never a JSON line. Because vectors are mapped rather
than loaded, the OS page cache decides residency and resident memory tracks the
working set instead of the corpus.

## The index holds keys and vectors, never bodies

LastSeek is a disposable projection of LastDB, not a second record store. The
text a record was embedded from is used once, at ingest, and is **never written
to disk** — not to the pending log, not to a generation. A query answers with
record keys and scores; the caller point-fetches the body it is entitled to
from LastDB, which is encrypted at rest and reachable only over its socket.
`--exact` (substring match on retained text) is refused for the same reason.

Every directory the store creates is `0700` and every file `0600`, set at
creation time in the writer. A `chmod` on a live path would not do: compaction
replaces the generation directory on most drain ticks, and the next one would
inherit the process umask again. The invariant is that no LastSeek artifact is
more readable than the LastDB store it projects.

A store written before this rule carries bodies in its current generation. The
first `compact` the fixed binary runs rewrites that generation without them,
even when nothing is pending, and `open` clamps the store root to `0700`.

Scoring is a linear pass. That is the right default while a scan is fast; an
approximate index adds recall risk and build cost, so it should arrive when the
corpus earns it, not before.

## Schema scope is structural

When a caller names schemas, only those schemas' rows are scored. Scope is
never a post-filter over a global top-k — that silently returns fewer than `k`
results, or none, whenever the scoped schema is not already in the global head.
This is a correctness property, not an optimisation.

## Schema scope resolves through the LastDB node catalog

`--schema` takes what a caller would naturally write:

```bash
lastseek query "durable compaction" --schema Card        # readable name
lastseek query "durable compaction" --schema bc941dbc…   # identity hash
lastseek query "durable compaction" --schema brain/Concept  # catalog name
```

The index keys rows on a canonical **schema identity hash**, and the readable
name → identity table comes from the LastDB node's schema catalog
(`GET /api/schemas` over the Unix socket). Refresh it with
`lastseek schema-table`; it caches to `$LASTSEEK_HOME/schema-table.json`, or
`~/.lastseek/schema-table.json` when `LASTSEEK_HOME` is unset.

A readable name is deliberately **set-valued**: `Card` can be several distinct
identities on a live catalog, and resolving to one of them would be a quiet
version of the bug below.

**A schema name that resolves to nothing is an error, never an empty result.**

```
$ lastseek query "anything" --schema Crad
lastseek: unknown schema "Crad"; known names include: Card
```

That distinction is the whole point. The predecessor returned `Ok([])` for both
"you spelled the schema differently than ingest wrote it" and "that schema has
no rows yet", live, on brain's and kanban's own corpora — `--schema Card`
returned zero hits while the same query scoped by the interned hash returned
correctly ranked results.

Ingest performs the same translation from the same table, so ingest and query
key off one authority and agree by construction. `Record.schema_identity` holds
that key, and never a readable name.

## Coverage: the owning app declares the denominator

**Coverage is opt-in — `lastseek status --coverage`.** Computing it reads the
node's schema catalog. The node no longer counts records on the list path;
partition row counts in the report stay unknown unless a catalog still
supplies them.

What turned an expensive report into a node-wide problem was putting it on the
DEFAULT `status` verb, because brain's and kanban's plane client calls
`lastseek status` to decide whether the plane is up — so every `brain ask` was
triggering a full catalog count. A health check has to be cheaper than the thing
it checks.

Plain `lastseek status` is therefore local-only: rows, embedder, pending ops and
the schema table, all read from the store, no node call at all. It reports
`state: unknown` and `coverage.available: false` with a reason, rather than
implying all-clear.

`lastseek status` reports, per schema, vectors held against the **live** records
that exist — and it only rates schemas whose owning app has said how many that
is:

```bash
lastseek coverage-declare --schema Reference \
  --live-records "$(brain list --type reference --count --json | jq -r .count)" \
  --source 'brain list --type reference --count'
```

Two reasons it works this way, both measured.

**The node catalog's `record_count` is not a denominator.** It counts rows in the
partition, which includes every superseded version of every row. Dividing by it
reported `Reference` at 63% when brain's own census is 1,788 and LastSeek holds
1,788 — 100%. On `Milestone` the catalog says 415 rows for 67 milestones. The
ratio was `live / (live + history)`, which cannot reach the floor and falls as
the corpus ages. It is still reported, as `partition_rows`, because it is
informative — just not a denominator.

A format 7 LastDB home can send `record_count: null`: an unfiltered count fails
above 10,000 records, and a failed count is unknown. Coverage then reports that
schema with `partition_rows: null` and `partition_rows_note: "unknown"`, and
`uncounted_schemas` gives the number of such schemas. LastSeek does not page the
schema to count it, and the rating does not change, because it never divides by
this count.

The rule: **a coverage metric must divide by a count the owning app would
recognise as its own.** The app is the only thing that knows, because it
dual-writes the keyed secondary that makes its corpus enumerable without a scan.

**The declared count is the app's claim, not a census LastSeek vouches for** —
which is why `--source` is required rather than decorative. The example above
uses `brain list --count`, and that instrument has measured defects in both
directions: the list projection under-delivers (993 of 999 reference rows), while
`--count` over-counts because deleted records stay countable. The residual error
inflates the denominator, so it can only make coverage look *worse* than reality
— a false red, never a false green.

Recording the method keeps the fix where it belongs: when an app gets a better
access pattern, its declaration changes and LastSeek does not. And a reader who
distrusts a ratio can read the method that produced its denominator.

**Declaring is opting in.** Without that, the floor applied to all 1,137 schemas
on the node and produced 139 `degraded` entries dominated by machine schemas
nobody wants searchable — `LastgitRepoPolicyEventV2` (12,633 rows),
`LastDB Request Ops Rollup` (9,892), `RoutineRunSummary` (5,465). A signal that
is always red is not a signal, and the thing this report exists to make visible —
a stopped drain — goes straight back to being invisible.

So `state` is one of:

| | |
|---|---|
| `healthy` | every tracked schema is at or above the floor |
| `degraded` | a tracked schema is below it |
| `unknown` | nothing has declared a count, or the catalog was unreachable |

`unknown` is deliberately not `healthy`: "no app declared a denominator" and
"every schema is covered" are different facts.

## Operator metrics stay local

Plain `lastseek status` reports `query_count`, `p95_ms`, and `timeout_count`
from a durable 256-sample ring under the LastSeek home. It also reports these
values under `callers`, grouped by a stable label. Use `--caller C` or
`LASTSEEK_CALLER` for direct callers. Labels keep letters, numbers, `.`, `_`,
`/`, and `-`, and have a 64-character limit. The ring stores only query
duration, timeout state, and the caller label. It never stores query text or
record bodies.

The same status response reports the last bounded drain under `last_drain`:
`files`, `records`, `tombstones`, and `compacted`. `freshness_lag_ms` comes from
the local drain watermark. These metrics do not scan LastDB or write to it.

## Ingest: change feed, key listing, and an optional file inbox

LastDB is Dynamo-shaped: point get, range under one hash, no table scan of
arbitrary schemas. A first online index still needs every primary key of the
schemas the caller named: `index` / `rebuild` page those keys with a
`keys_only` `POST /v1/read`, hydrate records, then follow
`POST /v1/x/changes`. The older file inbox remains for hosts that still write
`IndexChangeBatch` files.

```bash
lastseek index --app NAME --schema S   # keys_only listing + change-feed catch-up
lastseek drain                         # online: change feed; inbox: batch files
lastseek add < records.jsonl           # an app feeding its own corpus
```

Inbox `drain` reads the batch files the host's outbox sink already writes to
`$LASTDB_HOME/apps/search/inbox/`. It is **bounded** (`--max-files`, default
2000) and reports `remaining`, because an unbounded drain over a large backlog
is what took the machine down on 2026-08-07 — and a capped run that reports
nothing reads as "inbox empty", which is how that backlog reached 99k files
unnoticed. It advances a watermark rather than deleting batch files, so the
incumbent Search app can keep reading the same inbox until cutover; `--consume`
deletes them.

Schema owners can opt an entire schema out of semantic indexing by declaring
an explicit empty `searchable_fields` list in the host change feed. LastSeek
treats absence of that field as the legacy "unspecified" case, but treats an
empty list as "index nothing": upserts are suppressed and converted to
tombstones so replaying owner records removes copies indexed under an older
policy. `lastseek status` exposes the cumulative
`non_searchable_records_skipped` count from the durable drain watermark.

Backfill is the owning app feeding its own records: brain and kanban can
enumerate theirs without a scan because they dual-write the keyed secondaries
that make enumeration possible. A central backfill would have to guess, for
every app forever, which of its fields are prose.

## Coverage status reads LastDB, by design

`lastseek status` compares vectors held with source records available for each
schema and reports `state: healthy|degraded`. The default healthy floor is 95%;
override it with `--coverage-floor` only when an operator deliberately wants a
different policy. The schema list comes from `GET /api/schemas` over the
LastDB Unix socket. This is the status half of LastSeek's existing LastDB
relationship (records and changes), not a third outside dependency.

Coverage joins `catalog.name -> node identity_hash -> LastSeek interned id`,
the same path ingest uses. Multiple catalog aliases that resolve to one
canonical identity are collapsed using the maximum record count rather than
summed, so several `Card` identities cannot multiply one logical denominator.
If the catalog cannot be read, status reports `coverage.available: false`
instead of claiming health from internal consistency alone.

## Embedders

`LASTSEEK_EMBEDDER=bge` selects real neural embedding — `bge-small-en-v1.5`
via the vendored FastEmbed crate (`vendor/fastembed-4.9.0-no-image`) and
requires a build with `--features neural`.

BGE is **asymmetric**: `lastseek query` prepends the model's query
instruction, `lastseek add` does not. Embedding the same text through both
paths produces different vectors on purpose.

### Install with Homebrew

On Apple Silicon Macs:

```bash
brew install edgevector/lastdb/lastseek
lastseek --version
```

The formula installs the binary and the bge-small-en-v1.5 model files. The
model goes under the formula's pkgshare,
`$(brew --prefix)/opt/lastseek/share/lastseek/models/bge-small-en-v1.5`, so no
separate download is needed. `lastseek` looks for the model in this order:

1. `$LASTSEEK_MODEL_DIR`, when set (an explicit override).
2. `$LASTDB_APP_DATA/models/bge-small-en-v1.5`, when the launcher set that
   directory and it holds `model.onnx`.
3. `~/.lastseek/models/bge-small-en-v1.5`, when app data is unset and the
   directory holds `model.onnx`.
4. `share/lastseek/models/bge-small-en-v1.5` next to the installed binary
   (the Homebrew location).

When `LASTDB_APP_DATA` is set, the older index, changes cursor, schema table
and declared counts default to that directory. Without it, they stay under
`~/.lastseek`. App indexes always follow `$LASTSEEK_HOME/apps` (or
`~/.lastseek/apps`), not `LASTDB_APP_DATA`.

The public binaries are licensed under Apache-2.0 (see `LICENSE`). Bundled
third-party code is listed in `THIRD_PARTY_NOTICES`. The source is public under the same license.

### Fetching the bge-small-en-v1.5 weights

Neither the weights nor a fetch step ship in this repo. The required
`ci-required` gate never fetches them. The separate `LastSeek on a LastDB node`
workflow downloads the pinned model into a CI cache so it can build with
`--features neural`. To use `LASTSEEK_EMBEDDER=bge` locally, download the five
files FastEmbed itself would pull from `Xenova/bge-small-en-v1.5` into
`~/.lastseek/models/bge-small-en-v1.5` (or `$LASTSEEK_MODEL_DIR`):

```bash
dir="${LASTSEEK_MODEL_DIR:-$HOME/.lastseek/models/bge-small-en-v1.5}"
mkdir -p "$dir"
base="https://huggingface.co/Xenova/bge-small-en-v1.5/resolve/main"
curl -L "$base/onnx/model.onnx" -o "$dir/model.onnx"
for f in tokenizer.json config.json special_tokens_map.json tokenizer_config.json; do
  curl -L "$base/$f" -o "$dir/$f"
done
```

## Usage

```bash
lastseek index  --app brain --schema brain/Design --schema brain/Decision
lastseek search --app brain "write amplification" --k 5
lastseek status --app brain
lastseek schema-table                                    # refresh the node catalog table
lastseek status                                          # older store report
lastseek query "write amplification" --k 5 --schema Concept
lastseek drain                                           # change feed or inbox -> index
lastseek add < records.jsonl                             # an app's own corpus
lastseek compact                                         # fold the log into the slab
```

A cold `lastseek query` — fork, load the model, map the index, embed, score,
print — is **~100 ms**. That is why there is no resident daemon: the reason to
keep a search process warm was the predecessor's multi-second Node +
transformers.js startup, and `ort` does not have it.

## Development

```bash
bash .lastgit/ci.sh
```

The tests are deleted (2026-10-09). The gate runs `cargo fmt`, `cargo clippy
--lib --bins`, and a build.

The required gate uses default features, not `--all-features`.
`--all-features` turns on `neural`, which downloads ONNX Runtime at build time
(contradicting the gate's own weightless contract) and takes about 11.5
minutes in release. That build belongs to the publish job.

### Artifact release

The installable binary is produced by the `publish` job of
`.github/workflows/ci-required.yml` on every push to `main`, after
`ci-required` is green. The job runs `.lastgit/artifact-release.sh` on a macOS
runner (`cargo build --locked --release --features neural`) through the
last-stack registry package workflow. The package is described by
`.last-stack/package.json` and contains `dist/lastseek`, `lastseek.app.json`,
`LICENSE`, and `THIRD_PARTY_NOTICES`. The app registry installs that package
and links `~/.local/bin/lastseek` at `dist/lastseek`. The build fetches the
ONNX Runtime binaries but never model weights: the weights are host state.
The required `ci-required` gate never invokes the slow build.
