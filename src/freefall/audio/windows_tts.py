"""Warm Windows Kokoro worker. Requests and responses stay on local pipes."""
import io
import json
from pathlib import Path
import sys
import wave
import winsound


def main():
    runtime, model = map(Path, sys.argv[1:])
    sys.path.insert(0, str(runtime))
    from kokoro_onnx import Kokoro
    import numpy as np

    engine = Kokoro(str(model / "kokoro-v1.0.int8.onnx"), str(model / "voices-v1.0.bin"))
    for line in sys.stdin:
        try:
            text = json.loads(line)
            if not isinstance(text, str) or not 0 < len(text) <= 4000:
                raise ValueError("Invalid text")
            samples, rate = engine.create(text, voice="af_heart", speed=1.0, lang="en-us")
            if rate != 24000 or not 0 < len(samples) <= rate * 120 or not np.isfinite(samples).all():
                raise ValueError("Invalid audio")
            audio = io.BytesIO()
            with wave.open(audio, "wb") as output:
                output.setparams((1, 2, rate, 0, "NONE", "not compressed"))
                output.writeframes((np.clip(samples, -1, 1) * 32767).astype("<i2").tobytes())
        except Exception:
            print("FAILED", flush=True)
            continue
        # After this signal the client must never retry the same speech with SAPI.
        print("PLAYING", flush=True)
        try:
            winsound.PlaySound(audio.getvalue(), winsound.SND_MEMORY | winsound.SND_NODEFAULT)
        except RuntimeError:
            print("FAILED", flush=True)
        else:
            print("DONE", flush=True)


if __name__ == "__main__":
    main()
