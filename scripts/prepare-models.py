#!/usr/bin/env python3
"""Provision missing pinned models at the binary's runtime-selected location."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import time
import urllib.request


FILES = {
    "model.onnx": "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
    "tokenizer.json": "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
    "config.json": "fa73f90bf92c8cace1fbcb709626306f2bdbc9ea3e5b5f94b440df9b6aa56350",
    "special_tokens_map.json": "b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3",
    "tokenizer_config.json": "9261e7d79b44c8195c1cada2b453e55b00aeb81e907a6664974b4d7776172ab3",
}
BASE = "https://huggingface.co/Xenova/bge-small-en-v1.5/resolve/main/"
ROOT = Path(__file__).resolve().parents[1]
BUNDLED = ROOT / "dist/models/bge-small-en-v1.5"
RELEASE_TAG = "model-bge-small-en-v1.5-828e1496d7fa"
RELEASE_ASSET = "bge-small-en-v1.5.tar"
MAX_BUNDLE_BYTES = 180 * 1024 * 1024


def release_info():
    # Resolve this app's own publisher, rather than a sibling repository roster.
    source = json.loads((ROOT / "lastdb-app.json").read_text())["source"].removesuffix(".git")
    return {"tag": RELEASE_TAG, "asset": RELEASE_ASSET,
            "url": f"{source}/releases/download/{RELEASE_TAG}/{RELEASE_ASSET}"}


def verify(path, expected):
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return False
    with os.fdopen(descriptor, "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise RuntimeError(f"Model file is not a regular file: {path.name}")
        digest = hashlib.sha256()
        while chunk := stream.read(1024 * 1024):
            digest.update(chunk)
    if digest.hexdigest() != expected:
        raise RuntimeError(f"Existing model file checksum differs: {path.name}; preserved without replacement")
    return True


def download(name, target, deadline):
    suffix = "onnx/model.onnx" if name == "model.onnx" else name
    limit = 160 * 1024 * 1024 if name == "model.onnx" else 4 * 1024 * 1024
    size = 0
    with urllib.request.urlopen(BASE + suffix, timeout=60) as response, target.open("xb") as stream:
        while chunk := response.read(1024 * 1024):
            size += len(chunk)
            if size > limit or time.monotonic() > deadline:
                raise RuntimeError(f"Model download exceeds its size or time limit: {name}")
            stream.write(chunk)
        stream.flush()
        os.fsync(stream.fileno())


def release_bundle(staging, deadline):
    """Public, credential-free distribution; never contact the model upstream."""
    archive_path = staging / "bundle.tar"
    size = 0
    with urllib.request.urlopen(release_info()["url"], timeout=60) as response, archive_path.open("xb") as stream:
        while chunk := response.read(1024 * 1024):
            size += len(chunk)
            if size > MAX_BUNDLE_BYTES or time.monotonic() > deadline:
                raise RuntimeError("Published model bundle exceeds its size or time limit")
            stream.write(chunk)
    expected = {**FILES, "MODEL_LICENSE.txt": hashlib.sha256((ROOT / "MODEL_LICENSE.txt").read_bytes()).hexdigest()}
    seen = set()
    with tarfile.open(archive_path, "r:") as archive:
        for member in archive:
            if not member.isfile() or member.name not in expected or member.name in seen:
                raise RuntimeError("Published model bundle has an unexpected or duplicate member")
            limit = 160 * 1024 * 1024 if member.name == "model.onnx" else 4 * 1024 * 1024
            if member.size > limit:
                raise RuntimeError("Published model member exceeds its size limit")
            with archive.extractfile(member) as source, (staging / member.name).open("xb") as target:
                shutil.copyfileobj(source, target, 1024 * 1024)
                target.flush()
                os.fsync(target.fileno())
            verify(staging / member.name, expected[member.name])
            seen.add(member.name)
    if seen != set(expected):
        raise RuntimeError("Published model bundle is incomplete")
    return staging


def write_archive(directory, destination):
    for name, expected in FILES.items():
        if not verify(directory / name, expected):
            raise RuntimeError(f"Cannot publish a missing model file: {name}")
    # Stable metadata, regular files only, pinned content. No local paths travel.
    with tarfile.open(destination, "x:") as archive:
        for name in sorted([*FILES, "MODEL_LICENSE.txt"]):
            source = ROOT / name if name == "MODEL_LICENSE.txt" else directory / name
            info = tarfile.TarInfo(name)
            info.size = source.stat().st_size
            info.mode = 0o644
            with source.open("rb") as stream:
                archive.addfile(info, stream)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, help="explicit operator-selected model directory")
    parser.add_argument("--binary", type=Path, default=Path(__file__).resolve().parents[1] / "dist/lastseek")
    parser.add_argument("--check", action="store_true", help="verify selected files without downloading")
    parser.add_argument("--upstream", action="store_true", help="publisher only: acquire pinned files from the model upstream")
    parser.add_argument("--archive-out", type=Path, help="publisher only: create a verified distribution archive")
    parser.add_argument("--release-info", action="store_true", help="print the pinned public bundle locator")
    args = parser.parse_args()
    if args.release_info:
        print(json.dumps(release_info()))
        return
    if (args.upstream or args.archive_out) and args.directory is None:
        parser.error("publisher operations require an explicit --directory")
    directory = args.directory
    if directory is None:
        result = subprocess.run([str(args.binary), "--registry-model-dir"], check=True,
                                capture_output=True, text=True, timeout=30)
        selected = json.loads(result.stdout)
        if selected.get("model_id") != "fastembed/bge-small-en-v1.5":
            raise RuntimeError("Binary selected an unsupported model")
        directory = Path(selected["model_dir"])
    directory = directory.resolve()
    missing = [name for name, digest in FILES.items() if not verify(directory / name, digest)]
    if missing and args.check:
        raise RuntimeError("Selected model directory has missing files: " + ", ".join(missing))
    if missing:
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        if directory.stat().st_uid != os.getuid():
            raise RuntimeError("Selected model directory is not owned by this user")
        deadline = time.monotonic() + 300
        with tempfile.TemporaryDirectory(prefix=".lastseek-model-", dir=directory) as staging:
            staging = Path(staging)
            source = None
            if not args.upstream:
                # The package producer provisions BUNDLED itself. Its output
                # directory is not an input bundle, including after mkdir.
                source = (BUNDLED if BUNDLED.is_dir() and BUNDLED.resolve() != directory
                          else release_bundle(staging, deadline))
            for name in missing:
                target = staging / name
                if args.upstream:
                    download(name, target, deadline)
                elif source != staging:
                    if not verify(source / name, FILES[name]):
                        raise RuntimeError(f"Packaged model file is missing: {name}")
                    with (source / name).open("rb") as stream, target.open("xb") as output:
                        shutil.copyfileobj(stream, output, 1024 * 1024)
                        output.flush()
                        os.fsync(output.fileno())
                verify(target, FILES[name])
            for name in missing:
                try:
                    os.link(staging / name, directory / name)
                except FileExistsError:
                    verify(directory / name, FILES[name])
            descriptor = os.open(directory, os.O_RDONLY)
            try:
                os.fsync(descriptor)
            finally:
                os.close(descriptor)
    if args.archive_out:
        write_archive(directory, args.archive_out)
    print(json.dumps({"model_dir": str(directory), "files": len(FILES), "downloaded": len(missing)}))


if __name__ == "__main__":
    main()
