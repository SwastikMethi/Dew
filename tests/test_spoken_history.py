import asyncio
from types import SimpleNamespace
from unittest.mock import AsyncMock

from freefall.brain import RunResult
from freefall.config import Config
from freefall.server.session import Session


def test_history_prefers_spoken_facts_and_falls_back_to_summary():
    async def run():
        session = Session(Config())
        session.memory = True
        session.emit = AsyncMock()
        try:
            async def finish(_):
                return RunResult("done", summary="Suggested five destinations")

            task = session.tasks.add("Suggest places", activate=True)
            session.current = task.id
            brain = SimpleNamespace(run=finish, cfg=SimpleNamespace(guide=False), said=["Lalbagh, Cubbon Park, Nandi Hills"])
            await session.plan(brain, task)
            assert session.history[-1][1] == "Lalbagh, Cubbon Park, Nandi Hills"

            brain.said = []
            task = session.tasks.add("Another task", activate=True)
            session.current = task.id
            await session.plan(brain, task)
            assert session.history[-1][1] == "Suggested five destinations"
        finally:
            await session.close()

    asyncio.run(run())
