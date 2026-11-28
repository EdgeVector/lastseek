#!/usr/bin/env bash
# Publish this clean checkout to PROD next via lastdb app publish.
# Requires: lastdb on PATH, LASTDB_HOME with a running node that holds Brain's
# schemas, EXEMEM_DEV_API_KEY, and LASTDB_DEVELOPER_KEY_BASE64 (Ed25519 seed,
# base64) whose public key matches the current PROD next lastseek publisher_key.
set -euo pipefail

ROOT="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd -P)"
cd "$ROOT"

if [[ -z "${EXEMEM_DEV_API_KEY:-}" && -n "${LASTDB_API_KEY:-}" ]]; then
  EXEMEM_DEV_API_KEY="$LASTDB_API_KEY"
fi
: "${EXEMEM_DEV_API_KEY:?EXEMEM_DEV_API_KEY (or LASTDB_API_KEY) is required}"
: "${LASTDB_DEVELOPER_KEY_BASE64:?LASTDB_DEVELOPER_KEY_BASE64 is required}"
: "${LASTDB_HOME:?LASTDB_HOME is required}"

if [[ -n "$(git status --porcelain)" ]]; then
  echo "publish requires a clean git checkout" >&2
  exit 1
fi

EXPECTED_PUBLISHER="$(
  python3 - <<'PY'
import json, urllib.request
url = "https://lastdb-app-registry-prod-152335099025.s3.us-east-1.amazonaws.com/v1/lists/next/api/1.json"
with urllib.request.urlopen(url, timeout=30) as response:
    doc = json.load(response)
row = next(a for a in doc["apps"] if a["app_id"] == "lastseek")
print(row["publisher_key"])
PY
)"

KEY_FILE="$(mktemp "${TMPDIR:-/tmp}/lastseek-publisher.XXXXXX")"
cleanup() { rm -f "$KEY_FILE"; }
trap cleanup EXIT
umask 077
printf '%s\n' "$LASTDB_DEVELOPER_KEY_BASE64" >"$KEY_FILE"
chmod 600 "$KEY_FILE"

ACTUAL_PUBLISHER="$(
  python3 - "$KEY_FILE" <<'PY'
import base64, sys
from pathlib import Path
raw = Path(sys.argv[1]).read_text().strip()
seed = base64.b64decode(raw, validate=True)
if len(seed) != 32:
    raise SystemExit("publisher key must be a 32-byte Ed25519 seed")
try:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
except ImportError as exc:
    raise SystemExit("cryptography is required to verify the publisher key") from exc
public = Ed25519PrivateKey.from_private_bytes(seed).public_key().public_bytes_raw()
print(base64.b64encode(public).decode())
PY
)"

if [[ "$ACTUAL_PUBLISHER" != "$EXPECTED_PUBLISHER" ]]; then
  echo "publisher key does not match PROD next lastseek publisher_key" >&2
  echo "expected ${EXPECTED_PUBLISHER:0:16}… actual ${ACTUAL_PUBLISHER:0:16}…" >&2
  exit 1
fi

lastdb --data-dir "$LASTDB_HOME" app install brain --channel next --accept-install
lastdb --data-dir "$LASTDB_HOME" app publish \
  --manifest "$ROOT/lastdb-app.json" \
  --channel next \
  --env prod \
  --key-file "$KEY_FILE" \
  --json
