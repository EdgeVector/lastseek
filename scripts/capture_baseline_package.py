"""Read and verify the actual pinned LastSeek CI baseline package, for operation capture."""

import hashlib
import io
import json
from pathlib import Path
import tarfile
import urllib.request
import zipfile

BASELINE = "630886f7cccefb12281f6fc11dc56b69a3a95977"
BASELINE_ARTIFACT = 15865477101
BASELINE_ARTIFACT_DIGEST = "0a408097c0a4f155b856f6cc58d57295779e5d9ef34d1ada86c413e773e1efde"
REPO = "EdgeVector/lastseek"
BASELINE_RUN = 47384489901
ARCHIVE = (f"https://github.com/{REPO}/releases/download/historical-0.3.5/"
           f"registry-package-{BASELINE}.zip")


def download(url, expected, bound):
    with urllib.request.urlopen(url, timeout=90) as response:
        data = response.read(bound + 1)
    if len(data) > bound or hashlib.sha256(data).hexdigest() != expected:
        raise RuntimeError("historical input failed its pinned size or digest check")
    return data


def baseline_package(capture, source):
    """Verify the archived bytes of the successful main run without Actions retention."""
    archive = download(ARCHIVE, BASELINE_ARTIFACT_DIGEST, 7912214)
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        if sum(item.file_size for item in package.infolist()) > 536870912:
            raise RuntimeError("baseline package exceeds its unpack bound")
        proof = json.loads(package.read("lastseek/provenance.json"))
        bundle = package.read("lastseek/bundle.tar")
    tree = capture.run("baseline-tree", ["git", "-C", source, "rev-parse", "HEAD^{tree}"]).read_text().strip()
    if (tuple(proof.get(key) for key in ("app", "repo", "source_oid", "tree_oid", "platform"))
            != ("lastseek", REPO, BASELINE, tree, "darwin-arm64")
            or proof.get("run") != {"repository": REPO, "ref": "refs/heads/main",
                                    "workflow": "ci-required", "run_id": str(BASELINE_RUN), "run_attempt": "1"}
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
    return {"id": BASELINE_ARTIFACT, "name": f"registry-package-{BASELINE}",
            "digest": "sha256:" + BASELINE_ARTIFACT_DIGEST, "archive_url": ARCHIVE,
            "workflow_run_id": BASELINE_RUN, "source_oid": proof["source_oid"], "tree_oid": proof["tree_oid"]}
