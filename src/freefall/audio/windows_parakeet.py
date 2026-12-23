"""Local Parakeet worker for the Windows voice commands."""

from __future__ import annotations

import json
import os
import sys
import time
from contextlib import closing
from pathlib import Path

from .sources import read_wav
from .utterance import clean_transcript, heard_speech
from .vad import EnergyVAD, rms_dbfs

MODEL = Path(os.environ["FREEFALL_PARAKEET_MODEL"])
_dll_handles = []


def log(event: str) -> None:
    try:
        path = Path.home() / ".freefall" / "voice.log"
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.exists() and path.stat().st_size > 1024 * 1024:
            os.replace(path, path.with_suffix(".log.1"))
        with path.open("a", encoding="utf-8") as f:
            f.write(f"{time.time():.3f} parakeet {event}\n")
    except OSError:
        print("LOG_FAILED", file=sys.stderr, flush=True)


def load_model(device: str, profile: bool = False):
    import numpy as np
    import onnx_asr
    import onnxruntime as ort

    options = ort.SessionOptions()
    options.intra_op_num_threads = 4
    options.log_severity_level = 3
    options.enable_profiling = profile
    providers = ["CUDAExecutionProvider", "CPUExecutionProvider"] if device == "gpu" else ["CPUExecutionProvider"]
    variant = "int8"
    model = onnx_asr.load_model(
        "nemo-conformer-tdt", str(MODEL), quantization=variant,
        sess_options=options, providers=providers,
        preprocessor_config={"use_numpy_preprocessors": False, "providers": ["CPUExecutionProvider"]},
    )
    if device == "gpu" and "CUDAExecutionProvider" not in model.asr._encoder.get_providers():
        raise RuntimeError("CUDA unavailable")
    if device == "gpu":
        model.asr._encoder.disable_fallback()
        model.asr._decoder_joint.disable_fallback()
    return np, model


class Recognizer:
    def __init__(self):
        self.device = "gpu"
        try:
            self.np, self.model = load_model(self.device)
        except Exception:
            self.fallback()
        log(f"device={self.device}")

    def fallback(self):
        self.device = "cpu"
        self.model = None
        print("FALLBACK", file=sys.stderr, flush=True)
        log("fallback=cpu")
        self.np, self.model = load_model("cpu")

    def transcribe(self, pcm: bytes, rate: int) -> str:
        if not heard_speech(pcm, rate):
            return ""
        wave = self.np.frombuffer(pcm[:len(pcm) // 2 * 2], self.np.int16).astype(self.np.float32) / 32768
        try:
            text = self.model.recognize(wave, sample_rate=rate)
        except Exception:
            if self.device != "gpu":
                raise
            self.fallback()
            text = self.model.recognize(wave, sample_rate=rate)
        return clean_transcript(str(text))


def emit_transcript(recognizer, pcm, rate, replies, *, quiet=False):
    started = time.monotonic()
    text = recognizer.transcribe(pcm, rate)
    log(f"device={recognizer.device} duration_ms={int((time.monotonic()-started)*1000)}")
    if len(text.encode("utf-8")) > 2000 or any(ord(c) < 32 for c in text):
        raise ValueError("Invalid transcript")
    print(json.dumps({"text": text, "quiet": quiet}), file=replies, flush=True)


def stream(recognizer, replies, frames, continuous=True):
    vad = EnergyVAD()
    idle_since = time.monotonic()
    ready = False
    quiet_ms = 500
    quiet = False
    for pcm, rate, protected, playback in frames:
        if not vad._active and not vad._voiced_samples:
            quiet = True
        quiet = quiet and not playback
        if not ready:
            if continuous:
                print(json.dumps({"ready": protected}), file=replies, flush=True)
            print("READY", file=sys.stderr, flush=True)
            ready = True
        if pcm is None:
            # Never splice the ends of an utterance across playback or a lost packet.
            if vad._active:
                idle_since = time.monotonic()
                print('{"text":""}', file=replies, flush=True)
                if not continuous:
                    return
            vad = EnergyVAD()
            quiet_ms = 0
        elif quiet_ms < 500:
            quiet_ms = quiet_ms + 30 if rms_dbfs(pcm) < vad.min_db else 0
        else:
            for event in vad.feed(pcm, emit_speech=False):
                if event.kind == "start" and continuous:
                    print('{"onset":true}', file=replies, flush=True)
                elif event.kind == "end":
                    emit_transcript(recognizer, event.pcm, rate, replies, quiet=quiet)
                    if not continuous:
                        return
                    idle_since = time.monotonic()
        if not vad._active and time.monotonic() - idle_since >= 12:
            if not continuous:
                print('{"text":""}', file=replies, flush=True)
                return
            print('{"idle":true}', file=replies, flush=True)
            idle_since = time.monotonic()


def main() -> None:
    # ONNX Runtime writes provider failures to stdout. Reserve the pipe for replies.
    replies = sys.stdout
    sys.stdout = sys.stderr
    # Keep DLL directory handles alive for the life of the worker.
    runtime = Path(os.environ["FREEFALL_PARAKEET_RUNTIME"])
    directories = list((runtime / "nvidia").glob("*/bin"))
    os.environ["PATH"] = os.pathsep.join(map(str, directories)) + os.pathsep + os.environ.get("PATH", "")
    for directory in directories:
        _dll_handles.append(os.add_dll_directory(str(directory)))
    recognizer = Recognizer()
    for line in sys.stdin:
        continuous = False
        try:
            request = json.loads(line)
            continuous = request.get("stream") is True
            if not continuous and "wav" in request:
                emit_transcript(recognizer, *read_wav(request["wav"]), replies)
                continue
            from .windows_mic import DeviceChanged, mic_chunks

            try:
                with closing(mic_chunks()) as frames:
                    stream(recognizer, replies, frames, continuous)
            except DeviceChanged:
                if not continuous:
                    raise
                print('{"reconnect":true}', file=replies, flush=True)
            if continuous:
                return
        except Exception as exc:
            log(f"error={type(exc).__name__}")
            print(json.dumps({"error": "Local speech failed"}), file=replies, flush=True)
            if continuous:
                return


if __name__ == "__main__":
    main()
