"""Measure local Parakeet on the same public fixture with CPU and CUDA."""
import collections
import json
import os
from pathlib import Path
import sys
import time

root = Path(__file__).resolve().parents[2]
runtime = root / "Freefall-Terra" / "voice-runtime"
sys.path.insert(0, str(runtime))
sys.path.insert(0, str(root / "freefall" / "src"))
os.environ["FREEFALL_PARAKEET_MODEL"] = str(root / "Freefall-Terra" / "voice-models" / "parakeet-v3")
os.environ["FREEFALL_PARAKEET_RUNTIME"] = str(runtime)
directories = list((runtime / "nvidia").glob("*/bin"))
os.environ["PATH"] = os.pathsep.join(map(str, directories)) + os.pathsep + os.environ.get("PATH", "")
handles = [os.add_dll_directory(str(p)) for p in directories]

from freefall.audio.sources import read_wav
from freefall.audio.windows_parakeet import load_model

pcm, rate = read_wav(root / "freefall" / "tests" / "fixtures" / "voice" / "en_open_type.wav")
for device in ("cpu", "gpu"):
    started = time.perf_counter()
    try:
        np, model = load_model(device, profile=(device == "gpu"))
        wave = np.frombuffer(pcm, np.int16).astype(np.float32) / 32768
        loaded = time.perf_counter() - started
        durations = []
        for _ in range(3):
            started = time.perf_counter()
            text = model.recognize(wave, sample_rate=rate)
            durations.append(round(time.perf_counter() - started, 2))
        print(json.dumps({"device": device, "load_s": round(loaded, 2), "run_s": durations, "text": text}), flush=True)
        if device == "gpu":
            trace = model.asr._encoder.end_profiling()
            events = json.loads(Path(trace).read_text(encoding="utf-8"))
            providers = collections.Counter(e.get("args", {}).get("provider") for e in events if e.get("args", {}).get("provider"))
            print(json.dumps({"encoder_providers": providers}), flush=True)
        del model
    except Exception as exc:
        print(json.dumps({"device": device, "error": type(exc).__name__, "detail": str(exc)[:300]}), flush=True)
