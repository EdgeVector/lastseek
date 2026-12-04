#!/usr/bin/env bash
# Ordinary native app operations; output is retained for manual review.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${LASTSEEK_BIN:?set the prepared feature-complete binary}"
: "${LASTSEEK_OPERATION_CAPTURE:?set a new runner-temporary capture directory}"
exec python3 scripts/capture_native.py \
  --candidate-binary "$LASTSEEK_BIN" \
  --output-dir "$LASTSEEK_OPERATION_CAPTURE"
