"""Speech lifecycle tests never contact the network or open an audio device."""

import hashlib
import io
import shutil
from pathlib import Path

import pytest

from freefall import windows_speech as speech


@pytest.fixture
def folder(monkeypatch, tmp_path):
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    monkeypatch.setattr(speech, "hardware", lambda: (True, 16_000_000_000))
    monkeypatch.setattr(speech, "cuda_capable", lambda: False)
    monkeypatch.setattr(shutil, "disk_usage", lambda _: type("Disk", (), {"free": 20_000_000_000}))
    return speech.root()


def test_download_limits_and_digest(tmp_path, monkeypatch):
    monkeypatch.setattr(speech.time, "sleep", lambda _: None)

    class Response(io.BytesIO):
        status = 200

        def geturl(self):
            return "https://example.invalid/file"

    monkeypatch.setattr(speech.urllib.request, "urlopen", lambda *a, **kw: Response(b"audio"))
    digest = hashlib.sha256(b"audio").hexdigest()
    speech.fetch(("https://example.invalid/file", 5, digest), tmp_path / "valid", lambda n: None)
    for size in (4, 5, 6):
        with pytest.raises(ValueError):
            speech.fetch(("https://example.invalid/file", size, "bad"), tmp_path / str(size), lambda n: None)


def test_space_and_runtime_checked_before_install(folder, monkeypatch):
    monkeypatch.setattr(shutil, "disk_usage", lambda _: type("Disk", (), {"free": 1}))
    assert "Free up" in speech.manage(dict(action="pull", model="libra"))["error"]
    monkeypatch.setattr(speech, "hardware", lambda: (False, 0))
    assert "x64" in speech.manage(dict(action="pull", model="shunya"))["error"]
    assert not (folder / ".setup").exists()


def test_cancel_restart_and_remove(folder, monkeypatch):
    previous = folder / "turbo"
    previous.mkdir(parents=True)
    (previous / "ready").touch()
    for partial in (folder / ".setup", folder / "shunya"):
        partial.mkdir()
        (partial / "model.bin").write_bytes(b"partial")
    rows = speech.manage(dict(action="list"))["speech"]["rows"]
    assert rows["turbo"]["installed"] and not rows["shunya"]["installed"]
    assert not (folder / ".setup").exists() and not (folder / "shunya").exists()
    monkeypatch.setattr(speech, "fetch", lambda *a: pytest.fail("unexpected download"))
    speech.manage(dict(action="pull", model="turbo"))
    with pytest.raises(ValueError):
        speech.manage(dict(action="delete", model="../turbo"))
    assert previous.exists()
    assert not speech.manage(dict(action="delete", model="turbo"))["speech"]["rows"]["turbo"]["installed"]


def test_probe_failure_never_activates(folder, monkeypatch):
    monkeypatch.setattr(speech, "WHEELS", {})
    monkeypatch.setattr(speech, "MODELS", {"turbo": {"model.bin": ("url", 4, "hash")}})

    def fetch(asset, path, report):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"test")

    def failed(path, name):
        assert not (path / "ready").exists()
        raise ValueError("bad model")

    monkeypatch.setattr(speech, "fetch", fetch)
    monkeypatch.setattr(speech, "verify", failed)
    with pytest.raises(ValueError, match="bad model"):
        speech.manage(dict(action="pull", model="turbo"))
    assert not (folder / "turbo").exists()
    monkeypatch.setattr(speech, "verify", lambda *a: None)
    assert speech.manage(dict(action="pull", model="turbo"))["speech"]["rows"]["turbo"]["installed"]


def test_manifests_match_setup_scripts():
    scripts = Path(__file__).resolve().parents[1] / "scripts"
    stt = (scripts / "setup_windows_stt.ps1").read_text()
    tts = (scripts / "setup_windows_tts.ps1").read_text()
    for digest in speech.SHUNYA_EXPORT.values():
        assert digest.upper() in stt
    for model, files in speech.MODELS.items():
        for file, (url, size, digest) in {**files, **speech.packages(model)}.items():
            assert url.startswith("https://") and size > 0 and len(bytes.fromhex(digest)) == 32
            if file in files and file not in ("README.md", "LICENSE") and not file.startswith("onnx/"):
                if model == "turbo":
                    assert digest.upper() in stt
                if model == "libra":
                    assert digest.upper() in tts


def test_gpu_is_an_optional_libra_upgrade(folder, monkeypatch):
    cpu = speech.manage(dict(action="list"))["speech"]["rows"]
    monkeypatch.setattr(speech, "cuda_capable", lambda *_: True)
    gpu = speech.manage(dict(action="list"))["speech"]["rows"]
    assert gpu["libra"] == cpu["libra"]
    assert not cpu["libra-cuda"]["gpu"]
    assert gpu["libra-cuda"]["gpu"]
    assert "Download Libra first" in gpu["libra-cuda"]["issue"]
    cpu_libra = folder / "libra"
    cpu_libra.mkdir(parents=True)
    (cpu_libra / "ready").touch()
    assert not speech.inventory(folder)["rows"]["libra-cuda"]["issue"]
    for name in ("turbo", "shunya"):
        assert gpu[name]["runtime"] == cpu[name]["runtime"] + speech.CUBLAS[1]
        assert gpu[name]["gpu"] and not cpu[name]["gpu"]


def test_cuda_upgrade_failure_preserves_cpu_and_remove_cleans_both(folder, monkeypatch):
    monkeypatch.setattr(speech, "cuda_capable", lambda *_: True)
    cpu = folder / "libra"
    cpu.mkdir(parents=True)
    (cpu / "ready").write_text("verified CPU install")

    def broken(path, name, info):
        partial = path / name
        partial.mkdir()
        (partial / "partial").touch()
        raise ValueError("Invalid CUDA package")

    monkeypatch.setattr(speech, "install", broken)
    with pytest.raises(ValueError, match="Invalid CUDA package"):
        speech.manage(dict(action="pull", model="libra-cuda"))
    assert (cpu / "ready").read_text() == "verified CPU install"
    assert not (folder / "libra-cuda").exists()

    gpu = folder / "libra-cuda"
    gpu.mkdir()
    (gpu / "ready").touch()
    speech.manage(dict(action="delete", model="libra"))
    assert not cpu.exists()
    assert not gpu.exists()


def test_interrupted_transfer_resumes_at_verified_offset(tmp_path, monkeypatch):
    offsets = []

    class Response(io.BytesIO):
        status = 206

        def geturl(self):
            return "https://example.invalid/file"

    def download(request, **kwargs):
        if isinstance(request, str):
            return Response(b"ab")
        offsets.append(request.get_header("Range"))
        return Response(b"cd")

    monkeypatch.setattr(speech.time, "sleep", lambda _: None)
    monkeypatch.setattr(speech.urllib.request, "urlopen", download)
    asset = ("https://example.invalid/file", 4, hashlib.sha256(b"abcd").hexdigest())
    speech.fetch(asset, tmp_path / "asset", lambda _: None)
    assert offsets == ["bytes=2-"]


def test_resume_after_process_restart(tmp_path, monkeypatch):
    path = tmp_path / "download"
    path.write_bytes(b"ab")
    asset = ("https://example.invalid/file", 4, hashlib.sha256(b"abcd").hexdigest())

    class Response(io.BytesIO):
        status = 206

        def geturl(self):
            return asset[0]

    def download(request, **kwargs):
        assert request.get_header("Range") == "bytes=2-"
        return Response(b"cd")

    monkeypatch.setattr(speech.urllib.request, "urlopen", download)
    speech.fetch(asset, path, lambda _: None)
    speech.fetch(asset, path, lambda _: None)
    assert path.read_bytes() == b"abcd"


def test_verify_repair_rollback_and_discard(folder, monkeypatch):
    monkeypatch.setattr(speech, "WHEELS", {})
    monkeypatch.setattr(speech, "MODELS", {"turbo": {"model.bin": ("url", 4, "hash")}})
    monkeypatch.setattr(speech, "verify", lambda *args: None)
    calls = []

    def download(asset, path, report):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"data")
        calls.append(path)

    monkeypatch.setattr(speech, "fetch", download)
    speech.manage(dict(action="pull", model="turbo"))
    speech.manage(dict(action="repair", model="turbo"))
    assert len(calls) == 1
    model = folder / "turbo/stt-trial/turbo-ct/model.bin"
    model.write_bytes(b"oops")
    speech.manage(dict(action="repair", model="turbo"))
    assert model.read_bytes() == b"data" and len(calls) == 2
    model.write_bytes(b"oops")

    def fail(*args):
        raise OSError("interrupted")

    monkeypatch.setattr(speech, "verify", fail)
    with pytest.raises(OSError):
        speech.manage(dict(action="repair", model="turbo"))
    assert model.read_bytes() == b"oops"
    assert speech.manage(dict(action="list"))["speech"]["rows"]["turbo"]["cached"] == 4
    speech.manage(dict(action="delete", model="turbo"))
    assert not calls[0].exists() and not model.exists()
