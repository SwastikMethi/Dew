"""Optional local Hinglish recognizer for the Windows speech trial."""
import os
import re
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from time import monotonic

from .utterance import clean_transcript, heard_speech


class TrialError(RuntimeError):
    """Fixed, non-sensitive worker error safe to show in the bar."""


class Shunya:
    device = "cuda"
    live = True

    def __init__(self, trial: Path, model="shunya"):
        if model not in ("shunya", "turbo"):
            raise TrialError("Invalid local model")
        sys.path.insert(0, str(trial / "runtime"))
        from faster_whisper import WhisperModel

        runtime = trial.parent / "voice-runtime"
        if (runtime / "faster_whisper").is_dir():
            self.device = "cpu"
            addon = trial.parent.parent / f"{model}-cuda"
            separate = (addon / "ready").is_file() or os.environ.get("DEW_STT_VERIFY_GPU") == "1"
            cuda = (addon / "voice-runtime" if separate else runtime) / "nvidia/cublas/bin"
            if cuda.is_dir() and os.environ.get("DEW_STT_CPU") != "1":
                import ctranslate2

                self.dll_directory = os.add_dll_directory(str(cuda))
                os.environ["PATH"] = str(cuda) + os.pathsep + os.environ.get("PATH", "")
                try:
                    if "int8_float16" in ctranslate2.get_supported_compute_types("cuda"):
                        self.device = "cuda"
                except (RuntimeError, ValueError):
                    # Keep the CPU default when CUDA capability detection fails.
                    pass

        class LocalWhisper(WhisperModel):
            # Language detection and decoding often encode the exact same window.
            previous = None

            def encode(self, features):
                import numpy as np
                if self.previous is None or not np.array_equal(self.previous, features):
                    self.encoded = super().encode(features)
                    self.previous = features.copy()
                return self.encoded

        def load(device):
            return LocalWhisper(str(trial / f"{model}-ct"), device=device,
                                compute_type="int8" if device == "cpu" else "int8_float16",
                                cpu_threads=4, local_files_only=True)

        try:
            self.model = load(self.device)
            if self.device == "cuda" and (runtime / "faster_whisper").is_dir():
                # Allocate decoder buffers before the voice worker checks free VRAM.
                import numpy as np
                segments, _ = self.model.transcribe(np.zeros(16000, np.float32), beam_size=1,
                                                    language="en", max_new_tokens=1, vad_filter=False)
                list(segments)
                self.model.previous = self.model.encoded = None
        except (RuntimeError, MemoryError, OSError):
            if self.device != "cuda" or not (runtime / "faster_whisper").is_dir():
                raise
            self.model = None
            self.device = "cpu"
        if self.model is None:
            self.model = load("cpu")
            print("FALLBACK", file=sys.stderr, flush=True)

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
        # Exclude the detector's trailing silence from Whisper language detection.
        voiced = np.flatnonzero(np.abs(audio) > 0.005)
        if len(voiced):
            audio = audio[:voiced[-1] + 800]
        try:
            segments, _ = self.model.transcribe(audio, beam_size=1, vad_filter=False,
                                                condition_on_previous_text=False, temperature=0,
                                                max_new_tokens=20 if draft else None)
            return "".join(s.text for s in segments if s.no_speech_prob < 0.6).strip()
        finally:
            self.model.previous = self.model.encoded = None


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
        # A CPU draft can delay the final command by a full inference pass.
        self.next_preview = float("inf") if getattr(self.recognizer, "device", None) == "cpu" else timestamp + 0.25

    def submit(self, event, rate, quiet):
        final = event.kind == "end"
        if not final and (self.pending or event.t < self.next_preview):
            return
        self.reset()
        self.deadline = monotonic() + (45 if getattr(self.recognizer, "device", None) == "cpu" else 10)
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
