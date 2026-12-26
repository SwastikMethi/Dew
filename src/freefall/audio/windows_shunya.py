"""Optional local Hinglish recognizer for the Windows speech trial."""
import asyncio
import os
import re
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from time import monotonic

from .utterance import clean_transcript, heard_speech


class TrialError(RuntimeError):
    """Fixed, non-sensitive worker error safe to show in the bar."""


async def groq_final(provider, pcm):
    from ..providers._http import aclose_all
    import httpx

    try:
        async with asyncio.timeout(8):
            return await provider.transcribe(pcm, 16000)
    except (TimeoutError, httpx.TimeoutException):
        raise TrialError("Groq timed out") from None
    except Exception as exc:
        if str(exc).startswith("STT HTTP 429:"):
            raise TrialError("Groq quota exceeded") from None
        raise TrialError("Groq transcription failed") from None
    finally:
        await aclose_all()


class Shunya:
    device = "cuda"
    live = True

    def __init__(self, trial: Path, model="shunya"):
        self.cloud = None
        if model == "groq":
            from .stt import OpenAITranscription
            key = os.getenv("GROQ_API_KEY", "").strip()
            if not key:
                raise TrialError("Set GROQ_API_KEY")
            self.cloud = OpenAITranscription("whisper-large-v3", key, "https://api.groq.com/openai/v1", vendor="groq")
            model = "shunya"  # Local drafts only.
        sys.path.insert(0, str(trial / "runtime"))
        from faster_whisper import WhisperModel

        self.model = WhisperModel(str(trial / f"{model}-ct"), device=self.device,
                                  compute_type="int8_float16", local_files_only=True)

    def transcribe(self, pcm: bytes, rate: int) -> str:
        if rate != 16000:
            raise ValueError("Expected 16 kHz microphone input")
        if not heard_speech(pcm, rate):
            return ""
        words = clean_transcript(self.decode(pcm))
        # Reject decoder loops rather than sending a truncated command to Drive.
        if re.search(r"(?i)(?:^|\s)(\S+(?:\s+\S+){0,2})(?:\s+\1){4,}(?:\s|$)", words):
            return ""
        return words

    def decode(self, pcm: bytes, *, draft=False) -> str:
        import numpy as np

        from faster_whisper.vad import get_vad_model

        audio = np.frombuffer(pcm, np.int16).astype(np.float32) / 32768
        # A cough can pass the energy gate and produce a confident Whisper hallucination.
        if not len(audio) or get_vad_model()(np.pad(audio, (0, -len(audio) % 512))).max() < 0.5:
            return ""
        if self.cloud and not draft:
            return asyncio.run(groq_final(self.cloud, pcm))
        # Exclude the detector's trailing silence from Whisper language detection.
        voiced = np.flatnonzero(np.abs(audio) > 0.005)
        if len(voiced):
            audio = audio[:voiced[-1] + 800]
        segments, _ = self.model.transcribe(audio, beam_size=1, vad_filter=False,
                                            condition_on_previous_text=False, temperature=0,
                                            max_new_tokens=20 if draft else None)
        return "".join(s.text for s in segments if s.no_speech_prob < 0.6).strip()


# Display only. Keep the original words for commands and approvals.
_CONSONANTS = dict(zip("कखगघङचछजझञटठडढणतथदधनपफबभमयरलवशषसहड़ढ़",
                       "k kh g gh n ch chh j jh n t th d dh n t th d dh n p f b bh m y r l v sh sh s h d dh".split(), strict=True))
_VOWELS = dict(zip("अआइईउऊएऐओऔािीुूेैोौृॉ",
                  "a aa i ee u oo e ai o au a i i u u e ai o au ri o".split(), strict=True))


def roman(text: str) -> str:
    def word(match):
        token = match.group()
        if token == "में":
            return "mein"
        out = ""
        for i, char in enumerate(token):
            following = token[i + 1:i + 2]
            if char in _CONSONANTS:
                out += _CONSONANTS[char]
                if following in _CONSONANTS or following in ("ं", "ँ"):
                    out += "a"
            elif char in ("ं", "ँ"):
                out += "n"
            elif char not in ("्", "़"):
                out += _VOWELS.get(char, char)
        return out or token

    return re.sub(r"[\u0900-\u0963]+", word, text).replace("।", ".")


class LiveDecoder:
    """Only the capture thread publishes results. Never queue a backlog of drafts."""

    def __init__(self, recognizer):
        self.recognizer = recognizer
        self.pool = ThreadPoolExecutor(max_workers=1)
        self.pending = None
        self.generation = 0
        self.next_preview = 0

    def reset(self):
        if self.pending:
            self.pending.cancel()
        self.pending = None

    def start(self, timestamp):
        self.reset()
        self.generation += 1
        self.next_preview = timestamp + 0.25

    def submit(self, event, rate, quiet):
        final = event.kind == "end"
        if not final and (self.pending or event.t < self.next_preview):
            return
        self.reset()
        self.deadline = monotonic() + 10
        self.final = final
        self.quiet = quiet
        self.next_preview = event.t + 0.5
        if final:
            self.pending = self.pool.submit(self.recognizer.transcribe, event.pcm, rate)
        else:
            self.pending = self.pool.submit(self.recognizer.decode, event.pcm, draft=True)

    def poll(self):
        if self.pending and monotonic() > self.deadline:
            self.reset()
            raise TimeoutError("Speech decoder stalled")
        if not self.pending or not self.pending.done():
            return None
        pending, self.pending = self.pending, None
        words = pending.result()
        if len(words.encode()) > 2000 or any(ord(c) < 32 for c in words):
            raise ValueError("Invalid transcript")
        display = roman(words)
        if self.final:
            return dict(text=words, display=display, generation=self.generation, quiet=self.quiet)
        if words:
            return dict(partial=display, generation=self.generation)
        return None

    def close(self):
        self.reset()
        self.pool.shutdown(wait=True, cancel_futures=True)
