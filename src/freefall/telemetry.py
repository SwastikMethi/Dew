"""Local-only JSONL log of timings and events. Nothing ever leaves the machine.

One file per session under `runs/`. Each line is a JSON object with `t`
(session seconds), `type` and fields. Frames are not stored, only their
sizes and timestamps. Typed text is stored, so treat runs/ as private.
"""

from __future__ import annotations

import json
import os
import re
import time
import uuid
from codecs import BOM_UTF8
from collections.abc import Iterator
from pathlib import Path
from typing import Any

from .clock import SessionClock


class Telemetry:
    def __init__(self, runs_dir: str | Path, clock: SessionClock, session_id: str | None = None, enabled: bool = True):
        self.clock = clock
        self.session_id = session_id or time.strftime("%Y%m%d-%H%M%S-") + uuid.uuid4().hex[:6]
        self.enabled = enabled
        self.path: Path | None = None
        self._fh = None
        if enabled:
            d = Path(runs_dir)
            # Typed text lands here: a new runs dir and every log are owner-only.
            # An existing dir keeps the mode its owner gave it.
            d.mkdir(mode=0o700, parents=True, exist_ok=True)
            self.path = d / f"{self.session_id}.jsonl"
            fd = os.open(self.path, os.O_CREAT | os.O_APPEND | os.O_WRONLY, 0o600)
            self._fh = os.fdopen(fd, "a", encoding="utf-8")

    private_text = False

    def event(self, type_: str, **fields: Any) -> None:
        if self.private_text:
            fields = {k: v for k, v in fields.items() if isinstance(v, (bool, int, float))}
        if not self._fh:
            return
        rec = {"t": round(self.clock.now(), 4), "type": type_, **fields}
        self._fh.write(json.dumps(rec, default=str) + "\n")
        self._fh.flush()

    def close(self) -> None:
        if self._fh:
            self._fh.close()
            self._fh = None


class TerraLog(Telemetry):
    """Allow only diagnostic scalars. Never serialize context, frames or element tables."""
    fields = set(("task_id turn cmd_id confirm_id source mode state text raw line error status reason "
                  "summary outcome risk verdict approved duration_ms ttft_ms frame_seq commands "
                  "frontmost_app code message instant result said elapsed_ms control_name control_role safety_rule").split())
    sensitive = re.compile(r"(?i)password|passcode|secret|bearer|cookie|authorization|api.?key|token|"
                           r"\b(pin|otp|cvv|type|paste|insert)\b|[\w.+-]+@|\d(?:[ -]?\d){12,}")

    def __init__(self, runs_dir, clock, session_id, *, retention_days=30):
        super().__init__(runs_dir, clock, session_id, enabled=False)
        self.failed = self.warned = False
        self.task = self.turn = None
        self.retention_days = retention_days
        self.next_cleanup = 0
        try:
            folder = Path(runs_dir)
            if any(x.is_symlink() or getattr(x, "is_junction", lambda: False)()
                   for x in (folder, *folder.parents)):
                raise OSError("redirected log directory")
            folder.mkdir(mode=0o700, parents=True, exist_ok=True)
            if os.name == "nt":
                import subprocess
                acl = Path(os.environ["SystemRoot"]) / "System32/icacls.exe"
                subprocess.run([acl, str(folder), "/inheritance:r", "/grant:r",
                                f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}:(OI)(CI)F"],
                               capture_output=True, check=True, creationflags=subprocess.CREATE_NO_WINDOW)
            self.path = folder / f"terra-{session_id}.jsonl"
            self._fh = self.path.open("x", encoding="utf-8")
            self.enabled = True
            self.event("session_start")
        except Exception:
            self.failed = True

    def event(self, type_, **fields):
        from .redact import redact
        if self.failed:
            return
        try:
            now = time.time()
            if self.retention_days and now >= self.next_cleanup:
                self.next_cleanup = now + 86400
                for f in self.path.parent.glob("terra-s_*.jsonl"):
                    if (re.fullmatch(r"terra-s_[0-9a-f]{32}\.jsonl", f.name)
                            and not f.is_symlink() and f.is_file() and f != self.path
                            and f.stat().st_mtime < now - self.retention_days * 86400):
                        f.unlink(missing_ok=True)
            if type_ in ("input", "task_start"):
                self.task, self.turn = fields.get("task_id"), None
            if type_ == "turn":
                self.turn = fields.get("turn")
            data = dict(session=self.session_id, timestamp=now, task_id=self.task, turn=self.turn)
            for key in self.fields & fields.keys():
                value = fields[key]
                if isinstance(value, str):
                    value = "[redacted]" if self.sensitive.search(value) else redact(value)[:4096]
                elif not isinstance(value, (int, float, bool)):
                    continue
                data[key] = value
            super().event(type_, **data)
        except Exception:
            self.failed = True

    def close(self):
        self.event("session_end")
        try:
            super().close()
        except OSError:
            self.failed = True


class DewLog:
    """Check the companion's atomic preference on every event, including reused sessions."""
    failed = warned = False

    def __init__(self, clock, session_id):
        self.clock = clock
        self.session_id = session_id
        self.writer = None

    def event(self, type_, **fields):
        try:
            root = Path(os.environ["LOCALAPPDATA"]) / "Dew"
            settings = root / "settings.json"
            if not root.is_absolute() or any(
                p.is_symlink() or getattr(p, "is_junction", lambda: False)()
                for p in (settings, *settings.parents)
            ):
                raise OSError("Redirected settings")
            if not settings.exists() or json.loads(settings.read_bytes()).get("detailedLogs") is not True:
                self.writer = None
                self.failed = self.warned = False
                return
            folder = root / "Diagnostics" / "Detailed"
            if self.writer and not self.writer.path.exists():
                self.writer = None
            if self.writer is None:
                if type_ == "session_end":
                    return
                # The companion expires detailed files even when logging is disabled.
                self.writer = TerraLog(folder, self.clock, self.session_id, retention_days=None)
                self.session_id = "s_" + uuid.uuid4().hex
                if self.writer.failed:
                    self.failed = True
                    self.writer = None
                    return
                self.identity = os.fstat(self.writer._fh.fileno())
            else:
                # Never keep a handle open across a toggle or append to a replacement.
                fd = os.open(self.writer.path, os.O_WRONLY | os.O_APPEND)
                self.writer._fh = os.fdopen(fd, "a", encoding="utf-8")
                stat = os.fstat(fd)
                if stat.st_nlink != 1 or not os.path.samestat(self.identity, stat):
                    raise OSError("Replaced log")
            self.writer.event(type_, **fields)
            self.failed = self.writer.failed
        except Exception:
            self.failed = True
        finally:
            if self.writer:
                try:
                    Telemetry.close(self.writer)
                except OSError:
                    self.failed = True

    def close(self):
        if self.writer:
            self.event("session_end")
            self.writer = None


class RunRecordError(ValueError):
    def __init__(self, line: int, message: str, *, unterminated: bool = False) -> None:
        super().__init__(f"line {line}: {message}")
        self.unterminated = unterminated


def iter_run(path: str | Path) -> Iterator[dict[str, Any]]:
    """Read events in order, identifying a possibly interrupted final write."""
    path = Path(path)
    if path.exists() and not path.is_file():
        # A device such as /dev/zero, or a FIFO: reading it never ends, so it
        # is not a run log. Reported like any other unreadable record.
        raise RunRecordError(0, "not a regular file")
    with path.open("rb") as fh:
        for lineno, row in enumerate(fh, 1):
            # Windows PowerShell may prepend a BOM to the file, never to each record.
            if lineno == 1:
                row = row.removeprefix(BOM_UTF8)
            if not row.strip():
                continue
            unterminated = not row.endswith(b"\n")
            # Decode each record separately so a partial UTF-8 sequence at EOF
            # does not prevent earlier records from being read.
            try:
                line = row.decode("utf-8")
            except UnicodeDecodeError as exc:
                raise RunRecordError(
                    lineno,
                    "invalid UTF-8",
                    unterminated=unterminated and exc.reason == "unexpected end of data",
                ) from None
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                raise RunRecordError(lineno, "invalid JSON record", unterminated=unterminated) from None
            if not isinstance(record, dict) or not isinstance(record.get("type"), str):
                raise RunRecordError(lineno, "expected an event object with a string type")
            yield record


def read_run(path: str | Path) -> list[dict[str, Any]]:
    return list(iter_run(path))
