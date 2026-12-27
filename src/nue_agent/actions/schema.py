"""Single authoritative schema registry for all 27 Nue computer-use tools.

Every tool is defined once with:
- JSON Schema (OpenAI function-calling compatible)
- Base risk level (`read`, `reversible`, `sensitive`, `forbidden`)
- Timeout in seconds
- Verification description / verifier contract
"""

from __future__ import annotations

from dataclasses import dataclass
from enum import Enum
from typing import Any, Dict, List, Optional, Tuple


class RiskLevel(str, Enum):
    READ = "read"
    REVERSIBLE = "reversible"
    SENSITIVE = "sensitive"
    FORBIDDEN = "forbidden"


@dataclass(frozen=True)
class ToolSpec:
    name: str
    description: str
    parameters: Dict[str, Any]
    base_risk: RiskLevel
    timeout_s: float
    verify_contract: str

    def to_openai_tool(self) -> Dict[str, Any]:
        return {
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            },
        }


def _obj(properties: Dict[str, Any], required: Optional[List[str]] = None) -> Dict[str, Any]:
    return {
        "type": "object",
        "properties": properties,
        "required": required or [],
        "additionalProperties": False,
    }


TOOL_SPECS: Dict[str, ToolSpec] = {
    spec.name: spec
    for spec in [
        ToolSpec(
            name="observe",
            description="Capture the current desktop observation: active window, process, focused control, selected text, cursor position, interactive UIA elements with short IDs (e.g. e14), OCR text, and optional downscaled screenshot.",
            parameters=_obj(
                {
                    "include_screenshot": {"type": "boolean", "description": "Whether to include a downscaled JPEG screenshot."},
                    "include_ocr": {"type": "boolean", "description": "Whether to run Windows.Media.Ocr on the frame."},
                    "force_refresh": {"type": "boolean", "description": "Force a fresh frame even if screen hash is unchanged."},
                }
            ),
            base_risk=RiskLevel.READ,
            timeout_s=8.0,
            verify_contract="Observation contains valid timestamp, active_window, and interactive elements list.",
        ),
        ToolSpec(
            name="open_app",
            description="Launch or focus a Windows application by fuzzy-matching Start menu shortcuts and Get-StartApps.",
            parameters=_obj(
                {
                    "app_name": {"type": "string", "description": "Application name (e.g. Notepad, Calculator, Chrome, VS Code)."},
                    "args": {"type": "array", "items": {"type": "string"}, "description": "Optional launch arguments."},
                },
                required=["app_name"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=12.0,
            verify_contract="Target process or window appears and is discoverable via UIA/window enumeration.",
        ),
        ToolSpec(
            name="focus_window",
            description="Bring an existing window to the foreground by title substring, process name, or handle.",
            parameters=_obj(
                {
                    "title": {"type": "string", "description": "Window title substring."},
                    "process": {"type": "string", "description": "Process name (e.g. notepad.exe)."},
                    "hwnd": {"type": "integer", "description": "Exact Win32 HWND if known."},
                }
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=5.0,
            verify_contract="GetForegroundWindow matches the requested title, process, or HWND.",
        ),
        ToolSpec(
            name="click",
            description="Click or hover on ANY UI element across ALL apps using a UIA ID ('e14'), an OCR text box ID ('o7'), visible label text ('target_text'), or model-image grid coordinates (x, y). Supports left/right/middle click, double/triple click, hover_only, and modifier keys.",
            parameters=_obj(
                {
                    "element_id": {"type": "string", "description": "Short UIA ('e14') or OCR ('o7') element ID from observe()."},
                    "target_text": {"type": "string", "description": "Visible text label on screen to locate and click via UIA or OCR."},
                    "x": {"type": "number", "description": "X coordinate in model-image grid space (0..1280)."},
                    "y": {"type": "number", "description": "Y coordinate in model-image grid space (0..720)."},
                    "button": {"type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button."},
                    "double_click": {"type": "boolean", "description": "Perform a double click."},
                    "triple_click": {"type": "boolean", "description": "Perform a triple click (e.g. select whole line/paragraph)."},
                    "hover_only": {"type": "boolean", "description": "Move the mouse smoothly to the target without clicking (opens hover menus/tooltips)."},
                    "modifiers": {"type": "array", "items": {"type": "string"}, "description": "Optional modifier keys held during click, e.g. ['ctrl'] or ['shift']."},
                    "physical_click": {"type": "boolean", "description": "Force physical smooth mouse click via SendInput instead of UIA InvokePattern (useful for OBS/Qt/Electron/canvas apps)."},
                    "target_label": {"type": "string", "description": "Human-readable label of what is being clicked (for safety & audit)."},
                }
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=6.0,
            verify_contract="UIA invoke succeeded or cursor glided smoothly to physical screen target and click/hover dispatched.",
        ),
        ToolSpec(
            name="type_text",
            description="Type text into the currently focused control, or first click a UIA/OCR element ID, visible target_text, or model-image (x, y) coordinate, then type reliably across any app.",
            parameters=_obj(
                {
                    "text": {"type": "string", "description": "Text to type."},
                    "element_id": {"type": "string", "description": "Optional UIA ('e14') or OCR ('o7') element ID to click/focus first."},
                    "target_text": {"type": "string", "description": "Optional visible text label of field to click first."},
                    "x": {"type": "number", "description": "Optional model-image X coordinate of field to click before typing."},
                    "y": {"type": "number", "description": "Optional model-image Y coordinate of field to click before typing."},
                    "press_enter": {"type": "boolean", "description": "Press Enter after typing."},
                    "clear_first": {"type": "boolean", "description": "Select-all (Ctrl+A) and clear before typing."},
                },
                required=["text"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=8.0,
            verify_contract="Focused control value or screen text reflects the typed text.",
        ),
        ToolSpec(
            name="press_keys",
            description="Send a keyboard shortcut or key sequence (e.g. ['ctrl', 's'], ['alt', 'tab'], ['enter']).",
            parameters=_obj(
                {
                    "keys": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "Chord or key names."},
                    "repeat": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Repeat count."},
                },
                required=["keys"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=5.0,
            verify_contract="Key chord dispatched cleanly via SendInput.",
        ),
        ToolSpec(
            name="scroll",
            description="Scroll vertically or horizontally at the current cursor or specified element/coordinates.",
            parameters=_obj(
                {
                    "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                    "amount": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Number of wheel notches."},
                    "element_id": {"type": "string", "description": "Optional UIA element ID to scroll over."},
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                },
                required=["direction"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=5.0,
            verify_contract="Scroll wheel event dispatched and viewport/observation updated.",
        ),
        ToolSpec(
            name="drag",
            description="Drag from start element/coordinates to end element/coordinates.",
            parameters=_obj(
                {
                    "from_element_id": {"type": "string"},
                    "to_element_id": {"type": "string"},
                    "from_x": {"type": "number"},
                    "from_y": {"type": "number"},
                    "to_x": {"type": "number"},
                    "to_y": {"type": "number"},
                    "button": {"type": "string", "enum": ["left", "right"]},
                }
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=8.0,
            verify_contract="Pointer moved from start to end and released cleanly.",
        ),
        ToolSpec(
            name="wait_for",
            description="Wait on a real desktop/UI/file condition instead of a fixed sleep.",
            parameters=_obj(
                {
                    "condition": {
                        "type": "string",
                        "enum": ["window_title", "element_text", "ocr_text", "file_exists", "screen_change"],
                    },
                    "value": {"type": "string", "description": "Substring or file path to wait for."},
                    "timeout_s": {"type": "number", "minimum": 0.2, "maximum": 30.0},
                },
                required=["condition"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=32.0,
            verify_contract="Requested condition became true before timeout.",
        ),
        ToolSpec(
            name="read_text",
            description="Read visible text from a specific UIA element ID, the active window, or OCR.",
            parameters=_obj(
                {
                    "element_id": {"type": "string", "description": "Optional UIA element ID."},
                    "source": {"type": "string", "enum": ["auto", "uia", "ocr", "selection"]},
                }
            ),
            base_risk=RiskLevel.READ,
            timeout_s=8.0,
            verify_contract="Returns extracted text wrapped as untrusted data.",
        ),
        ToolSpec(
            name="clipboard",
            description="Read or set the Windows clipboard text.",
            parameters=_obj(
                {
                    "action": {"type": "string", "enum": ["get", "set"]},
                    "text": {"type": "string", "description": "Text to put on clipboard when action='set'."},
                },
                required=["action"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=3.0,
            verify_contract="Clipboard read succeeded or clipboard contents equal written text.",
        ),
        ToolSpec(
            name="file_search",
            description="Search files by glob pattern or name substring under a directory.",
            parameters=_obj(
                {
                    "root": {"type": "string", "description": "Directory to search."},
                    "pattern": {"type": "string", "description": "Glob or filename pattern (e.g. '*.txt')."},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 200},
                },
                required=["root", "pattern"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=10.0,
            verify_contract="Returned matching file list within root directory.",
        ),
        ToolSpec(
            name="file_read",
            description="Read UTF-8 text content from a local file (bounded size).",
            parameters=_obj(
                {
                    "path": {"type": "string"},
                    "max_bytes": {"type": "integer", "minimum": 1, "maximum": 524288},
                },
                required=["path"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=5.0,
            verify_contract="File read succeeded and content wrapped as untrusted data.",
        ),
        ToolSpec(
            name="file_write",
            description="Create or write a local file. Overwriting an existing file is classified as sensitive and requires user confirmation.",
            parameters=_obj(
                {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "overwrite": {"type": "boolean"},
                },
                required=["path", "content"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=6.0,
            verify_contract="File exists on disk and its byte length matches written content.",
        ),
        ToolSpec(
            name="file_move",
            description="Move or rename a local file or folder. Overwriting an existing destination requires confirmation.",
            parameters=_obj(
                {
                    "src": {"type": "string"},
                    "dst": {"type": "string"},
                    "overwrite": {"type": "boolean"},
                },
                required=["src", "dst"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=8.0,
            verify_contract="Destination exists and source no longer exists at old path.",
        ),
        ToolSpec(
            name="file_delete",
            description="Delete a file or folder strictly to the Windows Recycle Bin (always sensitive; requires user confirmation).",
            parameters=_obj(
                {
                    "path": {"type": "string"},
                },
                required=["path"],
            ),
            base_risk=RiskLevel.SENSITIVE,
            timeout_s=8.0,
            verify_contract="Path removed from original location via Windows Recycle Bin (FOF_ALLOWUNDO).",
        ),
        ToolSpec(
            name="browser_navigate",
            description="Navigate to a URL in the managed CDP browser (asks user before attaching to logged-in Chrome profile).",
            parameters=_obj(
                {
                    "url": {"type": "string"},
                    "use_logged_in_profile": {"type": "boolean"},
                },
                required=["url"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=20.0,
            verify_contract="Active CDP tab URL matches destination host/path and document readyState is interactive/complete.",
        ),
        ToolSpec(
            name="browser_read",
            description="Read the current CDP browser page title, URL, visible text, and interactive DOM elements with short IDs.",
            parameters=_obj(
                {
                    "selector": {"type": "string", "description": "Optional CSS selector to scope reading."},
                    "max_chars": {"type": "integer", "minimum": 100, "maximum": 32000},
                }
            ),
            base_risk=RiskLevel.READ,
            timeout_s=10.0,
            verify_contract="Returns page URL, title, and DOM text wrapped as untrusted data.",
        ),
        ToolSpec(
            name="browser_click",
            description="Click an element in the CDP browser by CSS selector or DOM element ID from browser_read.",
            parameters=_obj(
                {
                    "selector": {"type": "string"},
                    "element_id": {"type": "string"},
                    "target_label": {"type": "string"},
                }
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=10.0,
            verify_contract="DOM element existed and click event dispatched.",
        ),
        ToolSpec(
            name="browser_type",
            description="Type text into an input element in the CDP browser by CSS selector or DOM element ID.",
            parameters=_obj(
                {
                    "text": {"type": "string"},
                    "selector": {"type": "string"},
                    "element_id": {"type": "string"},
                    "press_enter": {"type": "boolean"},
                },
                required=["text"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=10.0,
            verify_contract="Target input value reflects typed text.",
        ),
        ToolSpec(
            name="media_control",
            description="Control media playback via Windows System Media Transport Controls (SMTC) first, with app API/UI fallback.",
            parameters=_obj(
                {
                    "command": {
                        "type": "string",
                        "enum": ["play", "pause", "toggle", "next", "previous", "stop", "status", "volume_up", "volume_down", "mute"],
                    },
                    "app_hint": {"type": "string"},
                },
                required=["command"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=6.0,
            verify_contract="SMTC session acknowledged command or updated playback status.",
        ),
        ToolSpec(
            name="system_setting",
            description="Query or adjust a Windows setting (volume, brightness, dark_mode, wifi, bluetooth, do_not_disturb). Security/admin settings require confirmation.",
            parameters=_obj(
                {
                    "setting": {
                        "type": "string",
                        "enum": ["volume", "mute", "dark_mode", "battery", "display_dpi", "security", "firewall", "defender"],
                    },
                    "action": {"type": "string", "enum": ["get", "set"]},
                    "value": {"type": ["string", "number", "boolean"]},
                },
                required=["setting", "action"],
            ),
            base_risk=RiskLevel.REVERSIBLE,
            timeout_s=8.0,
            verify_contract="Read-back of setting matches requested value.",
        ),
        ToolSpec(
            name="run_powershell",
            description="Run a PowerShell command (including winget search/install for software). Read-only queries run directly; any command that changes system state or installs software is sensitive and pops a human confirmation dialog.",
            parameters=_obj(
                {
                    "command": {"type": "string"},
                    "cwd": {"type": "string"},
                },
                required=["command"],
            ),
            base_risk=RiskLevel.SENSITIVE,
            timeout_s=180.0,
            verify_contract="Process exited and stdout/stderr captured with secret redaction.",
        ),
        ToolSpec(
            name="web_search",
            description="Search the web for factual information (strictly blocked in offline mode).",
            parameters=_obj(
                {
                    "query": {"type": "string"},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 10},
                },
                required=["query"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=12.0,
            verify_contract="Returns search results wrapped as untrusted data (or blocked error offline).",
        ),
        ToolSpec(
            name="draw_overlay",
            description="Draw a click-through teach-mode highlight (circle, box, or arrow) via Nue's existing overlay without stealing focus.",
            parameters=_obj(
                {
                    "shape": {"type": "string", "enum": ["circle", "arrow", "box", "clear"]},
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                    "to_x": {"type": "number"},
                    "to_y": {"type": "number"},
                    "radius": {"type": "number"},
                    "label": {"type": "string"},
                    "duration_ms": {"type": "integer", "minimum": 200, "maximum": 15000},
                },
                required=["shape"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=3.0,
            verify_contract="Overlay draw command acknowledged by UI process.",
        ),
        ToolSpec(
            name="ask_user",
            description="Pause and ask the user a clarifying question or request explicit confirmation.",
            parameters=_obj(
                {
                    "question": {"type": "string"},
                    "options": {"type": "array", "items": {"type": "string"}},
                },
                required=["question"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=300.0,
            verify_contract="Human user returned an explicit answer.",
        ),
        ToolSpec(
            name="finish",
            description="Declare the task complete with a concise factual summary and verification evidence.",
            parameters=_obj(
                {
                    "summary": {"type": "string"},
                    "success": {"type": "boolean"},
                    "evidence": {"type": "string"},
                },
                required=["summary", "success"],
            ),
            base_risk=RiskLevel.READ,
            timeout_s=2.0,
            verify_contract="Goal completion criteria verified before transitioning to done.",
        ),
    ]
}

REQUIRED_TOOL_NAMES = tuple(TOOL_SPECS.keys())


def get_openai_tools_schema() -> List[Dict[str, Any]]:
    return [spec.to_openai_tool() for spec in TOOL_SPECS.values()]


def validate_tool_call(name: str, args: Dict[str, Any]) -> Tuple[bool, str]:
    spec = TOOL_SPECS.get(name)
    if spec is None:
        return False, f"Unknown tool: {name}"
    if not isinstance(args, dict):
        return False, f"Arguments for {name} must be a JSON object"
    schema = spec.parameters
    props = schema.get("properties", {})
    req = schema.get("required", [])
    for key in req:
        if key not in args or args[key] is None:
            return False, f"Tool {name} missing required parameter: {key}"
    if schema.get("additionalProperties") is False:
        extra = [k for k in args if k not in props]
        if extra:
            return False, f"Tool {name} received unexpected parameter(s): {', '.join(extra)}"
    for key, val in args.items():
        prop = props.get(key, {})
        expected = prop.get("type")
        if expected is None or val is None:
            continue
        allowed_types = expected if isinstance(expected, list) else [expected]
        ok_type = False
        for t in allowed_types:
            if t == "string" and isinstance(val, str):
                ok_type = True
            elif t == "boolean" and isinstance(val, bool):
                ok_type = True
            elif t == "integer" and isinstance(val, int) and not isinstance(val, bool):
                ok_type = True
            elif t == "number" and isinstance(val, (int, float)) and not isinstance(val, bool):
                ok_type = True
            elif t == "array" and isinstance(val, list):
                ok_type = True
            elif t == "object" and isinstance(val, dict):
                ok_type = True
        if not ok_type:
            return False, f"Parameter {name}.{key} expected {allowed_types}, got {type(val).__name__}"
        if "enum" in prop and val not in prop["enum"]:
            return False, f"Parameter {name}.{key} must be one of {prop['enum']}"
    return True, "ok"
