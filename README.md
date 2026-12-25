# LastSeek

**Semantic search beside LastDB, for the schemas your apps choose to index.**

A [LastDB](https://lastdb.com) app. LastDB lets you build collaborative apps without running infrastructure.

[All apps](https://lastdb.com/apps) · [Install LastDB](https://lastdb.com/docs/install) · [Build an app](https://lastdb.com/developer)

Release compatibility and version sources: [VERSIONING.md](VERSIONING.md).

An app names itself and the schemas it wants indexed. LastSeek keeps no list
of its own: a schema no app named is never read and never indexed. Fields of
a named schema are embedded subject to the owner's field classifications.

```sh
lastseek index  --app brain --schema brain/Design --schema brain/Decision
lastseek search --app brain "durable compaction"
lastseek status --app brain
```

Each of those commands prints one JSON object on stdout. Progress and
diagnostics go to stderr. The app does not name a directory. The index for
`NAME` is `apps/NAME` under the LastSeek home. `NAME` is 1–64 characters of
`[a-z0-9_-]`. LastSeek owns that directory. A caller's `LASTDB_APP_DATA` does
not move it.

The LastSeek home is one directory for each LastDB node and each database, so
two nodes on one machine, or two databases on one node, never share an index:

1. `$LASTSEEK_HOME`, when set.
2. `~/.lastseek`, for the default LastDB home (`~/.lastdb`).
3. `~/.lastseek/nodes/KEY`, for any other LastDB home (`LASTDB_HOME`), such as
   a `lastdb dev` session. `KEY` comes from that home's path. The file
   `lastdb-home` in the directory holds the path, so the directory of a node
   that is gone can be found and removed.

A launch bound to another database (`lastdb --db DATABASE app run ...`, which
is how an organization database is reached) adds `databases/ID` to that
directory, where `ID` is the database's id. The index of `brain` in such a
database is `~/.lastseek/databases/ID/apps/brain`. LastSeek reads the id from
its own launch: the launcher names the database's data folder,
`databases/ID` under LastSeek's install data folder, in `LASTDB_APP_DATA`. Each
database needs its own `index` once. The background follower follows the
node's own database; a search in another database catches up on its own.

`index` returns immediately. It prints `state` `ready` when the published
index is already exactly that schema set and does not need a rebuild, and it
builds nothing. It prints `state` `building` when a build is already running,
or when it just started one in the background. `--wait` runs that build in
the foreground and exits non-zero when the build fails. `search` answers from
a ready index after catching up from the LastDB changes list. It does not
start a first build: an index that is not ready prints `index_not_ready` and
exits 3. `status` reports `absent`, `building`, `ready`, `failed`, or
`rebuild_required`, and exits 0 for every state. A published index is not
reported `failed` when a later build fails or its process dies: it stays
`ready`, or `rebuild_required` when the index itself needs a new build. The
follower starts a needed rebuild again, one minute after the first attempt
and then at doubling intervals up to one hour.

`lastseek status` without `--app` describes the older `--home` store. Without
`--home` it also lists every app index in `apps`, so an empty older store does
not read as "nothing is indexed".

The older commands still work and still take `--home`. `query` reads the
index in that directory. It does not pick a different directory because the
schema names start with `brain/`.

```sh
lastseek rebuild --home DIR --schema brain/Design --schema brain/Decision
```

The proposed 0.8.0 release targets app API 6 with the 7.8.0 Rust SDK.

LastSeek lists each schema's primary keys with a `kind: "key_list"` `POST /app/v6/read`
that names no key, reads the current records with `POST /app/v6/read` (up to 64
keys at a time), and catches up on `POST /app/v6/x/changes`. The key list is
needed because the changes list keeps only its newest 250,000 entries. It
builds the replacement separately and publishes the vectors and the changes
position (`through`, plus the list `id`) together. The existing
`lastseek drain` command then follows that position, including updates and
deletions. A changed list `id` voids the position. A gap, or a changed `id`,
starts a replacement index while LastDB stays online. A socket failure can be
retried from the same checkpoint. `lastseek status` reports the list id,
resumed restarts and completed gap rebuilds for the online store. `search`
does not rebuild inside the command: a gap starts the same background `index`
and the answer comes from the index already published, with `stale` set,
provided current full schema metadata confirms the same projection policy.
A changed policy starts a rebuild and refuses the old projection. Unavailable
or incomplete metadata also refuses the search; stale results never bypass a
policy check. The older `query` command checks current policy for online indexes
too; an explicitly supplied offline corpus retains its supplied policy.

As a restricted app, LastSeek can read only the schemas on `access.read` in
`lastdb-app.json`. A request for any other schema is refused by LastDB.
Full metadata uses `POST /app/v6/x/databases` with `action: "schemas"` and
`include_full: true`, through those same read grants. LastSeek does not request
the `databases` administration extension. Installation runs this actual request
on the restricted app socket: a node without scoped schema metadata support
refuses the probe, so the candidate cannot activate. App API version1 alone
does not establish support for this permission behavior.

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
(the `schemas` action of the app API, through `lastdb_app_client`). Refresh it with
`lastseek schema-table`; it caches to `schema-table.json` under the LastSeek
home.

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
no rows yet", live, on two apps' own corpora — `--schema Card`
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
DEFAULT `status` verb, because other apps' search clients call
`lastseek status` to decide whether search is up — so every search query was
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

**The node catalog's old `record_count` was not a denominator.** It counted rows in the
partition, which includes every superseded version of every row. Dividing by it
reported `Reference` at 63% when the owning app's own count is 1,788 and LastSeek holds
1,788 — 100%. On `Milestone` the catalog says 415 rows for 67 milestones. The
ratio was `live / (live + history)`, which cannot reach the floor and falls as
the corpus ages.

LastDB has no scan and no count, and app API 3 removed `record_count` from the
schema list. Coverage never divided by it, so since 0.6.0 the report carries no
`partition_rows`, `partition_rows_note` or `uncounted_schemas`; it says
`source_record_counts: "not_reported"` instead. LastSeek does not page a
schema's keys to count it: no rating uses that number. Every schema the catalog
lists is reported, `not_tracked` when no app declared a live count.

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
nobody wants searchable, such as event logs and request rollups of
5,000 to 12,000 rows each. A signal that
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
`files`, `records`, `tombstones`, and `compacted`. Online stores also report
`applied_through` from the change-feed checkpoint. These metrics do not scan
LastDB or write to it.

## Ingest: change feed and key listing

LastDB is Dynamo-shaped: point get, range under one hash, no table scan of
arbitrary schemas. A first online index still needs every primary key of the
schemas the caller named: `index` / `rebuild` page those keys with a
`kind: "key_list"` `POST /app/v6/read`, hydrate records, then follow
`POST /app/v6/x/changes`. There is no file inbox: LastDB removed the Search outbox
sink (EdgeVector/lastdb#1754).

```bash
lastseek index --app NAME --schema S   # keys_only listing + change-feed catch-up
lastseek drain                         # online change feed
lastseek add < records.jsonl           # an app feeding its own corpus
```

Online `drain` follows `POST /app/v6/x/changes`. It is **bounded** (`--max-files`,
default 2000) and reports `remaining`, because an unbounded catch-up can take
the machine down. A changed list id or a feed gap rebuilds the index.

Online indexing reads the actual full `field_classifications` metadata. A
`secret`, `no_index` or `no-index` classification excludes that field from text,
including when another classification would otherwise include it. Nonempty
classifications otherwise require `word`; `metadata` alone is excluded.
Unclassified fields retain the existing default behavior. Missing and malformed policy
metadata are different: a full schema may omit an empty classification map,
but an invalid map or a missing requested schema refuses indexing.

Legacy/offline input can still supply `searchable_fields`: absence leaves the
field choice unspecified; an empty list indexes nothing and retires old copies
when the record is replayed. Current LastDB schemas do not emit that property;
it is not an online schema configuration option. Online policy changes require
a replacement generation before queries can use the index again.

## Coverage status reads LastDB, by design

`lastseek status` compares vectors held with source records available for each
schema and reports `state: healthy|degraded`. The default healthy floor is 95%;
override it with `--coverage-floor` only when an operator deliberately wants a
different policy. The schema list comes from the `schemas` action of the app API over the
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
2. `models/bge-small-en-v1.5` in LastSeek's install data folder, when the
   launcher set it and the directory holds `model.onnx`. That folder is
   `$LASTDB_APP_DATA`, or the folder above `databases/ID` on a launch bound to
   another database, so every database uses the one installed model.
3. `~/.lastseek/models/bge-small-en-v1.5`, when app data is unset and the
   directory holds `model.onnx`.
4. `share/lastseek/models/bge-small-en-v1.5` next to the installed binary
   (the Homebrew location).

When `LASTDB_APP_DATA` is set, the older index, changes cursor, schema table
and declared counts default to that directory. Without it, they stay under
the LastSeek home. App indexes always follow the LastSeek home.

The public binaries are licensed under Apache-2.0 (see `LICENSE`). Bundled
third-party code is listed in `THIRD_PARTY_NOTICES`. The source is public under the same license.

### Fetching the bge-small-en-v1.5 weights

The native registry package includes five SHA256-pinned files from
`Xenova/bge-small-en-v1.5`. Preparation asks the binary for its runtime-selected
directory and copies only missing files from the verified package. Source
installs use the same pins and the retained public LastSeek model release,
without GitHub credentials. Installation does not contact Hugging Face.
Files are staged privately, verified, then published without replacing existing
files. A different existing file is preserved and reported as an error. The
probe checks the same files and actually loads the model. Index directories
and source records are untouched by provisioning.

An explicit `LASTSEEK_MODEL_DIR` remains authoritative. To prepare an operator
selected directory from a source checkout, use the same pinned provisioner:

```bash
python3 scripts/prepare-models.py --directory /absolute/path/to/models/bge-small-en-v1.5
python3 scripts/prepare-models.py --check
```

## Usage

```bash
lastseek index  --app brain --schema brain/Design --schema brain/Decision
lastseek search --app brain "write amplification" --k 5
lastseek status --app brain
lastseek schema-table                                    # refresh the node catalog table
lastseek status                                          # older store report
lastseek query "write amplification" --k 5 --schema Concept
lastseek drain                                           # change feed -> index
lastseek add < records.jsonl                             # an app's own corpus
lastseek compact                                         # fold the log into the slab
```

A cold `lastseek query` — fork, load the model, map the index, embed, score,
print — is **~100 ms**. That is why there is no resident daemon: the reason to
keep a search process warm was the predecessor's multi-second Node +
transformers.js startup, and `ort` does not have it.

## Development

```bash
bash scripts/ci.sh
```

The tests are deleted (2026-10-09). The gate runs `cargo fmt`, `cargo clippy
--lib --bins`, and a build.

The source check uses default features. The required node job separately
builds the feature-complete neural program in CI, prepares its default model,
and runs the manifest probe and ordinary app operations on a generated node.
Model and ONNX Runtime downloads are explicit in that job.

### Artifact release

The installable binary is produced by the `publish` job of
`.github/workflows/ci-required.yml` on every push to `main`, after
`ci-required` is green. The job runs `scripts/artifact-release.sh` on a macOS
runner (`cargo build --locked --release --features neural`) through the
registry package workflow. The package is described by
`scripts/artifact-package.json` and contains `dist/lastseek`, the pinned model
files under `dist/models/`, `lastseek.app.json`, `LICENSE`,
`THIRD_PARTY_NOTICES`, and `MODEL_LICENSE.txt`. Native preparation prefers the verified
exact-source CI package, with a locked source-build fallback. The native
command link launches LastSeek through its restricted LastDB context. The build fetches the
ONNX Runtime binaries and includes the pinned model weights. Installation
provisions them as persistent local host state using the runtime resolver.

`publish-models.yml` is a main-only on-demand publisher for the retained model
bundle. It acquires upstream files only when that pinned resource release is
absent, verifies every digest, and includes the model license. An existing
release is verified through its public URL and never overwritten. A model or
tokenizer change requires new pins and a distinct resource tag.

Dispatch `product-gates.yml` to refresh current-app evidence on both channels.
Inspect each product command, including the advisory stable command. A wait
gives no evidence of compatibility. Pass `candidate=true` to include the upgrade.

LastSeek 0.8.0 qualifies the real 0.3.5 package against LastDB 0.23.104
with its original SDK generation. Two isolated CI owners share the local
search index. The 0.24.0 one-time move tool copies generated records to
a fresh home and verifies them. The new owner re-signs them. Compare
keys and content digests after the move, owner restart and policy rebuild.
Use `historical=true` in `product-gates.yml` to repeat this move on both
channels independently of the next release. Candidate takes precedence
if both inputs are set. Neither mode accepts a stable-only refresh.
The [immutable archive](https://github.com/EdgeVector/lastseek/releases/tag/historical-0.3.5)
contains the original ZIP from main run 47384489901, artifact 15865477101.
Verify its pinned digest, embedded run, source tree and bundle members.
Missing or changed bytes fail qualification even after Actions retention ends.

For the 0.8.0 candidate, a separate home installs signed stable 0.8.0 and checks
its source receipt, trust, default model, indexing and query. This qualifies
the baseline for the next distinct API 6 release. It cannot count as an upgrade.

Release qualification uses the existing `ci-required` workflow's explicit
`phase=candidate` dispatch for the preserved old-source upgrade, same-owner
reopen and real classification-maintenance episode. Ordinary current-app
operations remain required on every PR and main push. They run on the newest
LastDB nightly, which is the gate, and on the newest stable LastDB release,
which is advisory for merging. The capture records the baseline identity,
archive URL and checksum outside Git. Review the source-record digests,
revisions, refusal/rebuild outputs and owned cleanup manually. Public search
returns keys and scores, so it does not provide direct snippet evidence.

Candidate CI holds next publication. After accepted-source qualification and
DEV next publication, dispatch `phase=signed-dev` with `expected_app_sha` set
to that run's full accepted main SHA. The separate `lastseek-signed-dev-install`
job installs the actual signed DEV listing into a fresh generated home, using
the default model path and restricted probe. Its success in that exact
source-matched CI run gates the normal next publisher. Stable promotion
remains an explicit operator action after manual evidence review.
For an already released Homebrew version, dispatch `publish-app.yml` with
`promote_stable=true`; its shared promotion job qualifies the accepted next
source against the released Homebrew package before signing stable. The
default remains next-only. `promote-candidate.yml` is for an attested pending
Homebrew release.
