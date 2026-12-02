#!/usr/bin/env bash
# The real check of LastSeek on a LastDB node: write records, then run the app's
# own commands (index, status, search, schema-table) and compare what they print.
#
# Run it as the installed app, from the repository root:
#   lastdb dev exec --as-app lastseek owner -- bash scripts/app-check.sh
# `lastdb dev` sets LASTDB_APP, LASTDB_SOCKET_PATH (the app socket) and
# LASTDB_HOME (the owner node). LastSeek finds its node through them. The records
# go in through `lastdb mutate`, the node's own write command. The caller sets:
#   LASTSEEK_BIN        the feature-complete lastseek program
#   LASTSEEK_MODEL_DIR  the directory of the bge-small-en-v1.5 files
set -euo pipefail

: "${LASTSEEK_BIN:?set LASTSEEK_BIN}"
: "${LASTSEEK_MODEL_DIR:?set LASTSEEK_MODEL_DIR}"
named="brain/Design"
unnamed="brain/Task"
app="seek-ci"
scratch="$(mktemp -d "${TMPDIR:-/tmp}/lastseek-check.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
export LASTSEEK_HOME="$scratch/home"
export LASTSEEK_EMBEDDER=bge
mkdir -p "$LASTSEEK_HOME"

fail() { echo "lastseek check failed: $*" >&2; exit 1; }

expect() { # expect NAME ACTUAL WANTED
  [ "$2" = "$3" ] || fail "$1: wanted '$3', got '$2'"
  echo "ok  $1: $2"
}

# The owner of the node writes the records: the app has no write grant on brain/*.
# Without the app variables the `lastdb` command uses LASTDB_HOME, the owner node.
owner() { env -u LASTDB_APP -u LASTDB_SOCKET_PATH "$@"; }

seek() { "$LASTSEEK_BIN" "$@"; }

put() { # put SCHEMA KEY TITLE TEXT   (create)
  jq -n --arg schema "$1" --arg key "$2" --arg title "$3" --arg text "$4" '{
    type: "mutation", schema: $schema, mutation_type: "create",
    key_value: {hash: $key}, expected: {type: "absent"},
    record: {knowledge_record_slug: $key, knowledge_record_title: $title,
             knowledge_record_markdown: $text, knowledge_record_status: "active",
             knowledge_record_tag_labels: [],
             knowledge_record_created_at: "2026-12-02T00:00:00Z",
             knowledge_record_updated_at: "2026-12-02T00:00:00Z"}}' > "$scratch/mutation.json"
  owner lastdb mutate --request-file "$scratch/mutation.json" > "$scratch/mutation.out"
}

revision() { # revision SCHEMA KEY
  owner lastdb get "$1" --key-hash "$2" --json > "$scratch/get.json"
  jq -r '.results[0].revision' "$scratch/get.json"
}

edit() { # edit SCHEMA KEY TITLE TEXT   (replace at the current revision)
  local rev
  rev="$(revision "$1" "$2")"
  jq -n --arg schema "$1" --arg key "$2" --arg title "$3" --arg text "$4" --arg rev "$rev" '{
    type: "mutation", schema: $schema, mutation_type: "replace",
    key_value: {hash: $key}, expected: {type: "revision", revision: $rev},
    record: {knowledge_record_slug: $key, knowledge_record_title: $title,
             knowledge_record_markdown: $text, knowledge_record_status: "active",
             knowledge_record_tag_labels: [],
             knowledge_record_created_at: "2026-12-02T00:00:00Z",
             knowledge_record_updated_at: "2026-12-02T01:00:00Z"}}' > "$scratch/mutation.json"
  owner lastdb mutate --request-file "$scratch/mutation.json" > "$scratch/mutation.out"
}

remove() { # remove SCHEMA KEY
  local rev
  rev="$(revision "$1" "$2")"
  jq -n --arg schema "$1" --arg key "$2" --arg rev "$rev" '{
    type: "mutation", schema: $schema, mutation_type: "delete",
    key_value: {hash: $key}, expected: {type: "revision", revision: $rev}, record: {}}' > "$scratch/mutation.json"
  owner lastdb mutate --request-file "$scratch/mutation.json" > "$scratch/mutation.out"
}

first_hit() { # first_hit QUERY -> key of the best hit, then every key
  seek search --app "$app" "$1" --schema "$named" --k 5 > "$scratch/search.json"
  jq -r '[.results[].key_hash] | join(",")' "$scratch/search.json"
}

wait_ready() {
  local state=""
  for _ in $(seq 1 300); do
    seek status --app "$app" > "$scratch/status.json"
    state="$(jq -r '.state' "$scratch/status.json")"
    [ "$state" = "ready" ] && return 0
    case "$state" in building | failed) ;; *) fail "status left the build path: $(cat "$scratch/status.json")" ;; esac
    sleep 2
  done
  fail "status did not reach ready: $(cat "$scratch/status.json")"
}

put "$named" tides "Tide tables" "High and low tide times for the harbour, with the phase of the moon."
put "$named" bread "Sourdough loaf" "Feed the starter with flour and water, let the dough rise overnight, then bake the loaf."
put "$named" bike "Bicycle repair" "Patch the puncture, replace the inner tube and pump up the tyre."
put "$unnamed" vault "Sourdough loaf" "Bake the loaf of bread from the sourdough starter."

# An app that was never indexed answers index_not_ready and makes no directory.
set +e
seek search --app never "how do I bake bread" > "$scratch/never.json" 2> "$scratch/never.err"
never_rc=$?
set -e
expect "search before any index: exit code" "$never_rc" "3"
expect "search before any index: code" "$(jq -r '.code' "$scratch/never.json")" "index_not_ready"
expect "search before any index: no directory" "$([ -e "$LASTSEEK_HOME/apps/never" ] && echo made || echo none)" "none"

# index returns at once with building, then status reaches ready.
seek index --app "$app" --schema "$named" > "$scratch/index.json"
expect "index: ok" "$(jq -r '.ok' "$scratch/index.json")" "true"
expect "index: state" "$(jq -r '.state' "$scratch/index.json")" "building"
wait_ready
expect "status: records" "$(jq -r '.records' "$scratch/status.json")" "3"
expect "status: schemas" "$(jq -c '.schemas' "$scratch/status.json")" "[\"$named\"]"
[ -n "$(jq -r '.applied_through // empty' "$scratch/status.json")" ] || fail "a ready index names no applied_through"

# The same schemas again rebuild nothing.
state_file="$LASTSEEK_HOME/apps/$app/index-state.json"
before_state="$(shasum -a 256 "$state_file")"
before_log="$(wc -c < "$LASTSEEK_HOME/apps/$app/index.log")"
seek index --app "$app" --schema "$named" > "$scratch/index2.json"
expect "second index: state" "$(jq -r '.state' "$scratch/index2.json")" "ready"
expect "second index: index-state.json unchanged" "$(shasum -a 256 "$state_file")" "$before_state"
expect "second index: index.log unchanged" "$(wc -c < "$LASTSEEK_HOME/apps/$app/index.log")" "$before_log"

# Search ranks by meaning and keeps a schema nobody named out.
hits="$(first_hit "how do I bake bread at home")"
expect "search: bread first" "${hits%%,*}" "bread"
case ",$hits," in *,vault,*) fail "a record of a schema nobody named is in the index" ;; esac
hits="$(first_hit "fix a flat tyre on my bike")"
expect "search: bike first" "${hits%%,*}" "bike"

# A create, a replace and a delete reach the index through the changes list.
put "$named" kite "Kite flying" "Launch the kite into a steady wind on the beach and let out the string."
edit "$named" bike "Telescope" "Point the telescope at Saturn on a clear night to see its rings."
remove "$named" tides
hits="$(first_hit "flying a kite in the wind")"
expect "search after create: kite first" "${hits%%,*}" "kite"
hits="$(first_hit "looking at planets through a telescope")"
expect "search after replace: bike first" "${hits%%,*}" "bike"
hits="$(first_hit "tide times at the harbour")"
case ",$hits," in *,tides,*) fail "a deleted record still answers a search" ;; esac
echo "ok  search after delete: tides is gone"
wait_ready
expect "status after changes: records" "$(jq -r '.records' "$scratch/status.json")" "3"

# schema-table and status --coverage are operator commands. They read the node
# catalog, and the app grant does not include the `databases` extension, so an
# operator runs them as the owner (the app variables unset): LastSeek then finds
# the owner socket of LASTDB_HOME by itself.
owner "$LASTSEEK_BIN" schema-table --table "$scratch/table.json" > "$scratch/schema-table.out"
expect "schema-table: knows the named schema" \
  "$(jq -r --arg n "$named" '.by_name | has($n)' "$scratch/table.json")" "true"
owner "$LASTSEEK_BIN" status --home "$LASTSEEK_HOME/apps/$app" --table "$scratch/table.json" --coverage > "$scratch/coverage.json"
expect "status --coverage: catalog read" "$(jq -r '.coverage.error // "none"' "$scratch/coverage.json")" "none"

echo "lastseek check passed"
