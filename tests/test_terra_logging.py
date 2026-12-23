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
        log.event("interrupt", reason="stop")
    log.close()
    assert not log.failed and not files[1].exists() and all(f.exists() for f in files[2:])
    assert "fixtureSecret" not in files[0].read_text()
    assert [(e["task_id"], e["turn"]) for e in read_run(files[0]) if e["type"] == "interrupt"] == [("a",1),("b",1)]
    broken = TerraLog(files[0], None, "x")
    broken.event("input")
    assert broken.failed
