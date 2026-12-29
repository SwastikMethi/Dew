import asyncio
import json
import uuid
import pytest
from brain_host import as_brain_host
from test_background_recovery import planner, refuse
from test_server import HEADER, client, frame, send, until, ack
from freefall.server import recovery as r


@pytest.mark.parametrize("task,button,editor", [
    ("Open Gmail and compose a draft email sending it to myself", "Compose", "Body"),
    ("Open WhatsApp, search for BHAI and send him a message saying hi.", "WhatsApp", "Message"),
])
def test_replans_before_composing_and_confirms_once(monkeypatch, tmp_path, task, button, editor):
    from test_elements import payload

    as_brain_host(monkeypatch, "windows")
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    monkeypatch.setenv("DEW_WINDOWS_HOST", "1")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    steps = ["click 90 88", "press #1", 'type #1 "hello"', "press #1", 'done "sent"']
    planner(monkeypatch, [[step] for step in steps], [])

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["ax.elements"]) as (ws, s):
            s.cfg.provider = "chatgpt:gpt-6.1-terra"
            s.cfg.decider = "local"
            monkeypatch.setattr(s, "require_key", lambda *_: None)
            await send(ws, "ax.elements", **payload(size=(128, 96)))
            await send(ws, "input.text.append", text=task,
                       terra_voice=True, source="voice")
            sent, approvals = [], []
            async with asyncio.timeout(10):
                while True:
                    event = json.loads(await ws.recv())
                    kind, data = event["type"], event["data"]
                    assert kind != "error", (sent, data)
                    if kind == "confirm.request":
                        assert len(sent) == 2 and not approvals
                        approvals.append(data["cmd_id"])
                        await send(ws, "confirm.reply", confirm_id=data["confirm_id"], approved=True)
                        continue
                    elif kind == "computer.commands":
                        cmd, = data["cmds"]
                        assert cmd["line"] == steps[len(sent)+1]
                        if len(sent) == 2:
                            assert approvals == [cmd["cmd_id"]]
                        await ack(ws, cmd)
                        if cmd["line"].startswith("done"):
                            break
                        sent.append(cmd["line"])
                    elif kind != "computer.label.updated" or not data["label"].startswith("Trying another"):
                        continue
                    seq = 18 + len(sent)
                    title = [button, editor, "Send", "Sent"][len(sent)]
                    el = dict(n=1, role="field" if title == editor else "button", title=title, x=1, y=1, w=20, h=20)
                    image = frame(seq, ["red", "green", "blue", "white"][len(sent)])
                    await ws.send(HEADER.pack(1, float(seq), seq) + image[HEADER.size:])
                    await send(ws, "media.frame.meta", seq=seq, display=7, captured=seq-0.1)
                    await send(ws, "ax.elements", **payload(el, seq=seq, size=(128, 96)))
    asyncio.run(run())


def test_retention(tmp_path):
    now = 2000000
    r.write_event(tmp_path, now - 604800, {})
    r.write_event(tmp_path, now - 604799, {})
    other = tmp_path / "failure-user.json"
    other.touch()
    r.cleanup(tmp_path, now)
    assert len(list(tmp_path.iterdir())) == 2 and other.exists()


def test_pending():
    p = r.Pending("t", "title", ("a",), 1, r.UNKNOWN, "click", (), 10)
    assert p.answer("yes", ("a",), 1) == "skip"
    assert p.answer("yes", ("b",), 1) == "expired"
    assert p.answer("no", ("a",), 11) == "expired"
    assert p.answer("maybe", ("a",), 1) == "unclear"
    p.question = r.EXHAUSTED
    assert p.answer("no", ("a",), 1) == "stop"
    assert p.answer("yes", ("a",), 1) == "retry"


def test_log(monkeypatch, tmp_path):
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    async def run():
        d = r.Diagnostics()
        d.record("token", "secret", "typed text", 1, uuid.uuid4(), error="SendInput: accepted 0/3 win32=5 secret")
        await d.close()
        assert not d.failed
        data = next(r.directory().glob("*.json")).read_text()
        assert json.loads(data)["attempt"] == 1
        assert json.loads(data)["client_error"] == "unrecognized"
        assert all(word not in data for word in ["token", "secret", "typed text"])
    asyncio.run(run())


@pytest.mark.parametrize("scenario", ["limit", "unknown", "verified", "stop", "control", "duplicate", "decline", "resume"])
def test_companion(monkeypatch, tmp_path, scenario):
    as_brain_host(monkeypatch, "windows")
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    monkeypatch.setenv("DEW_WINDOWS_HOST", "1")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    seen = []
    turns = [["press ctrl+l"], ["press ctrl+t"], ["press ctrl+f"], ["press ctrl+a"]]
    if scenario in ("verified", "duplicate"):
        turns = [turns[0], ["EFFECT_CONFIRMED"], ['done "verified"']]
    if scenario == "duplicate":
        turns[2] = turns[0]
    if scenario == "resume":
        turns[1] = ['done "verified"']
    planner(monkeypatch, turns, seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "chatgpt:gpt-6.1-terra"
            monkeypatch.setattr(s, "require_key", lambda *_: None)
            await send(ws, "input.text.append", text="compare prices", terra_voice=True, source="typed")
            cmd = (await until(ws, "computer.commands"))["cmds"][0]
            if scenario in ("verified", "unknown", "duplicate", "resume"):
                await refuse(ws, cmd, "SendInput: accepted 1/3 win32=5")
                await until(ws, "computer.label.updated", label="Checking what changed")
                await ws.send(frame(18, "red" if scenario in ("verified", "duplicate") else "white"))
                if scenario == "duplicate":
                    await until(ws, "task.updated", state="stopped")
                    return
                if scenario == "verified":
                    done = (await until(ws, "computer.commands"))["cmds"][0]
                    assert done["line"].startswith("done")
                    await ack(ws, done)
                else:
                    await until(ws, "say", text=r.UNKNOWN)
                await until(ws, "task.updated", state="done")
                assert bool(s.pending_recovery) == (scenario in ("unknown", "resume"))
                await until(ws, "computer.label.updated", label="Listening")
                if scenario == "resume":
                    await send(ws, "input.text.append", text="maybe", terra_voice=True, source="typed")
                    await until(ws, "say", text=r.UNKNOWN)
                    await until(ws, "task.updated", state="done")
                    await send(ws, "input.text.append", text="yes", terra_voice=True, source="voice")
                    await until(ws, "task.updated", state="active", title="yes")
                    done = (await until(ws, "computer.commands"))["cmds"][0]
                    assert done["line"].startswith("done")
                    assert "Never repeat" in seen[-1][1]
                    await ack(ws, done)
                    await until(ws, "task.updated", state="done")
                await s.diagnostics.close()
                assert any(json.loads(f.read_text()).get("client_error") == "SendInput: accepted 1/3 win32=5"
                           for f in r.directory().glob("failure-*.json"))
                return
            for i in range(3):
                await refuse(ws, cmd, "uia: unavailable: ax-press" if i == 1 or scenario == "control" else "stale_target")
                await until(ws, "computer.label.updated", label=f"Trying another approach ({i+1}/3)")
                if scenario == "stop":
                    await s.stop()
                    assert s.pending_recovery is None and len(seen) == 1
                    return
                await ws.send(frame(18+i))
                cmd = (await until(ws, "computer.commands"))["cmds"][0]
                assert cmd["seq"] == 18+i
            await refuse(ws, cmd, "stale_target")
            await until(ws, "say", text=r.EXHAUSTED)
            await until(ws, "task.updated", state="done")
            assert len(seen) == 4
            if scenario == "decline":
                await send(ws, "input.text.append", text="no", terra_voice=True, source="voice")
                await until(ws, "task.updated", state="stopped")
                assert len(seen) == 4
    asyncio.run(run())


def test_unavailable_storage(monkeypatch, tmp_path):
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    (tmp_path / "Dew").touch()

    async def run():
        d = r.Diagnostics()
        d.record("click", "drive", "unknown", 1, uuid.uuid4())
        await d.close()
        assert d.failed
    asyncio.run(run())


def test_fail_closed():
    assert r.classify("Dew cannot control its own window", False, True) == "self_target"
    assert r.classify("Dew is covering this target", False, True) == "self_target"
    assert r.classify("Input target unavailable", False, True) == "unavailable_target"
    assert r.classify("uia: unavailable: ax-press", False, True) == "control"
    assert r.classify("uia: act: ax-press", False, True) == "unknown"
    assert r.classify("no acknowledgement", False, True) == "unknown"
    assert r.classify("stale_target", True, False) == "blocked"
    assert r.classify("bad_command: secure text fields", False, True) == "protected"

@pytest.mark.parametrize("reason", [*sorted(r.CANCELLATIONS), None, "unknown_code", "invalid_yes", "allow"])
def test_ripple_decision(monkeypatch, tmp_path, reason):
    from test_elements import payload
    as_brain_host(monkeypatch, "windows")
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    monkeypatch.setenv("DEW_WINDOWS_HOST", "1")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    planner(monkeypatch, [["press #1"], ['done "ok"']], [])

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["ax.elements"]) as (ws, s):
            s.cfg.provider = "chatgpt:gpt-6.1-terra"
            monkeypatch.setattr(s, "require_key", lambda *_: None)
            el = dict(n=1, role="button", title="Send private_marker", x=1, y=1, w=20, h=20)
            await send(ws, "ax.elements", **payload(el, size=(128,96)))
            await send(ws, "input.text.append", text="send the message", terra_voice=True, source="typed")
            req = await until(ws, "confirm.request")
            assert req["approval_line"] == "press #1"
            await send(ws, "confirm.reply", confirm_id="stale", approved=True)
            key = req["confirm_id"]
            extra = {} if reason in (None, "allow") else {"reason": reason}
            await send(ws, "confirm.reply", confirm_id=key, approved=reason in ("allow", "invalid_yes"), **extra)
            await send(ws, "confirm.reply", confirm_id=key, approved=True)
            if reason == "allow":
                cmd = (await until(ws, "computer.commands"))["cmds"][0]
                assert cmd["cmd_id"] == req["cmd_id"]
                await ack(ws, cmd)
                return
            code = reason if reason in r.CANCELLATIONS else "cancelled"
            assert "[" + code + "]" in (await until(ws, "error"))["message"]
            await until(ws, "task.updated", state="stopped")
        for _ in range(100):
            if list(r.directory().glob("failure-*.json")):
                break
            await asyncio.sleep(.01)
        data = next(r.directory().glob("failure-*.json")).read_text()
        assert json.loads(data)["reason"] == code and "private_marker" not in data
    asyncio.run(run())

@pytest.mark.parametrize("source", ["typed", "voice"])
@pytest.mark.parametrize("title", ["Search", "Next", "Settings", "Cancel"])
def test_routine_bar_commands(monkeypatch, tmp_path, title, source):
    from test_elements import payload
    as_brain_host(monkeypatch, "windows")
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    monkeypatch.setenv("DEW_WINDOWS_HOST", "1")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    planner(monkeypatch, [["press #1"], ['done "ok"']], [])

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["ax.elements"]) as (ws, s):
            s.cfg.provider = "chatgpt:gpt-6.1-terra"
            monkeypatch.setattr(s, "require_key", lambda *_: None)
            el = dict(n=1, role="button", title=title, x=1, y=1, w=20, h=20)
            await send(ws, "ax.elements", **payload(el, size=(128,96)))
            await send(ws, "input.text.append", text="click " + title, terra_voice=True, source=source)
            async with asyncio.timeout(4):
                while True:
                    e = json.loads(await ws.recv())
                    assert e["type"] not in ("confirm.request", "error")
                    if e["type"] == "computer.commands":
                        assert [c["line"] for c in e["data"]["cmds"]] == ["press #1"]
                        await ack(ws, e["data"]["cmds"][0])
                        break
    asyncio.run(run())


@pytest.mark.parametrize("source", ["typed", "voice"])
@pytest.mark.parametrize("controls", ["app", "empty", "late", "absent", "moved", "active"])
def test_visual_desktop(monkeypatch, tmp_path, controls, source):
    from test_elements import payload
    as_brain_host(monkeypatch, "windows")
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    monkeypatch.setenv("DEW_WINDOWS_HOST", "1")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    seen = []
    from io import BytesIO
    from PIL import Image, ImageDraw
    from test_server import HEADER
    from freefall.providers.fake import FakeProvider

    def view(seq, x):
        screen = Image.new("RGB", (128, 96), "green" if x is None else "white")
        draw = ImageDraw.Draw(screen)
        draw.rectangle((0, 80, 127, 95), fill="black")
        if x is not None:
            draw.ellipse((x-6, 82, x+6, 94), fill="blue")
        buf = BytesIO()
        screen.save(buf, "JPEG")
        return HEADER.pack(1, float(seq), seq) + buf.getvalue()

    class Planner(FakeProvider):
        async def stream(self, messages, *, images, **kwargs):
            screen = Image.open(BytesIO(images[-1].jpeg))
            assert "taskbar icon once" in messages[0].content
            assert "Delete" not in messages[-1].content
            seen.append(images[-1].seq)
            if screen.getpixel((10, 10))[0] < 100:
                yield 'done "Chrome active"\n'
            else:
                x, = [x for x in (70, 90) if screen.getpixel((x, 88))[2] > 150]
                yield f'click {x} 88\ntype "wrong window"\n'

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["ax.elements"]) as (ws, s):
            s.cfg.provider = "chatgpt:gpt-6.1-terra"
            monkeypatch.setattr(s, "require_key", lambda *_: None)
            await ws.send(view(20, None if controls == "active" else 90))
            await send(ws, "media.frame.meta", seq=20, display=7, captured=19.9)
            el = dict(n=1, role="button", title="Search", x=0, y=0, w=22, h=22)
            if controls == "late":
                await send(ws, "ax.elements", **payload(dict(el, x=80, y=75, title="Delete"), seq=19, size=(128,96)))
            elif controls != "absent":
                await send(ws, "ax.elements", **payload(*([] if controls == "empty" else [el]), seq=20, size=(128,96)))
            await send(ws, "input.text.append", text="Open Chrome", terra_voice=True, source=source)
            posted = []
            async with asyncio.timeout(10):
                while True:
                    event = json.loads(await ws.recv())
                    kind, data = event["type"], event["data"]
                    assert kind not in ("confirm.request", "error"), data
                    if kind == "computer.label.updated" and data["label"].startswith("Trying another"):
                        assert controls == "moved"
                        await ws.send(view(21, 70))
                    if kind != "computer.commands":
                        continue
                    cmd, = data["cmds"]
                    if cmd["line"].startswith("done"):
                        await ack(ws, cmd)
                        break
                    if controls == "moved" and cmd["seq"] == 20:
                        await refuse(ws, cmd, "stale_target")
                        continue
                    posted.append(cmd["line"])
                    await send(ws, "computer.command.results", results=[dict(cmd_id=cmd["cmd_id"], at=21.5, ok=True)])
                    await ws.send(view(22, None))
                    await send(ws, "media.frame.meta", seq=22, display=7, captured=21.9)
            assert posted == ([] if controls == "active" else ["click 70 88" if controls == "moved" else "click 90 88"])
            assert seen == ([20] if controls == "active" else [20, 21, 22] if controls == "moved" else [20, 22])
    asyncio.run(run())


@pytest.mark.parametrize("source", ["typed", "voice"])
@pytest.mark.parametrize("task,steps", [
    ("Open Chrome", ["click 12 87", 'type "Google Chrome"', "click 41 23"]),
    ("Open shortcut", ["double 12 13"]),
    ("Open the second preview", ["click 90 88", "click 68 70"]),
    ("Move and scroll", ["drag 10 15 70 51", "scroll 66 55 0 120"]),
    ("Search", ["press ctrl+l", 'type "rain cloud"', "press return"]),
    ("Switch app", ["press alt+tab"]),
])
def test_visual_steps(monkeypatch, tmp_path, source, task, steps):
    from test_server import HEADER
    as_brain_host(monkeypatch, "windows")
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    monkeypatch.setenv("DEW_WINDOWS_HOST", "1")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    seen = []
    planner(monkeypatch, [[step] for step in steps] + [['done "verified"']], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True) as (ws, s):
            s.cfg.provider = "chatgpt:gpt-6.1-terra"
            s.cfg.decider = "local"
            monkeypatch.setattr(s, "require_key", lambda *_: None)
            await send(ws, "input.text.append", text=task, terra_voice=True, source=source)
            for i, expected in enumerate(steps):
                cmd, = (await until(ws, "computer.commands"))["cmds"]
                assert (cmd["line"], cmd["seq"]) == (expected, 17+i)
                await send(ws, "computer.command.results", results=[dict(cmd_id=cmd["cmd_id"], at=i+1, ok=True)])
                if i == 0 and task == "Open Chrome":
                    await asyncio.sleep(.15)
                    assert len(seen) == 1
                await ws.send(HEADER.pack(1, i+1.5, 18+i) + frame(color=["blue", "green", "red"][i])[HEADER.size:])
                await send(ws, "media.frame.meta", seq=18+i, display=7, captured=i+1.25)
            last, = (await until(ws, "computer.commands"))["cmds"]
            assert last["line"].startswith("done") and len(seen) == len(steps)+1
            await ack(ws, last)
    asyncio.run(run())
