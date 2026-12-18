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

if [ -f "$capture_root/cleanup-unverified" ]; then
  lastdb dev down
  echo 'App builder cleanup is unverified; generated data retained.' >&2
  exit 1
fi
lastdb dev down --delete

phase="${1:-current}"
if [ "$phase" = candidate ] || [ "$phase" = historical ]; then
  upgrade_result=0
  python3 scripts/capture-upgrade.py --phase "$phase" \
    --output-dir "$RUNNER_TEMP/lastdb-captures/lastseek-upgrade" || upgrade_result=$?
  # Before the next release, establish that its real signed baseline works.
  # Success here can never stand in for the prior-release upgrade above.
  if [ "$phase" = candidate ] && [ "$(jq -r '.version' lastdb-app.json)" = 0.8.0 ]; then
    python3 scripts/capture-upgrade.py --phase stable-baseline --output-dir "$RUNNER_TEMP/lastdb-captures/lastseek-stable"
  fi
  exit "$upgrade_result"
fi
