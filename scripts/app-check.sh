#!/usr/bin/env bash
# Ordinary native LastSeek operations on the workflow's generated node. Retain
# real output for manual review; successful commands do not qualify preservation.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ "${GITHUB_ACTIONS:-}" != "true" ] || [ "${LASTDB_APP:-}" != "lastseek" ]; then
  echo "operation capture requires CI and the native LastSeek app context" >&2
  exit 1
fi
: "${LASTSEEK_BIN:?set LASTSEEK_BIN}"
output="${LASTSEEK_OPERATION_CAPTURE:?set the runner-temporary capture directory}"
case "$output" in
  "$RUNNER_TEMP"/*) ;;
  *) echo "operation capture must stay under RUNNER_TEMP" >&2; exit 1 ;;
esac
mkdir -p "$output"
printf 'source=%s\nrun=%s\nattempt=%s\n' "$GITHUB_SHA" "$GITHUB_RUN_ID" "$GITHUB_RUN_ATTEMPT" > "$output/context.txt"
nonce="${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
written_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
# Isolate index state in this owned app folder. Model selection keeps the native
# installer's default app-data path; no model-directory override is supplied.
export LASTSEEK_HOME="$LASTDB_APP_DATA/ci-index-$nonce"
export LASTSEEK_EMBEDDER=bge
unset LASTSEEK_MODEL_DIR

capture() {
  local label="$1"
  shift
  "$@" >"$output/$label.stdout" 2>"$output/$label.stderr"
  echo "Captured operation: $label"
}
owner() { env -u LASTDB_APP -u LASTDB_SOCKET_PATH "$@"; }
put() {
  local schema="$1" key="$2" title="$3" text="$4" label="$5"
  jq -n --arg schema "$schema" --arg key "$key" --arg title "$title" --arg text "$text" --arg written_at "$written_at" '{
    type: "mutation", schema: $schema, mutation_type: "create",
    key_value: {hash: $key}, expected: {type: "absent"},
    record: {knowledge_record_slug: $key, knowledge_record_title: $title,
             knowledge_record_markdown: $text, knowledge_record_status: "active",
             knowledge_record_tag_labels: [],
             knowledge_record_created_at: $written_at,
             knowledge_record_updated_at: $written_at}}' > "$output/$label.request.json"
  capture "$label" owner lastdb mutate --request-file "$output/$label.request.json"
}

capture version "$LASTSEEK_BIN" --version
capture model-location "$LASTSEEK_BIN" --registry-model-dir
capture restricted-model-and-metadata "$LASTSEEK_BIN" --registry-probe
# These are the real Brain schemas declared by this app's manifest. The node's
# owner creates the source records; LastSeek's app grant remains read-only.
put brain/Design "ci-design-$nonce" "Review interrupted delivery" "Resume the delivery workflow after its interrupted handoff." source-design
put brain/Task "ci-task-$nonce" "Review archive handoff" "Record the remaining archive delivery work." source-task
capture schema-table "$LASTSEEK_BIN" schema-table --table "$output/schema-table.json"
capture index "$LASTSEEK_BIN" index --app brain --schema brain/Design --wait
capture status "$LASTSEEK_BIN" status --app brain
capture search "$LASTSEEK_BIN" search --app brain --schema brain/Design --k 5 "resume an interrupted delivery workflow"
capture status-repeated "$LASTSEEK_BIN" status --app brain
capture source-readback owner lastdb get brain/Design --key-hash "ci-design-$nonce" --json

echo "Native operation captures completed; inspect results before qualifying behavior."
