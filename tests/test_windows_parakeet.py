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


def test_continuous_listening_signals_onset_before_final_text(speech):
    out = io.StringIO()
    voice = b"\x00\x20" * 1600
    quiet = b"\x00\x00" * 1600

    def mic():
        for _ in range(2):
            for pcm in [voice] * 3 + [quiet] * 5:
                yield pcm, 16000, True, False

    def transcribe(pcm, rate):
        assert json.loads(out.getvalue().splitlines()[-1]) == {"onset": True}
        assert voice in pcm and rate == 16000
        return "Wait, use a new tab."

    speech.stream(SimpleNamespace(device="gpu", transcribe=transcribe), out, mic())
    assert list(map(json.loads, out.getvalue().splitlines())) == [{"ready": True}] + [
        {"onset": True}, {"text": "Wait, use a new tab.", "quiet": True},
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


def test_playback_and_uncertain_overlap_never_reach_recognizer(speech):
    out = io.StringIO()
    voice, quiet = b"\x00\x20" * 480, bytes(960)
    frames = [None] * 10 + [quiet] * 20 + [voice] * 5 + [None] * 6 + [voice] * 6 + [quiet] * 21
    speech.stream(None, out, ((p, 16000, False, False) for p in frames))
    assert list(map(json.loads, out.getvalue().splitlines())) == [
        {"ready": False}, {"onset": True}, {"text": ""},
    ]


@pytest.mark.parametrize("continuous", [False, True])
def test_only_fresh_speech_after_playback_is_accepted(speech, continuous):
    out = io.StringIO()
    voice, quiet = b"\x00\x20" * 480, bytes(960)
    frames = [None, voice, voice, voice] + [quiet] * 20 + [voice] * 6 + [quiet] * 20
    recognizer = SimpleNamespace(device="gpu", transcribe=lambda pcm, rate: "Fresh command")
    speech.stream(recognizer, out, ((p, 16000, False, False) for p in frames), continuous)
    prefix = [{"ready": False}, {"onset": True}] if continuous else []
    assert list(map(json.loads, out.getvalue().splitlines())) == prefix + [{"text": "Fresh command", "quiet": True}]


def test_overlap_can_interrupt_but_cannot_approve(speech):
    out = io.StringIO()
    frames = [(b"\x00\x20" * 480, 16000, True, True)] * 6 + [(bytes(960), 16000, True, False)] * 20
    speech.stream(SimpleNamespace(device="gpu", transcribe=lambda *_: "yes"), out, frames)
    assert json.loads(out.getvalue().splitlines()[-1]) == {"text": "yes", "quiet": False}

def test_roman_display_preserves_english_numbers_and_negation():
    from freefall.audio.windows_shunya import roman

    assert roman("Chrome खोलो") == "Chrome kholo"
    assert roman("Calculator में 23 plus 19 करो") == "Calculator mein 23 plus 19 karo"
    assert roman("Chrome बंद मत करो") == "Chrome band mat karo"


def test_live_draft_never_becomes_a_final_or_crosses_turns():
    from threading import Event

    from freefall.audio.vad import VADEvent
    from freefall.audio.windows_shunya import LiveDecoder

    started, release = Event(), Event()

    def delayed(pcm, draft):
        started.set()
        assert release.wait(2)
        return "yes"

    live = LiveDecoder(SimpleNamespace(decode=delayed, transcribe=lambda pcm, rate: "मत करो"))
    try:
        live.start(0)
        live.submit(VADEvent("speech", b"a", 0.6), 16000, True)
        assert started.wait(2)
        live.start(1)
        live.submit(VADEvent("end", b"b", 2), 16000, False)
        release.set()
        live.pending.result(timeout=2)
        assert live.poll() == {"generation": 2, "quiet": False, "display": "mat karo", "text": "मत करो"}
        assert live.poll() is None
    finally:
        release.set()
        live.close()


def test_live_updates_are_display_only():
    from freefall.audio.vad import VADEvent
    from freefall.audio.windows_shunya import LiveDecoder

    live = LiveDecoder(SimpleNamespace(decode=lambda pcm, draft: "Chrome खोलो"))
    try:
        live.start(0)
        live.submit(VADEvent("speech", b"a", 0.6), 16000, True)
        live.pending.result(timeout=2)
        assert live.poll() == {"partial": "Chrome kholo", "generation": 1}
        live.reset()
        assert live.poll() is None
    finally:
        live.close()

def test_shunya_repetition_and_timeout_never_become_commands(monkeypatch):
    import pytest
    from concurrent.futures import Future
    from freefall.audio import windows_shunya as stt

    monkeypatch.setattr(stt, "heard_speech", lambda *_: True)
    model = SimpleNamespace(decode=lambda _: "close " + "tain " * 10)
    assert stt.Shunya.transcribe(model, b"x", 16000) == ""
    live = stt.LiveDecoder(model)
    try:
        live.pending = Future()
        live.deadline = 0
        with pytest.raises(TimeoutError):
            live.poll()
    finally:
        live.close()


@pytest.mark.parametrize("model", ["groq", "cloud", "../other"])
def test_only_local_models_can_start(tmp_path, monkeypatch, model):
    from freefall.audio.windows_shunya import Shunya, TrialError

    monkeypatch.setenv("GROQ_API_KEY", "unused")
    with pytest.raises(TrialError, match="Invalid local model"):
        Shunya(tmp_path, model)


def test_late_final_never_published():
    from concurrent.futures import Future
    from freefall.audio.windows_shunya import LiveDecoder

    live = LiveDecoder(None)
    try:
        live.pending = Future()
        live.pending.set_result("yes")
        live.deadline = 0
        with pytest.raises(TimeoutError):
            live.poll()
        assert live.poll() is None
    finally:
        live.close()


def test_stop_fences_every_session():
    import io

    from freefall.audio.windows_parakeet import sessions

    reply = io.StringIO()
    requests = sessions(io.StringIO('{"stream":true}\nSTOP\n{}\nSTOP\n' * 20), reply)
    assert [raw for raw, _ in requests] == ['{"stream":true}', '{}'] * 20
    assert reply.getvalue().splitlines() == ["STOPPED"] * 40


@pytest.mark.parametrize("separate", [False, True])
def test_managed_cuda_warm_failure_retries_cpu(monkeypatch, tmp_path, separate):
    import os
    import sys
    from types import SimpleNamespace
    from freefall.audio.windows_shunya import Shunya, LiveDecoder

    devices = []

    class Model:
        def __init__(self, path, device, compute_type, **kwargs):
            devices.append((device, compute_type))

        def transcribe(self, *args, **kwargs):
            raise RuntimeError("out of memory")

    runtime = tmp_path / "turbo/voice-runtime"
    gpu = tmp_path / "turbo-cuda/voice-runtime" if separate else runtime
    (gpu / "nvidia/cublas/bin").mkdir(parents=True)
    if separate:
        (gpu.parent / "ready").touch()
        runtime.mkdir(parents=True)
    (runtime / "faster_whisper").mkdir()
    monkeypatch.setattr(sys, "path", sys.path.copy())
    monkeypatch.setenv("PATH", os.environ["PATH"])
    monkeypatch.delenv("DEW_STT_CPU", raising=False)
    monkeypatch.setattr(os, "add_dll_directory", lambda _: None, raising=False)
    monkeypatch.setitem(sys.modules, "faster_whisper", SimpleNamespace(WhisperModel=Model))
    monkeypatch.setitem(sys.modules, "ctranslate2", SimpleNamespace(get_supported_compute_types=lambda _: {"int8_float16"}))
    model = Shunya(runtime.parent / "stt-trial", "turbo")
    assert devices == [("cuda", "int8_float16"), ("cpu", "int8")]
    monkeypatch.setenv("DEW_STT_CPU", "1")
    devices.clear()
    assert Shunya(runtime.parent / "stt-trial", "turbo").device == "cpu"
    assert devices == [("cpu", "int8")]
    decoder = LiveDecoder(model)
    decoder.start(0)
    assert decoder.next_preview == float("inf")
    decoder.close()
