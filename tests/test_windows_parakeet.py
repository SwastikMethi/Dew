import asyncio
import importlib
import io
import json
import sys
from types import SimpleNamespace

import pytest


@pytest.fixture
def speech(monkeypatch, tmp_path):
    monkeypatch.setenv("FREEFALL_PARAKEET_MODEL", str(tmp_path))
    sys.modules.pop("freefall.audio.windows_parakeet", None)
    module = importlib.import_module("freefall.audio.windows_parakeet")
    monkeypatch.setattr(module, "log", lambda _: None)
    monkeypatch.setattr(module, "heard_speech", lambda *_: True)
    return module


def test_continuous_listening_signals_onset_before_final_text(speech, monkeypatch):
    out = io.StringIO()
    voice = b"\x00\x20" * 1600
    quiet = b"\x00\x00" * 1600

    async def mic():
        for _ in range(2):
            for pcm in [voice] * 3 + [quiet] * 5:
                yield pcm, 16000

    def transcribe(pcm, rate):
        assert json.loads(out.getvalue().splitlines()[-1]) == {"onset": True}
        assert voice in pcm and rate == 16000
        return "Wait, use a new tab."

    monkeypatch.setattr(speech, "mic_chunks", mic)
    asyncio.run(speech.stream(SimpleNamespace(device="gpu", transcribe=transcribe), out))
    assert list(map(json.loads, out.getvalue().splitlines())) == [
        {"onset": True}, {"text": "Wait, use a new tab."},
    ] * 2


def test_gpu_failure_retries_identical_audio_on_cpu(speech, monkeypatch):
    import numpy as np

    seen = []
    class Model:
        def __init__(self, device):
            self.device = device

        def recognize(self, wave, sample_rate):
            seen.append((self.device, wave.copy(), sample_rate))
            if self.device == "gpu":
                raise RuntimeError("GPU failed")
            return "Open Notepad."

    monkeypatch.setattr(speech, "load_model", lambda device: (np, Model(device)))
    rec = speech.Recognizer()
    assert rec.transcribe(b"\x00\x01" * 3000, 16000) == "Open Notepad."
    assert [x[0] for x in seen] == ["gpu", "cpu"]
    assert np.array_equal(seen[0][1], seen[1][1])
    assert rec.device == "cpu"


def test_failed_cpu_retry_never_returns_a_transcript(speech, monkeypatch):
    import numpy as np

    def broken(*_args, **_kwargs):
        raise RuntimeError("inference failed")

    monkeypatch.setattr(speech, "load_model", lambda device: (np, SimpleNamespace(recognize=broken)))
    rec = speech.Recognizer()
    with pytest.raises(RuntimeError):
        rec.transcribe(b"\x00\x01" * 3000, 16000)


def test_gpu_initialization_failure_starts_cpu(speech, monkeypatch):
    seen = []
    def load(device):
        seen.append(device)
        if device == "gpu":
            raise RuntimeError("CUDA unavailable")
        return None, object()

    monkeypatch.setattr(speech, "load_model", load)
    rec = speech.Recognizer()
    assert rec.device == "cpu"
    assert seen == ["gpu", "cpu"]
