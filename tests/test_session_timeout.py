import asyncio
from types import SimpleNamespace
from unittest.mock import AsyncMock

from brain_host import as_brain_host

from freefall.config import Config
from freefall.server.session import Session


def test_only_verified_windows_terra_drive_is_uncapped(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    session = Session(Config())
    session.mode, session.platform, session.owner = "drive", "windows", True
    monkeypatch.setenv("FREEFALL_TERRA_PORTABLE", "1")
    assert session.task_timeout is None
    assert session.brain(model=object()).cfg.max_seconds is None
    for key, value in [("mode", "background"), ("platform", "macos"), ("owner", False)]:
        with monkeypatch.context() as m:
            m.setattr(session, key, value)
            assert session.task_timeout == 120
    monkeypatch.delenv("FREEFALL_TERRA_PORTABLE")
    assert session.task_timeout == 120


def test_session_timeout_reports_a_stopped_task_with_a_timeout_reason():
    async def run():
        session = Session(Config(max_seconds=0))
        session.emit = AsyncMock()
        task = session.tasks.add("offline test", activate=True)
        session.current = task.id

        async def wait_for_model(_):
            await asyncio.Event().wait()

        try:
            await session.plan(SimpleNamespace(run=wait_for_model), task)
            session.emit.assert_any_await("error", code="timeout", message="Task exceeded its time limit")
            assert session.describe(session.tasks.get(task.id))["state"] == "stopped"
            assert session.tasks.notes(task.id) == ["Task exceeded its time limit"]
            assert session.current is None
            assert session.status == "Listening"
        finally:
            await session.close()

    asyncio.run(run())
