"""First-party Productivity, Personal Memory, Routines, Focus Timer, Timed Reminders,
Daily Briefing, and Dictation Personalization engine for Nue Desktop Assistant.
"""

from __future__ import annotations

import re
import threading
import time
from dataclasses import dataclass
from datetime import date, datetime, timedelta
from typing import Any, Callable, Optional

from .config import NueDatabase


@dataclass
class FocusTimerState:
    active: bool = False
    label: str = "Focus"
    total_seconds: int = 0
    remaining_seconds: int = 0
    started_monotonic: float = 0.0


class FocusTimerManager:
    """Thread-safe lightweight focus countdown timer with zero UI blocking."""

    def __init__(
        self,
        on_tick: Optional[Callable[[FocusTimerState], None]] = None,
        on_finish: Optional[Callable[[str], None]] = None,
    ) -> None:
        self._lock = threading.RLock()
        self._state = FocusTimerState()
        self._on_tick = on_tick
        self._on_finish = on_finish
        self._stop_event = threading.Event()
        self._thread: Optional[threading.Thread] = None

    @property
    def state(self) -> FocusTimerState:
        with self._lock:
            return FocusTimerState(
                active=self._state.active,
                label=self._state.label,
                total_seconds=self._state.total_seconds,
                remaining_seconds=self._state.remaining_seconds,
                started_monotonic=self._state.started_monotonic,
            )

    def start(self, minutes: float, label: str = "Focus") -> FocusTimerState:
        total = max(10, int(round(float(minutes) * 60)))
        self.stop()
        with self._lock:
            self._stop_event.clear()
            self._state = FocusTimerState(
                active=True,
                label=label.strip() or "Focus",
                total_seconds=total,
                remaining_seconds=total,
                started_monotonic=time.monotonic(),
            )
            self._thread = threading.Thread(target=self._run_loop, name="nue-focus-timer", daemon=True)
            self._thread.start()
            return self.state

    def stop(self) -> None:
        self._stop_event.set()
        with self._lock:
            self._state.active = False
            self._state.remaining_seconds = 0
        if self._on_tick:
            try:
                self._on_tick(self.state)
            except Exception:
                pass

    def _run_loop(self) -> None:
        while not self._stop_event.wait(1.0):
            with self._lock:
                if not self._state.active:
                    return
                elapsed = int(time.monotonic() - self._state.started_monotonic)
                rem = max(0, self._state.total_seconds - elapsed)
                self._state.remaining_seconds = rem
                snap = self.state
                done = rem <= 0
                if done:
                    self._state.active = False
            if self._on_tick:
                try:
                    self._on_tick(snap)
                except Exception:
                    pass
            if done:
                if self._on_finish:
                    try:
                        self._on_finish(snap.label)
                    except Exception:
                        pass
                return


class ReminderScheduler:
    """Low-overhead background scheduler checking SQLite reminders every 5 seconds."""

    def __init__(
        self,
        db: NueDatabase,
        on_due: Optional[Callable[[dict[str, Any]], None]] = None,
    ) -> None:
        self.db = db
        self._on_due = on_due
        self._stop_event = threading.Event()
        self._thread: Optional[threading.Thread] = None

    def start(self) -> None:
        if self._thread is not None and self._thread.is_alive():
            return
        self._stop_event.clear()
        self._thread = threading.Thread(target=self._loop, name="nue-reminders", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop_event.set()

    def _loop(self) -> None:
        while not self._stop_event.wait(5.0):
            try:
                due_list = self.db.pop_due_reminders()
                for item in due_list:
                    if self._on_due:
                        self._on_due(item)
            except Exception:
                pass


# ── Natural Time Parsing for Timed Reminders ─────────────────────────────────

_RE_IN_DURATION = re.compile(
    r"\bin\s+(\d+(?:\.\d+)?)\s*(seconds?|secs?|minutes?|mins?|hours?|hrs?)\b",
    re.IGNORECASE,
)
_RE_AT_CLOCK = re.compile(
    r"\bat\s+(\d{1,2})(?::(\d{2}))?\s*(am|pm)?\b",
    re.IGNORECASE,
)


def parse_reminder_time(phrase: str, now: Optional[datetime] = None) -> tuple[Optional[float], str]:
    """Parse 'in 10 minutes' or 'at 6:30 pm' into `(epoch_ts, human_label)`."""
    ref = now or datetime.now()

    m_in = _RE_IN_DURATION.search(phrase or "")
    if m_in:
        val = float(m_in.group(1))
        unit = m_in.group(2).lower()
        if unit.startswith("sec"):
            delta = timedelta(seconds=val)
            label = f"in {int(val)} seconds"
        elif unit.startswith("min"):
            delta = timedelta(minutes=val)
            label = f"in {int(val)} minute" + ("s" if val != 1 else "")
        else:
            delta = timedelta(hours=val)
            label = f"in {val:g} hour" + ("s" if val != 1 else "")
        target = ref + delta
        return target.timestamp(), f"{label} ({target.strftime('%I:%M %p').lstrip('0')})"

    m_at = _RE_AT_CLOCK.search(phrase or "")
    if m_at:
        hour = int(m_at.group(1))
        minute = int(m_at.group(2) or 0)
        ampm = (m_at.group(3) or "").lower()
        if ampm == "pm" and hour < 12:
            hour += 12
        elif ampm == "am" and hour == 12:
            hour = 0
        if 0 <= hour <= 23 and 0 <= minute <= 59:
            target = ref.replace(hour=hour, minute=minute, second=0, microsecond=0)
            if target <= ref:
                target += timedelta(days=1)
            return target.timestamp(), f"at {target.strftime('%I:%M %p').lstrip('0')}"

    return None, ""


# ── Daily Briefing Builder ───────────────────────────────────────────────────

def build_daily_briefing(db: NueDatabase, address_title: str = "sir") -> str:
    """Compose a concise plain-English daily briefing from local tasks, reminders, and habits."""
    hour = datetime.now().hour
    greet = "Good morning" if hour < 12 else ("Good afternoon" if hour < 17 else "Good evening")
    salutation = f", {address_title}" if address_title in ("sir", "ma'am") else ""
    today_str = datetime.now().strftime("%A, %B %d")

    tasks = db.list_tasks(include_done=False)
    reminders = db.list_reminders(pending_only=True)
    habits = db.list_habits()

    parts = [f"{greet}{salutation}. Today is {today_str}."]
    if tasks:
        top_tasks = ", ".join(t["title"] for t in tasks[:3])
        extra = f" and {len(tasks) - 3} more" if len(tasks) > 3 else ""
        parts.append(f"You have {len(tasks)} open task{'s' if len(tasks) != 1 else ''}: {top_tasks}{extra}.")
    else:
        parts.append("Your task list is clear.")

    if reminders:
        nxt = reminders[0]
        when = datetime.fromtimestamp(nxt["trigger_at"]).strftime("%I:%M %p").lstrip("0")
        parts.append(f"Next reminder at {when}: {nxt['text']}.")

    if habits:
        top_h = habits[0]
        parts.append(f"Top habit streak: {top_h['name']} at {top_h['streak']} day{'s' if top_h['streak'] != 1 else ''}.")

    return " ".join(parts)


# ── Dictation Personalization (Repairs, Dictionary, Snippets, Styles) ────────

_RE_SCRATCH_THAT = re.compile(r"(?:^|(?<=[.!?]\s))[^.!?]*?\bscratch\s+that\b[,.!?]*\s*", re.IGNORECASE)
_RE_MAKE_THAT = re.compile(r"\b(\S+)\s+(?:make\s+that|no[,\s]+i\s+mean|i\s+mean)\s+(\S+)", re.IGNORECASE)
_RE_COMMA_ACTUALLY = re.compile(r"\b(\S+)[,;]\s+actually[,\s]+(\S+)", re.IGNORECASE)
_RE_SNIPPET_PREFIX = re.compile(r"^(?:insert|type)\s+(.+?)[.!?]*$", re.IGNORECASE)


def apply_dictation_personalization(
    raw_text: str,
    db: NueDatabase,
    mode: str = "clean",
    active_process: str = "",
) -> str:
    """Apply deterministic spoken repairs, snippets, personal dictionary, and per-app style.

    - `exact`: preserves raw words except explicit snippet triggers.
    - `clean`: applies spoken repairs ('scratch that', 'make that', 'no, I mean',
      punctuation-delimited 'actually'), explicit snippets, personal dictionary, and per-app style.
    - `polished`: applies all Clean rules (caller may additionally run bounded local LLM polish).
    """
    text = (raw_text or "").strip()
    if not text:
        return ""

    # 1. Exact/explicit snippet expansion (only when trigger is said alone or after 'insert'/'type')
    snippets = db.list_snippets()
    if snippets:
        low_clean = text.rstrip(".!?").strip().lower()
        if low_clean in snippets:
            return snippets[low_clean]
        m_snip = _RE_SNIPPET_PREFIX.match(low_clean)
        if m_snip:
            trig = m_snip.group(1).strip().lower()
            if trig in snippets:
                return snippets[trig]

    if mode == "exact":
        return text

    # 2. Bounded spoken repairs
    text = _RE_SCRATCH_THAT.sub("", text).strip()
    for _ in range(3):
        updated = _RE_MAKE_THAT.sub(r"\2", text)
        updated = _RE_COMMA_ACTUALLY.sub(r"\2", updated)
        if updated == text:
            break
        text = updated

    # 3. Spoken formatting commands
    text = re.sub(r"\bnew\s+paragraph\b", "\n\n", text, flags=re.IGNORECASE)
    text = re.sub(r"\bnew\s+line\b", "\n", text, flags=re.IGNORECASE)
    text = re.sub(r"\bbullet\s+point\b\s*", "\n- ", text, flags=re.IGNORECASE)

    # 4. Personal dictionary replacements
    dictionary = db.list_dictionary()
    for wrong, repl in dictionary.items():
        if wrong:
            text = re.sub(rf"\b{re.escape(wrong)}\b", repl, text, flags=re.IGNORECASE)

    # 5. Deterministic per-app style adjustments
    style = db.get_app_style(active_process)
    if style == "code":
        text = re.sub(r"\bsnake\s+case\s+([a-zA-Z0-9 ]+)", lambda m: "_".join(m.group(1).lower().split()), text, flags=re.I)
        text = re.sub(r"\bcamel\s+case\s+([a-zA-Z0-9 ]+)", lambda m: _to_camel(m.group(1)), text, flags=re.I)
    elif style == "formal":
        # Expand common casual contractions for email/document apps
        formal_map = {
            r"\bgonna\b": "going to",
            r"\bwanna\b": "want to",
            r"\bgotta\b": "have to",
            r"\bkinda\b": "kind of",
            r"\byeah\b": "yes",
        }
        for pat, rep in formal_map.items():
            text = re.sub(pat, rep, text, flags=re.IGNORECASE)

    text = re.sub(r"[ \t]{2,}", " ", text).strip()
    return text


def _to_camel(phrase: str) -> str:
    words = [w for w in phrase.strip().split() if w]
    if not words:
        return ""
    return words[0].lower() + "".join(w.capitalize() for w in words[1:])


def today_iso_date() -> str:
    return date.today().isoformat()
