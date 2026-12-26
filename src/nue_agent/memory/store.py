"""SQLite persistence for Nue computer-use agent: task history/checkpoints, routines, and preferences.

Strictly stored in `%LOCALAPPDATA%\\Nue App\\nue_agent.db`, completely separate from Arch's chats.
Supports full view, edit, and delete operations for history, routines, and preferences.
"""

from __future__ import annotations

import json
import os
import sqlite3
import threading
from pathlib import Path
from typing import Any, Dict, List, Optional

from nue_agent.ipc import utc_now_iso


def default_db_path() -> Path:
    base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
    return Path(base) / "Nue App" / "nue_agent.db"


class AgentMemoryStore:
    def __init__(self, db_path: Optional[Path] = None) -> None:
        self.db_path = Path(db_path) if db_path else default_db_path()
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._conn = sqlite3.connect(str(self.db_path), check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        self._init_schema()

    def _init_schema(self) -> None:
        with self._lock:
            self._conn.executescript(
                """
                PRAGMA journal_mode=WAL;
                CREATE TABLE IF NOT EXISTS tasks (
                    task_id TEXT PRIMARY KEY,
                    goal TEXT NOT NULL,
                    done_criteria TEXT NOT NULL,
                    state TEXT NOT NULL,
                    backend TEXT NOT NULL,
                    step_count INTEGER NOT NULL DEFAULT 0,
                    steps_json TEXT NOT NULL DEFAULT '[]',
                    result_summary TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS routines (
                    routine_id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    description TEXT NOT NULL DEFAULT '',
                    trigger_type TEXT NOT NULL DEFAULT 'voice',
                    trigger_config_json TEXT NOT NULL DEFAULT '{}',
                    variables_json TEXT NOT NULL DEFAULT '[]',
                    steps_json TEXT NOT NULL DEFAULT '[]',
                    enabled INTEGER NOT NULL DEFAULT 1,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS preferences (
                    key TEXT PRIMARY KEY,
                    value_json TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                """
            )
            self._conn.commit()

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    # ── Task History & Step Checkpointing (for Resume) ─────────────────────

    def save_task_state(
        self,
        *,
        task_id: str,
        goal: str,
        done_criteria: str,
        state: str,
        backend: str,
        steps: List[Dict[str, Any]],
        result_summary: str = "",
    ) -> None:
        now = utc_now_iso()
        with self._lock:
            cur = self._conn.execute("SELECT created_at FROM tasks WHERE task_id = ?", (task_id,))
            row = cur.fetchone()
            created = row["created_at"] if row else now
            self._conn.execute(
                """
                INSERT INTO tasks (task_id, goal, done_criteria, state, backend, step_count, steps_json, result_summary, created_at, updated_at)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(task_id) DO UPDATE SET
                    goal=excluded.goal,
                    done_criteria=excluded.done_criteria,
                    state=excluded.state,
                    backend=excluded.backend,
                    step_count=excluded.step_count,
                    steps_json=excluded.steps_json,
                    result_summary=excluded.result_summary,
                    updated_at=excluded.updated_at
                """,
                (
                    task_id,
                    goal,
                    done_criteria,
                    state,
                    backend,
                    len(steps),
                    json.dumps(steps, ensure_ascii=False),
                    result_summary,
                    created,
                    now,
                ),
            )
            self._conn.commit()

    def get_task(self, task_id: str) -> Optional[Dict[str, Any]]:
        with self._lock:
            row = self._conn.execute("SELECT * FROM tasks WHERE task_id = ?", (task_id,)).fetchone()
        if not row:
            return None
        d = dict(row)
        d["steps"] = json.loads(d.pop("steps_json", "[]"))
        return d

    def list_tasks(self, limit: int = 50) -> List[Dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM tasks ORDER BY updated_at DESC LIMIT ?", (int(limit),)
            ).fetchall()
        out = []
        for r in rows:
            d = dict(r)
            d["steps"] = json.loads(d.pop("steps_json", "[]"))
            out.append(d)
        return out

    def delete_task(self, task_id: str) -> bool:
        with self._lock:
            cur = self._conn.execute("DELETE FROM tasks WHERE task_id = ?", (task_id,))
            self._conn.commit()
            return cur.rowcount > 0

    # ── Routines CRUD ──────────────────────────────────────────────────────

    def save_routine(
        self,
        *,
        routine_id: str,
        name: str,
        description: str,
        trigger_type: str,
        trigger_config: Dict[str, Any],
        variables: List[str],
        steps: List[Dict[str, Any]],
        enabled: bool = True,
    ) -> None:
        now = utc_now_iso()
        with self._lock:
            cur = self._conn.execute("SELECT created_at FROM routines WHERE routine_id = ?", (routine_id,))
            row = cur.fetchone()
            created = row["created_at"] if row else now
            self._conn.execute(
                """
                INSERT INTO routines (routine_id, name, description, trigger_type, trigger_config_json, variables_json, steps_json, enabled, created_at, updated_at)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(routine_id) DO UPDATE SET
                    name=excluded.name,
                    description=excluded.description,
                    trigger_type=excluded.trigger_type,
                    trigger_config_json=excluded.trigger_config_json,
                    variables_json=excluded.variables_json,
                    steps_json=excluded.steps_json,
                    enabled=excluded.enabled,
                    updated_at=excluded.updated_at
                """,
                (
                    routine_id,
                    name,
                    description,
                    trigger_type,
                    json.dumps(trigger_config, ensure_ascii=False),
                    json.dumps(variables, ensure_ascii=False),
                    json.dumps(steps, ensure_ascii=False),
                    1 if enabled else 0,
                    created,
                    now,
                ),
            )
            self._conn.commit()

    def get_routine(self, routine_id: str) -> Optional[Dict[str, Any]]:
        with self._lock:
            row = self._conn.execute("SELECT * FROM routines WHERE routine_id = ?", (routine_id,)).fetchone()
        if not row:
            return None
        return self._decode_routine(dict(row))

    def list_routines(self) -> List[Dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute("SELECT * FROM routines ORDER BY updated_at DESC").fetchall()
        return [self._decode_routine(dict(r)) for r in rows]

    def delete_routine(self, routine_id: str) -> bool:
        with self._lock:
            cur = self._conn.execute("DELETE FROM routines WHERE routine_id = ?", (routine_id,))
            self._conn.commit()
            return cur.rowcount > 0

    @staticmethod
    def _decode_routine(d: Dict[str, Any]) -> Dict[str, Any]:
        d["trigger_config"] = json.loads(d.pop("trigger_config_json", "{}"))
        d["variables"] = json.loads(d.pop("variables_json", "[]"))
        d["steps"] = json.loads(d.pop("steps_json", "[]"))
        d["enabled"] = bool(d.get("enabled", 1))
        return d

    # ── Preferences CRUD ───────────────────────────────────────────────────

    def set_preference(self, key: str, value: Any) -> None:
        now = utc_now_iso()
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO preferences (key, value_json, updated_at)
                VALUES (?, ?, ?)
                ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json, updated_at=excluded.updated_at
                """,
                (key, json.dumps(value, ensure_ascii=False), now),
            )
            self._conn.commit()

    def get_preference(self, key: str, default: Any = None) -> Any:
        with self._lock:
            row = self._conn.execute("SELECT value_json FROM preferences WHERE key = ?", (key,)).fetchone()
        if not row:
            return default
        return json.loads(row["value_json"])

    def list_preferences(self) -> Dict[str, Any]:
        with self._lock:
            rows = self._conn.execute("SELECT key, value_json FROM preferences ORDER BY key").fetchall()
        return {r["key"]: json.loads(r["value_json"]) for r in rows}

    def delete_preference(self, key: str) -> bool:
        with self._lock:
            cur = self._conn.execute("DELETE FROM preferences WHERE key = ?", (key,))
            self._conn.commit()
            return cur.rowcount > 0
