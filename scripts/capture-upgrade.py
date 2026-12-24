#!/usr/bin/env python3
"""Capture actual LastSeek upgrade/policy operations or a fresh signed DEV install.

Candidate operations use native dev declarations/grants and are not signed
registry activation. The separate signed-dev phase runs only after the owner
publishes the accepted source; it refuses a different installed source SHA.
All output requires manual review. No expected-result fixture suite is used.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
import uuid

from capture_native import Capture, SCHEMA, seed, sha256, snapshot
from capture_historical import historical


QUERY = "galactic narwhal"
SCHEMA_FIELDS = ("name", "descriptive_name", "purpose_statement", "record_keys", "file_required")
FIELD_PROPERTIES = {
    "field_keys": "key", "field_descriptions": "description", "field_versions": "version",
    "field_interest_categories": "interest_category", "field_classifications": "classifications",
}


class Session:
    def __init__(self, capture, temporary):
        self.capture, self.temporary = capture, temporary
        self.name = "seek-capture-" + uuid.uuid4().hex[:10]
        self.started, self.root, self.socket = False, None, None
        self.root_identity = None
        home = temporary / "h"
        home.mkdir(mode=0o700)
        cli = shutil.which("lastdb")
        if cli is None:
            raise RuntimeError("the verified native LastDB CLI is not on PATH")
        launchers = home / ".local/bin"
        launchers.mkdir(parents=True, mode=0o700)
        (launchers / "lastdb").symlink_to(Path(cli).resolve(strict=True))
        original_home = Path(os.environ["HOME"])
        # The native installer may legitimately use its locked source-build
        # fallback. Keep the runner's ordinary Rust cache/toolchain readable.
        for name in (".cargo", ".rustup"):
            if (original_home / name).is_dir():
                (home / name).symlink_to(original_home / name)
        # DEV endpoints and list verification keys come from the accepted
        # runtime profile, not an old per-user file in the isolated HOME.
        dev_profile = capture.environment.get("LASTDB_DEV_ENVIRONMENTS_JSON")
        for key in list(capture.environment):
            if key.startswith(("LASTDB_", "LASTSEEK_")):
                capture.environment.pop(key)
        capture.environment.update(HOME=str(home), XDG_STATE_HOME=str(home / ".local/state"),
                                   LASTDB_CLOUD_ENV="dev", LASTSEEK_EMBEDDER="bge")
        if dev_profile:
            capture.environment["LASTDB_DEV_ENVIRONMENTS_JSON"] = dev_profile
        self.home = home
        self.cli = cli
        self.prefix = ""
        self.previous = None

    def command(self, *args):
        return [self.cli, "dev", "--session", self.name, *map(str, args)]

    def start(self):
        self.started = True
        report = self.capture.run(self.prefix + "session-up", self.command("up", "--json"))
        facts = json.loads(report.read_text())
        root = Path(facts["directory"])
        if (root.parent != self.home / ".local/state/lastdb/sessions"
                or root.is_symlink() or root.stat().st_uid != os.getuid()):
            raise RuntimeError("native session did not report an owned generated root")
        self.root = root
        stat = root.stat()
        self.root_identity = (stat.st_dev, stat.st_ino, stat.st_uid)
        self.socket = facts["nodes"][0]["socket"]
        if Path(self.socket).resolve(strict=True).parent != root / "owner" or not Path(self.socket).is_socket():
            raise RuntimeError("native owner socket is outside the generated session")

    def install(self, source, label):
        self.capture.run(label, self.command("install", "owner", source))

    def app(self, binary, *args):
        return self.command("exec", "--as-app", "lastseek", "owner", "--", binary, *args)

    def installed(self, *args):
        return self.command("exec", "owner", "--", "lastdb", "app", "run", "lastseek", "lastseek", *args)

    def index_home(self):
        """The brain index of this session's node, for 0.8.1 and later.

        A dev session is not the default LastDB home, so its index is
        ~/.lastseek/nodes/KEY/apps/brain. KEY is the 64-bit FNV-1a of the
        resolved LastDB home path, as the README states. Releases through
        0.8.0 used ~/.lastseek/apps/brain for every node.
        """
        key = 0xcbf29ce484222325
        for byte in os.fsencode(os.path.realpath(self.root / "owner")):
            key = ((key ^ byte) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
        return self.home / f".lastseek/nodes/{key:016x}/apps/brain"

    def app_paths(self):
        output = self.capture.run(self.prefix + "native-app-paths", self.app(
            "python3", self.capture.project / "scripts/capture_native.py", "--app-paths"))
        facts = json.loads(output.read_text())
        data = Path(facts["app_data"])
        if self.temporary not in data.resolve().parents:
            raise RuntimeError("native app data is outside this generated capture")
        return data

    def cleanup(self):
        if not self.started:
            return
        if self.root is not None:
            stat = self.root.stat()
            if self.root.is_symlink() or (stat.st_dev, stat.st_ino, stat.st_uid) != self.root_identity:
                raise RuntimeError("generated session root identity changed; native cleanup refused")
        self.capture.run(self.prefix + "session-cleanup", self.command("down", "--delete"))
        if self.root is None or self.root.exists() or self.root.is_symlink():
            raise RuntimeError("native cleanup did not establish generated session-root absence")


def real_full_schema(reply):
    schemas = reply.get("schemas")
    if (reply.get("full_included") is not True or not isinstance(schemas, list)
            or type(reply.get("count")) is not int or reply["count"] != len(schemas)):
        raise RuntimeError("actual full metadata has no complete schema list; raw response retained")
    found = [row for row in schemas if isinstance(row, dict) and row.get("name") == SCHEMA]
    if (len(found) != 1 or not isinstance(found[0].get("field_classifications"), dict)
            or not isinstance(found[0].get("fields"), (list, dict))
            or not isinstance(found[0].get("identity_hash"), str) or not found[0]["identity_hash"]):
        raise RuntimeError("actual Brain schema metadata lacks its identity/fields/classifications")
    return found[0]


def require_policy_refusal(capture, label):
    if ((capture.output / f"{label}.exit").read_text().strip() != "1"
            or "indexed schema policy changed" not in (capture.output / f"{label}.stderr").read_text()):
        raise RuntimeError(f"{label}: a stale projection must be refused for a policy change")


def policy_episode(capture, session, seek, slugs):
    """One supported one-way metadata addition on the existing real schema.

    Public declaration merges missing classifications only: it cannot replace
    or remove existing tags. This owned generated session is deleted afterward;
    no restoration or secure-erasure claim is made. Public queries expose only
    keys/identities/scores, so capture does not claim to observe stored snippets.
    """
    before = capture.api("policy-before-full-metadata", session.socket, "databases",
                         {"action": "schemas", "include_full": True})
    original = real_full_schema(before)
    field = "knowledge_record_slug"
    if field not in original.get("fields", []) or field in original["field_classifications"]:
        raise RuntimeError("the real existing field is not unclassified; no policy change attempted")
    # The full catalog is a stored definition. API 6 accepts only declaration
    # fields, with types, key marks and metadata grouped under each field.
    declaration = {key: original[key] for key in SCHEMA_FIELDS if original.get(key) is not None}
    fields = {}
    for name in original["fields"]:
        entry = {"type": original["field_types"][name]}
        for source, target in FIELD_PROPERTIES.items():
            value = (original.get(source) or {}).get(name)
            if value is not None:
                entry[target] = value
        fields[name] = entry
    fields[field]["classifications"] = ["no_index"]
    declaration["fields"] = fields
    capture.api("policy-add-classification", session.socket, "databases",
                {"action": "declare_schema", "app_id": "brain", "schema": declaration})
    after = capture.api("policy-after-full-metadata", session.socket, "databases",
                        {"action": "schemas", "include_full": True})
    changed = real_full_schema(after)
    if changed["field_classifications"] != {**original["field_classifications"], field: ["no_index"]}:
        raise RuntimeError("the installed schema did not preserve the requested policy addition")
    (capture.output / "policy-maintenance-scope.json").write_text(json.dumps({
        "schema": SCHEMA, "field": field, "operation": "add previously absent no_index classification",
        "editing_limit": "public declare_schema cannot replace/remove existing classifications",
        "cleanup": "delete the wholly owned generated session; no metadata restoration claim",
        "observation_limit": "public query/search returns keys and scores, not snippets or source text",
        "identity_before": original.get("identity_hash"),
        "identity_after": changed["identity_hash"],
    }, indent=2) + "\n")
    index_home = session.index_home()
    # The older public query checks current policy and refuses without starting
    # a detached rebuild. Then foreground index --wait owns the rebuild lifetime.
    capture.run("policy-query-before-rebuild", seek("query", QUERY, "--home", index_home,
                "--schema", SCHEMA, "--k", "5"), allow_refusal=True)
    require_policy_refusal(capture, "policy-query-before-rebuild")
    capture.run("policy-foreground-rebuild", seek("index", "--app", "brain", "--schema", SCHEMA, "--wait"), timeout=300)
    snapshot(capture, session.socket, seek, "policy-after-rebuild", slugs)
    capture.run("policy-search-after-rebuild", seek("search", "--app", "brain", "--schema", SCHEMA, "--k", "5", QUERY))


STABLE_SOURCE = "d7b88467f6205dff0a79b33c32db306b5f3ed75d"


def stable_baseline(capture, session, context):
    session.start()
    capture.run("baseline-stable-install", session.command("exec", "owner", "--", "lastdb", "app", "install",
                "lastseek", "--env", "prod", "--channel", "stable", "--accept-install", "--json"), timeout=660)
    current = session.app_paths().parent / "current"
    receipt = json.loads((current / "lastdb-app-install.json").read_text())
    if (receipt.get("sha") != STABLE_SOURCE or receipt.get("app_version") != "0.8.0"
            or receipt.get("channel") != "stable" or receipt.get("app_id") != "lastseek"
            or receipt.get("trust") != "pinned" or receipt.get("inactive") is not False
            or receipt.get("listing", {}).get("api_version") != 6):
        raise RuntimeError("expected the signed 0.8.0 stable baseline, review the pin before another upgrade")
    binary = current / "source/dist/lastseek"
    context.update(baseline_source=STABLE_SOURCE, baseline_version="0.8.0", baseline_trust=receipt["trust"],
                   baseline_binary_sha256=sha256(binary))
    capture.builders.register(session.home / ".lastseek/apps/brain/index.log", binary)
    seek = lambda *args: session.installed(*args)
    capture.run("baseline-version", seek("--version"))
    capture.run("baseline-default-model-probe", seek("--registry-probe"))
    slugs = seed(capture, session.socket, session.name)
    capture.run("baseline-index", seek("index", "--app", "brain", "--schema", SCHEMA, "--wait"), timeout=300)
    snapshot(capture, session.socket, seek, "baseline-before-upgrade", slugs)
    capture.run("baseline-query", seek("query", QUERY, "--home", session.home / ".lastseek/apps/brain",
                "--schema", SCHEMA, "--k", "5"))
    return slugs


def require_preserved(capture, label):
    def values(name):
        rows = json.loads((capture.output / f"{name}.source-digests.json").read_text())
        # The old SDK omits a missing range. API 6 emits it as null.
        return [(r["key"]["hash"], r["key"].get("range"), r["record_sha256"]) for r in rows]

    if values("baseline-before-upgrade") != values(label):
        raise RuntimeError(f"{label}: source keys or record contents changed across the upgrade")


def candidate(capture, session, context):
    manifest = json.loads((capture.project / "lastdb-app.json").read_text())
    if context["phase"] == "historical" or manifest["version"] == "0.8.0":
        context.update(baseline_version="0.3.5")
        slugs = historical(capture, session, context, QUERY)
    else:
        if (manifest["app_api_version"] != 6 or not re.fullmatch(r"\d+\.\d+\.\d+", manifest["version"])
                or tuple(map(int, manifest["version"].split("."))) <= (0, 8, 0)):
            raise RuntimeError("review prior release support before changing the LastSeek API or version")
        slugs = stable_baseline(capture, session, context)
    session.install(capture.project, "install-candidate-declarations")
    capture.run("candidate-native-prepare-and-probe", session.app(
        "bash", capture.project / "scripts/run-manifest-steps.sh", "prepare", "probe"), timeout=600)
    current_binary = capture.project / "dist/lastseek"
    capture.builders.register(session.index_home() / "index.log", current_binary)
    context["candidate_binary_sha256"] = sha256(current_binary)
    current = lambda *args: session.app(current_binary, *args)
    snapshot(capture, session.socket, current, "candidate-before-further-writes", slugs)
    # The index the previous release built. The candidate builds its own below.
    capture.run("candidate-old-projection-query", current("query", QUERY, "--home", session.home / ".lastseek/apps/brain",
                "--schema", SCHEMA, "--k", "5"), allow_refusal=True)
    if session.previous is not None:
        require_policy_refusal(capture, "candidate-old-projection-query")
    capture.run("candidate-foreground-index", current("index", "--app", "brain", "--schema", SCHEMA, "--wait"), timeout=300)
    snapshot(capture, session.socket, current, "candidate-ready", slugs)
    capture.run("stop-same-owner", session.command("stop", "owner"))
    capture.run("start-same-owner", session.command("start", "owner"))
    capture.run("same-session-reopened", session.command("status", "--json"))
    snapshot(capture, session.socket, current, "candidate-after-reopen", slugs)
    capture.run("candidate-search-after-reopen", current("search", "--app", "brain", "--schema", SCHEMA, "--k", "5", QUERY))
    policy_episode(capture, session, current, slugs)
    for label in ("candidate-before-further-writes", "candidate-ready", "candidate-after-reopen", "policy-after-rebuild"):
        require_preserved(capture, label)
    print(f"Preserved {len(slugs)} source keys and record digests from LastSeek {context['baseline_version']} "
          f"to {manifest['version']} through reopen and policy rebuild.")


def signed(capture, session, expected, context):
    if not capture.environment.get("LASTDB_DEV_ENVIRONMENTS_JSON"):
        raise RuntimeError("signed DEV qualification requires the accepted DEV runtime profile")
    session.start()
    # No dev-install grant/model placement precedes the actual signed install.
    capture.run("signed-dev-native-install", session.command("exec", "owner", "--", "lastdb", "app", "install",
                "lastseek", "--env", "dev", "--channel", "next", "--accept-install", "--json"), timeout=660)
    data = session.app_paths()
    current = data.parent / "current"
    receipt = json.loads((current / "lastdb-app-install.json").read_text())
    if receipt.get("sha") != expected:
        raise RuntimeError("signed DEV install selected a different source; raw receipt is not retained")
    capture.builders.register(session.index_home() / "index.log", current / "source/dist/lastseek")
    version = receipt.get("version")
    if type(version) is int and version == 1:
        version = receipt.get("app_version")
    if not isinstance(version, str) or not version:
        raise RuntimeError("unsupported or incomplete install receipt")
    context.update(installed_source=receipt["sha"], installed_version=version,
                   installed_access=receipt["listing"]["access"],
                   installed_binary_sha256=sha256(current / "source/dist/lastseek"))
    seek = lambda *args: session.installed(*args)
    capture.run("signed-dev-version", seek("--version"))
    capture.run("signed-dev-default-model-location", seek("--registry-model-dir"))
    capture.run("signed-dev-restricted-metadata-and-neural-model", seek("--registry-probe"))
    slugs = seed(capture, session.socket, session.name)
    capture.run("signed-dev-index", seek("index", "--app", "brain", "--schema", SCHEMA, "--wait"), timeout=300)
    snapshot(capture, session.socket, seek, "signed-dev-ready", slugs)
    capture.run("signed-dev-search", seek("search", "--app", "brain", "--schema", SCHEMA, "--k", "5", QUERY))


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true":
        raise RuntimeError("upgrade capture runs only in GitHub Actions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", choices=("candidate", "historical", "signed-dev", "stable-baseline"), required=True)
    parser.add_argument("--expected-app-sha")
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    if args.phase == "signed-dev" and (not re.fullmatch(r"[0-9a-f]{40}", args.expected_app_sha or "")
            or args.expected_app_sha != os.environ.get("GITHUB_SHA")
            or os.environ.get("GITHUB_REF") != "refs/heads/main"):
        raise RuntimeError("signed-dev requires this run's exact accepted main source as expected-app-sha")
    project, output = Path(__file__).resolve().parents[1], args.output_dir.resolve()
    if Path(os.environ["RUNNER_TEMP"]).resolve() not in output.parents:
        raise RuntimeError("capture output must stay under RUNNER_TEMP")
    output.mkdir(parents=True, mode=0o700, exist_ok=False)
    operator_facts = {"sdk": "lastdb_app_client=7.9.0", "response_kind": "contract reply serialization",
                      "binary_sha256": sha256(Path(os.environ["CAPTURE_SDK_BINARY"]))}
    capture = Capture(project, output, os.environ)
    # Keep the old CLI's longest socket (contributor/folddb.sock.tmp)
    # below 103 bytes so both native sessions stay inside this generated home.
    temporary = Path(tempfile.mkdtemp(prefix="ls-", dir="/tmp")).resolve()
    stat = temporary.stat()
    temporary_identity = (stat.st_dev, stat.st_ino, stat.st_uid)
    session = None
    context = {"phase": args.phase, "workflow_source": os.environ["GITHUB_SHA"],
               "run_id": os.environ["GITHUB_RUN_ID"], "run_attempt": os.environ["GITHUB_RUN_ATTEMPT"],
               "operator": operator_facts,
               "lastdb": {key: os.environ.get(f"CAPTURE_LASTDB_{key.upper()}")
                          for key in ("tag", "version", "revision", "sha256")},
               "review": "Manual review required; source preservation and policy behavior are not inferred from exit status.",
               "scope": "signed DEV native install" if args.phase == "signed-dev" else "native dev grants and app binary/data upgrade"}
    failures = []
    cleanup_safe = True
    try:
        checked_out = capture.run("checked-out-source", ["git", "rev-parse", "HEAD"]).read_text().strip()
        if checked_out != os.environ["GITHUB_SHA"]:
            raise RuntimeError("checked-out source does not match this workflow run")
        context["checked_out_source"] = checked_out
        session = Session(capture, temporary)
        if args.phase in ("candidate", "historical"):
            candidate(capture, session, context)
        elif args.phase == "stable-baseline":
            context["scope"] = "signed stable baseline readiness only, no upgrade"
            stable_baseline(capture, session, context)
            print(f"Verified signed stable LastSeek 0.8.0 at {STABLE_SOURCE} in a separate generated home.")
        else:
            signed(capture, session, args.expected_app_sha, context)
    except Exception as error:
        failures.append(str(error))
    finally:
        try:
            stat = temporary.stat()
            temporary_unchanged = (not temporary.is_symlink()
                                   and (stat.st_dev, stat.st_ino, stat.st_uid) == temporary_identity)
        except OSError:
            temporary_unchanged = False
        if not temporary_unchanged:
            cleanup_safe = False
            failures.append("generated source/home identity changed; cleanup refused")
        try:
            if not temporary_unchanged:
                raise RuntimeError("cannot inspect builders through a replaced generated home")
            capture.builders.cleanup()
        except Exception as error:
            cleanup_safe = False
            failures.append(str(error))
        for owned in (session, session.previous if session else None):
            if owned is None or not owned.started:
                continue
            try:
                if not temporary_unchanged:
                    raise RuntimeError("cannot safely select native cleanup through a replaced home")
                if owned.root is None or capture.unverified_groups or not cleanup_safe:
                    capture.run(owned.prefix + "session-stop-retain-data", owned.command("down"))
                    cleanup_safe = False
                else:
                    owned.cleanup()
            except Exception as error:
                cleanup_safe = False
                failures.append(str(error))
        if capture.unverified_groups:
            cleanup_safe = False
            failures.append("owned foreground process-group absence is unverified; roots retained")
        try:
            if not cleanup_safe:
                raise RuntimeError("generated source/home retained because native process cleanup is unverified")
            stat = temporary.stat()
            if (temporary.is_symlink() or (stat.st_dev, stat.st_ino, stat.st_uid) != temporary_identity
                    or stat.st_uid != os.getuid() or temporary.parent != Path("/tmp").resolve()):
                raise RuntimeError("refusing cleanup of an unowned generated source/home root")
            shutil.rmtree(temporary)
            if temporary.exists() or temporary.is_symlink():
                raise RuntimeError("generated source/home root remains after cleanup")
        except Exception as error:
            failures.append(str(error))
        (output / "context.json").write_text(json.dumps(context, indent=2) + "\n")
        (output / "cleanup.json").write_text(json.dumps({"session": session.name if session else None,
            "session_root": str(session.root) if session else None,
            "generated_source_home_identity": temporary_identity,
            "generated_source_home_root": str(temporary), "failures": failures}, indent=2) + "\n")
    if failures:
        raise RuntimeError("; ".join(failures))
    print("Native capture and owned cleanup completed; manual qualification remains required.")


if __name__ == "__main__":
    main()
