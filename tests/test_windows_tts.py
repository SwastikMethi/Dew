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


def test_local_lead_in_splits_at_a_clause_without_changing_the_answer():
    text = "Here is the first part of your answer, followed by a longer explanation of the results."
    parts = list(chunks(text))
    assert parts[0] == "Here is the first part of your answer,"
    assert " ".join(parts) == text
    assert list(chunks(text, short_start=False)) == [text]


def test_failure_stops_queue():
    events = []

    def fail(_):
        raise RuntimeError

    with pytest.raises(RuntimeError):
        stream(3, "One. Two.", str, fail, events.append)
    assert events == ["PLAYING 3 0"]


def test_invalid_pcm():
    from freefall.audio.windows_tts import wav

    for invalid in (b"", b"x"):
        with pytest.raises(ValueError):
            wav(invalid)
    assert wav(bytes(48)).startswith(b"RIFF")


@pytest.mark.parametrize("selection", ["local", "cloud"])
def test_worker_stays_local_even_with_legacy_selection(monkeypatch, capsys, selection):
    import io
    import sys
    import types

    import numpy as np

    from freefall.audio import windows_tts as tts

    played, rendered = [], []

    class Engine:
        def __init__(self, *_):
            pass

        def create(self, text, **kwargs):
            rendered.append(text)
            return np.zeros(48), 24000

    monkeypatch.setattr(sys, "path", sys.path.copy())
    monkeypatch.setattr(sys, "argv", ["worker", ".", ".", selection])
    monkeypatch.setattr(sys, "stdin", io.StringIO('[0,"First."]\n[1,"First. Second."]\n[2,"Third."]\n[0,"Discard."]\n'))
    monkeypatch.setattr("socket.socket.connect", lambda *_: pytest.fail("Remote speech attempt"))
    monkeypatch.setitem(sys.modules, "kokoro_onnx", types.SimpleNamespace(Kokoro=Engine))
    monkeypatch.setitem(sys.modules, "sounddevice", None)
    monkeypatch.setitem(sys.modules, "winsound", types.SimpleNamespace(
        SND_MEMORY=4, SND_NODEFAULT=2, PlaySound=lambda audio, _: played.append(audio),
    ))
    tts.main()
    assert len(played) == 3
    if rendered[0] == "Hi.":
        rendered.pop(0)
    assert rendered == ["First.", "Second.", "Third.", "Discard."]
    lines = capsys.readouterr().out.splitlines()
    assert lines == [
        "PLAYING 1 0", "PLAYING 1 1", "DONE 1 2", "PLAYING 2 0", "DONE 2 1",
    ]


def test_cancel_during_render_keeps_the_model_and_drops_stale_audio(monkeypatch, capsys):
    import sys
    import types

    import numpy as np

    from freefall.audio import windows_tts as tts

    rendering, resume = threading.Event(), threading.Event()
    loads, writes = [], []

    class Engine:
        def __init__(self, *_):
            loads.append(True)

        def create(self, text, **kwargs):
            if text == "Interrupted.":
                rendering.set()
                assert resume.wait(2)
            return np.zeros(480), 24000

    class Output:
        def __init__(self, **kwargs):
            pass

        def start(self):
            pass

        def write(self, block):
            writes.append(len(block))

        def stop(self):
            pass

        def close(self):
            pass

    def requests():
        yield '[1,"Interrupted."]'
        assert rendering.wait(2)
        yield '[1,null]'
        resume.set()
        yield '[2,"Next."]'

    monkeypatch.setattr(sys, "path", sys.path.copy())
    monkeypatch.setattr(sys, "argv", ["worker", ".", ".", "local"])
    monkeypatch.setattr(sys, "stdin", requests())
    monkeypatch.setitem(sys.modules, "kokoro_onnx", types.SimpleNamespace(Kokoro=Engine))
    monkeypatch.setitem(sys.modules, "sounddevice", types.SimpleNamespace(RawOutputStream=Output))
    tts.main()
    assert loads == [True]
    assert writes == [960]
    assert capsys.readouterr().out.splitlines() == ["CANCELLED 1", "PLAYING 2 0", "DONE 2 1"]


def test_libra_cuda_single_phrase(monkeypatch):
    import sys
    from types import SimpleNamespace

    import numpy as np

    from freefall.audio.windows_tts import Libra

    calls = []

    def model(**kw):
        calls.append(kw)
        return SimpleNamespace(sample_rate=24000, synthesize=lambda text, lang: np.zeros(32))

    monkeypatch.setitem(sys.modules, "libra_tts", SimpleNamespace(LibraTTS=model))
    voice = Libra("local")
    assert list(chunks("मैं देख रही हूँ। Chrome is ready.")) == ["मैं देख रही हूँ।", "Chrome is ready."]
    assert voice.create("हिंदी")[1] == voice.create("Chrome")[1] == 24000
    assert calls == [{"model": "local", "backend": "cuda", "batch_size": 1}]


def test_libra_reserves_recognizer_memory(monkeypatch, tmp_path):
    import sys
    from types import SimpleNamespace
    from freefall.audio.windows_tts import Libra

    cuda = SimpleNamespace(is_available=lambda: True, mem_get_info=lambda: (1_249_999_999, 4_000_000_000))
    monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(cuda=cuda))
    monkeypatch.setitem(sys.modules, "libra_tts", SimpleNamespace(LibraTTS=lambda **kw: pytest.fail("GPU full")))
    with pytest.raises(RuntimeError, match="insufficient free VRAM"):
        Libra(tmp_path / "libra-cuda/voice-models/libra")
