"""Warm Windows speech worker. Requests and responses stay on local pipes."""
import io
import json
from pathlib import Path
import sys
import wave
import re
from concurrent.futures import ThreadPoolExecutor
from threading import Event, Lock


def chunks(text, *, short_start=True):
    if not isinstance(text, str) or not 0 < len(text) <= 4000 or not text.strip():
        raise ValueError("Invalid text")
    limit = 90 if short_start else 240
    for sentence in re.split(r'(?<=[.!?\u0964])\s+', text.strip()):
        if short_start and len(sentence) > 44:
            # Prefer a clause boundary. Never split a word just to start sooner.
            clause = re.search(r"[,;:]\s", sentence[14:41])
            end = 15 + clause.start() if clause else sentence.rfind(" ", 14, 41)
            if end > 0:
                yield sentence[:end]
                sentence = sentence[end:].lstrip()
        short_start = False
        while len(sentence) > limit:
            end = sentence.rfind(" ", 0, limit + 1)
            if end < 1:
                end = limit
            yield sentence[:end]
            sentence = sentence[end:].lstrip()
        if sentence:
            yield sentence


def stream(turn, text, render, play, status):
    # Exactly one chunk ahead. Never accumulate a whole answer in PCM.
    with ThreadPoolExecutor(max_workers=1) as worker:
        pending = None
        for seq, sentence in enumerate(chunks(text)):
            audio = render(sentence)
            if pending:
                pending.result()
            status(f"PLAYING {turn} {seq}")
            pending = worker.submit(play, audio)
        pending.result()
    status(f"DONE {turn} {seq + 1}")


def wav(pcm):
    if not 0 < len(pcm) <= 24000 * 2 * 120 or len(pcm) % 2:
        raise ValueError("Invalid PCM")
    audio = io.BytesIO()
    with wave.open(audio, "wb") as output:
        output.setparams((1, 2, 24000, 0, "NONE", "not compressed"))
        output.writeframes(pcm)
    return audio.getvalue()


class Libra:
    def __init__(self, model):
        from libra_tts import LibraTTS
        backend = "onnx" if (Path(model) / "onnx").is_dir() else "cuda"
        if backend == "cuda" and Path(model).parent.parent.name == "libra-cuda":
            import torch

            if not torch.cuda.is_available() or torch.cuda.mem_get_info()[0] < 1_250_000_000:
                raise RuntimeError("CUDA unavailable or insufficient free VRAM")
        self.engine = LibraTTS(model=str(model), backend=backend, batch_size=1)
        if backend == "cuda" and Path(model).parent.parent.name == "libra-cuda" and self.engine.backend.device.type != "cuda":
            raise RuntimeError("Libra could not initialize CUDA")
        self.backend = backend

    def create(self, text, **_):
        samples = self.engine.synthesize(text, lang="auto")
        if samples.ndim != 1:
            raise ValueError("Expected mono audio")
        return samples, self.engine.sample_rate


def main():
    runtime, model = map(Path, sys.argv[1:3])
    engine = None

    if model.name != "libra" or (model / "onnx").is_dir() or model.parent.parent.name == "libra-cuda":
        sys.path.insert(0, str(runtime))
        sys.path.append(str(runtime.parent / "voice-runtime"))

    try:
        import sounddevice as sd
    except (ImportError, OSError):
        sd = None

    def load():
        nonlocal engine
        if engine is None and model.name == "libra":
            engine = Libra(model)
        if engine is None:
            from kokoro_onnx import Kokoro
            engine = Kokoro(str(model / "kokoro-v1.0.int8.onnx"), str(model / "voices-v1.0.bin"))
        return engine

    prepared = None

    def render(text):
        nonlocal prepared
        cached, prepared = prepared, None
        if cached and cached[0] == text:
            return cached[1]
        import numpy as np
        samples, rate = load().create(text, voice="af_heart", speed=1.0, lang="en-us")
        if rate != 24000 or not 0 < len(samples) <= rate * 120 or not np.isfinite(samples).all():
            raise ValueError("Invalid audio")
        return wav((np.clip(samples, -1, 1) * 32767).astype("<i2").tobytes())

    def prepare(text):
        nonlocal prepared
        prepared = None
        if text:
            first = next(chunks(text))
            prepared = first, render(first)

    # A cancelled render may finish in the background, but cannot play or emit late events.
    output = Lock()

    def open_device(stopped):
        if sd is not None and not stopped.is_set():
            return sd.RawOutputStream(samplerate=24000, channels=1, dtype="int16", latency="low")

    def speak(turn, text, stopped, opening):
        device = None

        def report(message):
            with output:
                if stopped.is_set():
                    return
                if message.startswith("DONE") and device is not None:
                    device.stop()  # Drain the last buffer before opening the confirmation mic.
                print(message, flush=True)

        def synthesize(part):
            nonlocal device
            if stopped.is_set():
                raise InterruptedError
            data = render(part)
            if device is None and sd is not None and not stopped.is_set():
                device = opening.result()
                if device is not None and not stopped.is_set():
                    device.start()
            return data

        def play(data):
            with output:
                if stopped.is_set():
                    return
                if device is None:
                    import winsound
                    winsound.PlaySound(data, winsound.SND_MEMORY | winsound.SND_NODEFAULT)
                    return
                with wave.open(io.BytesIO(data)) as audio:
                    while block := audio.readframes(480):
                        if stopped.is_set():
                            device.abort()
                            return
                        device.write(block)

        try:
            stream(turn, text, synthesize, play, report)
        except Exception:
            report("FAILED")
        finally:
            if opening.exception() is None and opening.result() is not None:
                opening.result().close()

    requested = Event()

    def warm():
        load()
        # Skip the phonemizer warmup when a real request is already waiting.
        if not requested.is_set():
            render("Hi.")

    with ThreadPoolExecutor(max_workers=1) as worker, ThreadPoolExecutor(max_workers=1) as devices:
        future = worker.submit(warm)
        if model.name == "libra":
            future.result()
            print(f"WARM {engine.backend}", flush=True)
        active = None
        for line in sys.stdin:
            try:
                turn, text = json.loads(line)
                requested.set()
                if turn == -1 and model.name == "libra":
                    # Local benchmark. Render through the same worker without opening a device.
                    data = worker.submit(render, text).result()
                    print(f"PCM {len(data)}", flush=True)
                elif turn == 0:
                    worker.submit(prepare, text)
                elif text is None:
                    if active and turn == active[0]:
                        active[1].set()
                    with output:
                        print(f"CANCELLED {turn}", flush=True)
                else:
                    active = turn, Event()
                    # Opening the Windows output device can take as long as a short synthesis.
                    opening = devices.submit(open_device, active[1])
                    worker.submit(speak, turn, text, active[1], opening)
            except Exception:
                print("FAILED", flush=True)


if __name__ == "__main__":
    main()
