#!/usr/bin/env python3
"""Office (Excel / PowerPoint) MCP server (GUI_Plan 45 S5).

Why this exists alongside the native implementation
---------------------------------------------------
Plan 43 Phase 2 already builds and reads xlsx/pptx in process with zero
dependencies (`src/cowork/office/`). GUI_Plan 45 §3.1 records the user's
decision that both providers exist and `tools.preferNative` chooses between
them, and the cost that decision accepts: two code paths for one domain, and the
Office library supply chain that `ooxmlZip.ts` removed coming back on the Python
side. This file is that second provider, not a replacement.

One file, two servers
---------------------
`excel` and `ppt` are separate `ToolDomain`s, so `preferNative` can hand one to
the native code and the other to MCP. That needs two catalog entries — it does
not need two files. The protocol scaffolding, the workspace boundary, and the
path checks are identical, and copying them is the drift this repo keeps paying
for. `--domain` selects which tools this process advertises; everything else is
shared.

The boundary
------------
Every path argument is resolved and required to stay inside a workspace root
supplied by the client's `roots/list`, using the same rule as the filesystem
server: `os.path.realpath` rather than `abspath`, so a symlink inside the
workspace pointing at a file outside it is caught. Refusal messages never echo
the requested path back — this text reaches the model's context, and a rejected
``C:\\Users\\<name>\\...`` would disclose the account name.

로그 계약
---------
이 서버는 자체 로그 파일을 남기지 않는다. stdout은 프로토콜 전용이고, 진단은
도구 결과 문자열로만 돌려준다. 호스트가 `McpBridgeTools` 계측으로 호출을
`detail` 레벨에 기록한다. 예기치 않은 예외는 stderr로 나가며 호스트가 수집한다.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import threading
from typing import Any, Callable

PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]

# Refuse rather than truncate: a silently shortened sheet reads as the whole sheet.
MAX_FILE_BYTES = 64 * 1024 * 1024
MAX_CELLS = 20_000
MAX_TEXT_CHARS = 200_000
MAX_SLIDES_ADDED = 1
MAX_BULLETS = 50

def _force_utf8_streams() -> None:
    """Make stdio UTF-8 regardless of the machine's code page.

    Measured on a Korean Windows install: `sys.stdout.encoding` is `cp949`, so the
    first tool result containing Hangul raised `UnicodeEncodeError` inside the
    handler and was reported as "the tool call failed" — every non-ASCII answer,
    on a product whose UI is Korean. JSON-RPC is UTF-8 by definition, so the code
    page has no say here.

    `PYTHONIOENCODING` is also set by the launcher; this is the half that holds
    when the server is started some other way.
    """
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            reconfigure(encoding="utf-8", errors="replace")


_force_utf8_streams()

_roots: list[str] = []
_next_id = 1
_pending: dict[str, threading.Event] = {}
_replies: dict[str, Any] = {}
_stdout_lock = threading.Lock()


# ---------------------------------------------------------------------------
# transport
# ---------------------------------------------------------------------------

def send(message: dict[str, Any]) -> None:
    """Write one JSON line. Locked because the reader thread can emit too."""
    with _stdout_lock:
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()


def reply(request_id: Any, result: Any) -> None:
    send({"jsonrpc": "2.0", "id": request_id, "result": result})


def tool_error(request_id: Any, message: str) -> None:
    """MCP tool errors are a result with ``isError``, not a JSON-RPC error."""
    reply(request_id, {"content": [{"type": "text", "text": message}], "isError": True})


def tool_ok(request_id: Any, payload: Any) -> None:
    text = payload if isinstance(payload, str) else json.dumps(payload, ensure_ascii=False)
    reply(request_id, {"content": [{"type": "text", "text": text}], "isError": False})


def ask_client(method: str, params: dict[str, Any], timeout: float = 5.0) -> Any:
    """Send a server→client request and wait for its reply.

    A dedicated event per request id, resolved by the reader thread, rather than
    draining stdin here: draining would swallow tool calls that arrive while we
    wait. A client that never answers must not wedge the server, so this times
    out and the caller proceeds with no roots — which refuses every path, the
    safe direction.
    """
    global _next_id
    request_id = f"srv-{_next_id}"
    _next_id += 1
    event = threading.Event()
    _pending[request_id] = event
    send({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params})
    event.wait(timeout)
    _pending.pop(request_id, None)
    return _replies.pop(request_id, None)


def refresh_roots() -> None:
    answer = ask_client("roots/list", {})
    entries = (answer or {}).get("roots") if isinstance(answer, dict) else None
    if not isinstance(entries, list):
        return
    resolved: list[str] = []
    for entry in entries:
        uri = entry.get("uri") if isinstance(entry, dict) else None
        if not isinstance(uri, str) or not uri.startswith("file://"):
            continue
        from urllib.parse import unquote, urlparse

        parsed = urlparse(uri)
        as_path = unquote(parsed.path)
        # `file:///C:/x` parses with a leading slash before the drive letter.
        if os.name == "nt" and len(as_path) > 2 and as_path[0] == "/" and as_path[2] == ":":
            as_path = as_path[1:]
        try:
            resolved.append(os.path.realpath(as_path))
        except OSError:
            # A root that cannot be resolved is skipped, not fatal: the others
            # still work and the tool call says what was refused.
            continue
    global _roots
    _roots = resolved


# ---------------------------------------------------------------------------
# path boundary
# ---------------------------------------------------------------------------

class ToolFailure(Exception):
    """A refusal whose message is safe to show the model."""


def resolve_inside_root(raw: Any, *, must_exist: bool) -> str:
    if not isinstance(raw, str) or not raw.strip():
        raise ToolFailure("A 'path' argument is required.")
    if not _roots:
        raise ToolFailure("No workspace root is available to this server.")

    candidate = os.path.realpath(raw)
    # For a file being created, the file itself has no realpath yet; the
    # directory it will land in is what must be inside the root — and resolving
    # that directory is what catches a symlinked output folder.
    probe = candidate if os.path.exists(candidate) else os.path.realpath(os.path.dirname(candidate))
    inside = any(probe == root or probe.startswith(root + os.sep) for root in _roots)
    if not inside:
        raise ToolFailure("The path is outside the workspace root.")
    if must_exist:
        if not os.path.isfile(candidate):
            raise ToolFailure("The file does not exist or is not a regular file.")
        size = os.path.getsize(candidate)
        if size > MAX_FILE_BYTES:
            raise ToolFailure(f"The file is larger than the {MAX_FILE_BYTES}-byte limit.")
    return candidate


def require_str(args: dict[str, Any], name: str) -> str:
    value = args.get(name)
    if not isinstance(value, str) or not value:
        raise ToolFailure(f"A '{name}' argument is required.")
    return value


# ---------------------------------------------------------------------------
# excel
# ---------------------------------------------------------------------------

def _open_workbook(path: str, *, read_only: bool):
    from openpyxl import load_workbook

    try:
        # `data_only` so a formula cell yields its last computed value rather than
        # the formula text — the caller asked what the sheet says, not how.
        return load_workbook(path, read_only=read_only, data_only=read_only)
    except Exception as error:  # openpyxl raises a wide family for bad archives
        raise ToolFailure(f"The workbook could not be opened: {type(error).__name__}.") from error


def excel_describe_workbook(args: dict[str, Any]) -> Any:
    path = resolve_inside_root(args.get("path"), must_exist=True)
    workbook = _open_workbook(path, read_only=True)
    try:
        sheets = [
            {"name": sheet.title, "rows": sheet.max_row or 0, "columns": sheet.max_column or 0}
            for sheet in workbook.worksheets
        ]
    finally:
        workbook.close()
    return {"sheets": sheets}


def excel_read_range(args: dict[str, Any]) -> Any:
    path = resolve_inside_root(args.get("path"), must_exist=True)
    workbook = _open_workbook(path, read_only=True)
    try:
        sheet_name = args.get("sheet")
        if sheet_name is not None and not isinstance(sheet_name, str):
            raise ToolFailure("'sheet' must be a sheet name.")
        if isinstance(sheet_name, str) and sheet_name not in workbook.sheetnames:
            raise ToolFailure(f"The workbook has no sheet named '{sheet_name}'.")
        sheet = workbook[sheet_name] if isinstance(sheet_name, str) else workbook.worksheets[0]

        cell_range = args.get("range")
        if cell_range is not None and not isinstance(cell_range, str):
            raise ToolFailure("'range' must be a string such as 'A1:D20'.")
        try:
            region = sheet[cell_range] if cell_range else sheet.values
        except (ValueError, KeyError) as error:
            raise ToolFailure("The range could not be parsed. Expected something like 'A1:D20'.") from error

        rows: list[list[Any]] = []
        cells = 0
        for row in region:
            values = [cell if not hasattr(cell, "value") else cell.value for cell in row]
            cells += len(values)
            if cells > MAX_CELLS:
                raise ToolFailure(f"The range covers more than the {MAX_CELLS}-cell limit. Ask for a smaller range.")
            # JSON has no date type; ISO strings keep the value readable and
            # unambiguous instead of leaking a repr.
            rows.append([v.isoformat() if hasattr(v, "isoformat") else v for v in values])
        return {"sheet": sheet.title, "rows": rows}
    finally:
        workbook.close()


def excel_write_range(args: dict[str, Any]) -> Any:
    values = args.get("values")
    if not isinstance(values, list) or not values or not all(isinstance(row, list) for row in values):
        raise ToolFailure("A 'values' argument is required: an array of row arrays.")
    if sum(len(row) for row in values) > MAX_CELLS:
        raise ToolFailure(f"More than the {MAX_CELLS}-cell write limit.")

    create = args.get("create") is True
    path = resolve_inside_root(args.get("path"), must_exist=not create)
    start = args.get("startCell", "A1")
    if not isinstance(start, str):
        raise ToolFailure("'startCell' must be a cell reference such as 'B2'.")

    from openpyxl import Workbook
    # `openpyxl.utils.cell`, not `openpyxl.utils`: the package re-exports
    # `column_index_from_string` but not `coordinate_from_string`, so importing
    # both from the parent raises ImportError at the first write.
    from openpyxl.utils.cell import column_index_from_string, coordinate_from_string

    if os.path.exists(path):
        workbook = _open_workbook(path, read_only=False)
    elif create:
        workbook = Workbook()
    else:
        raise ToolFailure("The file does not exist. Pass create=true to make it.")

    try:
        sheet_name = args.get("sheet")
        if isinstance(sheet_name, str) and sheet_name:
            sheet = workbook[sheet_name] if sheet_name in workbook.sheetnames else workbook.create_sheet(sheet_name)
        else:
            sheet = workbook.active

        try:
            column_letter, row_index = coordinate_from_string(start)
            column_index = column_index_from_string(column_letter)
        except Exception as error:
            raise ToolFailure("'startCell' could not be parsed. Expected something like 'B2'.") from error

        for row_offset, row in enumerate(values):
            for column_offset, value in enumerate(row):
                if isinstance(value, (dict, list)):
                    raise ToolFailure("Cell values must be strings, numbers, booleans, or null.")
                sheet.cell(row=row_index + row_offset, column=column_index + column_offset, value=value)

        workbook.save(path)
    finally:
        workbook.close()

    return {"written": sum(len(row) for row in values), "sheet": sheet.title}


# ---------------------------------------------------------------------------
# powerpoint
# ---------------------------------------------------------------------------

def _open_presentation(path: str):
    from pptx import Presentation

    try:
        return Presentation(path)
    except Exception as error:
        raise ToolFailure(f"The presentation could not be opened: {type(error).__name__}.") from error


def ppt_describe(args: dict[str, Any]) -> Any:
    path = resolve_inside_root(args.get("path"), must_exist=True)
    presentation = _open_presentation(path)
    slides = []
    for index, slide in enumerate(presentation.slides):
        title = None
        if slide.shapes.title is not None:
            title = slide.shapes.title.text
        slides.append({"index": index, "layout": slide.slide_layout.name, "title": title, "shapes": len(slide.shapes)})
    layouts = [layout.name for layout in presentation.slide_layouts]
    return {"slides": slides, "layouts": layouts}


def ppt_read_text(args: dict[str, Any]) -> Any:
    path = resolve_inside_root(args.get("path"), must_exist=True)
    presentation = _open_presentation(path)
    out: list[dict[str, Any]] = []
    total = 0
    for index, slide in enumerate(presentation.slides):
        texts = [shape.text for shape in slide.shapes if getattr(shape, "has_text_frame", False) and shape.text]
        total += sum(len(text) for text in texts)
        if total > MAX_TEXT_CHARS:
            raise ToolFailure(f"The presentation holds more than the {MAX_TEXT_CHARS}-character read limit.")
        out.append({"index": index, "text": texts})
    return {"slides": out}


def ppt_add_slide(args: dict[str, Any]) -> Any:
    bullets = args.get("bullets", [])
    if not isinstance(bullets, list) or not all(isinstance(item, str) for item in bullets):
        raise ToolFailure("'bullets' must be an array of strings.")
    if len(bullets) > MAX_BULLETS:
        raise ToolFailure(f"More than the {MAX_BULLETS}-bullet limit for one slide.")
    title = args.get("title")
    if title is not None and not isinstance(title, str):
        raise ToolFailure("'title' must be a string.")

    create = args.get("create") is True
    path = resolve_inside_root(args.get("path"), must_exist=not create)

    from pptx import Presentation

    if os.path.exists(path):
        presentation = _open_presentation(path)
    elif create:
        # The default template, so a new deck has usable layouts rather than a
        # blank master the caller then has to build up.
        presentation = Presentation()
    else:
        raise ToolFailure("The file does not exist. Pass create=true to make it.")

    # Layout 1 is "Title and Content" in the default template; fall back to the
    # last layout rather than failing when a custom template has fewer.
    layouts = presentation.slide_layouts
    layout = layouts[1] if len(layouts) > 1 else layouts[len(layouts) - 1]
    slide = presentation.slides.add_slide(layout)

    if title is not None and slide.shapes.title is not None:
        slide.shapes.title.text = title

    if bullets:
        body = next(
            (shape for shape in slide.placeholders
             if shape.placeholder_format.idx != 0 and getattr(shape, "has_text_frame", False)),
            None,
        )
        if body is None:
            raise ToolFailure("This layout has no body placeholder, so bullets cannot be added.")
        frame = body.text_frame
        frame.text = bullets[0]
        for line in bullets[1:]:
            paragraph = frame.add_paragraph()
            paragraph.text = line
            paragraph.level = 0

    presentation.save(path)
    return {"slideIndex": len(presentation.slides) - 1, "slides": len(presentation.slides)}


# ---------------------------------------------------------------------------
# tool tables
# ---------------------------------------------------------------------------

PATH_PROPERTY = {"type": "string", "description": "Path to the file, inside the workspace."}

EXCEL_TOOLS: list[dict[str, Any]] = [
    {
        "name": "excel_describe_workbook",
        "description": "List the sheets of an .xlsx workbook with their used size.",
        "inputSchema": {"type": "object", "properties": {"path": PATH_PROPERTY}, "required": ["path"]},
    },
    {
        "name": "excel_read_range",
        "description": "Read cell values from a sheet. Omit 'range' to read the whole used area.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": PATH_PROPERTY,
                "sheet": {"type": "string", "description": "Sheet name; defaults to the first sheet."},
                "range": {"type": "string", "description": "A range such as 'A1:D20'."},
            },
            "required": ["path"],
        },
    },
    {
        "name": "excel_write_range",
        "description": "Write a block of cell values into a sheet, starting at a cell.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": PATH_PROPERTY,
                "sheet": {"type": "string"},
                "startCell": {"type": "string", "description": "Top-left target cell. Default 'A1'."},
                "values": {"type": "array", "items": {"type": "array"}, "description": "Rows of cell values."},
                "create": {"type": "boolean", "description": "Create the workbook if it does not exist."},
            },
            "required": ["path", "values"],
        },
    },
]

PPT_TOOLS: list[dict[str, Any]] = [
    {
        "name": "ppt_describe",
        "description": "List the slides of a .pptx file with their layout and title.",
        "inputSchema": {"type": "object", "properties": {"path": PATH_PROPERTY}, "required": ["path"]},
    },
    {
        "name": "ppt_read_text",
        "description": "Read all text from every slide of a .pptx file.",
        "inputSchema": {"type": "object", "properties": {"path": PATH_PROPERTY}, "required": ["path"]},
    },
    {
        "name": "ppt_add_slide",
        "description": "Append a title-and-bullets slide to a .pptx file.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": PATH_PROPERTY,
                "title": {"type": "string"},
                "bullets": {"type": "array", "items": {"type": "string"}},
                "create": {"type": "boolean", "description": "Create the presentation if it does not exist."},
            },
            "required": ["path"],
        },
    },
]

HANDLERS: dict[str, Callable[[dict[str, Any]], Any]] = {
    "excel_describe_workbook": excel_describe_workbook,
    "excel_read_range": excel_read_range,
    "excel_write_range": excel_write_range,
    "ppt_describe": ppt_describe,
    "ppt_read_text": ppt_read_text,
    "ppt_add_slide": ppt_add_slide,
}

DOMAINS = {"excel": (EXCEL_TOOLS, "connect-local-excel"), "ppt": (PPT_TOOLS, "connect-local-ppt")}


# ---------------------------------------------------------------------------
# dispatch
# ---------------------------------------------------------------------------

def resolve_pending(message: dict[str, Any]) -> bool:
    """Settle a reply to something this server asked the client.

    Handled on the reader thread and nowhere else. `ask_client` blocks the thread
    that calls it, so if that thread were also the reader the reply could never
    arrive and every `roots/list` would deadlock until its timeout — measured as
    a five-second stall on the first tool call before the split below.
    """
    if "method" in message or message.get("id") is None:
        return False
    request_id = message["id"]
    event = _pending.get(request_id)
    if event is None:
        return False
    _replies[request_id] = message.get("result")
    event.set()
    return True


def handle_message(message: dict[str, Any], tools: list[dict[str, Any]], server_name: str) -> None:
    request_id = message.get("id")
    method = message.get("method")
    params = message.get("params") or {}

    if method == "initialize":
        requested = params.get("protocolVersion")
        agreed = requested if isinstance(requested, str) and requested in PROTOCOL_VERSIONS else PROTOCOL_VERSIONS[0]
        reply(request_id, {
            "protocolVersion": agreed,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": server_name, "version": "1.0.0"},
        })
        return

    if method in ("notifications/initialized", "notifications/roots/list_changed"):
        refresh_roots()
        return

    if method == "tools/list":
        reply(request_id, {"tools": tools})
        return

    if method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {}
        if not isinstance(name, str):
            tool_error(request_id, "A tool name is required.")
            return
        # A tool from the other domain exists in this file but is not advertised
        # here; refusing by name keeps one process to one domain.
        if not any(tool["name"] == name for tool in tools):
            tool_error(request_id, f"Unknown tool: {name}")
            return
        if not _roots:
            refresh_roots()
        try:
            tool_ok(request_id, HANDLERS[name](args if isinstance(args, dict) else {}))
        except ToolFailure as failure:
            tool_error(request_id, str(failure))
        except Exception as error:  # never let one bad call kill the server
            # The type name only: an exception's message can carry the absolute
            # path that produced it.
            tool_error(request_id, f"The tool call failed: {type(error).__name__}.")
        return

    if method == "notifications/cancelled":
        return

    if request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": f"Method not found: {method}"}})


def main() -> None:
    parser = argparse.ArgumentParser(description="CONNECT Code Office MCP server")
    parser.add_argument("--domain", choices=sorted(DOMAINS), required=True)
    options = parser.parse_args()
    tools, server_name = DOMAINS[options.domain]

    """
    Two threads, and the split is required rather than tidy.

    The reader does nothing but parse lines: it settles replies to this server's
    own requests immediately and queues everything else. Handlers run on the main
    thread, so `ask_client` can block waiting for `roots/list` while the reader
    keeps going and delivers it. With one thread doing both, that wait can only
    end in its own timeout.
    """
    import queue

    inbox: queue.Queue[dict[str, Any] | None] = queue.Queue()

    def pump() -> None:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                parsed = json.loads(line)
            except json.JSONDecodeError:
                continue
            for message in parsed if isinstance(parsed, list) else [parsed]:
                if isinstance(message, dict) and not resolve_pending(message):
                    inbox.put(message)
        # stdin closed: the host is gone.
        inbox.put(None)

    threading.Thread(target=pump, daemon=True).start()

    while True:
        message = inbox.get()
        if message is None:
            return
        try:
            handle_message(message, tools, server_name)
        except Exception as error:  # keep the loop alive; one bad call is not fatal
            print(f"connect-office-mcp: {type(error).__name__}", file=sys.stderr, flush=True)


if __name__ == "__main__":
    main()
