import asyncio
import json
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest

from freefall.config import Config
from freefall.server.session import Session
from freefall.telemetry import Telemetry


@pytest.mark.parametrize("case", ["project", "typed", "voice", "workflow", "guest", "no_owner", "replay", "model",
                                  "failed", "asked", "stopped", "one_time", "malformed", "invented", "secret",
                                  "payment", "otp", "provider_error", "sensitive"])
def test_learning(case, tmp_path):
    async def run():
        text = {"project":"For Dew we chose WebView2", "workflow": "I usually review the diff before testing",
                "sensitive": "I have asthma", "one_time": "Keep replies short this time",
                "secret": "My API key is sk-example", "payment": "I use 4111 1111 1111 1111",
                "otp": "My login code is 123456"}.get(case, "I prefer short replies")
        calls = []

        async def stream(messages, *, max_tokens):
            calls.append(messages)
            if case == "provider_error":
                raise RuntimeError(text)
            note = dict(kind="workflow" if case == "workflow" else "preference",
                        topic_key="reply_length", sensitive=case == "sensitive",
                        body="invented" if case == "invented" else text)
            if case == "project":
                note.update(kind="project_summary", topic_key="summary", project_name="Dew")
            yield "{" if case == "malformed" else json.dumps(note)

        ws = SimpleNamespace(send=AsyncMock())
        session = Session(Config(provider="fake:demo", decider="fake"), ws)
        session.telemetry = Telemetry(tmp_path, session.clock, session.id)
        session.owner = case != "no_owner"
        await session.create(dict(platform="windows", capabilities=[] if case == "guest" else ["memory.proposals"]))
        session.fresh = AsyncMock()
        status = {"asked":"asked", "failed":"error", "stopped":"stopped"}.get(case,"done")
        result = SimpleNamespace(status=status, summary="done", error="")
        brain = SimpleNamespace(provider=SimpleNamespace(stream=stream), cfg=SimpleNamespace(guide=False),
                                run=AsyncMock(return_value=result), said=[])
        session.brain = lambda *a, **kw: brain
        if case == "model":
            await session.start(text, user=False)
        else:
            data = dict(text=text, source="voice" if case == "voice" else "typed", replay=case=="replay")
            await session.receive(json.dumps({"type":"input.text.append", "data":data}))
        await session.job
        events = [json.loads(call.args[0]) for call in ws.send.await_args_list]
        assert bool(events[0]["data"].get("memory_proposals")) == (case not in ("guest","no_owner"))
        notes = [e["data"] for e in events if e["type"] == "memory.proposed"]
        assert bool(notes) == (case in ("project","typed","voice","workflow","sensitive")), (events,len(calls))
        if notes:
            assert notes[0]["body"] == text and notes[0]["task_id"] == 1
            assert notes[0]["sensitive"] == (case == "sensitive")
            if case == "project":
                assert notes[0]["project_name"] == "Dew"
                session.memory = 'project: "Dew" "Use Rust"'
                session._history.append("private")
                session.guide_history.append("private")
                await session.receive(json.dumps({"type":"memory.set","data":{"text":'project: "Rain" "Use Python"'}}))
                assert not session._history and not session.guide_history
        assert len(calls) == int(bool(notes) or case in ("malformed","invented","provider_error"))
        if calls:
            assert [m.content for m in calls[0][1:]] == [text]
        session.telemetry.close()
        if session.learning:
            assert text not in session.telemetry.path.read_text()
    asyncio.run(run())


def test_chatgpt_extraction_has_no_command_tool():
    from unittest.mock import Mock
    from freefall.providers.chatgpt import ChatGPTProvider
    from freefall.server.learning import extract, PROMPT

    async def run():
        provider = ChatGPTProvider()
        queue = asyncio.Queue()
        queue.put_nowait({"method":"item/agentMessage/delta","params":{"delta":"{}"}})
        queue.put_nowait({"method":"turn/completed","params":{}})
        client = Mock()
        client.request = AsyncMock(side_effect=[{"thread":{"id":"test"}},{"turn":{"id":"turn"}}])
        client.subscribe.return_value = queue
        provider._client = AsyncMock(return_value=client)
        assert await extract(provider,"I prefer short replies") is None
        params = client.request.await_args_list[0].args[1]
        assert params["baseInstructions"] == PROMPT
        assert params["dynamicTools"] == [] and params["ephemeral"]
    asyncio.run(run())


def test_correction_quotes_are_grounded():
    from freefall.server.learning import extract

    text = "Earlier I had a bike, now I have a car."
    note = dict(kind="fact", topic_key="vehicle", body="I have a car", previous="I had a bike", sensitive=False)

    async def stream(messages, **kwargs):
        assert [m.content for m in messages[1:]] == [text]
        yield json.dumps(note)

    def learn():
        return asyncio.run(extract(SimpleNamespace(stream=stream), text))

    assert learn() == note
    for previous in ("I had a truck", "I have a car", "", True):
        note["previous"] = previous
        assert learn() is None
    note.pop("previous")
    note["body"] = text
    assert learn() is None


def test_windows_service_identity_omits_private_endpoint_details():
    cfg = Config(provider="openai-compatible:local", decider="local", stt="off")
    cfg.base_urls["openai-compatible"] = "https://example.invalid/private-path?key=hidden"
    session = SimpleNamespace(cfg=cfg)
    services = Session.windows_services(session)
    assert not services["provider_named"]
    endpoint = services["service_origins"]["openai-compatible"]
    assert endpoint.startswith("https://example.invalid#") and "private" not in endpoint and "hidden" not in endpoint
    cfg.named = frozenset({"provider"})
    cfg.base_urls["openai-compatible"] = "https://example.invalid/another-path"
    services = Session.windows_services(session)
    assert services["provider_named"] and services["service_origins"]["openai-compatible"] != endpoint
