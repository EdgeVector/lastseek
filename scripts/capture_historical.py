"""Rehearse a 0.3.5 move between two isolated lastdb dev sessions on a hosted Mac."""

from concurrent.futures import ThreadPoolExecutor
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tarfile
import urllib.request

from capture_baseline_package import BASELINE, REPO, baseline_package
from capture_native import SCHEMA, seed, sha256, snapshot


# The 0.23.104 tap digest, the operator from the first LastSeek capture (SDK 0.26.0),
# and the one-time move utility at the released 0.24.0 source, with individual pins.
LEGACY_RUNTIME = "2a627f4a569b64f123de45681277455a9fdf989e0618ab5787ef5457d7de744b"
OPERATOR = "838bda9b30a0035805826d2d4e0626d8f4908212"
MOVE_SOURCE = "ece70a4d6a7a98a5dd1e9d49ecf2e6fca633365c"
MOVE_FILES = {
    "one-time/strict_move.py": "679bb3ea97137f8074063b511ec2a366bdec3b9789ace2f4087f376947509bd7",
    "one-time/strict_move_apps.py": "3d389a697a390007cf534598c1a46e13242debd6d571ae0ec5152a7033d0769b",
    "one-time/strict_move_check.py": "228f61722f23210881c07b87237c4d996af3782609d99113ebf0c1d9d4a00cce",
    "one-time/strict_move_reads.py": "649afd5a3d76a2dbcef05550012a615024425a993740c14e2e8edec809bce9a4",
    "app_namespace.py": "98bb147d38115b575a2462994ae344780e22680adfc990cf66fd33faf582a3ac",
    "app_namespace.json": "edbce05a74ff94dddadbe7a595a8d35a206e7b150308dc9d69a0e574031afbf6",
}


def download(url, expected, bound):
    with urllib.request.urlopen(url, timeout=90) as response:
        data = response.read(bound + 1)
    if len(data) > bound or hashlib.sha256(data).hexdigest() != expected:
        raise RuntimeError("historical input failed its pinned size or digest check")
    return data


def legacy_cli(root):
    directory = root / "legacy-cli"
    directory.mkdir(mode=0o700)
    data = download("https://github.com/EdgeVector/homebrew-lastdb/releases/download/v0.23.104/"
                    "lastdb-aarch64-apple-darwin.tar.gz", LEGACY_RUNTIME, 64 * 1024**2)
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as bundle:
        for name in ("lastdb", "lastdbd"):
            member, = (m for m in bundle.getmembers() if Path(m.name).name == name)
            if not member.isfile() or not 0 < member.size <= 128 * 1024**2:
                raise RuntimeError("invalid legacy release executable")
            with (directory / name).open("xb") as out:
                out.write(bundle.extractfile(member).read())
            (directory / name).chmod(0o700)
    return directory / "lastdb"


def checkout(capture, root, name, expected):
    source = root / name
    source.mkdir(mode=0o700)
    git = ["git", "-C", source]
    capture.run(f"{name}-git-init", [*git, "init", "-q"])
    capture.run(f"{name}-git-fetch", [*git, "fetch", "--depth", "1", f"https://github.com/{REPO}.git", expected])
    capture.run(f"{name}-git-checkout", [*git, "checkout", "--detach", "FETCH_HEAD"])
    revision = capture.run(f"{name}-source", [*git, "rev-parse", "HEAD"]).read_text().strip()
    if revision != expected:
        raise RuntimeError(f"{name} source does not match the immutable source pin")
    return source


def historical(capture, session, context, query):
    root = session.temporary
    baseline = checkout(capture, root, "baseline", BASELINE)
    package = baseline_package(capture, baseline, root)
    binary = baseline / "dist/lastseek"
    capture.builders.register(session.home / ".lastseek/apps/brain/index.log", binary)
    # Build only the historical client SDK operator. The previous app itself
    # always runs from its verified CI package, never a replacement build.
    operator = checkout(capture, root, "operator", OPERATOR)
    target = root / "legacy-target"
    capture.run("legacy-sdk-build", ["cargo", "build", "--locked", "--release", "--example",
                "capture_sdk", "--target-dir", target], cwd=operator, timeout=540)
    sdk = target / "release/examples/capture_sdk"
    cli = legacy_cli(root)
    context.update(baseline_source=BASELINE, baseline_binary_sha256=sha256(binary), baseline_package=package,
                   legacy_runtime="0.23.104", legacy_archive_sha256=LEGACY_RUNTIME,
                   legacy_operator=OPERATOR, legacy_operator_sha256=sha256(sdk), move_source=MOVE_SOURCE)
    # Both generations use the same app index. The database homes and CLI
    # pairs must be distinct, and all child tracking remains with the caller.
    old = copy.copy(session)
    old.name += "-old"
    old.cli = cli
    old.prefix = "legacy-"
    old.capture = copy.copy(capture)
    old.capture.environment = dict(capture.environment, CAPTURE_SDK_BINARY=str(sdk))
    session.previous = old
    old.start()
    old.install(baseline, "install-baseline-declarations")
    data = old.app_paths()
    capture.run("baseline-legitimate-model-placement", old.app(
        "python3", capture.project / "scripts/prepare-models.py", "--directory", data / "models/bge-small-en-v1.5"), timeout=600)
    seek = lambda *args: old.app(binary, *args)
    capture.run("baseline-version", seek("--version"))
    slugs = seed(old.capture, old.socket, old.name)
    capture.run("baseline-index", seek("index", "--app", "brain", "--schema", SCHEMA, "--wait"), timeout=300)
    snapshot(old.capture, old.socket, seek, "baseline-before-upgrade", slugs)
    capture.run("baseline-query", seek("query", query, "--home", old.home / ".lastseek/apps/brain",
                "--schema", SCHEMA, "--k", "5"))
    session.start()
    move(capture, old, session, len(slugs))
    return slugs


def move(capture, old, new, count):
    if old.root == new.root or os.path.samefile(old.socket, new.socket):
        raise RuntimeError("migration requires distinct generated homes")
    work = new.temporary / "move"
    work.mkdir(mode=0o700)

    def fetch(name):
        url = f"https://raw.githubusercontent.com/EdgeVector/lastdb/{MOVE_SOURCE}/scripts/{name}"
        (work / Path(name).name).write_bytes(download(url, MOVE_FILES[name], 1024**2))

    with ThreadPoolExecutor(3) as pool:
        list(pool.map(fetch, MOVE_FILES))
    for mode in ("precheck", "plan", "copy", "verify"):
        argv = [sys.executable, "-B", work / "strict_move.py", mode, "--source-socket", old.socket]
        report = work / f"{mode}.json"
        if mode != "precheck":
            argv.extend(["--target-socket", new.socket, "--report", report])
        if mode == "copy":
            argv.extend(["--files-dir", work / "files", "--id-map", work / "ids.json"])
        result = capture.run(f"move-{mode}", argv, cwd=work)
        if mode in ("copy", "verify"):
            facts = json.loads(report.read_text())
            if (not any(line.startswith("VERIFIED:") for line in result.read_text().splitlines())
                    or facts["problems"] or facts["schemas"][SCHEMA]["source"] != count
                    or facts["schemas"][SCHEMA]["target"] != count):
                raise RuntimeError(f"the released {mode} operation did not verify all generated records")
