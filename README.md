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

Each of those commands prints one JSON object on stdout. `lastseek --help` lists
the other commands.

Memory-mapped semantic vector search for LastDB. Canonical remote
`https://github.com/EdgeVector/lastseek` (GitHub, public).

LastSeek runs **outside Mini**, so a default `lastdbd` ships no model weights
and no inference runtime. The index is **local-only and regenerable** from
LastDB — it is not CloudSync product data, and losing it costs a rebuild, not
data.

## Install with Homebrew

On Apple Silicon Macs:

```bash
brew install edgevector/lastdb/lastseek
lastseek --version
```

The formula installs the binary and the bge-small-en-v1.5 model files.

## Development

```bash
bash scripts/ci.sh
```

`scripts/ci.sh` is the source gate. The repo has no tests.

## License

Apache-2.0 (see `LICENSE`). Bundled third-party code is listed in
`THIRD_PARTY_NOTICES`.
