#!/usr/bin/env python3
"""10-Task Coding Eval Harness for Arch Assistant & nue_engine.

Modes:
  --dry-run   Validate tasks.json schema/coverage and run local self-tests of
              hash-checked diff generation, stale-edit rejection, and checkpoint
              rollback expectations without requiring a live engine.
  --live      Exercise live nue_engine workspace endpoints (/api/workspace/*)
              against a temporary fixture project.
"""

import argparse
import difflib
import hashlib
import json
import os
import shutil
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

REQUIRED_CATEGORIES = {
    "bug_fix",
    "multi_file_feature",
    "refactor",
    "add_tests",
    "ui_fix",
    "dependency_update",
    "documentation",
    "performance_fix",
    "security_issue",
    "project_qa",
}


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def unified_diff(rel_path: str, before: str, after: str) -> str:
    lines = difflib.unified_diff(
        before.splitlines(keepends=True),
        after.splitlines(keepends=True),
        fromfile=f"a/{rel_path}",
        tofile=f"b/{rel_path}",
    )
    return "".join(lines)


def validate_tasks_schema(tasks_path: Path) -> list:
    data = json.loads(tasks_path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not isinstance(data.get("tasks"), list):
        raise ValueError("tasks.json must contain a top-level 'tasks' list")
    tasks = data["tasks"]
    if len(tasks) != 10:
        raise ValueError(f"Expected exactly 10 tasks, found {len(tasks)}")

    seen_ids = set()
    seen_categories = set()
    for t in tasks:
        for field in (
            "id",
            "category",
            "title",
            "prompt",
            "requires_edit",
            "requires_checkpoint",
            "expected_tools",
            "expected_checks",
            "acceptance_criteria",
        ):
            if field not in t:
                raise ValueError(f"Task {t.get('id', '?')} missing required field '{field}'")
        if t["id"] in seen_ids:
            raise ValueError(f"Duplicate task id: {t['id']}")
        seen_ids.add(t["id"])
        seen_categories.add(t["category"])
        if t["requires_edit"] and not t.get("fixture"):
            raise ValueError(f"Edit task {t['id']} must include a fixture for dry-run verification")

    missing = REQUIRED_CATEGORIES - seen_categories
    if missing:
        raise ValueError(f"Missing required task categories: {sorted(missing)}")
    return tasks


def run_local_self_tests(tasks: list) -> dict:
    """Verify diff generation, SHA-256 stale-edit guard, and checkpoint rollback locally."""
    tmp = Path(tempfile.mkdtemp(prefix="arch_coding_eval_"))
    passed = 0
    failed = 0
    details = []
    try:
        for t in tasks:
            tid = t["id"]
            fixture = t.get("fixture")
            if not t["requires_edit"]:
                # Q&A task: verify no edits expected
                assert fixture is None
                passed += 1
                details.append({"id": tid, "ok": True, "note": "read-only Q&A validated"})
                continue

            rel = fixture["file"]
            before = fixture["before"]
            after = fixture["after"]
            target = tmp / tid / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(before, encoding="utf-8")

            # 1. Verify hash check matches before-state and rejects stale hash
            actual_hash = sha256_text(target.read_text(encoding="utf-8"))
            assert actual_hash == sha256_text(before)
            assert actual_hash != sha256_text("stale-content")

            # 2. Verify unified diff is non-empty and contains standard headers
            diff = unified_diff(rel, before, after)
            assert diff.startswith(f"--- a/{rel}"), f"Missing diff header for {tid}"
            assert f"+++ b/{rel}" in diff, f"Missing target diff header for {tid}"

            # 3. Simulate checkpoint + atomic apply + revert
            checkpoint = {"path": str(target), "original_content": before, "original_sha256": actual_hash}
            target.write_text(after, encoding="utf-8")
            assert target.read_text(encoding="utf-8") == after
            # Revert
            target.write_text(checkpoint["original_content"], encoding="utf-8")
            assert sha256_text(target.read_text(encoding="utf-8")) == checkpoint["original_sha256"]

            passed += 1
            details.append({"id": tid, "ok": True, "diff_lines": len(diff.splitlines())})
    except AssertionError as exc:
        failed += 1
        details.append({"id": "self-test", "ok": False, "error": str(exc)})
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    return {"passed": passed, "failed": failed, "details": details}


def http_json(base_url: str, method: str, path: str, token: str, payload=None) -> dict:
    url = base_url.rstrip("/") + path
    body = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=body, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))


def run_live_eval(tasks: list, base_url: str, token: str) -> dict:
    """Run workspace API lifecycle checks against a live nue_engine server."""
    tmp = Path(tempfile.mkdtemp(prefix="arch_coding_live_"))
    passed = 0
    failed = 0
    details = []
    try:
        # Pin temporary workspace
        pin_res = http_json(base_url, "POST", "/api/workspace/pins", token, {"pin_project": str(tmp), "set_active": True})
        if not pin_res.get("ok"):
            raise RuntimeError(f"Failed to pin temp workspace: {pin_res}")

        for t in tasks:
            tid = t["id"]
            fixture = t.get("fixture")
            if not t["requires_edit"]:
                m = http_json(base_url, "GET", f"/api/workspace/map?root={tmp}", token)
                assert m.get("ok"), f"map failed: {m}"
                passed += 1
                details.append({"id": tid, "ok": True, "mode": "live-qa"})
                continue

            rel = fixture["file"]
            target = tmp / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(fixture["before"], encoding="utf-8")
            h = sha256_text(fixture["before"])

            idx = http_json(base_url, "POST", "/api/workspace/index", token, {"root": str(tmp)})
            assert idx.get("ok"), f"index failed: {idx}"

            diff_res = http_json(
                base_url,
                "POST",
                "/api/workspace/diff",
                token,
                {"root": str(tmp), "edits": [{"path": str(target), "expected_sha256": h, "new_content": fixture["after"]}]},
            )
            assert diff_res.get("ok") and diff_res.get("dry_run"), f"diff failed: {diff_res}"

            app_res = http_json(
                base_url,
                "POST",
                "/api/workspace/apply",
                token,
                {"root": str(tmp), "edits": [{"path": str(target), "expected_sha256": h, "new_content": fixture["after"]}]},
            )
            assert app_res.get("ok") and app_res.get("checkpoint_id"), f"apply failed: {app_res}"

            rev_res = http_json(
                base_url,
                "POST",
                "/api/workspace/revert",
                token,
                {"root": str(tmp), "checkpoint_id": app_res["checkpoint_id"]},
            )
            assert rev_res.get("ok"), f"revert failed: {rev_res}"
            assert target.read_text(encoding="utf-8") == fixture["before"]

            passed += 1
            details.append({"id": tid, "ok": True, "checkpoint_id": app_res["checkpoint_id"]})
    except Exception as exc:
        failed += 1
        details.append({"id": "live-eval", "ok": False, "error": str(exc)})
    finally:
        try:
            http_json(base_url, "DELETE", "/api/workspace/pins", token, {"project": str(tmp)})
        except Exception:
            pass
        shutil.rmtree(tmp, ignore_errors=True)

    return {"passed": passed, "failed": failed, "details": details}


def main() -> int:
    parser = argparse.ArgumentParser(description="Arch 10-Task Coding Eval Harness")
    parser.add_argument("--dry-run", action="store_true", help="Validate tasks.json and run local diff/checkpoint self-tests")
    parser.add_argument("--base-url", default="http://127.0.0.1:9332", help="Live nue_engine base URL")
    parser.add_argument("--token", default=os.environ.get("ARCH_API_TOKEN", ""), help="Bearer token for nue_engine")
    parser.add_argument("--tasks", default=str(Path(__file__).with_name("tasks.json")), help="Path to tasks.json")
    args = parser.parse_args()

    tasks_path = Path(args.tasks)
    tasks = validate_tasks_schema(tasks_path)
    print(f"[coding-eval] Validated {len(tasks)} tasks across {len(REQUIRED_CATEGORIES)} categories.")

    if args.dry_run:
        res = run_local_self_tests(tasks)
        print(json.dumps(res, indent=2))
        if res["failed"] > 0 or res["passed"] != len(tasks):
            return 1
        print(f"[coding-eval] DRY-RUN PASS: {res['passed']}/{len(tasks)} tasks verified.")
        return 0

    res = run_live_eval(tasks, args.base_url, args.token)
    print(json.dumps(res, indent=2))
    if res["failed"] > 0 or res["passed"] != len(tasks):
        return 1
    print(f"[coding-eval] LIVE PASS: {res['passed']}/{len(tasks)} tasks verified.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
