import os
import time
from types import SimpleNamespace

from freefall.telemetry import TerraLog, read_run


def test_turn_trace(tmp_path):
    files = [tmp_path / ("terra-s_" + str(i)*32 + ".jsonl") for i in range(3)]
    files.append(tmp_path / "other.jsonl")
    for f, days in zip(files[1:], (31, 29, 35)):
        f.touch()
        os.utime(f, (0, time.time()-days*86400))
    log = TerraLog(tmp_path, SimpleNamespace(now=lambda: 1), "s_"+"0"*32)
    for task in ("a", "b"):
        log.event("input", source="voice", text="password fixtureSecret")
        log.event("task_start", task_id=task)
        log.event("turn", turn=1, context="fixtureSecret")
        log.event("shortcut", text="close window")
        log.event("reply_cut", raw='type "fixtureSecret"')
        log.event("computer.safety.finished", outcome="block", reason="not allowed")
        log.event("answer", text="affirmative")
        log.event("interrupt", reason="stop")
    log.close()
    assert not log.failed and not files[1].exists() and all(f.exists() for f in files[2:])
    assert "fixtureSecret" not in files[0].read_text()
    assert [(e["task_id"], e["turn"]) for e in read_run(files[0]) if e["type"] == "interrupt"] == [("a",1),("b",1)]
    assert [e["text"] for e in read_run(files[0]) if e["type"] == "answer"] == ["affirmative"] * 2
    broken = TerraLog(files[0], None, "x")
    broken.event("input")
    assert broken.failed


def test_safety_diagnostics_keep_control_and_matched_rule_without_secrets(tmp_path, monkeypatch):
    import asyncio
    from brain_host import as_brain_host
    as_brain_host(monkeypatch, "windows")
    from freefall.commands import Command
    from freefall.decide.fake import FakeDecider
    from freefall.safety.gate import SafetyGate, Verdict
    from freefall.server.dispatch import WireGate

    log = TerraLog(tmp_path, SimpleNamespace(now=lambda: 1), "s_"+"a"*32)
    class Session:
        state = {}
        cmd_id = "c_test"
        async def emit(self, *args, **kwargs):
            pass
        def trace_bar(self, kind, **fields):
            log.event(kind, **fields)

    gate = WireGate.__new__(WireGate)
    SafetyGate.__init__(gate, FakeDecider({"risk": 0}), platform="windows", confirmations=False)
    gate.s = Session()
    gate.terra_request = "compare morning flights"
    def deny(el, reason):
        cmd = Command(verb="el_press", args={"element": el}, raw="press #83")
        result = asyncio.run(gate.finalize(cmd, Verdict("confirm", reason)))
        assert result.action == "deny"
        assert result.reason == "clarify one explicit action and target"
    deny({"role":"button", "title":"Save and apply morning filter"},
         'target is button "Save and apply morning filter"')
    deny({"role":"password", "title":"privateValue"}, 'target is password "Save"')
    log.close()
    rows = [e for e in read_run(log.path) if e["type"] == "safety_diagnostic"]
    assert rows[0]["control_name"] == "Save and apply morning filter"
    assert rows[0]["control_role"] == "button"
    assert rows[0]["safety_rule"] == "requested_action_missing"
    assert rows[0]["cmd_id"] == "c_test"
    assert "privateValue" not in log.path.read_text()
    assert rows[1]["control_name"] == "[redacted]"


def test_companion_reused_session(tmp_path, monkeypatch):
    import asyncio
    from brain_host import as_brain_host
    from freefall.config import Config
    from freefall.server.session import Session

    as_brain_host(monkeypatch, "windows")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    monkeypatch.setenv("DEW_WINDOWS_HOST", "1")
    monkeypatch.setenv("DEW_COMPANION_LOGS", "1")
    settings = tmp_path / "Dew/settings.json"
    settings.parent.mkdir(exist_ok=True)
    folder = settings.parent / "Diagnostics/Detailed"
    for owner in (False, True):
        session = Session(Config())
        session.owner = owner
        asyncio.run(session.create({"platform": "windows", "capabilities": ["memory.proposals"]}))
        session.trace_bar("input", text="before")
        assert not folder.exists()
        settings.write_text('{"detailedLogs":true}')
        session.trace_bar("input", text="open notes")
        if not owner:
            assert not folder.exists()
            settings.unlink()
    session.trace_bar("action", line="click", frame="screen pixels")
    session.trace_bar("error", message="password abc")
    session.trace_bar("input", text="second task")
    path, = folder.glob("*.jsonl")
    data = path.read_text()
    assert all(s in data for s in ("open notes", "click", "second task", "[redacted]"))
    assert not any(s in data for s in ("before", "screen pixels", "abc"))
    for state in ("false", "1", '"true"'):
        settings.write_text('{"detailedLogs":' + state + '}')
        session.trace_bar("input", text="after")
        assert path.read_text() == data
    path.unlink()
    settings.write_text('{"detailedLogs":true}')
    session.trace_bar("input", text="again")
    session.telemetry.close()
    new, = folder.glob("*.jsonl")
    assert "again" in new.read_text() and "session_end" in new.read_text()
    new.unlink()
    folder.rmdir()
    folder.touch()
    session.trace_bar("input", text="failed")
    assert session.telemetry.failed
