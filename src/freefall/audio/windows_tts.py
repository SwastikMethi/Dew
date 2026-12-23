"""Warm Windows Kokoro worker. Requests and responses stay on local pipes."""
import io
import json
from pathlib import Path
import sys
import wave
import re
from concurrent.futures import ThreadPoolExecutor


def chunks(text):
    if not isinstance(text, str) or not 0 < len(text) <= 4000 or not text.strip():
        raise ValueError("Invalid text")
    for sentence in re.split(r'(?<=[.!?])\s+', text.strip()):
        while len(sentence) > 240:
            end = sentence.rfind(" ", 0, 241)
            if end < 1:
                end = 240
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


def main():
    runtime, model = map(Path, sys.argv[1:])
    sys.path.insert(0, str(runtime))
    from kokoro_onnx import Kokoro
    import numpy as np

    engine = Kokoro(str(model / "kokoro-v1.0.int8.onnx"), str(model / "voices-v1.0.bin"))
    import winsound

    def render(text):
        samples, rate = engine.create(text, voice="af_heart", speed=1.0, lang="en-us")
        if rate != 24000 or not 0 < len(samples) <= rate * 120 or not np.isfinite(samples).all():
            raise ValueError("Invalid audio")
        audio = io.BytesIO()
        with wave.open(audio, "wb") as output:
            output.setparams((1, 2, rate, 0, "NONE", "not compressed"))
            output.writeframes((np.clip(samples, -1, 1) * 32767).astype("<i2").tobytes())
        return audio.getvalue()

    def play(data):
        winsound.PlaySound(data, winsound.SND_MEMORY | winsound.SND_NODEFAULT)

    for line in sys.stdin:
        try:
            turn, text = json.loads(line)
            stream(turn, text, render, play, lambda s: print(s, flush=True))
        except Exception:
            print("FAILED", flush=True)


if __name__ == "__main__":
    main()
