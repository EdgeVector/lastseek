#!/usr/bin/env bash
# Explicit CI cache placement uses the same pinned provisioner as installation.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 "$root/scripts/prepare-models.py" --directory "${1:?usage: ci-fetch-model.sh DIR}"
