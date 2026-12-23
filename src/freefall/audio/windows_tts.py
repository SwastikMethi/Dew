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


def credential():
    import ctypes as c

    class Credential(c.Structure):
        _fields_ = [
            ("flags", c.c_ulong), ("type", c.c_ulong), ("target", c.c_void_p),
            ("comment", c.c_void_p), ("modified", c.c_ulong * 2),
            ("size", c.c_ulong), ("blob", c.c_void_p),
        ]

    entry = c.POINTER(Credential)()
    api = c.windll.advapi32
    if not api.CredReadW("Terra.OpenAI.TTS", 1, 0, c.byref(entry)):
        raise ValueError("Missing Windows generic credential")
    try:
        data = entry.contents
        key = c.string_at(data.blob, data.size).decode("utf-16-le")
        if not key or not key.isascii() or not key.isprintable():
            raise ValueError("Invalid speech credential")
        return key
    finally:
        api.CredFree(entry)


def cloud_pcm(text, key):
    import http.client
    conn = http.client.HTTPSConnection("api.openai.com", timeout=10)
    try:
        body = json.dumps(dict(model="gpt-4o-mini-tts", voice="coral", input=text, response_format="pcm"))
        conn.request(method="POST", url="/v1/audio/speech", body=body, headers={
            "Authorization": "Bearer " + key, "Content-Type": "application/json",
        })
        reply = conn.getresponse()
        if reply.status != 200 or reply.getheader("Content-Type", "").split(";")[0] not in (
            "audio/pcm", "application/octet-stream", "audio/raw",
        ):
            raise ValueError("Invalid speech response")
        return reply.read(24000 * 2 * 120 + 1)
    finally:
        conn.close()


def wav(pcm):
    if not 0 < len(pcm) <= 24000 * 2 * 120 or len(pcm) % 2:
        raise ValueError("Invalid PCM")
    audio = io.BytesIO()
    with wave.open(audio, "wb") as output:
        output.setparams((1, 2, 24000, 0, "NONE", "not compressed"))
        output.writeframes(pcm)
    return audio.getvalue()


def main():
    import winsound
    runtime, model = map(Path, sys.argv[1:3])
    cloud = sys.argv[3:] == ["cloud"]
    engine = None

    def render(text):
        nonlocal engine, cloud
        if cloud:
            try:
                return wav(cloud_pcm(text, credential()))
            except Exception:
                cloud = False
                print("LOCAL", flush=True)
        if engine is None:
            sys.path.insert(0, str(runtime))
            from kokoro_onnx import Kokoro
            engine = Kokoro(str(model / "kokoro-v1.0.int8.onnx"), str(model / "voices-v1.0.bin"))
        import numpy as np
        samples, rate = engine.create(text, voice="af_heart", speed=1.0, lang="en-us")
        if rate != 24000 or not 0 < len(samples) <= rate * 120 or not np.isfinite(samples).all():
            raise ValueError("Invalid audio")
        return wav((np.clip(samples, -1, 1) * 32767).astype("<i2").tobytes())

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
