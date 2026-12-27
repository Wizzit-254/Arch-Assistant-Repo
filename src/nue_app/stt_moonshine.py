"""Offline Moonshine English Small Streaming (123M) speech-to-text engine for Nue.

Strictly loads local `.ort` model weights from `Nue\\runtime\\speech\\moonshine\\`
with zero network access. Uses session generation IDs and cancellation tokens so
stale partials or finals never leak across sessions.
"""

from __future__ import annotations

import json
import re
import threading
from pathlib import Path
from typing import Callable, Iterable, Optional

import numpy as np

from .audio_pipeline import TARGET_SAMPLE_RATE, resample_to_16k, to_mono_float32
from .config import RuntimePaths, resolve_runtime_paths


# Conservative phrase-level substitutions for unambiguous brand/app ASR slips.
# Ordinary English words ("new", "arch") are intentionally NOT blindly replaced.
_CONSERVATIVE_PHRASE_FIXES: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"\b(?:arc|ark)\s+assistant\b", re.IGNORECASE), "Arch Assistant"),
    (re.compile(r"\bspot\s+less\b", re.IGNORECASE), "Spotless"),
    (re.compile(r"\banti[\s-]+gravity\b", re.IGNORECASE), "Antigravity"),
    (re.compile(r"\b(?:new|noo|nu)\s+assistant\b", re.IGNORECASE), "Nue Assistant"),
    (re.compile(r"\bhey\s+(?:new|noo|nu)\b", re.IGNORECASE), "Hey Nue"),
    (re.compile(r"\bhello\s+from\s+(?:new|noo|nu)\b", re.IGNORECASE), "Hello from Nue"),
)

# Words that are common English nouns/adjectives and must NOT be force-capitalized
# unless preceded by an explicit app-command verb (open/launch/switch/focus/close).
_AMBIGUOUS_COMMON_WORDS = frozenset({"arch", "new", "word", "mail", "notes", "clock", "files"})
_APP_VERB_PREFIX = r"(?:open|launch|start|switch\s+to|focus|close)\s+"


def apply_vocab_hints(text: str, custom_vocab: Optional[Iterable[str]] = None) -> str:
    """Apply conservative local vocabulary biasing for app/product names.

    Never rewrites ordinary English words outside explicit brand/app contexts.
    """
    cleaned = re.sub(r"\s+", " ", (text or "")).strip()
    if not cleaned:
        return ""

    result = cleaned
    for pattern, replacement in _CONSERVATIVE_PHRASE_FIXES:
        result = pattern.sub(replacement, result)

    if custom_vocab:
        for term in custom_vocab:
            t = str(term).strip()
            if not t or len(t) < 2:
                continue
            low = t.lower()
            escaped = re.escape(t)
            if low in _AMBIGUOUS_COMMON_WORDS:
                # Only normalize casing when clearly used as an app/product target
                pat = re.compile(rf"({_APP_VERB_PREFIX})\b{escaped}\b", re.IGNORECASE)
                result = pat.sub(lambda m, target=t: f"{m.group(1)}{target}", result)
            else:
                pat = re.compile(rf"\b{escaped}\b", re.IGNORECASE)
                result = pat.sub(t, result)

    return result


# Vocal disfluency / hesitation fillers to remove cleanly without hurting normal prose.
_FILLER_RE = re.compile(
    r"(?:^|(?<=[\s,.;:!?]))(?:u+h+|u+m+|e+r+m*|h+m+m*|a+h+)(?=[,.;:!?]|\s|$)",
    re.IGNORECASE,
)
# Hyphenated initial-letter stutter like "s- spotify" or "o- o- open"
_SYLLABLE_STUTTER_RE = re.compile(r"\b([a-z]{1,2})[-–—]+\s+(?=\1[a-z])", re.IGNORECASE)
# Repeated single word stutter: "open open", "I I", "the the"
_DUP_WORD_RE = re.compile(r"\b([A-Za-z']{1,16})(?:[\s,]+(?:\1\b))+", re.IGNORECASE)
# Repeated 2-word phrase stutter: "can you can you", "open up open up"
_DUP_PHRASE_RE = re.compile(r"\b([A-Za-z']+\s+[A-Za-z']+)(?:[\s,]+(?:\1\b))+", re.IGNORECASE)
# False mid-sentence break before continuation ("Can you open up? Or spotify.")
_FALSE_BREAK_RE = re.compile(r"([A-Za-z0-9])[?!.]\s+(?:(?:or|and|uh|um)\s+)+([A-Za-z0-9])", re.IGNORECASE)
_QUESTION_START_RE = re.compile(
    r"^(?:(?:hey\s+nue|nue|okay|ok|please|so|well)[,\s]+)*"
    r"(?:what(?:'s|\s+is|\s+are|\s+do|\s+does|\s+did|\s+was|\s+were|\s+can|\s+should|\s+would)?|"
    r"where(?:'s|\s+is|\s+are|\s+do|\s+did)?|"
    r"when(?:'s|\s+is|\s+are|\s+do|\s+did)?|"
    r"why(?:'s|\s+is|\s+are|\s+do|\s+does|\s+did)?|"
    r"how(?:'s|\s+is|\s+are|\s+do|\s+does|\s+did|\s+much|\s+many|\s+long|\s+to)?|"
    r"who(?:'s|\s+is|\s+are|\s+was|\s+were)?|"
    r"which|can\s+you|could\s+you|would\s+you|will\s+you|do\s+you|does|did\s+you|"
    r"is\s+(?:it|this|that|there|he|she)|are\s+(?:you|they|there|we)|have\s+you)\b",
    re.IGNORECASE,
)


def clean_stutters_and_punctuate(text: str, is_final: bool = True) -> str:
    """Filter vocal stutters/hesitations and restore accurate English punctuation."""
    s = re.sub(r"\s+", " ", (text or "")).strip()
    if not s:
        return ""

    # 1. Remove hesitation fillers and syllable stutters
    s = _SYLLABLE_STUTTER_RE.sub("", s)
    s = _FILLER_RE.sub("", s)
    # Clean stray punctuation artifacts left after filler removal
    s = re.sub(r"(?:^|\s)[,;]+(?=\s|$)", " ", s)
    s = re.sub(r"\s+([,.;:!?])", r"\1", s)
    s = re.sub(r"\s+", " ", s).strip(" ,;-")
    if not s:
        return ""

    # 2. Collapse repeated stuttered phrases and words
    s = _DUP_PHRASE_RE.sub(r"\1", s)
    s = _DUP_WORD_RE.sub(r"\1", s)

    # 3. Repair mid-sentence false breaks caused by pauses ("Can you open up? Or Spotify.")
    def _repair_break(match: re.Match[str]) -> str:
        tail = match.group(2)
        return f"{match.group(1)} {tail}"

    s = _FALSE_BREAK_RE.sub(_repair_break, s)
    s = re.sub(r"\s+", " ", s).strip()
    if not s:
        return ""

    # 4. Capitalize standalone "i" and contractions ("i'm", "i'll", "i've", "i'd")
    s = re.sub(r"\bi('(?:m|ll|ve|d))?\b", lambda m: "I" + (m.group(1) or ""), s)

    # 5. Capitalize sentence starts
    def _cap_first(val: str) -> str:
        for idx, ch in enumerate(val):
            if ch.isalpha():
                return val[:idx] + ch.upper() + val[idx + 1 :]
        return val

    s = _cap_first(s)
    s = re.sub(r"([.!?]\s+)([a-z])", lambda m: m.group(1) + m.group(2).upper(), s)

    # 6. Restore clean end-of-sentence punctuation on finalized utterances
    if is_final:
        # Remove trailing stray commas/colons/semicolons
        s = s.rstrip(" ,;:-")
        if s and s[-1] not in ".!?":
            if _QUESTION_START_RE.match(s):
                s += "?"
            else:
                s += "."
        elif s.endswith(".") and _QUESTION_START_RE.match(s) and "?" not in s:
            s = s[:-1] + "?"

    return s


def reconcile_transcript_lines(lines: Iterable[str]) -> str:
    """Merge streaming transcript lines without duplicating overlapping text."""
    merged_parts: list[str] = []
    seen_norm: set[str] = set()

    for raw in lines:
        segment = re.sub(r"\s+", " ", (raw or "")).strip()
        if not segment:
            continue
        norm = segment.lower()
        if norm in seen_norm:
            continue
        if merged_parts:
            prev = merged_parts[-1]
            prev_low = prev.lower()
            if norm == prev_low or norm in prev_low:
                continue
            if prev_low in norm:
                merged_parts[-1] = segment
                seen_norm.add(norm)
                continue
            # Trim overlapping word boundary between previous end and next start
            prev_words = prev.split()
            cur_words = segment.split()
            max_ov = min(len(prev_words), len(cur_words), 6)
            overlap = 0
            for k in range(max_ov, 0, -1):
                if [w.lower() for w in prev_words[-k:]] == [w.lower() for w in cur_words[:k]]:
                    overlap = k
                    break
            if overlap > 0:
                remainder = " ".join(cur_words[overlap:]).strip()
                if remainder:
                    merged_parts.append(remainder)
                seen_norm.add(norm)
                continue
        merged_parts.append(segment)
        seen_norm.add(norm)

    return re.sub(r"\s+", " ", " ".join(merged_parts)).strip()


def resolve_moonshine_model_dir(paths: Optional[RuntimePaths] = None) -> Path:
    """Locate the local Moonshine Small Streaming 123M `.ort` directory strictly offline."""
    rt = paths or resolve_runtime_paths()

    # 1. Check speech_manifest.json if present
    if rt.speech_manifest.is_file():
        try:
            manifest = json.loads(rt.speech_manifest.read_text(encoding="utf-8"))
            if isinstance(manifest, dict):
                candidates: list[str] = []
                top_rel = manifest.get("moonshine_model_path_rel")
                if isinstance(top_rel, str) and top_rel.strip():
                    candidates.append(top_rel.strip())
                moon = manifest.get("moonshine", {})
                if isinstance(moon, dict):
                    for key in ("model_dir", "local_dir", "path"):
                        val = moon.get(key)
                        if isinstance(val, str) and val.strip():
                            candidates.append(val.strip())
                for candidate in candidates:
                    parts = [part for part in re.split(r"[\\/]+", candidate) if part]
                    p = Path(candidate) if Path(candidate).is_absolute() else (rt.speech_dir.joinpath(*parts)).resolve()
                    if (p / "decoder_kv.ort").is_file() and (p / "tokenizer.bin").is_file():
                        return p
        except Exception:
            pass

    # 2. Recursively scan `Nue/runtime/speech/moonshine/` for `decoder_kv.ort`
    if rt.moonshine_dir.is_dir():
        for dec in sorted(rt.moonshine_dir.rglob("decoder_kv.ort")):
            folder = dec.parent
            if (folder / "tokenizer.bin").is_file():
                return folder

    raise FileNotFoundError(
        f"Local Moonshine 123M model not found under '{rt.moonshine_dir}'. "
        "Offline STT refuses to download models at runtime."
    )


class MoonshineSTTEngine:
    """Local streaming + batch Moonshine Small Streaming 123M STT engine."""

    def __init__(
        self,
        paths: Optional[RuntimePaths] = None,
        custom_vocab: Optional[Iterable[str]] = None,
        update_interval: float = 0.25,
    ) -> None:
        self.paths = paths or resolve_runtime_paths()
        self.custom_vocab: list[str] = list(custom_vocab) if custom_vocab is not None else []
        self.update_interval = update_interval

        self._lock = threading.RLock()
        self._model_dir: Optional[Path] = None
        self._transcriber = None
        self._stream = None

        self._session_gen: int = 0
        self._cancel_event = threading.Event()
        self._line_map: dict[int, str] = {}
        self._line_order: list[int] = []
        self._last_partial: str = ""
        self._on_partial: Optional[Callable[[str], None]] = None
        self._on_final: Optional[Callable[[str], None]] = None

    @property
    def model_dir(self) -> Path:
        if self._model_dir is None:
            self._model_dir = resolve_moonshine_model_dir(self.paths)
        return self._model_dir

    def set_custom_vocab(self, vocab: Iterable[str]) -> None:
        with self._lock:
            self.custom_vocab = [str(v).strip() for v in vocab if str(v).strip()]

    def ensure_loaded(self) -> None:
        """Lazily initialize the local Moonshine Small Streaming 123M Transcriber."""
        with self._lock:
            if self._transcriber is not None:
                return
            from moonshine_voice import ModelArch, Transcriber

            model_path = self.model_dir
            self._transcriber = Transcriber(
                model_path=str(model_path),
                model_arch=ModelArch.SMALL_STREAMING,
                update_interval=self.update_interval,
            )

    def start_session(
        self,
        on_partial: Optional[Callable[[str], None]] = None,
        on_final: Optional[Callable[[str], None]] = None,
    ) -> int:
        """Start a fresh streaming STT session and return its unique generation ID."""
        self.ensure_loaded()
        with self._lock:
            self._close_stream_locked()
            self._session_gen += 1
            gen = self._session_gen
            self._cancel_event.clear()
            self._line_map.clear()
            self._line_order.clear()
            self._last_partial = ""
            self._on_partial = on_partial
            self._on_final = on_final

            stream = self._transcriber.create_stream(update_interval=self.update_interval)
            stream.start()
            self._stream = stream
            return gen

    def feed_audio(self, pcm_16k: np.ndarray, session_gen: int) -> str:
        """Feed 16 kHz mono float32 PCM into the active session and emit live partials."""
        with self._lock:
            if session_gen != self._session_gen or self._cancel_event.is_set() or self._stream is None:
                return ""
            mono = to_mono_float32(pcm_16k)
            if mono.size == 0:
                return self._last_partial

            self._stream.add_audio(mono.tolist(), TARGET_SAMPLE_RATE)
            transcript = self._stream.update_transcription(0)
            self._ingest_transcript_locked(transcript)
            current = self._build_current_text_locked()
            cb = self._on_partial
            changed = bool(current and current != self._last_partial)
            if changed:
                self._last_partial = current

        if changed and cb is not None:
            try:
                cb(current)
            except Exception:
                pass
        return current

    def finish_session(self, session_gen: int) -> str:
        """Finalize the active streaming session and return a deduplicated transcript."""
        with self._lock:
            if session_gen != self._session_gen or self._cancel_event.is_set() or self._stream is None:
                return ""
            try:
                flags = getattr(self._transcriber, "MOONSHINE_FLAG_FORCE_UPDATE", 1)
                transcript = self._stream.update_transcription(flags)
                self._ingest_transcript_locked(transcript)
            except Exception:
                pass
            final_text = self._build_current_text_locked(is_final=True)
            cb = self._on_final
            self._close_stream_locked()

        if final_text and cb is not None:
            try:
                cb(final_text)
            except Exception:
                pass
        return final_text

    def cancel_session(self) -> None:
        """Immediately cancel any active streaming session so stale results cannot emit."""
        with self._lock:
            self._cancel_event.set()
            self._session_gen += 1
            self._on_partial = None
            self._on_final = None
            self._line_map.clear()
            self._line_order.clear()
            self._last_partial = ""
            self._close_stream_locked()

    def transcribe_array(self, audio_16k: np.ndarray, sample_rate: int = TARGET_SAMPLE_RATE) -> str:
        """Synchronously transcribe an in-memory PCM array offline (used for testing & eval)."""
        self.ensure_loaded()
        pcm = resample_to_16k(audio_16k, sample_rate) if sample_rate != TARGET_SAMPLE_RATE else to_mono_float32(audio_16k)
        if pcm.size == 0:
            return ""
        # Add brief trailing silence so Moonshine flushes final word cleanly
        pad = np.zeros(int(TARGET_SAMPLE_RATE * 0.25), dtype=np.float32)
        padded = np.concatenate([pcm, pad])

        with self._lock:
            transcript = self._transcriber.transcribe_without_streaming(
                padded.tolist(),
                sample_rate=TARGET_SAMPLE_RATE,
                flags=0,
            )
        lines = [getattr(line, "text", "") for line in getattr(transcript, "lines", [])]
        merged = reconcile_transcript_lines(lines)
        cleaned = clean_stutters_and_punctuate(merged, is_final=True)
        return apply_vocab_hints(cleaned, self.custom_vocab)

    def close(self) -> None:
        with self._lock:
            self.cancel_session()
            if self._transcriber is not None:
                try:
                    self._transcriber.close()
                except Exception:
                    pass
                self._transcriber = None

    def _ingest_transcript_locked(self, transcript) -> None:
        if transcript is None:
            return
        for idx, line in enumerate(getattr(transcript, "lines", [])):
            line_id = int(getattr(line, "line_id", idx))
            text = str(getattr(line, "text", "") or "").strip()
            if not text:
                continue
            if line_id not in self._line_map:
                self._line_order.append(line_id)
            self._line_map[line_id] = text

    def _build_current_text_locked(self, is_final: bool = False) -> str:
        ordered = [self._line_map[lid] for lid in self._line_order if lid in self._line_map]
        merged = reconcile_transcript_lines(ordered)
        cleaned = clean_stutters_and_punctuate(merged, is_final=is_final)
        return apply_vocab_hints(cleaned, self.custom_vocab)

    def _close_stream_locked(self) -> None:
        if self._stream is not None:
            try:
                self._stream.stop()
            except Exception:
                pass
            try:
                self._stream.close()
            except Exception:
                pass
            self._stream = None
