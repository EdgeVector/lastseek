#!/usr/bin/env bash
# Probe exactly the model and restricted metadata path used at runtime.
set -euo pipefail
cd "$(dirname "$0")/.."
export LASTDB_APP="${LASTDB_APP:-${LASTDB_APP_ID:?missing LastSeek app identity}}"
if [ "$LASTDB_APP" != lastseek ]; then
  printf '%s\n' 'LastSeek probe requires its own app identity' >&2
  exit 1
fi
python3 scripts/prepare-models.py --check
./dist/lastseek --registry-probe
