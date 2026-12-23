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
