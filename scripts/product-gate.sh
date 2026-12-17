#!/usr/bin/env bash
# Product proof on the LastDB channel under test (nightly development, stable release).
set -euo pipefail
cd "$(dirname "$0")/.."
test -n "${LASTDB_BIN:-}"
export PATH="$LASTDB_BIN:$PATH"

# app-lastdb-gates uploads this directory when upload-captures is true.
capture_root="$RUNNER_TEMP/lastdb-captures/lastseek-operations"

lastdb dev up --json
lastdb dev install owner "$PWD"
lastdb dev exec --as-app lastseek owner -- bash scripts/run-manifest-steps.sh prepare probe

export LASTSEEK_BIN="${GITHUB_WORKSPACE}/dist/lastseek"
export LASTSEEK_OPERATION_CAPTURE="$capture_root"
export CAPTURE_SDK_BINARY="${GITHUB_WORKSPACE}/target/release/examples/capture_sdk"
export CAPTURE_LASTDB_TAG="${LASTDB_TAG:-}"
export CAPTURE_LASTDB_VERSION="${LASTDB_VERSION:-}"
export CAPTURE_LASTDB_REVISION="${LASTDB_REVISION:-}"

lastdb dev exec --as-app lastseek owner -- bash scripts/app-check.sh

phase="$(python3 - <<'PY'
import json, os
if os.environ.get("GITHUB_EVENT_NAME") != "workflow_dispatch":
    print("candidate")
    raise SystemExit
path = os.environ.get("GITHUB_EVENT_PATH", "")
try:
    event = json.load(open(path))
except OSError:
    print("candidate")
    raise SystemExit
print((event.get("inputs") or {}).get("phase") or "candidate")
PY
)"
if [ "$phase" = candidate ] && [ "${GITHUB_EVENT_NAME:-}" = workflow_dispatch ]; then
  export GH_TOKEN="${GITHUB_TOKEN:?}"
  python3 scripts/capture-upgrade.py --phase candidate --output-dir "$RUNNER_TEMP/lastdb-captures/lastseek-upgrade"
fi

if [ -f "$capture_root/cleanup-unverified" ]; then
  lastdb dev down
  echo 'App builder cleanup is unverified; generated data retained.' >&2
  exit 1
fi
lastdb dev down --delete
