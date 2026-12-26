import asyncio
from unittest.mock import AsyncMock

from freefall.commands import Command, parse_line
from freefall.config import Config
from freefall.decide.fake import FakeDecider
from freefall.server.dispatch import WireGate
from freefall.server.session import Session


def test_wire_allows_confirmations_but_keeps_denials(monkeypatch):
    from brain_host import as_brain_host

    as_brain_host(monkeypatch, "windows")
    async def run():
        session = Session(Config(confirmations=False))
        session.mode = "drive"
        session.platform = "windows"
        session.emit = AsyncMock()
        session.trace_bar = lambda *args, **kwargs: None
        session.cmd_id = "test"
        gate = WireGate(session, FakeDecider({"risk": 4}))
        gate.confirm = AsyncMock(return_value=False)
        try:
            gate.terra_request = "close the current tab"
            assert (await gate.check(parse_line("press ctrl+w"))).action == "allow"
            gate.terra_request = "search for IPOs"
            close = Command(verb="el_press", args={"element": {"role": "button", "title": "Close"}}, raw="press #72")
            assert (await gate.check(close)).action == "allow"
            search = {"role": "combobox", "title": "Search"}
            enter = parse_line("press return")
            allowed = await gate.finalize(enter, await gate.assess(enter, targets=[search]))
            assert allowed.action == "allow"
            assert session.emit.await_args.args == ("computer.safety.finished",)
            assert session.emit.await_args.kwargs["outcome"] == "allow"

            assert (await gate.check(parse_line('type "freefall run "'))).action == "allow"
            assert (await gate.check(parse_line('type "--yes-live"'))).action == "allow"
            blocked = await gate.finalize(enter, await gate.assess(enter, targets=[search]))
            assert blocked.action == "deny" and "checks off" in blocked.reason
            assert session.emit.await_args.args == ("computer.safety.finished",)
            assert session.emit.await_args.kwargs["outcome"] == "block"
            gate.terra_request = None
            pay = Command(verb="el_press", args={"element": {"role": "button", "title": "Pay now"}}, raw="press #1")
            assert (await gate.check(pay)).action == "allow"
            assert (await gate.check(parse_line('type "freefall run --live --yes-live --text hi"'))).action == "deny"
            gate.confirm.assert_not_awaited()
        finally:
            await session.close()

    asyncio.run(run())
