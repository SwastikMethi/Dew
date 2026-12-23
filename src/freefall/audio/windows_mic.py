"""Windows communications capture for the pinned portable sounddevice runtime."""

import ctypes as c
import time
from contextlib import ExitStack, contextmanager
from ctypes import byref, c_void_p as Ptr
from uuid import UUID

import sounddevice as sd

# The PortAudio DLL exports WASAPI accessors absent from sounddevice's CFFI declarations.
_pa = c.CDLL(sd._libname)
_aec = UUID("6f64adbe-8211-11e2-8c70-2c27d7f001fa").bytes_le
_release = c.WINFUNCTYPE(c.c_ulong)(2, "Release")


class DeviceChanged(Exception):
    pass


def _method(index, name, *args):
    return c.WINFUNCTYPE(c.HRESULT, *args)(index, name)


@contextmanager
def _acquire(create, *args):
    obj = Ptr()
    create(*args, byref(obj))
    try:
        yield obj
    finally:
        _release(obj)


def _id(device):
    value = c.c_wchar_p()
    _method(5, "GetId", Ptr)(device, byref(value))
    try:
        return value.value
    finally:
        c.windll.ole32.CoTaskMemFree(value)


def _default(devices, flow):
    return _acquire(_method(4, "GetDefaultAudioEndpoint", c.c_int, c.c_int, Ptr), devices, flow, 0)


class _Effect(c.Structure):
    _fields_ = [("id", c.c_ubyte * 16), ("changeable", c.c_int), ("state", c.c_int)]


def _enabled(manager):
    effects = c.POINTER(_Effect)()
    count = c.c_uint()
    _method(5, "GetAudioEffects", Ptr, Ptr)(manager, byref(effects), byref(count))
    try:
        return any(bytes(effects[i].id) == _aec and effects[i].state == 1 for i in range(count.value))
    finally:
        c.windll.ole32.CoTaskMemFree(effects)


def _echo_control(stack, mic, output):
    client = Ptr()
    stream = Ptr(int(sd._ffi.cast("uintptr_t", mic._ptr)))
    if _pa.PaWasapi_GetAudioClient(stream, byref(client), 0) or not client:
        return None
    service = _method(14, "GetService", Ptr, Ptr)
    try:
        manager = stack.enter_context(_acquire(
            service, client, UUID("4460b3ae-4b44-4527-8676-7548a8acd260").bytes_le
        ))
        if _enabled(manager):
            with _acquire(service, client, UUID("f4ae25b5-aaa3-437d-b6b3-dbbe2d0e9549").bytes_le) as control:
                _method(3, "SetEchoCancellationRenderEndpoint", c.c_wchar_p)(control, output)
            return manager
    except OSError:
        pass  # Older drivers cannot verify the echo reference. Use the playback meter.
    return None


def mic_chunks():
    """Read 30 ms frames. None marks untrusted audio, never feed it to Parakeet."""
    api = next(a for a in sd.query_hostapis() if a["name"] == "Windows WASAPI")
    index = api["default_input_device"]
    if index < 0 or any(s in sd.query_devices(index)["name"].lower()
                        for s in ("stereo mix", "what u hear", "loopback", "wave out mix")):
        raise RuntimeError("Select a microphone as the Windows recording device")
    settings = sd.WasapiSettings(auto_convert=True)
    settings._streaminfo.streamCategory = 3  # AudioCategory_Communications
    with ExitStack() as stack:
        devices = stack.enter_context(_acquire(
            c.oledll.ole32.CoCreateInstance, UUID("bcde0395-e52f-467c-8e3d-c4579291692e").bytes_le,
            None, 1, UUID("a95664d2-9614-4f35-a746-de8db63617e6").bytes_le,
        ))
        speaker = stack.enter_context(_default(devices, 0))
        output = _id(speaker)
        device = Ptr()
        if _pa.PaWasapi_GetIMMDevice(index, byref(device)) or not device:
            raise RuntimeError("Cannot verify recording device")
        source = _id(device)
        mic = stack.enter_context(sd.RawInputStream(
            device=index, samplerate=16000, channels=1, dtype="int16", blocksize=480, extra_settings=settings
        ))
        manager = _echo_control(stack, mic, output)
        # Even with echo cancellation, a voice approval needs a quiet output device.
        meter = stack.enter_context(_acquire(
            _method(3, "Activate", Ptr, c.c_uint, Ptr, Ptr), speaker,
            UUID("c02216f6-8c67-4b5b-9d00-d008e73e0064").bytes_le, 1, None,
        ))
        peak = c.c_float()
        level = _method(3, "GetPeakValue", Ptr)
        check_at = blocked_until = 0
        while True:
            try:
                data, overrun = mic.read(480)
            except sd.PortAudioError as error:
                if check_at:
                    raise DeviceChanged from error
                raise
            now = time.monotonic()
            if now >= check_at:
                with _default(devices, 0) as out, _default(devices, 1) as inp:
                    if _id(out) != output or _id(inp) != source or (manager and not _enabled(manager)):
                        raise DeviceChanged
                check_at = now + 0.2
            level(meter, byref(peak))
            # Realtek reports 2**-32 even in silence. Ignore sub-16-bit noise.
            if peak.value >= 1 / 32768 or mic.read_available >= 960:
                blocked_until = now + 0.35
            blocked = now < blocked_until
            yield None if overrun or (not manager and blocked) else bytes(data), 16000, bool(manager), blocked
