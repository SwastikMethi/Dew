"""Local Parakeet worker for the Windows voice commands."""

from __future__ import annotations

import asyncio
import json
import os
import sys
import time
from pathlib import Path

from .sources import mic_chunks, read_wav
from .utterance import clean_transcript, heard_speech
from .vad import EnergyVAD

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


async def listen() -> tuple[bytes, int]:
    vad = EnergyVAD()
    started = time.monotonic()
    ready = False
    async for pcm, rate in mic_chunks():
        if not ready:
            print("READY", file=sys.stderr, flush=True)
            ready = True
        if time.monotonic() - started >= 12 and not vad._active:
            return b"", rate
        for event in vad.feed(pcm, emit_speech=False):
            if event.kind == "end":
                return event.pcm, rate
    return b"", 16000


def emit_transcript(recognizer, pcm, rate, replies):
    started = time.monotonic()
    text = recognizer.transcribe(pcm, rate)
    log(f"device={recognizer.device} duration_ms={int((time.monotonic()-started)*1000)}")
    if len(text.encode("utf-8")) > 2000 or any(ord(c) < 32 for c in text):
        raise ValueError("Invalid transcript")
    print(json.dumps({"text": text}), file=replies, flush=True)


async def stream(recognizer, replies):
    vad = EnergyVAD()
    idle_since = time.monotonic()
    ready = False
    async for pcm, rate in mic_chunks():
        if not ready:
            print("READY", file=sys.stderr, flush=True)
            ready = True
        for event in vad.feed(pcm, emit_speech=False):
            if event.kind == "start":
                print('{"onset":true}', file=replies, flush=True)
            elif event.kind == "end":
                await asyncio.to_thread(emit_transcript, recognizer, event.pcm, rate, replies)
                idle_since = time.monotonic()
        if not vad._active and time.monotonic() - idle_since >= 12:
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
            if continuous:
                asyncio.run(stream(recognizer, replies))
                return
            if "wav" in request:
                pcm, rate = read_wav(request["wav"])
            else:
                pcm, rate = asyncio.run(listen())
            emit_transcript(recognizer, pcm, rate, replies)
        except Exception as exc:
            log(f"error={type(exc).__name__}")
            print(json.dumps({"error": "Local speech failed"}), file=replies, flush=True)
            if continuous:
                return


if __name__ == "__main__":
    main()
