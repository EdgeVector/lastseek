#!/usr/bin/env python3
"""Record ordinary LastSeek/native LastDB operations for manual CI review."""

from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

from capture_children import BuilderCleanup

SCHEMA = "brain/Design"


def sha256(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(block)
    return value.hexdigest()


class Capture:
    def __init__(self, project, output, environment):
        self.project, self.output = project, output
        self.environment = dict(environment)
        for key in ("GH_TOKEN", "GITHUB_TOKEN", "GH_PAT", "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
                    "ACTIONS_RUNTIME_TOKEN", "APP_SOURCE_TOKEN", "APP_SOURCE_READ_TOKEN", "APP_PRIVATE_INDEX",
                    "LASTSEEK_MODEL_DIR"):
            self.environment.pop(key, None)
        self.environment["LASTSEEK_EMBEDDER"] = "bge"
        self.unverified_groups = []
        self.builders = BuilderCleanup(output)

    def run(self, label, arguments, *, environment=None, cwd=None, allow_refusal=False,
            source_fetch=False, timeout=180, output_path=None):
        env = dict(self.environment if environment is None else environment)
        if source_fetch:
            if Path(arguments[0]).name != "gh" or list(arguments[1:2]) != ["api"]:
                raise RuntimeError("source credentials are permitted only on actual gh transport")
            for key in ("GH_TOKEN", "GITHUB_TOKEN"):
                if key in os.environ:
                    env[key] = os.environ[key]
        stdout = output_path if output_path is not None else self.output / f"{label}.stdout"
        with stdout.open("wb") as out, (self.output / f"{label}.stderr").open("wb") as err:
            process = subprocess.Popen([str(value) for value in arguments], cwd=cwd or self.project,
                                       env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                                       start_new_session=True)
            try:
                code = process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                stopped = stop_group(process)
                (self.output / f"{label}.timeout.json").write_text(json.dumps({
                    "owned_process_group": process.pid, "shutdown_verified": stopped,
                }) + "\n")
                if not stopped:
                    self.unverified_groups.append(label)
                raise RuntimeError(f"{label} timed out; owned group shutdown_verified={stopped}") from None
        (self.output / f"{label}.exit").write_text(f"{code}\n")
        print(f"Captured {label}: exit {code}", flush=True)
        if code and not allow_refusal:
            raise RuntimeError(f"{label} exited {code}; see retained captures")
        return stdout

    def api(self, label, socket, operation, body):
        """Record actual typed public SDK results; this is not a raw HTTP capture."""
        request, response = self.output / f"{label}.request.json", self.output / f"{label}.response.json"
        request.write_text(json.dumps(body, indent=2) + "\n")
        environment = dict(self.environment)
        environment.pop("LASTDB_APP", None)
        operator = Path(environment["CAPTURE_SDK_BINARY"]).resolve(strict=True)
        self.run(label, [operator, operation, socket, request], environment=environment, output_path=response)
        value = json.loads(response.read_text())
        if (not isinstance(value, (dict, list)) or isinstance(value, dict) and "error" in value):
            raise RuntimeError(f"{label} returned no successful SDK result; actual result retained")
        return value


def stop_group(process):
    """Stop only this newly created foreground process group, then observe its absence."""
    for action in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(process.pid, action)
        except ProcessLookupError:
            pass
        except OSError:
            return False
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            process.poll()  # Reap the direct child; grandchildren must also leave the group.
            try:
                os.killpg(process.pid, 0)
            except ProcessLookupError:
                process.wait()
                return True
            except OSError:
                return False
            time.sleep(0.1)
    return False


def source_items(slugs):
    return [{"schema": SCHEMA, "key": {"hash": slug}} for slug in slugs]


def seed(capture, socket, suffix):
    """One real batch of owner writes under an existing installed Brain schema."""
    now = datetime.now(timezone.utc).isoformat(timespec="seconds")
    records = [
        (f"ci-galactic-narwhal-{suffix}", "Review interrupted delivery", "Resume the delivery workflow after its interrupted handoff."),
        (f"ci-orchard-lantern-{suffix}", "Review archive handoff", "Record the remaining archive delivery work."),
    ]
    mutations = []
    for slug, title, text in records:
        fields = {"knowledge_record_slug": slug, "knowledge_record_title": title,
                  "knowledge_record_markdown": text, "knowledge_record_status": "active",
                  "knowledge_record_tag_labels": [], "knowledge_record_created_at": now,
                  "knowledge_record_updated_at": now}
        mutations.append({"schema": SCHEMA, "key": {"hash": slug}, "op": "create", "record": fields})
    reply = capture.api("source-create-batch", socket, "write", {"mutations": mutations})
    revisions = reply.get("revisions")
    if (reply.get("status") != "applied" or not isinstance(revisions, list)
            or len(revisions) != len(mutations) or any(not isinstance(value, str) or not value for value in revisions)):
        raise RuntimeError("source batch has no complete committed receipt; raw response retained")
    return [record[0] for record in records]


def snapshot(capture, socket, seek, label, slugs):
    """Known source keys share one read; independent source/index metadata calls run together."""
    calls = [
        lambda: capture.api(f"{label}-source", socket, "read", {"reads": source_items(slugs)}),
        lambda: capture.run(f"{label}-status", seek("status", "--app", "brain")),
        lambda: capture.run(f"{label}-schema-table", seek("schema-table", "--table", capture.output / f"{label}.table.json")),
    ]
    with ThreadPoolExecutor(max_workers=3) as pool:
        results = list(pool.map(lambda call: call(), calls))
    source = results[0]
    results = source
    if not isinstance(results, list) or len(results) != len(slugs):
        raise RuntimeError(f"{label}: source reads did not return every requested result; raw response retained")
    rows = []
    for slug, result in zip(slugs, results):
        if not isinstance(result, dict) or result.get("kind") != "records" or "error" in result:
            raise RuntimeError(f"{label}: a source read was refused; raw response retained")
        records = result.get("records")
        if (not isinstance(records, list) or len(records) != 1
                or result.get("next_cursor") not in (None, "")):
            raise RuntimeError(f"{label}: a known source key returned no unique record; raw response retained")
        item = records[0]
        if (not isinstance(item, dict) or not isinstance(item.get("record"), dict)
                or not isinstance(item.get("key"), dict) or item["key"].get("hash") != slug
                or item["key"].get("range") not in (None, "")
                or not isinstance(item.get("revision"), str) or not item["revision"]):
            raise RuntimeError(f"{label}: a source record has an invalid key/value/revision; raw response retained")
        canonical = json.dumps(item["record"], sort_keys=True, separators=(",", ":")).encode()
        rows.append({"key": item["key"], "revision": item["revision"],
                     "record_sha256": hashlib.sha256(canonical).hexdigest()})
    (capture.output / f"{label}.source-digests.json").write_text(json.dumps(rows, indent=2) + "\n")


def basic(project, binary, output):
    if os.environ.get("LASTDB_APP") != "lastseek" or not os.environ.get("LASTDB_SOCKET_PATH"):
        raise RuntimeError("basic capture requires the actual native LastSeek app context")
    env = dict(os.environ)
    env["LASTSEEK_HOME"] = str(Path(env["LASTDB_APP_DATA"]) / f"ci-index-{os.environ['GITHUB_RUN_ID']}")
    capture = Capture(project, output, env)
    capture.builders.register(Path(env["LASTSEEK_HOME"]) / "apps/brain/index.log", binary)
    marker = output / "cleanup-unverified"
    marker.write_text("Builder cleanup has not yet established owned-process absence.\n")
    owner = {key: value for key, value in capture.environment.items()
             if key not in ("LASTDB_APP", "LASTDB_SOCKET_PATH", "FOLDDB_SOCKET_PATH")}
    failures = []
    try:
        status = capture.run("owner-status", ["lastdb", "status", "--json"], environment=owner)
        socket = json.loads(status.read_text())["socket"]
        seek = lambda *args: [str(binary), *map(str, args)]
        capture.run("version", seek("--version"))
        capture.run("model-location", seek("--registry-model-dir"))
        capture.run("restricted-model-and-metadata", seek("--registry-probe"))
        slugs = seed(capture, socket, os.environ["GITHUB_RUN_ID"] + "-" + os.environ["GITHUB_RUN_ATTEMPT"])
        capture.run("index-background", seek("index", "--app", "brain", "--schema", SCHEMA))
        capture.builders.observe()
        capture.run("status-after-background-index", seek("status", "--app", "brain"))
        capture.run("index", seek("index", "--app", "brain", "--schema", SCHEMA, "--wait"), timeout=300)
        snapshot(capture, socket, seek, "native-ready", slugs)
        capture.run("search", seek("search", "--app", "brain", "--schema", SCHEMA,
                                   "--k", "5", "resume an interrupted delivery workflow"))
    except Exception as error:
        failures.append(str(error))
    finally:
        try:
            capture.builders.cleanup()
            if capture.unverified_groups:
                raise RuntimeError("owned foreground group absence remains unverified")
            marker.unlink()
        except Exception as error:
            failures.append(str(error))
        (output / "cleanup.json").write_text(json.dumps({"failures": failures,
            "data_deletion_allowed": not marker.exists()}, indent=2) + "\n")
    if failures:
        raise RuntimeError("; ".join(failures))


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true":
        raise RuntimeError("native operation captures run only in GitHub Actions")
    if sys.argv[1:] == ["--app-paths"]:
        if os.environ.get("LASTDB_APP") != "lastseek":
            raise RuntimeError("app paths require the actual native app context")
        print(json.dumps({"app_data": os.environ["LASTDB_APP_DATA"], "home": os.environ["HOME"]}))
        return
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate-binary", required=True, type=Path)
    parser.add_argument("--output-dir", required=True, type=Path)
    args = parser.parse_args()
    output = args.output_dir.resolve()
    if Path(os.environ["RUNNER_TEMP"]).resolve() not in output.parents:
        raise RuntimeError("capture output must stay under RUNNER_TEMP")
    output.mkdir(parents=True, mode=0o700, exist_ok=False)
    project = Path(__file__).resolve().parents[1]
    (output / "context.json").write_text(json.dumps({
        "workflow_source": os.environ["GITHUB_SHA"], "run_id": os.environ["GITHUB_RUN_ID"],
        "run_attempt": os.environ["GITHUB_RUN_ATTEMPT"],
        "operator": {"sdk": "lastdb_app_client=0.26.0", "response_kind": "typed SDK serialization",
                     "binary_sha256": sha256(Path(os.environ["CAPTURE_SDK_BINARY"]))},
        "lastdb": {key: os.environ.get(f"CAPTURE_LASTDB_{key.upper()}")
                   for key in ("tag", "version", "revision", "sha256")},
        "scope": "candidate operations under native dev grants; not signed registry activation",
        "review": "Manual review required; command completion is not qualification.",
    }, indent=2) + "\n")
    basic(project, args.candidate_binary.resolve(strict=True), output)


if __name__ == "__main__":
    main()
