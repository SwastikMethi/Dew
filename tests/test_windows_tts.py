import threading

import pytest

from freefall.audio.windows_tts import chunks, stream


def test_order_and_lookahead():
    rendered = threading.Event()
    played, events = [], []

    def render(text):
        if text == "Next?":
            rendered.set()
        return text

    def play(text):
        assert rendered.wait(2)
        played.append(text)

    stream(7, "First 3.14. Next? Next?", render, play, events.append)
    assert played == ["First 3.14.", "Next?", "Next?"]
    assert events == ["PLAYING 7 0", "PLAYING 7 1", "PLAYING 7 2", "DONE 7 3"]
    assert max(map(len, chunks("x" * 4000))) <= 240
    with pytest.raises(ValueError):
        list(chunks(" "))


def test_failure_stops_queue():
    events = []

    def fail(_):
        raise RuntimeError

    with pytest.raises(RuntimeError):
        stream(3, "One. Two.", str, fail, events.append)
    assert events == ["PLAYING 3 0"]


def test_cloud_rejects_redirects_and_bad_audio(monkeypatch):
    import http.client
    from freefall.audio.windows_tts import cloud_pcm, wav

    class Endpoint:
        status = 302

        def __init__(self, host, timeout):
            assert host == "api.openai.com" and timeout == 10

        def request(self, method, url, body, headers):
            assert method == "POST" and url == "/v1/audio/speech"
            assert headers["Authorization"] == "Bearer dummy"

        def getresponse(self):
            return self

        def getheader(self, *_):
            return "audio/pcm"

        def read(self, limit):
            return b"x" * limit

        def close(self):
            pass

    monkeypatch.setattr(http.client, "HTTPSConnection", Endpoint)
    with pytest.raises(ValueError):
        cloud_pcm("Hello", "dummy")
    Endpoint.status = 200
    with pytest.raises(ValueError):
        wav(cloud_pcm("Hello", "dummy"))
    for invalid in (b"", b"x"):
        with pytest.raises(ValueError):
            wav(invalid)
    assert wav(bytes(48)).startswith(b"RIFF")


@pytest.mark.parametrize("selection", ["local", "cloud"])
def test_worker_recovers_offline_once(monkeypatch, capsys, selection):
    import io
    import sys
    import types

    import numpy as np

    from freefall.audio import windows_tts as tts

    played, attempts = [], []

    class Engine:
        def __init__(self, *_):
            pass

        def create(self, text, **kwargs):
            return np.zeros(48), 24000

    def offline(text, _):
        attempts.append(text)
        raise TimeoutError

    monkeypatch.setattr(sys, "path", sys.path.copy())
    monkeypatch.setattr(sys, "argv", ["worker", ".", ".", selection])
    monkeypatch.setattr(sys, "stdin", io.StringIO('[1,"First. Second."]\n[2,"Third."]\n'))
    monkeypatch.setattr(tts, "credential", lambda: "dummy")
    monkeypatch.setattr(tts, "cloud_pcm", offline)
    monkeypatch.setitem(sys.modules, "kokoro_onnx", types.SimpleNamespace(Kokoro=Engine))
    monkeypatch.setitem(sys.modules, "winsound", types.SimpleNamespace(
        SND_MEMORY=4, SND_NODEFAULT=2, PlaySound=lambda audio, _: played.append(audio),
    ))
    tts.main()
    assert attempts == (["First."] if selection == "cloud" else [])
    assert len(played) == 3
    lines = capsys.readouterr().out.splitlines()
    assert lines == (["LOCAL"] if selection == "cloud" else []) + [
        "PLAYING 1 0", "PLAYING 1 1", "DONE 1 2", "PLAYING 2 0", "DONE 2 1",
    ]
