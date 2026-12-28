"""Private, offline Windows speech workers. Only the installer accesses the network."""

import ctypes
import hashlib
import json
import os
import shutil
import sys
import sysconfig
import time
import urllib.request
import zipfile
from pathlib import Path

from .speech_assets import CUBLAS, LIBRA_CUDA_WHEELS, MODELS, WHEELS

SHUNYA_EXPORT = {
    "config.json": "067b96e0fc748f1f0a46d91dcfe9d13fc4e695edc5d812fc8b162b0554568d71",
    "model.bin": "c348cc38c22abd6d95ebff8af2244484b5f4dfdedfef6f3708d8da37429458f5",
    "tokenizer.json": "7b469ff15eb7816315aa45eec391f5943d639b9d73d110f5c003df5192fd54e3",
    "vocabulary.json": "aa4e6188766a36f6a7f3e44db3f74823c6fee0bf33a9559247e18fedb3bc8d55",
    "preprocessor_config.json": "994838f1fa6462c8b9b3c90edada831f11f3dd8b4664634e18f4694d005c9dbf",
    "generation_config.json": "92b3e5ed3eeff43e228548ea3bcda302ad7e720757bf47ac644829c628605610",
}
CONVERSION = {"safetensors"}
STT = {"av", "ctranslate2", "faster-whisper", "setuptools"}
TTS = {"libra", "soundfile"}


def packages(name, gpu=False):
    if name == "libra-cuda":
        wheels = packages("libra")
        wheels.pop("onnxruntime")
        return {**wheels, **{key: WHEELS[key] for key in ("safetensors", "setuptools")}, **LIBRA_CUDA_WHEELS}
    wheels = {
        k: v
        for k, v in WHEELS.items()
        if (k not in CONVERSION or name == "shunya") and k not in (STT if name == "libra" else TTS)
    }

    if gpu and name != "libra":
        wheels["cublas"] = CUBLAS
    return wheels


def cuda_capable(min_driver=12000):
    # Use only the system NVIDIA driver. No CUDA toolkit or external Python.
    if os.name != "nt":
        return False
    try:
        driver = ctypes.WinDLL("nvcuda.dll", winmode=0x800)
        major, minor, version = ctypes.c_int(), ctypes.c_int(), ctypes.c_int()
        memory = ctypes.c_size_t()
        return (
            driver.cuInit(0) == 0
            and driver.cuDriverGetVersion(ctypes.byref(version)) == 0
            and version.value >= min_driver
            and driver.cuDeviceComputeCapability(ctypes.byref(major), ctypes.byref(minor), 0) == 0
            and (major.value, minor.value) >= (7, 5)
            and driver.cuDeviceTotalMem_v2(ctypes.byref(memory), 0) == 0
            and memory.value >= 4_000_000_000
        )
    except (AttributeError, OSError):
        return False


def disk_use(path):
    if not path.is_dir():
        return 0
    with os.scandir(path) as entries:
        return sum(
            disk_use(Path(e.path))
            if e.is_dir(follow_symlinks=False) and not (hasattr(e, "is_junction") and e.is_junction())
            else e.stat(follow_symlinks=False).st_size
            for e in entries
        )


def root():
    return Path(os.environ["LOCALAPPDATA"]) / "Dew" / "speech"


def hardware():
    memory = (ctypes.c_ulonglong * 8)()
    memory[0] = ctypes.sizeof(memory)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(memory)):
        raise ctypes.WinError()
    return sysconfig.get_platform() == "win-amd64" and sys.version_info[:2] == (3, 13), memory[1]


def inventory(folder):
    compatible, ram = hardware()
    free = shutil.disk_usage(folder).free
    gpu = compatible and cuda_capable()
    libra_gpu = gpu and cuda_capable(12080)
    rows = {}
    for name, files in MODELS.items():
        path = folder / name
        accelerated = libra_gpu if name == "libra-cuda" else gpu and name != "libra" and free >= 5500000000
        runtime = sum(x[1] for x in packages(name, accelerated).values())
        size = sum(x[1] for x in files.values())
        needed = size + runtime * 4 + (1200000000 if name == "shunya" else 300000000)
        cached = disk_use(folder / ".downloads" / name)
        needed -= min(cached, size + runtime)
        issue = ""
        if not compatible:
            issue = "Requires the Windows x64 Dew runtime."
        elif name == "libra-cuda" and not libra_gpu:
            issue = "Requires a compatible NVIDIA GPU with 4 GB VRAM and a CUDA 12.8 driver."
        elif name == "libra-cuda" and not (folder / "libra/ready").is_file():
            issue = "Download Libra first to enable CPU fallback."
        elif ram < (7500000000 if name == "shunya" else 3700000000):
            issue = "Insufficient RAM for this model."
        elif free < needed:
            issue = f"Free up {(needed - free) / 1e9:.1f} GB to install."
        used = disk_use(path)
        rows[name] = dict(
            size=size,
            runtime=runtime,
            used=used,
            cached=cached,
            issue=issue,
            gpu=accelerated,
            installed=(path / "ready").is_file(),
        )
    return dict(rows=rows, free=free)


def progress(name, status, done=0, total=0):
    print(json.dumps(dict(progress=status, speech=name, done=done, total=total)), flush=True)


def fetch(asset, path, report):
    url, size, digest = asset
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.is_symlink():
        raise ValueError("Invalid download path")
    with path.open("a+b") as out:
        if out.tell() > size:
            out.truncate(0)
        out.seek(0)
        checksum = hashlib.file_digest(out, "sha256")
        out.seek(0, 2)
        if out.tell() == size:
            if checksum.hexdigest() == digest:
                return
            out.truncate(0)
            out.seek(0)
            checksum = hashlib.sha256()
        for attempt in range(3):
            try:
                request = urllib.request.Request(url, headers={"Range": f"bytes={out.tell()}-"}) if out.tell() else url
                with urllib.request.urlopen(request, timeout=60) as response:
                    if out.tell() and response.status != 206:
                        out.truncate(0)
                        out.seek(0)
                        checksum = hashlib.sha256()
                    if not response.geturl().startswith("https://"):
                        raise ValueError("Insecure redirect")
                    while chunk := response.read(1024 * 1024):
                        if out.tell() + len(chunk) > size:
                            raise ValueError("Oversized download")
                        out.write(chunk)
                        checksum.update(chunk)
                        report(out.tell())
                    if out.tell() == size:
                        break
            except OSError:
                if attempt == 2:
                    raise
            if attempt < 2:
                time.sleep(1 + attempt)
    if path.stat().st_size != size or checksum.hexdigest() != digest:
        if path.stat().st_size >= size:
            path.unlink()
        raise ValueError("Invalid download")


def unpack(archive, dest, package):
    with zipfile.ZipFile(archive) as wheel:
        if package != "libra":
            wheel.extractall(dest)
            return
        for member in wheel.infolist():
            _, _, rel = member.filename.partition("/")
            if member.is_dir() or not rel.startswith(("libra_tts/", "LICENSE")):
                continue
            target = dest / rel
            if not target.resolve().is_relative_to(dest.resolve()):
                raise ValueError("Invalid package")
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(wheel.read(member))


def offline():
    os.environ.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_HUB_DISABLE_TELEMETRY="1")


def verify(path, name):
    offline()
    sys.path.insert(0, str(path / "voice-runtime"))
    import numpy as np
    import sounddevice  # noqa: F401

    if name in ("libra", "libra-cuda"):
        from .audio.windows_tts import Libra

        audio, rate = Libra(path / "voice-models/libra").create("Ready.")
        if rate != 24000 or not len(audio) or not np.isfinite(audio).all():
            raise ValueError("Invalid synthesis")
    else:
        from .audio.windows_shunya import Shunya
        from faster_whisper.vad import get_vad_model

        model = Shunya(path / "stt-trial", name)
        silence = np.zeros(16384, dtype=np.float32)
        get_vad_model()(silence)
        list(model.model.transcribe(silence, language="en", beam_size=1)[0])


def fingerprint(path):
    digest = hashlib.sha256()
    for file in sorted(path.rglob("*")):
        if not file.is_file() or file == path / "ready" or file.suffix == ".pyc":
            continue
        digest.update(file.relative_to(path).as_posix().encode() + b"\0")
        with file.open("rb") as stream:
            digest.update(hashlib.file_digest(stream, "sha256").digest())
    return digest.hexdigest()


def install(folder, name, info):
    cache = folder / ".downloads" / name
    path = folder / name
    tmp = folder / ".setup"
    tmp.mkdir()
    runtime = path / "voice-runtime"
    dest = path / ("voice-models/libra" if name in ("libra", "libra-cuda") else f"stt-trial/{name}-ct")
    source = tmp / "source" if name == "shunya" else dest
    total = info["size"] + info["runtime"]
    done = last = 0

    def report(n):
        nonlocal last
        if time.monotonic() - last >= 0.2:
            progress(name, "Downloading", done + n, total)
            last = time.monotonic()

    progress(name, "Downloading", 0, total)
    for key, asset in packages(name, info["gpu"]).items():
        archive = cache / asset[2]
        fetch(asset, archive, report)
        unpack(archive, runtime, key)
        done += asset[1]
    for key, asset in MODELS[name].items():
        archive = cache / asset[2]
        fetch(asset, archive, report)
        target = source / key
        target.parent.mkdir(parents=True, exist_ok=True)
        try:
            os.link(archive, target)
        except OSError:
            shutil.copyfile(archive, target)
        done += asset[1]
    if name == "shunya":
        progress(name, "Converting Shunya on this PC")
        offline()
        sys.path.insert(0, str(runtime))
        from .audio.shunya_export import convert

        convert(source, dest)
        for file, digest in SHUNYA_EXPORT.items():
            with (dest / file).open("rb") as data:
                if hashlib.file_digest(data, "sha256").hexdigest() != digest:
                    raise ValueError("Incorrect Shunya export")
    shutil.rmtree(tmp)
    progress(name, "Testing local audio")
    verify(path, name)
    marker = folder / ".verified"
    marker.write_text(fingerprint(path), encoding="ascii")
    marker.replace(path / "ready")
    shutil.rmtree(cache, ignore_errors=True)


def manage(request):
    folder = root()
    folder.mkdir(parents=True, exist_ok=True)
    name, action = request.get("model"), request.get("action")
    if action not in ("list", "delete", "pull", "repair") or (action != "list" and name not in MODELS):
        raise ValueError("Invalid speech request")
    # A cancelled helper can leave a partial runtime. Never load it.
    shutil.rmtree(folder / ".setup", ignore_errors=True)
    for key in MODELS:
        path = folder / key
        if path.exists() and not (path / "ready").exists():
            shutil.rmtree(path)
        backup = folder / (".backup-" + key)
        if backup.exists():
            if path.exists():
                shutil.rmtree(backup)
            else:
                backup.rename(path)
    if action == "delete":
        for key in (("libra-cuda", "libra") if name == "libra" else (name,)):
            shutil.rmtree(folder / ".downloads" / key, ignore_errors=True)
            path = folder / key
            if path.exists():
                path.rename(folder / ".setup")
                shutil.rmtree(folder / ".setup")
    if action in ("pull", "repair"):
        info = inventory(folder)["rows"][name]
        path = folder / name
        if action == "repair" and info["installed"]:
            progress(name, "Checking local files")
            if (path / "ready").read_bytes() == fingerprint(path).encode():
                return {"speech": inventory(folder)}
            if info["issue"]:
                return {"error": info["issue"]}
            path.rename(folder / (".backup-" + name))
            info["installed"] = False
        if not info["installed"]:
            if info["issue"]:
                return {"error": info["issue"]}
            try:
                install(folder, name, info)
            except Exception:
                shutil.rmtree(folder / ".setup", ignore_errors=True)
                shutil.rmtree(folder / name, ignore_errors=True)
                backup = folder / (".backup-" + name)
                if backup.exists():
                    backup.rename(path)
                raise
            shutil.rmtree(folder / (".backup-" + name), ignore_errors=True)
    return {"speech": inventory(folder)}


if __name__ == "__main__":
    try:
        print(json.dumps(manage(json.load(sys.stdin))))
    except Exception:
        print(json.dumps({"error": "Speech setup failed. Check storage and connection, then retry."}))
