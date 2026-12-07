#!/usr/bin/env python3
"""Verify the PROD next lastseek listing matches its signed manifest schemas.

Fails closed when:
  - lastseek is missing from the list
  - the listed commit is not this SHA (exact) or does not contain --min-commit
  - access.read does not name exactly the eleven brain/* schemas
  - the manifest at the listed commit lacks any access.read name in schemas[]
  - a listed definition id differs from the brain listing's id for that name
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import urllib.request

CHANNEL = "next"
API = 1
APP = "lastseek"
BRAIN_SCHEMAS = (
    "brain/Agent",
    "brain/BrainAttachmentIndex",
    "brain/Concept",
    "brain/Decision",
    "brain/Design",
    "brain/Preference",
    "brain/Project",
    "brain/Reference",
    "brain/Sop",
    "brain/Spike",
    "brain/Task",
)


def resolve_index_url(explicit_url: str | None) -> str:
    """Resolve the PROD registry index URL without hardcoding account-specific S3 buckets."""
    if explicit_url and explicit_url.strip():
        return explicit_url.strip().rstrip("/")
    env_url = os.environ.get("LASTDB_REGISTRY_INDEX_URL", "").strip()
    if env_url:
        return env_url.rstrip("/")
    lastdb_source = os.environ.get("LASTDB_SOURCE", "").strip()
    if lastdb_source:
        env_path = Path(lastdb_source) / "lastdb_node" / "environments.json"
        if not env_path.is_file():
            raise SystemExit(f"LASTDB_SOURCE environments.json not found: {env_path}")
        env_doc = json.loads(env_path.read_text(encoding="utf-8"))
        prod_url = (
            (env_doc.get("environments") or {}).get("prod") or {}
        ).get("registry_index", "")
        if isinstance(prod_url, str) and prod_url.strip():
            return prod_url.strip().rstrip("/")
        raise SystemExit(
            f"environments.prod.registry_index missing in {env_path}"
        )
    raise SystemExit(
        "Registry index URL required: pass --index-url, set LASTDB_REGISTRY_INDEX_URL, "
        "or set LASTDB_SOURCE to a LastDB checkout with lastdb_node/environments.json"
    )


def fetch_list(index_url: str, channel: str, api: int) -> dict:
    url = f"{index_url}/{channel}/api/{api}.json"
    with urllib.request.urlopen(url, timeout=30) as response:
        raw = response.read(2 * 1024 * 1024 + 1)
    if len(raw) > 2 * 1024 * 1024:
        raise SystemExit("registry list exceeds size bound")
    doc = json.loads(raw)
    if doc.get("channel") != channel or doc.get("api_version") != api:
        raise SystemExit("registry list channel/api mismatch")
    return doc


def entry_for(doc: dict, app_id: str) -> dict:
    matches = [row for row in doc.get("apps", []) if row.get("app_id") == app_id]
    if len(matches) != 1:
        raise SystemExit(f"{app_id} missing or duplicated on the signed list")
    return matches[0]


def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], text=True).strip()


def manifest_at(sha: str) -> dict:
    raw = subprocess.check_output(["git", "show", f"{sha}:lastdb-app.json"])
    return json.loads(raw)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--index-url",
        help="registry index base URL (or set LASTDB_REGISTRY_INDEX_URL or LASTDB_SOURCE)",
    )
    parser.add_argument(
        "--expect-sha",
        help="listed sha must equal this full commit (after a publish of this SHA)",
    )
    parser.add_argument(
        "--min-commit",
        help="listed sha must be this commit or a descendant (git ancestor check)",
    )
    args = parser.parse_args()

    index_url = resolve_index_url(args.index_url)
    listing = fetch_list(index_url, CHANNEL, API)
    lastseek = entry_for(listing, APP)
    brain = entry_for(listing, "brain")
    sha = lastseek.get("sha") or ""
    if len(sha) != 40:
        raise SystemExit(f"listed sha is not a full commit: {sha!r}")

    if args.expect_sha and sha != args.expect_sha:
        raise SystemExit(f"listed sha {sha} != expected {args.expect_sha}")
    if args.min_commit:
        try:
            git("merge-base", "--is-ancestor", args.min_commit, sha)
        except subprocess.CalledProcessError as exc:
            raise SystemExit(
                f"listed sha {sha} does not contain {args.min_commit}"
            ) from exc

    access = lastseek.get("access") or {}
    read = access.get("read")
    if not isinstance(read, dict):
        raise SystemExit("lastseek access.read must be a name→definition map")
    named = tuple(sorted(read))
    if named != BRAIN_SCHEMAS:
        raise SystemExit(
            f"access.read schemas {named} != required {BRAIN_SCHEMAS}"
        )

    brain_read = (brain.get("access") or {}).get("read") or {}
    if not isinstance(brain_read, dict):
        raise SystemExit("brain access.read missing on the same list")
    for name, definition_id in read.items():
        brain_id = brain_read.get(name)
        if brain_id != definition_id:
            raise SystemExit(
                f"{name}: listing id {definition_id} != brain listing id {brain_id}"
            )

    manifest = manifest_at(sha)
    declared = {
        row.get("name")
        for row in (manifest.get("schemas") or [])
        if isinstance(row, dict)
    }
    missing = [name for name in BRAIN_SCHEMAS if name not in declared]
    if missing:
        raise SystemExit(
            f"manifest at {sha} is missing schemas declarations for: {missing}"
        )
    access_names = manifest.get("access", {}).get("read")
    if not isinstance(access_names, list) or set(access_names) != set(BRAIN_SCHEMAS):
        raise SystemExit(
            f"manifest access.read at {sha} must name the eleven brain schemas"
        )

    print(
        json.dumps(
            {
                "ok": True,
                "app_id": APP,
                "channel": CHANNEL,
                "app_version": lastseek.get("app_version"),
                "sha": sha,
                "seq": listing.get("seq"),
                "schemas": list(BRAIN_SCHEMAS),
            },
            indent=2,
            sort_keys=True,
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
