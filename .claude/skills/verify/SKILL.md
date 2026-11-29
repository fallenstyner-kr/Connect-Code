---
name: verify
description: Run the built Connect Code engine and desktop app against a scripted mock model, sandboxed from real user data.
---

# Verifying Connect Code (Windows)

Build: `build.ps1` at the repo root puts executables in `dist/`. Drive `dist/`, not `cargo test`.

## Sandbox
- Per run set `CONNECT_CODE_DATA_DIR`, `CONNECT_CODE_LOG_DIR`, `CONNECT_CLAUDE_HOME`, `HOME`, `APPDATA`, `TEMP`, `TMP` to temp folders; strip inherited `CONNECT_*`, `CLAUDE*`, `ANTHROPIC*`, `OPENAI*`.
- CLI: also redirect `USERPROFILE`. Desktop: do not (the debug port stops opening).
- Count files and latest mtime under `%USERPROFILE%\Connect Code` before and after.

## Mock model
A small OpenAI-compatible server (`/v1/models`, streaming `/v1/chat/completions`). Put the reply script in the prompt as `@@<base64 JSON turns>@@`, use the **last** marker found in user messages, pick the turn by the number of assistant tool-call messages after it. Log request bodies.

## CLI
`dist/connect-engine.exe run "<prompt>" --base-url http://127.0.0.1:<port>/v1 --model mock-model --cwd <ws>` (JSON events on stdout). Approve with `--yes`; slash commands (`/undo`, `/hooks trust`) go through `run`.

## Desktop
- Env: `CONNECT_WORKSPACE`, `CONNECT_CODE_BASE_URL`, `CONNECT_CODE_MODEL`, `WEBVIEW2_USER_DATA_FOLDER`, `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=<port>`.
- Drive over CDP (Node's built-in `WebSocket`): type into `#input` + Enter; cards use `#chat button.allow-once`; `#stopButton`, `#connectEnhUndoBtn`, `#connectEnhThemeBtn`, `#settingsButton`, `#thinkModeSelect`.
- For slash commands the first Enter accepts the autocomplete, the second sends.
- Close by posting `WM_CLOSE` to the visible titled window. `taskkill /PID` without `/F` is flaky (false "does not close").
- Tell the user test windows will open.

## Independent readers
`openpyxl` for xlsx, `pdftotext` (Git mingw64) for PDF. `python -I` ignores `PYTHON*` variables, so add `-X utf8`.

## Reports
`Report/` is git-ignored and other sessions write there too: check a report's modification time before acting on it or overwriting it.
