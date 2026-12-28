import asyncio
import base64
import io
import json
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest
from PIL import Image

from freefall import windows_models as models


@pytest.mark.parametrize(
    "url",
    [
        "http://example.com",
        "https://user@example.com",
        "https://x/?key=secret",
        "https://x/#private",
        "http://localhost.example.com",
        "https://x\\@example.com",
    ],
)
def test_custom_destination_rejects_unsafe_addresses(url):
    with pytest.raises(ValueError):
        models.destination("openai-compatible", url)


def test_fixed_destinations_cannot_be_overridden():
    for vendor in models.CLOUD:
        assert models.destination(vendor, "https://other.invalid") == models.DEFAULT_BASE_URLS[vendor]


def test_local_compatible_server_receives_only_the_test_frame(monkeypatch):
    seen = []

    class Server(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append((self.path, self.headers.get("Authorization")))
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"data":[{"id":"vision"},{"id":"bad model"}]}')

        def do_POST(self):
            seen.append((self.path, self.headers.get("Authorization")))
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            parts = [p for m in body["messages"] if isinstance(m["content"], list) for p in m["content"]]
            image = next(p["image_url"]["url"] for p in parts if p["type"] == "image_url")
            frame = Image.open(io.BytesIO(base64.b64decode(image.split(",")[1])))
            assert frame.size == (500, 100)
            assert frame.getpixel((50, 50))[0] > 200 and frame.getpixel((100, 50))[0] < 40
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(b'data: {"choices":[{"delta":{"content":"red red red red red"}}]}\n\ndata: [DONE]\n\n')

    monkeypatch.setattr(models.secrets, "choice", lambda items: items[0])
    for key in ("DEW_PLANNER_KEY", "FREEFALL_OPENAI_COMPATIBLE_BASE_URL"):
        monkeypatch.setenv(key, "")
    with HTTPServer(("127.0.0.1", 0), Server) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            request = {
                "vendor": "openai-compatible",
                "url": f"http://127.0.0.1:{server.server_port}/v1",
                "key": "dummy",
            }
            assert asyncio.run(models.run(request))["models"] == ["vision"]
            assert asyncio.run(models.run(dict(request, model="vision")))["verified"] == "vision"
            assert seen == [("/v1/models", "Bearer dummy"), ("/v1/chat/completions", "Bearer dummy")]
        finally:
            server.shutdown()


def test_runtime_refuses_corrupt_archive(tmp_path, monkeypatch):
    from contextlib import nullcontext
    from freefall import windows_local as local

    response = local.httpx.Response(200, content=b"bad", request=local.httpx.Request("GET", local.ARCHIVE))
    monkeypatch.setattr(local.httpx, "stream", lambda *a, **kw: nullcontext(response))
    monkeypatch.setattr(local, "SIZE", 3)
    with pytest.raises(ValueError, match="verification failed"):
        local.install(tmp_path)
    assert not list(tmp_path.iterdir())


def test_windows_inventory_and_listener(tmp_path, monkeypatch):
    import os
    import socket
    from freefall import windows_local as local

    if os.name != "nt":
        pytest.skip("Windows only")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    info = local.manage({"action": "list"})["inventory"]
    assert info["ram"] > 0 and not info["runtime"]
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        port = listener.getsockname()[1]
        assert local.owned(port, os.getpid())
        assert not local.owned(port, 0)


def test_private_worker_closes_with_job(tmp_path, monkeypatch):
    import os
    import subprocess
    import sys
    from freefall import windows_local as local

    if os.name != "nt":
        pytest.skip("Windows only")
    pytest.importorskip("win32job")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    monkeypatch.setenv("DEW_PLANNER_KEY", "test-secret")
    (local.root() / local.VERSION).mkdir(parents=True)
    popen = subprocess.Popen

    def listener(cmd, **kw):
        assert "DEW_PLANNER_KEY" not in kw["env"] and kw["env"]["OLLAMA_NO_CLOUD"] == "1"
        code = (
            "import os,socket,time; s=socket.socket();"
            "s.bind(('127.0.0.1',int(os.environ['OLLAMA_HOST'].split(':')[1])));"
            "s.listen();time.sleep(30)"
        )
        return popen([sys.executable, "-I", "-B", "-c", code], **kw)

    monkeypatch.setattr(subprocess, "Popen", listener)
    job, worker, _ = local.start()
    job.Close()
    worker.wait(timeout=5)


def test_managed_ollama_models_are_explicit_instruction_variants():
    from freefall import windows_local

    assert all(model.endswith("-instruct") for model in windows_local.MODELS)
    assert "qwen3-vl:4b" in windows_local.LEGACY
    assert windows_local.LEGACY.isdisjoint(windows_local.MODELS)


def test_chatgpt_login_and_catalog(monkeypatch):
    from freefall.providers import chatgpt

    opened = []
    monkeypatch.setattr(models.os, "startfile", opened.append, raising=False)

    class Adapter:
        codex_bin = "fixture"
        closed = False
        account = None

        async def _client(self, *, sign_in):
            if self.account is None:
                assert sign_in
                self.login_events = asyncio.Queue()
                await sign_in(self)
            else:
                assert sign_in is None
            return self

        async def request(self, method, params):
            if method == "account/login/start":
                self.login_events.put_nowait({"loginId": "other", "success": False})
                self.login_events.put_nowait({"loginId": "one", "success": True})
                return {"authUrl": "https://auth.openai.com/test", "loginId": "one"}
            if method == "account/read":
                return {"account": {"type": "chatgpt"}}
            assert method == "model/list" and self.account
            if params["cursor"]:
                return {"data": [{"id": "two"}, {"id": "hidden", "hidden": True}]}
            return {"data": [{"model": "one"}], "nextCursor": "page2"}

    adapter = Adapter()
    monkeypatch.setattr(chatgpt, "create", lambda *_: adapter)
    for resume in (None, "one"):
        result = asyncio.run(models.run({"vendor": "chatgpt", "resume": resume}))
        assert result["models"] == ["one", "two"]
    assert opened == ["https://auth.openai.com/test"]
