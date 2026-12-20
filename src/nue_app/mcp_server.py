"""First-party JSON-RPC 2.0 Stdio MCP Server (`Nue.exe --mcp`).

Allows external MCP clients (Claude Code, Antigravity, Codex, Claude Desktop) to read/write
Nue's local SQLite tasks, notes, reminders, habits, memories, and send non-intrusive toast
messages to the running Nue pill — strictly offline with zero network egress.
"""

from __future__ import annotations

import json
import sys
import time
from pathlib import Path
from typing import Any

from . import APP_NAME, APP_VERSION
from .config import NueDatabase, get_data_dir
from .productivity import parse_reminder_time, today_iso_date


MCP_TOOLS: list[dict[str, Any]] = [
    {
        "name": "nue_list_tasks",
        "description": "List open tasks stored in Nue.",
        "inputSchema": {
            "type": "object",
            "properties": {"include_done": {"type": "boolean", "default": False}},
        },
    },
    {
        "name": "nue_add_task",
        "description": "Add a new task to Nue's to-do list.",
        "inputSchema": {
            "type": "object",
            "properties": {"title": {"type": "string"}},
            "required": ["title"],
        },
    },
    {
        "name": "nue_complete_task",
        "description": "Mark a Nue task complete by title substring or ID.",
        "inputSchema": {
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"],
        },
    },
    {
        "name": "nue_list_notes",
        "description": "Search or list quick notes saved in Nue.",
        "inputSchema": {
            "type": "object",
            "properties": {"query": {"type": "string", "default": ""}},
        },
    },
    {
        "name": "nue_add_note",
        "description": "Save a quick note in Nue.",
        "inputSchema": {
            "type": "object",
            "properties": {"content": {"type": "string"}, "tags": {"type": "string", "default": ""}},
            "required": ["content"],
        },
    },
    {
        "name": "nue_add_reminder",
        "description": "Schedule a timed reminder in Nue (e.g. 'in 15 minutes' or 'at 6pm').",
        "inputSchema": {
            "type": "object",
            "properties": {"text": {"type": "string"}, "when": {"type": "string"}},
            "required": ["text", "when"],
        },
    },
    {
        "name": "nue_track_habit",
        "description": "Log today's completion for a habit and increment its streak.",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
        },
    },
    {
        "name": "nue_show_pill_message",
        "description": "Display a short toast notification on the running Nue Dynamic Island pill.",
        "inputSchema": {
            "type": "object",
            "properties": {"message": {"type": "string"}},
            "required": ["message"],
        },
    },
]


def _write_pill_toast(data_dir: Path, message: str) -> None:
    payload = {"ts": time.time(), "message": str(message or "").strip()[:240]}
    toast_path = data_dir / "mcp_toast.json"
    tmp = data_dir / "mcp_toast.json.tmp"
    tmp.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
    tmp.replace(toast_path)


def _handle_tool_call(db: NueDatabase, data_dir: Path, name: str, args: dict[str, Any]) -> dict[str, Any]:
    if name == "nue_list_tasks":
        tasks = db.list_tasks(include_done=bool(args.get("include_done", False)))
        return {"content": [{"type": "text", "text": json.dumps(tasks, indent=2)}]}
    if name == "nue_add_task":
        t = db.add_task(str(args.get("title") or "").strip())
        return {"content": [{"type": "text", "text": f"Added task: {t['title']} (id: {t['id']})"}]}
    if name == "nue_complete_task":
        done = db.complete_task(str(args.get("query") or ""))
        if not done:
            return {"content": [{"type": "text", "text": "No matching open task found."}], "isError": True}
        return {"content": [{"type": "text", "text": f"Completed task: {done['title']}"}]}
    if name == "nue_list_notes":
        notes = db.search_notes(str(args.get("query") or ""))
        return {"content": [{"type": "text", "text": json.dumps(notes, indent=2)}]}
    if name == "nue_add_note":
        n = db.add_note(str(args.get("content") or ""), str(args.get("tags") or ""))
        return {"content": [{"type": "text", "text": f"Saved note (id: {n['id']}): {n['content']}"}]}
    if name == "nue_add_reminder":
        ts, label = parse_reminder_time(str(args.get("when") or ""))
        if ts is None:
            return {"content": [{"type": "text", "text": "Could not parse reminder time. Use e.g. 'in 15 minutes' or 'at 6pm'."}], "isError": True}
        r = db.add_reminder(str(args.get("text") or ""), ts)
        return {"content": [{"type": "text", "text": f"Scheduled reminder {label}: {r['text']}"}]}
    if name == "nue_track_habit":
        h = db.track_habit(str(args.get("name") or ""), today_iso_date())
        return {"content": [{"type": "text", "text": f"Habit '{h['name']}' streak: {h['streak']} day(s)."}]}
    if name == "nue_show_pill_message":
        msg = str(args.get("message") or "").strip()
        _write_pill_toast(data_dir, msg)
        return {"content": [{"type": "text", "text": f"Queued pill notification: {msg}"}]}
    return {"content": [{"type": "text", "text": f"Unknown tool: {name}"}], "isError": True}


def handle_jsonrpc_request(req: dict[str, Any], db: NueDatabase, data_dir: Path) -> dict[str, Any] | None:
    """Process one MCP JSON-RPC 2.0 request object and return its response dict (or None for notifications)."""
    method = str(req.get("method") or "")
    req_id = req.get("id")
    params = req.get("params") or {}

    if method == "notifications/initialized":
        return None

    if method == "initialize":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2024-11-05",
                "serverInfo": {"name": APP_NAME.lower(), "version": APP_VERSION},
                "capabilities": {"tools": {}},
            },
        }

    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": req_id, "result": {"tools": MCP_TOOLS}}

    if method == "tools/call":
        name = str(params.get("name") or "")
        args = params.get("arguments") if isinstance(params.get("arguments"), dict) else {}
        result = _handle_tool_call(db, data_dir, name, args)
        return {"jsonrpc": "2.0", "id": req_id, "result": result}

    if method == "ping":
        return {"jsonrpc": "2.0", "id": req_id, "result": {}}

    return {
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {"code": -32601, "message": f"Method not found: {method}"},
    }


def run_stdio_server() -> int:
    """Run the line-delimited JSON-RPC 2.0 MCP server on stdin/stdout."""
    data_dir = get_data_dir()
    db = NueDatabase(data_dir=data_dir)
    try:
        for raw_line in sys.stdin:
            line = raw_line.strip()
            if not line:
                continue
            try:
                req = json.loads(line)
            except Exception:
                continue
            if not isinstance(req, dict):
                continue
            resp = handle_jsonrpc_request(req, db, data_dir)
            if resp is not None:
                sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
                sys.stdout.flush()
    finally:
        db.close()
    return 0
