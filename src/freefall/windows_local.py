"""Private Windows Ollama runtime. Never attach to an existing server."""

import ctypes
import hashlib
import json
import os
import platform
import shutil
import socket
import subprocess
import tempfile
import time
import zipfile
from pathlib import Path

import httpx

VERSION = "v0.40.26"
ARCHIVE = f"https://github.com/ollama/ollama/releases/download/{VERSION}/ollama-windows-amd64.zip"
DIGEST = "29af00634c3e9122d0c48bc4973b96b5a1fd62ce359b0a25043c36c522bfc891"
SIZE = 1812044673
# Unqualified tags can resolve to thinking models that exhaust the action budget.
MODELS = {"qwen3-vl:4b-instruct": 4_000_000_000, "qwen3-vl:8b-instruct": 7_000_000_000}
LEGACY = {name.removesuffix("-instruct") for name in MODELS}


def root():
    return Path(os.environ["LOCALAPPDATA"]) / "Dew" / "Ollama"


def progress(stage, done, total):
    print(json.dumps({"progress": stage, "done": done, "total": total}), flush=True)


def install(folder):
    runtime = folder / VERSION
    if (runtime / "ollama.exe").is_file():
        return
    with tempfile.TemporaryDirectory(dir=folder) as temp:
        archive = Path(temp) / "runtime.zip"
        digest = hashlib.sha256()
        with httpx.stream("GET", ARCHIVE, follow_redirects=True, timeout=60) as response, archive.open("wb") as f:
            response.raise_for_status()
            for chunk in response.iter_bytes(1024 * 1024):
                if f.tell() + len(chunk) > SIZE:
                    raise ValueError("Archive too large")
                digest.update(chunk)
                f.write(chunk)
                progress("Runtime", f.tell(), SIZE)
        if archive.stat().st_size != SIZE or digest.hexdigest() != DIGEST:
            raise ValueError("Runtime verification failed")
        target = Path(temp) / "runtime"
        with zipfile.ZipFile(archive) as package:
            if sum(i.file_size for i in package.infolist()) > shutil.disk_usage(folder).free:
                raise OSError("Insufficient space")
            package.extractall(target)
        if not (target / "ollama.exe").is_file():
            raise ValueError("Missing runtime")
        target.rename(runtime)


def owned(port, pid):
    size = ctypes.c_ulong()
    table = ctypes.windll.iphlpapi.GetExtendedTcpTable
    table(None, ctypes.byref(size), False, socket.AF_INET, 3, 0)
    data = ctypes.create_string_buffer(size.value)
    if table(data, ctypes.byref(size), False, socket.AF_INET, 3, 0):
        return False
    rows = memoryview(data).cast("B").cast("I")
    return any(
        rows[i + 1] == 0x0100007F and rows[i + 2] == socket.htons(port) and rows[i + 5] == pid
        for i in range(1, 1 + rows[0] * 6, 6)
    )


def start():
    import win32job

    folder = root()
    runtime = folder / VERSION
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    host = f"127.0.0.1:{port}"
    env = {k: os.environ[k] for k in ("SystemRoot", "TEMP", "TMP") if k in os.environ}
    env.update(
        OLLAMA_HOST=host,
        OLLAMA_NO_CLOUD="1",
        OLLAMA_MODELS=str(folder / "models"),
        USERPROFILE=str(folder),
        HOME=str(folder),
        LOCALAPPDATA=str(folder),
        PATH=str(runtime) + os.pathsep + os.path.join(env["SystemRoot"], "System32"),
    )
    job = win32job.CreateJobObject(None, "")
    limits = win32job.QueryInformationJobObject(job, win32job.JobObjectExtendedLimitInformation)
    limits["BasicLimitInformation"]["LimitFlags"] |= win32job.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    win32job.SetInformationJobObject(job, win32job.JobObjectExtendedLimitInformation, limits)
    worker = subprocess.Popen(
        [runtime / "ollama.exe", "serve"],
        cwd=runtime,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    try:
        win32job.AssignProcessToJobObject(job, int(worker._handle))
        for _ in range(150):
            if worker.poll() is not None:
                break
            if owned(port, worker.pid):
                return job, worker, f"http://{host}"
            time.sleep(0.1)
        raise RuntimeError("Local server unavailable")
    except BaseException:
        worker.kill()
        worker.wait()
        raise


def manage(request):
    folder = root()
    folder.mkdir(parents=True, exist_ok=True)
    runtime = (folder / VERSION / "ollama.exe").is_file()
    # MEMORYSTATUSEX reports usable RAM even when SMBIOS is unavailable.
    memory = (ctypes.c_ulonglong * 8)()
    memory[0] = ctypes.sizeof(memory)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(memory)):
        raise ctypes.WinError()
    ram = memory[1]
    free = shutil.disk_usage(folder).free
    compatible = platform.machine().lower() in ("amd64", "x86_64")
    info = {
        "runtime": runtime,
        "size": SIZE,
        "ram": ram,
        "free": free,
        "compatible": compatible,
        "catalog": MODELS.copy(),
        "installed": {},
    }
    action, model = request["action"], request.get("model")
    if action == "pull" and model in MODELS:
        if not compatible or ram < MODELS[model] + 2_000_000_000 or free < MODELS[model] + (0 if runtime else SIZE * 4):
            return {"error": "Check available storage, system memory and Windows x64 compatibility."}
        install(folder)
        info["runtime"] = True
    if info["runtime"]:
        job, worker, url = start()
        try:
            with httpx.Client(base_url=url, trust_env=False, timeout=120) as client:
                if action == "pull" and model in MODELS:
                    with client.stream("POST", "/api/pull", json={"model": model}) as response:
                        response.raise_for_status()
                        status = None
                        for line in response.iter_lines():
                            row = json.loads(line)
                            if "error" in row:
                                raise RuntimeError
                            status = row["status"]
                            progress(status, row.get("completed", 0), row.get("total", 0))
                        if status != "success":
                            raise RuntimeError
                if action == "delete" and (model in MODELS or model in LEGACY):
                    client.request("DELETE", url="/api/delete", json={"model": model}).raise_for_status()
                for row in client.get("/api/tags").raise_for_status().json()["models"]:
                    if row["name"] in LEGACY:
                        info["catalog"][row["name"]] = row["size"]
                    if row["name"] in info["catalog"]:
                        info["installed"][row["name"]] = row["size"]
                if action == "pull" and model not in info["installed"]:
                    raise RuntimeError
        finally:
            job.Close()
            worker.wait(timeout=10)
    info["used"] = sum(p.stat().st_size for p in folder.rglob("*") if p.is_file())
    return {"inventory": info}
