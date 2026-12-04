"""Read and verify the actual pinned LastSeek CI baseline package, for operation capture."""

import hashlib
import io
import json
from pathlib import Path
import tarfile
import zipfile

from capture_native import sha256

BASELINE = "630886f7cccefb12281f6fc11dc56b69a3a95977"
BASELINE_ARTIFACT = 15865477101
BASELINE_ARTIFACT_DIGEST = "0a408097c0a4f155b856f6cc58d57295779e5d9ef34d1ada86c413e773e1efde"
REPO = "EdgeVector/lastseek"


def baseline_package(capture, source, temporary):
    """Read the actual pinned artifact/run and reuse the product's provenance/member checks.

    Authentication is placed only on each gh transport process. No old app
    prepare/build program runs with credentials, and no fallback artifact is
    relabeled as this accepted baseline package.
    """
    metadata = json.loads(capture.run("baseline-artifact-metadata", ["gh", "api",
        f"repos/{REPO}/actions/artifacts/{BASELINE_ARTIFACT}"], source_fetch=True).read_text())
    if (metadata.get("id") != BASELINE_ARTIFACT or metadata.get("expired") is not False
            or metadata.get("name") != f"registry-package-{BASELINE}"
            or metadata.get("digest") != "sha256:" + BASELINE_ARTIFACT_DIGEST
            or type(metadata.get("size_in_bytes")) is not int or metadata["size_in_bytes"] > 268435456):
        raise RuntimeError("the pinned baseline artifact is missing, expired or changed")
    run_id = metadata["workflow_run"]["id"]
    run = json.loads(capture.run("baseline-artifact-run", ["gh", "api",
        f"repos/{REPO}/actions/runs/{run_id}"], source_fetch=True).read_text())
    if (run.get("id") != run_id or run.get("head_sha") != BASELINE or run.get("head_branch") != "main"
            or run.get("event") != "push" or run.get("status") != "completed" or run.get("conclusion") != "success"):
        raise RuntimeError("baseline artifact did not come from a successful accepted-main run")
    archive = capture.run("baseline-artifact-download", ["gh", "api",
        f"repos/{REPO}/actions/artifacts/{metadata['id']}/zip"], source_fetch=True,
        output_path=temporary / "baseline-package.zip")
    if archive.stat().st_size > 268435456 or sha256(archive) != BASELINE_ARTIFACT_DIGEST:
        raise RuntimeError("downloaded baseline artifact digest/size differs from its actual metadata")
    with zipfile.ZipFile(archive) as package:
        if sum(item.file_size for item in package.infolist()) > 536870912:
            raise RuntimeError("baseline package exceeds its unpack bound")
        proof = json.loads(package.read("lastseek/provenance.json"))
        bundle = package.read("lastseek/bundle.tar")
    tree = capture.run("baseline-tree", ["git", "-C", source, "rev-parse", "HEAD^{tree}"]).read_text().strip()
    if (tuple(proof.get(key) for key in ("app", "repo", "source_oid", "tree_oid", "platform"))
            != ("lastseek", REPO, BASELINE, tree, "darwin-arm64")
            or proof.get("tar_sha256") != hashlib.sha256(bundle).hexdigest()):
        raise RuntimeError("baseline source/tree/platform/tar provenance differs from the actual pinned source")
    files = {item["path"]: item for item in proof["files"]}
    if len(files) != len(proof["files"]) or len(files) > 20000:
        raise RuntimeError("baseline provenance has an invalid member list")
    seen = set()
    with tarfile.open(fileobj=io.BytesIO(bundle), mode="r:") as package:
        members = package.getmembers()
        if sum(member.size for member in members) > 536870912:
            raise RuntimeError("baseline tar exceeds its unpack bound")
        for member in members:
            path = Path(member.name)
            record = files.get(member.name)
            if (not member.isfile() or path.is_absolute() or ".." in path.parts
                    or member.name in seen or record is None):
                raise RuntimeError("baseline tar has an unsafe, unexpected or duplicate member")
            content = package.extractfile(member).read()
            if (len(content) != record["size"] or hashlib.sha256(content).hexdigest() != record["sha256"]
                    or member.mode != record["mode"]):
                raise RuntimeError("baseline package member differs from its provenance")
            seen.add(member.name)
            if path.parts[0] == "dist":
                target = source / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(content)
                target.chmod(member.mode)
    if seen != set(files) or not (source / "dist/lastseek").is_file():
        raise RuntimeError("baseline package is missing a provenanced member or its executable")
    (capture.output / "baseline-package-provenance.json").write_text(json.dumps(proof, indent=2) + "\n")
    return {"id": metadata["id"], "name": metadata["name"], "digest": metadata["digest"],
            "expires_at": metadata["expires_at"], "workflow_run_id": run["id"], "source_oid": proof["source_oid"],
            "tree_oid": proof["tree_oid"]}

