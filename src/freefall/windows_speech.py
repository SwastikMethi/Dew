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


INPUT_GPU = ("turbo-cuda", "shunya-cuda")


def packages(name):
    if name in INPUT_GPU:
        return {"cublas": CUBLAS}
    if name == "libra-cuda":
        wheels = packages("libra")
        wheels.pop("onnxruntime")
        return {**wheels, **{key: WHEELS[key] for key in ("safetensors", "setuptools")}, **LIBRA_CUDA_WHEELS}
    wheels = {
        k: v
        for k, v in WHEELS.items()
        if (k not in CONVERSION or name == "shunya") and k not in (STT if name == "libra" else TTS)
    }

    return wheels


def cuda_issue(min_driver=12000):
    unknown = "Dew could not verify GPU support. Check your NVIDIA driver."
    if os.name != "nt":
        return unknown
    try:
        driver = ctypes.WinDLL("nvcuda.dll", winmode=0x800)
        major, minor, version = ctypes.c_int(), ctypes.c_int(), ctypes.c_int()
        memory = ctypes.c_size_t()
        result = driver.cuInit(0)
        if result == 100:
            return "No compatible NVIDIA GPU detected."
        if result or driver.cuDriverGetVersion(ctypes.byref(version)):
            return unknown
        if version.value < min_driver:
            return f"Update the NVIDIA driver to support CUDA {min_driver // 1000}.{min_driver % 1000 // 10}."
        if driver.cuDeviceComputeCapability(ctypes.byref(major), ctypes.byref(minor), 0):
            return unknown
        if (major.value, minor.value) < (7, 5):
            return "This model requires NVIDIA compute capability 7.5 or newer."
        if driver.cuDeviceTotalMem_v2(ctypes.byref(memory), 0):
            return unknown
        return "" if memory.value >= 4_000_000_000 else "This model requires 4 GB of video memory."
    except (AttributeError, OSError):
        return unknown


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
    common = "Requires the Windows x64 Dew runtime." if not compatible else ""
    gpu_issue = common or cuda_issue()
    libra_issue = gpu_issue or cuda_issue(12080)
    rows = {}
    for name, files in {**MODELS, **dict.fromkeys(INPUT_GPU, {})}.items():
        path = folder / name
        base = name.removesuffix("-cuda")
        gpu = name != base
        wheels = packages(name)
        runtime = sum(x[1] for x in wheels.values())
        size = sum(x[1] for x in files.values())
        cache = folder / ".downloads" / name
        cached = 0
        for _, length, digest in (*files.values(), *wheels.values()):
            part = cache / digest
            if part.is_file() and not part.is_symlink() and part.stat().st_size <= length:
                cached += part.stat().st_size
        needed = size + runtime * 4 + (1200000000 if name == "shunya" else 300000000) - cached
        issue = common or ((libra_issue if base == "libra" else gpu_issue) if gpu else "")
        if not issue and ram < (7500000000 if base == "shunya" else 3700000000):
            issue = "Insufficient RAM for this model."
        if not issue and free < needed:
            issue = f"Free up {(needed - free) / 1e9:.1f} GB to install."
        legacy = name in INPUT_GPU and (folder / base / "voice-runtime/nvidia/cublas/bin").is_dir()
        installed = (path / "ready").is_file()
        rows[name] = dict(
            size=size, runtime=runtime, used=disk_use(path), cached=cached, issue=issue,
            gpu=gpu and not (libra_issue if base == "libra" else gpu_issue),
            installed=installed or legacy, bundled=legacy and not installed,
            remaining=0 if installed or legacy else size + runtime - cached,
            needed=0 if installed or legacy else needed,
        )
    for base in ("turbo", "shunya", "libra"):
        if base not in rows or base + "-cuda" not in rows:
            continue
        extra = rows[base + "-cuda"]
        if not extra["issue"] and rows[base]["needed"] + extra["needed"] > free:
            extra["issue"] = "Free up disk space for both the model and GPU files."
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
    addon = name in INPUT_GPU
    if addon:
        os.environ["DEW_STT_VERIFY_GPU"] = "1"
        path = path.parent / name.removesuffix("-cuda")
    if name in ("turbo", "shunya"):
        os.environ["DEW_STT_CPU"] = "1"
    elif addon:
        os.environ.pop("DEW_STT_CPU", None)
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

        model = Shunya(path / "stt-trial", name.removesuffix("-cuda"))
        if addon and model.device != "cuda":
            raise ValueError("GPU could not start")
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
    wheels = packages(name)
    if info.get("preserve_bundled"):
        wheels["cublas"] = CUBLAS
    for key, asset in wheels.items():
        archive = cache / asset[2]
        fetch(asset, archive, report)
        unpack(archive, runtime, key)
        done += asset[1]
    for key, asset in MODELS.get(name, {}).items():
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
    if action not in ("list", "delete", "pull", "repair") or (action != "list" and name not in (*MODELS, *INPUT_GPU)):
        raise ValueError("Invalid speech request")
    # A cancelled helper can leave a partial runtime. Never load it.
    shutil.rmtree(folder / ".setup", ignore_errors=True)
    for key in (*MODELS, *INPUT_GPU):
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
        for key in ((name + "-cuda", name) if not name.endswith("-cuda") else (name,)):
            shutil.rmtree(folder / ".downloads" / key, ignore_errors=True)
            path = folder / key
            if path.exists():
                path.rename(folder / ".setup")
                shutil.rmtree(folder / ".setup")
    if action in ("pull", "repair"):
        device = request.get("device", 1)
        if type(device) is not int or device not in (0, 1, 2):
            raise ValueError("Invalid processing device")
        rows = inventory(folder)["rows"]
        extra = name + "-cuda" if action == "pull" and device != 1 and not name.endswith("-cuda") else None
        if extra and rows[extra]["issue"] and not rows[extra]["installed"]:
            return {"error": rows[extra]["issue"]}
        if name.endswith("-cuda") and not rows[name[:-5]]["installed"]:
            return {"error": "Download the base model first."}
        info = rows[name]
        path = folder / name
        if action == "repair" and info["bundled"]:
            base = folder / name[:-5]
            if (base / "ready").read_bytes() == fingerprint(base).encode():
                return {"speech": inventory(folder)}
            info["installed"] = False
        if action == "repair" and info["installed"]:
            progress(name, "Checking local files")
            if (path / "ready").read_bytes() == fingerprint(path).encode():
                return {"speech": inventory(folder)}
            if info["issue"]:
                return {"error": info["issue"]}
            # Older recognizers fingerprinted cuBLAS together with their CPU runtime.
            if name in ("turbo","shunya") and rows[name + "-cuda"]["bundled"]:
                info["preserve_bundled"] = True
                info["runtime"] += CUBLAS[1]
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
        if extra and not rows[extra]["installed"]:
            try:
                result = manage({"action": "pull", "model": extra})
                if "error" not in result:
                    return result
                error = result["error"]
            except (ValueError, OSError, RuntimeError, ImportError):
                error = "GPU setup failed. Check free GPU memory, the driver and the connection, then retry."
            return {"speech": inventory(folder), "error": error + " CPU remains available."}
    return {"speech": inventory(folder)}


if __name__ == "__main__":
    try:
        print(json.dumps(manage(json.load(sys.stdin))))
    except Exception:
        print(json.dumps({"error": "Speech setup failed. Check storage and connection, then retry."}))
