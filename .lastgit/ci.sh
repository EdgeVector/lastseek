#!/usr/bin/env bash
# Required status gate for LastSeek (GitHub ci-required calls this script).
set -euo pipefail
cd "$(dirname "$0")/.."

python3 scripts/check-app-versioning.py

# The GitHub runner image does not put rustup's user-local toolchain on PATH.
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
command -v cargo >/dev/null

test "$(head -n 1 .last-stack/pr-venue)" = "github"
test -f .github/workflows/ci-required.yml

# Product boundary: LastSeek runs outside Mini and stores nothing durable that
# LastDB owns. These greps fail loudly if that framing is edited away.
grep -q "https://github.com/EdgeVector/lastseek" README.md
grep -q "outside Mini" README.md
grep -q "local-only and regenerable" README.md
grep -q "not CloudSync product data" README.md

# LastSeek must not vendor LastDB's storage layer — it is a separate plane.
test ! -d vendor/laststore

# The brain/* schema entries are brain's own definitions (lastdb-app.json of
# EdgeVector/brain). They name no alternate key and carry brain's marked fields,
# so a lastseek install never posts the old named keys back. The version must
# match Cargo.toml.
jq -e --arg version "$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)" '
  def newest: {"alternate_key": {"order_by": [{"field": "knowledge_record_updated_at", "order": "largest_first"}]}};
  def recent: {"knowledge_record_updated_at": {"sorted": "largest_first"}, "knowledge_record_status": newest};
  .app_id == "lastseek" and .version == $version
  and (.dependencies == {})
  and (.access.write == [])
  and (.access.extensions == ["changes"])
  and (.schemas | all(.record_keys.alternates == {}))
  and ((.schemas | map(.name) | sort) == (.access.read | sort))
  and (.schemas | map(select(.name != "brain/BrainAttachmentIndex" and .name != "brain/Task") | .field_keys == recent) | all)
  and (.schemas[] | select(.name == "brain/Task") | .field_keys == (recent + {"parent_design_slug": newest}))
  and (.schemas[] | select(.name == "brain/BrainAttachmentIndex") | has("field_keys") | not)
' lastdb-app.json >/dev/null || {
  echo "lastdb-app.json: wrong version, dependencies, read-only grant, named alternate key, or brain marked fields" >&2
  exit 1
}

bash -n .lastgit/ci.sh
bash -n .lastgit/artifact-release.sh

# The feature-complete binary is built only by the separate `publish` job of
# ci-required.yml (macOS runner, last-stack registry-app-package). That job
# reads .last-stack/package.json. A context key would drop the entry, so this
# gate proves the one darwin-arm64 package is present and has no context.
jq -e '
  [.artifacts[]
    | select(
        .app == "lastseek"
        and .platform == "darwin-arm64"
        and (has("context") | not)
        and .paths == ["dist/lastseek", "lastseek.app.json", "LICENSE", "THIRD_PARTY_NOTICES"]
      )]
  | length == 1
' .last-stack/package.json >/dev/null

# Public Homebrew binaries are Apache-2.0 (decision 2026-09-23). The license
# files the release artifact carries must exist and agree with Cargo.toml.
grep -qx 'license = "Apache-2.0"' Cargo.toml
grep -q 'Apache License' LICENSE
grep -q 'Version 2.0, January 2004' LICENSE
grep -q 'ONNX Runtime' THIRD_PARTY_NOTICES
grep -q 'fastembed' THIRD_PARTY_NOTICES
grep -q 'Install with Homebrew' README.md
if grep -qE '^[[:space:]]*(bash[[:space:]]+)?\.lastgit/artifact-release\.sh([[:space:]]|$)' .lastgit/ci.sh; then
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
if grep -qE '^[[:space:]]*cargo (clippy|build).*--all-features' .lastgit/ci.sh; then
  echo "ci-required must not build all features" >&2
  exit 1
fi

cargo fmt --all -- --check
cargo clippy --lib --bins -- -D warnings
cargo build

echo "lastseek ci gate PASSED"
