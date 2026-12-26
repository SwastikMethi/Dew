"""Compare local speech decoders on identical 16 kHz PCM fixtures. No actions."""
import argparse
import csv
import json
import os
import sys
from importlib.metadata import version
from pathlib import Path
from time import perf_counter, sleep

repo = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--portable", type=Path, required=True)
parser.add_argument("--trial", type=Path)
parser.add_argument("--parakeet-device", choices=("cpu", "gpu"), default="gpu")
parser.add_argument("--clips", type=Path)
parser.add_argument("--model", choices=("parakeet", "shunya", "turbo"), default="parakeet")
parser.add_argument("--manifest", type=Path, help="CSV case IDs matching WAV file stems")
parser.add_argument("--passes", type=int, default=1)
parser.add_argument("--previews", action="store_true")
parser.add_argument("--replay", action="store_true", help="Time live speech worker events on recorded audio")
parser.add_argument("--libra", action="store_true", help="Measure warm local synthesis alongside recognition")
args = parser.parse_args()
if args.libra and args.model not in ("turbo", "shunya"):
    parser.error("--libra requires a local Terra recognizer")
trial_model = args.model in ("shunya", "turbo")
args.clips = args.clips or repo / "tests/fixtures/voice"
if args.replay and (not trial_model or args.previews):
    parser.error("--replay requires shunya or turbo without --previews")
root = args.portable.resolve()
trial = (args.trial or root / "stt-trial").resolve()
runtime = root / "voice-runtime"
sys.path.insert(0, str(repo / "src"))
sys.path.insert(0, str(runtime))
os.environ["FREEFALL_PARAKEET_MODEL"] = str(root / "voice-models/parakeet-v3")
os.environ["FREEFALL_PARAKEET_RUNTIME"] = str(runtime)
os.environ["PATH"] = os.pathsep.join([*(str(p) for p in (runtime / "nvidia").glob("*/bin")), os.environ["PATH"]])
handles = [os.add_dll_directory(str(p)) for p in (runtime / "nvidia").glob("*/bin")]

# Import after the selected portable runtime is on the DLL search path.
from freefall.audio.sources import read_wav  # noqa: E402
from freefall.audio.utterance import heard_speech  # noqa: E402


def report(**fields):
    print(json.dumps(fields), flush=True)


start = perf_counter()
if trial_model:
    from freefall.audio.windows_shunya import Shunya

    engine = Shunya(trial, args.model)
    decode = engine.decode
    device = engine.device
    runtime_version = version("ctranslate2")
else:
    from freefall.audio.windows_parakeet import load_model

    device = args.parakeet_device
    np, engine = load_model(device)
    runtime_version = version("onnxruntime-gpu")

    def decode(pcm):
        wave = np.frombuffer(pcm, np.int16).astype(np.float32) / 32768
        return engine.recognize(wave, sample_rate=16000)


report(model=args.model, device=device, repo=str(repo), portable=str(root),
       runtime_version=runtime_version, clips=str(args.clips.resolve()), trial=str(trial),
       load_ms=round((perf_counter() - start) * 1000))
def replay(pcm):
    from freefall.audio.windows_parakeet import stream

    times = {}

    class Sink:
        def write(self, line):
            if line.strip():
                msg = json.loads(line)
                elapsed = round((perf_counter() - started) * 1000)
                if msg.get("onset"):
                    times["onset_ms"] = elapsed
                if "partial" in msg:
                    times.setdefault("first_preview_ms", elapsed - times.get("onset_ms", 0))
                if "text" in msg:
                    times.update(final_ms=elapsed - len(pcm) // 32, text=msg["text"],
                                 display=msg.get("display"))

        def flush(self):
            pass

    def frames():
        for pos in range(0, len(pcm) + 12 * 32000, 960):
            if "final_ms" in times:
                break
            sleep(max(0, started + pos / 32000 - perf_counter()))
            yield pcm[pos:pos+960].ljust(960, b"\0"), 16000, True, False

    started = perf_counter()
    stream(engine, Sink(), frames())
    if "final_ms" not in times:
        times["no_final"] = True
    return times


files = sorted(args.clips.glob("*.wav"))
if args.manifest:
    with args.manifest.open(encoding="utf-8", newline="") as manifest:
        cases = {row["id"] for row in csv.DictReader(manifest)}
    files = [path for path in files if path.stem in cases]
    report(unique_cases=len(files), missing=sorted(cases - {p.stem for p in files}))
if not files:
    parser.error("No WAV clips found")
if args.libra:
    import subprocess
    runtime = root / "libra-runtime"
    started = perf_counter()
    voice = subprocess.Popen([runtime / "Scripts/python.exe", "-E", "-P", "-u", "-X", "utf8",
                              repo / "src/freefall/audio/windows_tts.py", runtime,
                              root / "voice-models/libra", "local"], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, text=True)
    if voice.stdout.readline().strip() != "WARM":
        raise RuntimeError("Libra warmup failed")
    report(libra_load_ms=round((perf_counter() - started) * 1000))
for run in range(args.passes):
    if args.libra:
        for lang, phrase in zip(("en", "hi", "mixed"), ("Here are the results.", "ये रहे नतीजे।", "मैं reviews देख रही हूँ।")):
            started = perf_counter()
            print(json.dumps([-1, phrase]), file=voice.stdin, flush=True)
            result = voice.stdout.readline()
            if not result.startswith("PCM "):
                raise RuntimeError("Libra synthesis failed")
            report(lang=lang, render_ms=round((perf_counter() - started) * 1000), size=int(result.split()[1]))
    for path in files:
        pcm, rate = read_wav(path)
        if rate != 16000:
            parser.error(f"{path} must be 16 kHz")
        if args.replay:
            report(run=run, clip=path.stem, **replay(pcm))
            continue
        previews = range(16000, len(pcm), 16000) if args.previews else ()
        for end in (*previews, len(pcm)):
            start = perf_counter()
            if not heard_speech(pcm[:end], rate):
                words = ""
            elif trial_model:
                words = decode(pcm[:end], draft=True) if end < len(pcm) else engine.transcribe(pcm, rate)
            else:
                words = decode(pcm[:end])
            report(run=run, clip=path.stem, partial=end < len(pcm), audio_ms=end // 32,
                   ms=round((perf_counter() - start) * 1000), text=words)

if args.libra:
    voice.stdin.close()
    if voice.wait(timeout=30):
        raise RuntimeError("Libra worker failed")
