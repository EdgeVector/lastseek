#!/usr/bin/env bash
# Required status gate for LastSeek (GitHub ci-required calls this script).
set -euo pipefail
cd "$(dirname "$0")/.."

python3 scripts/check-app-versioning.py

# The GitHub runner image does not put rustup's user-local toolchain on PATH.
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
command -v cargo >/dev/null

test -f .github/workflows/ci-required.yml

# Product boundary: LastSeek runs outside Mini and stores nothing durable that
# LastDB owns. These greps fail loudly if that framing is edited away.
grep -q "https://github.com/EdgeVector/lastseek" README.md
grep -q "outside Mini" README.md
grep -q "local-only and regenerable" README.md
grep -q "not CloudSync product data" README.md

# LastSeek must not vendor LastDB's storage layer — it is a separate plane.
test ! -d vendor/laststore

# Mirror the read-only grants and each field's alternate or sorted key.
# The release version must match Cargo.toml.
jq -e --arg version "$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)" '
  def newest: {"alternate_key": {"order_by": [{"field": "knowledge_record_updated_at", "order": "largest_first"}]}};
  def recent: {"knowledge_record_updated_at": {"sorted": "largest_first"}, "knowledge_record_status": newest};
  def marks: .fields | map_values(select(has("key")) | .key);
  .app_api_version == 6
  and (.schemas | all(has("field_keys") == false and (.fields | type == "object" and length > 0
        and all(.type != null and (.description | type == "string")))))
  and .app_id == "lastseek" and .version == $version
  and (.dependencies == {})
  and (.access.write == [])
  and (.access.extensions == ["changes"])
  and (.schemas | all(.record_keys == {"primary": {"kind": "hash"}}))
  and ((.schemas | map(.name) | sort) == (.access.read | sort))
  and (.schemas | map(select(.name != "brain/BrainAttachmentIndex" and .name != "brain/Task") | marks == recent) | all)
  and (.schemas[] | select(.name == "brain/Task") | marks == (recent + {"parent_design_slug": newest}))
  and (.schemas[] | select(.name == "brain/BrainAttachmentIndex") | marks == {})
' lastdb-app.json >/dev/null || {
  echo "lastdb-app.json: wrong version, dependencies, read-only grant, named alternate key, or brain marked fields" >&2
  exit 1
}

bash -n scripts/ci.sh
bash -n scripts/artifact-release.sh

# The binary package must advertise the install manifest's API.
jq -e --slurpfile manifest lastdb-app.json '
  .app_id == $manifest[0].app_id and .app_api_version == $manifest[0].app_api_version
' lastseek.app.json >/dev/null

# The feature-complete binary is built only by the separate `publish` job of
# ci-required.yml (macOS runner). That job
# reads scripts/artifact-package.json. A context key would drop the entry, so this
# gate proves the one darwin-arm64 package is present and has no context.
jq -e '
  [.artifacts[]
    | select(
        .app == "lastseek"
        and .platform == "darwin-arm64"
        and (has("context") | not)
        and .paths == ["dist/lastseek", "dist/models/bge-small-en-v1.5", "lastseek.app.json", "LICENSE", "THIRD_PARTY_NOTICES", "MODEL_LICENSE.txt"]
      )]
  | length == 1
' scripts/artifact-package.json >/dev/null

# Public Homebrew binaries are Apache-2.0 (decision 2026-09-23). The license
# files the release artifact carries must exist and agree with Cargo.toml.
grep -qx 'license = "Apache-2.0"' Cargo.toml
grep -q 'Apache License' LICENSE
grep -q 'Version 2.0, January 2004' LICENSE
grep -q 'ONNX Runtime' THIRD_PARTY_NOTICES
grep -q 'fastembed' THIRD_PARTY_NOTICES
grep -q 'Install with Homebrew' README.md
if grep -qE '^[[:space:]]*(bash[[:space:]]+)?scripts/artifact-release\.sh([[:space:]]|$)' scripts/ci.sh; then
  echo "ci-required must not invoke the artifact-release context" >&2
  exit 1
fi

# The gate builds an explicit feature set, NOT --all-features.
#
# --all-features turns on `neural`, and that broke this gate two ways at once:
#
#   1. It downloads. The vendored fastembed dep enables `ort-download-binaries`,
#      so building `neural` fetches ONNX Runtime binaries at BUILD time. The
#      gate's own contract — stated in Cargo.toml and README — is that CI links
#      no inference runtime and fetches no weights. --all-features contradicted
#      the thing it was supposed to protect.
#   2. It is slow. Compiling ort and the vendored fastembed graph in release
#      takes about 11.5 minutes. That work belongs to the publish job, not
#      the required gate.
#
# Keep `neural` out of the required gate. The tests are deleted (2026-10-09), so
# the gate runs fmt, clippy and a build with default features.

# Guard the reason above against a well-meaning re-broadening.
if grep -qE '^[[:space:]]*cargo (clippy|build).*--all-features' scripts/ci.sh; then
  echo "ci-required must not build all features" >&2
  exit 1
fi

cargo fmt --all -- --check
cargo clippy --lib --bins -- -D warnings
cargo build

echo "lastseek ci gate PASSED"
