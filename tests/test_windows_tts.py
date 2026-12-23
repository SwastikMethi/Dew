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

        def request(self, method, path, body, headers):
            assert method == "POST" and path == "/v1/audio/speech"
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
