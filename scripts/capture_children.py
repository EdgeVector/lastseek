"""Observe/stop CI-owned LastSeek builders by open log + executable identity.

Darwin libproc PROC_PIDTBSDINFO supplies microsecond start identity. A targeted
lsof file/PID observation must contain the owned log FD and registered executable
text inode, fenced by unchanged BSD identity. No argv/environment/process-name
matching is authority. Unknown observations retain the caller's generated roots.
"""

import ctypes
import errno
import json
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import time


class BsdInfo(ctypes.Structure):
    # macOS SDK sys/proc_info.h, struct proc_bsdinfo (PROC_PIDTBSDINFO=3).
    _fields_ = [(name, ctypes.c_uint32) for name in (
        "flags", "status", "xstatus", "pid", "ppid", "uid", "gid", "ruid", "rgid",
        "svuid", "svgid", "reserved")] + [
        ("comm", ctypes.c_char * 16), ("name", ctypes.c_char * 32)] + [
        (name, ctypes.c_uint32) for name in ("nfiles", "pgid", "pjobc", "tdev", "tpgid")] + [
        ("nice", ctypes.c_int32), ("start_sec", ctypes.c_uint64), ("start_usec", ctypes.c_uint64)]


def file_id(path, *, executable=False):
    value = path.lstat()
    if (not stat.S_ISREG(value.st_mode) or value.st_uid != os.getuid()
            or (executable and not value.st_mode & 0o111)
            or (not executable and value.st_nlink != 1)):
        raise RuntimeError("builder ownership file is not an owned regular file")
    result = (value.st_dev, value.st_ino, value.st_uid)
    return result + (value.st_size, value.st_mtime_ns) if executable else result


class _Rediscover(Exception):
    """A holder pid exited or was reused while its files were read.

    List holders again. A scan that never settles still fails closed.
    """


def lsof_records(data):
    """Parse documented NUL fields; refuse duplicate/unknown shapes, not raw paths."""
    records, current, opened = {}, None, None
    for raw in data.split(b"\0"):
        raw = raw.strip(b"\n")
        if not raw:
            continue
        tag, value = chr(raw[0]), raw[1:].decode("ascii", errors="strict")
        if tag == "p":
            if not value.isdecimal() or int(value) in records:
                raise RuntimeError("ambiguous lsof process identity")
            current = {"p": value, "files": []}
            records[int(value)] = current
            opened = None
        elif current is None:
            raise RuntimeError("lsof output lacks process identity")
        elif tag == "f":
            opened = {"f": value}
            current["files"].append(opened)
        elif tag in ("u", "g") and opened is None:
            if tag in current or not value.isdecimal():
                raise RuntimeError("ambiguous lsof owner/group identity")
            current[tag] = value
        elif tag in ("D", "i") and opened is not None:
            if tag in opened:
                raise RuntimeError("ambiguous lsof file identity")
            opened[tag] = value
        else:
            raise RuntimeError("unsupported lsof ownership output")
    return records


class BuilderCleanup:
    def __init__(self, output):
        if os.environ.get("GITHUB_ACTIONS") != "true" or sys.platform != "darwin":
            raise RuntimeError("builder observation runs only in macOS CI")
        self.output = Path(output).resolve(strict=True)
        temporary = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
        if temporary not in self.output.parents or self.output.stat().st_uid != os.getuid():
            raise RuntimeError("builder summary must be in owned runner-temporary output")
        self.logs, self.events = {}, []
        self.seen, self.observations, self.unqualified = {}, [], False
        self.proc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        self.proc.proc_pidinfo.argtypes = (ctypes.c_int, ctypes.c_int, ctypes.c_uint64,
                                          ctypes.c_void_p, ctypes.c_int)
        self.proc.proc_pidinfo.restype = ctypes.c_int
        if ctypes.sizeof(BsdInfo) != 136:
            raise RuntimeError("unsupported Darwin process identity layout")

    def register(self, log_path, executable_path):
        """Establish exact log ownership before any operation can detach a builder."""
        log = Path(log_path).absolute()
        if log.name != "index.log" or log.is_symlink():
            raise RuntimeError("builder log must be the exact owned index.log")
        missing, parent = [], log.parent
        while not parent.exists():
            missing.append(parent)
            parent = parent.parent
        parent = parent.resolve(strict=True)
        if parent.stat().st_uid != os.getuid():
            raise RuntimeError("builder directory has no owned ancestor")
        for directory in reversed(missing):
            directory.mkdir(mode=0o700)
        log = log.parent.resolve(strict=True) / log.name
        directory = log.parent.stat()
        if directory.st_uid != os.getuid():
            raise RuntimeError("builder directory is not owned")
        try:
            fd = os.open(log, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        except FileExistsError:
            pass
        else:
            os.close(fd)
        identity = file_id(log)
        binary = Path(executable_path).resolve(strict=True)
        executable = file_id(binary, executable=True)
        if log in self.logs and self.logs[log]["identity"] != identity:
            raise RuntimeError("builder log changed between registrations")
        entry = self.logs.setdefault(log, {"identity": identity,
            "parent": (directory.st_dev, directory.st_ino, directory.st_uid), "executables": {}})
        entry["executables"][binary] = executable
        if len(self.logs) > 8 or len(entry["executables"]) > 8:
            raise RuntimeError("builder ownership scope exceeded its bound")

    def _files(self, log):
        expected = self.logs[log]
        parent = log.parent.lstat()
        if (not stat.S_ISDIR(parent.st_mode)
                or (parent.st_dev, parent.st_ino, parent.st_uid) != expected["parent"]
                or file_id(log) != expected["identity"]):
            raise RuntimeError("builder log/directory identity changed")
        for path, identity in expected["executables"].items():
            if file_id(path, executable=True) != identity:
                raise RuntimeError("registered builder executable changed")
        return expected

    def _lsof(self, log, pid=None):
        paths = [str(log)]
        arguments = ["/usr/sbin/lsof", "-n", "-P", "-F0pugfDi"]
        if pid is not None:
            arguments += ["-a", "-p", str(pid)]
            paths += [str(path) for path in self.logs[log]["executables"]]
        result = subprocess.run(arguments + ["--", *paths], stdin=subprocess.DEVNULL,
            capture_output=True, timeout=15, check=False,
            env={"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "C", "LC_ALL": "C"})
        # This bounds accepted parser input after capture, not subprocess allocation.
        if len(result.stdout) > 65536 or result.stderr or result.returncode not in (0, 1):
            raise RuntimeError("targeted builder file observation failed")
        if result.returncode == 1 and not result.stdout:
            return {}
        if result.returncode != 0:
            raise RuntimeError("incomplete builder file observation")
        return lsof_records(result.stdout)

    def _identity(self, pid):
        value = BsdInfo()
        ctypes.set_errno(0)
        count = self.proc.proc_pidinfo(pid, 3, 0, ctypes.byref(value), ctypes.sizeof(value))
        if count == 0 and ctypes.get_errno() in (errno.ESRCH, errno.ENOENT):
            return None
        if (count != ctypes.sizeof(value) or value.pid != pid or value.uid != os.getuid()
                or value.ruid != value.uid or value.svuid != value.uid
                or value.pgid != pid or not value.start_sec or value.start_usec >= 1000000):
            raise RuntimeError("builder UID/start/process-group identity is unqualified")
        return (pid, value.pgid, value.uid, value.start_sec, value.start_usec)

    def _observe(self, log, pid):
        expected = self._files(log)
        before = self._identity(pid)
        if before is None:
            return None
        rows = self._lsof(log, pid)
        after = self._identity(pid)
        if before != after:
            # Dead, or a new process now owns this pid. The lsof bytes are not
            # one generation, so the caller lists holders again.
            raise _Rediscover()
        row = rows.get(pid)
        if row is None and not rows:
            return None  # Caller repeats exact-log discovery before claiming absence.
        if set(rows) != {pid}:
            raise RuntimeError("targeted observation returned another process")
        if int(row.get("u", -1)) != before[2] or int(row.get("g", -1)) != before[1]:
            raise RuntimeError("builder file/process owner observations disagree")
        files = []
        for item in row["files"]:
            try:
                files.append((item["f"], int(item["D"], 16), int(item["i"])))
            except (KeyError, ValueError):
                raise RuntimeError("builder file identity is incomplete") from None
        if not any(fd.isdecimal() and (dev, ino) == expected["identity"][:2]
                   for fd, dev, ino in files):
            raise RuntimeError("builder has no exact owned log descriptor")
        matched = [path for path, identity in expected["executables"].items()
                   if any(fd == "txt" and (dev, ino) == identity[:2] for fd, dev, ino in files)]
        if len(matched) != 1:
            raise RuntimeError("builder executable text identity is unqualified")
        self._files(log)
        return {"identity": before, "log": str(log), "binary": str(matched[0])}

    def _holders_once(self):
        observed = []
        for log in self.logs:
            self._files(log)
            rows = self._lsof(log)
            if len(rows) > 32:
                raise RuntimeError("builder holder scope exceeded its bound")
            for pid in rows:
                item = self._observe(log, pid)
                if item is not None:
                    observed.append(item)
        return observed

    def _holders(self):
        # `index` returns as soon as it spawns the builder. The first
        # observation races that process, and lsof can straddle an exit or
        # pid reuse. Repeat exact-log discovery. Four unsettled scans still
        # raise, and cleanup then keeps the roots.
        for _attempt in range(4):
            try:
                return self._holders_once()
            except _Rediscover:
                continue
        raise RuntimeError("builder identity changed during file observation")

    def observe(self):
        """Record one ordinary observation; no builder or timing outcome is required."""
        try:
            holders = self._holders()
        except Exception:
            self.unqualified = True
            self.observations.append({"result": "unqualified"})
            raise
        self.seen.update((tuple(item["identity"]), item) for item in holders)
        self.observations.append({"result": "qualified", "builders": holders})
        return holders

    def cleanup(self):
        """Observe quiescence or stop only identity-fenced, log-owning builder groups."""
        summary = {"scope": "owned LastSeek index.log holders only", "events": self.events,
                   "result": "unverified_roots_must_be_retained"}
        try:
            if self.unqualified:
                raise RuntimeError("an earlier builder observation was unqualified; roots must be retained")
            deadline = time.monotonic() + 5
            holders = self.observe()
            while holders and time.monotonic() < deadline:
                time.sleep(0.2)
                holders = self.observe()
            for item in holders:
                pid = item["identity"][0]
                for sig in (signal.SIGTERM, signal.SIGKILL):
                    try:
                        current = self._observe(Path(item["log"]), pid)
                    except _Rediscover:
                        raise RuntimeError(
                            "builder identity changed during file observation"
                        ) from None
                    if current is None:
                        break
                    if current != item:
                        raise RuntimeError("builder changed before its owned group stop")
                    try:
                        os.killpg(pid, sig)
                    except ProcessLookupError:
                        break
                    self.events.append({**item, "signal": sig.name})
                    until = time.monotonic() + 5
                    while time.monotonic() < until:
                        if self._identity(pid) is None:
                            break
                        time.sleep(0.1)
                    if self._identity(pid) is None:
                        break
            remaining = self.observe()
            if remaining:
                raise RuntimeError("owned builder log descriptors remain open")
            for item in self.seen.values():
                until = time.monotonic() + 5
                while True:
                    try:
                        os.killpg(item["identity"][0], 0)
                    except ProcessLookupError:
                        break
                    if time.monotonic() >= until:
                        raise RuntimeError("a builder group remains; roots must be retained")
                    time.sleep(0.1)
            summary["result"] = "verified_owned_builder_absence"
        except Exception:
            summary["result"] = "unverified_roots_must_be_retained"
            raise
        finally:
            summary["observed_builders"] = list(self.seen.values())
            summary["observations"] = self.observations
            summary["registered_logs"] = [str(path) for path in self.logs]
            (self.output / "builder-cleanup.json").write_text(json.dumps(summary, indent=2) + "\n")
