//! 도구 — 원본 `src/engine/tools` 의 핵심 도구들.
//!
//! 등록 도구 9종: `read_file` · `write_file` · `edit_file` · `patch_file` ·
//! `glob` · `grep` · `bash` · `list_dir` · `todo_write` · `ask_user_question`.
//! 권한 모드가 쓰기를 막으면 쓰기 계열이 거절된다.
//!
//! 인프라(원본 `ToolName`/`ToolRegistry`/`ToolExecutor`/`WriteFreshnessMemory`):
//! - `normalize_tool_name`/`normalize_tool_input` — 이름·입력 정규화 + alias.
//! - `ToolRegistry` — 이름/alias 충돌 거부, 등록/조회.
//! - `WriteFreshnessMemory` — 쓰기 신선도 가드(읽지 않은 파일 쓰기 차단).
//! - `ToolExecutor` — 정규화 → 스키마 검증 → 신선도 → 실행 → 성공 후 지문 기록.

use crate::config::PermissionMode;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// 기본 도구 스펙 — 이름 · 설명 · 권한 · alias · 필수 파라미터.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub permission: String,
    pub aliases: Vec<String>,
    pub required: Vec<String>,
}

/// 기본 도구 스펙 목록(원본 `BASE_TOOL_SPECS` 9종 + todo_write).
pub fn base_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "read_file".into(),
            description: "Read a file from the workspace (offset/limit line paging).".into(),
            permission: "read".into(),
            aliases: vec!["readFile".into(), "readfile".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "write_file".into(),
            description: "Write content to a file in the workspace (create/replace).".into(),
            permission: "write".into(),
            aliases: vec!["writeFile".into(), "writefile".into()],
            required: vec!["path".into(), "content".into()],
        },
        ToolSpec {
            name: "edit_file".into(),
            description: "Search/replace edit. Single (search/replace/replaceAll) or batch (edits, all-or-nothing).".into(),
            permission: "write".into(),
            aliases: vec!["edit".into(), "editfile".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "patch_file".into(),
            description: "Apply a unified diff patch to a file.".into(),
            permission: "write".into(),
            aliases: vec!["patchfile".into()],
            required: vec!["patch".into()],
        },
        ToolSpec {
            name: "glob".into(),
            description: "List workspace files by glob pattern (* and ?), paginated.".into(),
            permission: "read".into(),
            aliases: vec![],
            required: vec!["pattern".into()],
        },
        ToolSpec {
            name: "grep".into(),
            description: "Regex search (Rust regex syntax) of workspace file lines. To find text literally — e.g. `arr[0]`, `a+b`, `foo(` — escape . [ ] ( ) + * ? $ ^ | \\ or set fixed=true.".into(),
            permission: "read".into(),
            aliases: vec![],
            required: vec!["pattern".into()],
        },
        ToolSpec {
            name: "bash".into(),
            // Windows 에서는 PowerShell 5.1 이 실행한다 — 모델이 `ls -la` · `&&` · `test -f` 같은
            // POSIX 문법을 써서 실패하지 않도록 셸 종류를 알린다 (QA 2026-11-21 BUG-021).
            description: if cfg!(windows) {
                "Run a command in the workspace (optional timeout 10-600s; a command still using CPU at the limit gets up to 2 more periods). On this machine the shell is Windows PowerShell 5.1: use PowerShell syntax (Get-ChildItem, Remove-Item, `;` to chain — not `&&`, `ls -la`, or `test -f`).".into()
            } else {
                "Run a shell command in the workspace (optional timeout 10-600s).".into()
            },
            permission: "execute".into(),
            aliases: vec!["shell".into()],
            required: vec!["command".into()],
        },
        ToolSpec {
            name: "list_dir".into(),
            description: "List directory entries (folders first, then by name; `dirs` names the folders; at most 500 per call).".into(),
            permission: "read".into(),
            aliases: vec![],
            required: vec![],
        },
        ToolSpec {
            name: "todo_write".into(),
            description: "Update the task list (items array).".into(),
            permission: "write-light".into(),
            aliases: vec!["todoWrite".into(), "todowrite".into()],
            required: vec!["items".into()],
        },
        ToolSpec {
            name: "ask_user_question".into(),
            description: "Ask the user a question with optional choices.".into(),
            permission: "interactive".into(),
            aliases: vec!["askUserQuestion".into(), "askuserquestion".into()],
            required: vec!["question".into()],
        },
    ]
}

/// LSP 도구 스펙 — 원본 `lspTools`(7종).
pub fn lsp_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "lsp_query".into(),
            description: "LSP read-only query dispatcher (action: diagnostics|definition|references|prepareRename|symbols). To rename, use lsp_rename.".into(),
            permission: "read".into(),
            aliases: vec!["lspQuery".into()],
            required: vec!["action".into(), "path".into()],
        },
        ToolSpec {
            name: "lsp_diagnostics".into(),
            description: "Get LSP diagnostics for a file.".into(),
            permission: "read".into(),
            aliases: vec!["lspDiagnostics".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "lsp_goto_definition".into(),
            description: "Go to definition at a position (1-based line/column).".into(),
            permission: "read".into(),
            aliases: vec!["lspGotoDefinition".into()],
            required: vec!["path".into(), "line".into(), "column".into()],
        },
        ToolSpec {
            name: "lsp_find_references".into(),
            description: "Find references at a position (1-based line/column).".into(),
            permission: "read".into(),
            aliases: vec!["lspFindReferences".into()],
            required: vec!["path".into(), "line".into(), "column".into()],
        },
        ToolSpec {
            name: "lsp_prepare_rename".into(),
            description: "Check if a position can be renamed.".into(),
            permission: "read".into(),
            aliases: vec!["lspPrepareRename".into()],
            required: vec!["path".into(), "line".into(), "column".into()],
        },
        ToolSpec {
            name: "lsp_rename".into(),
            description: "Rename a symbol at a position and apply the edit to files.".into(),
            permission: "write".into(),
            aliases: vec!["lspRename".into()],
            required: vec!["path".into(), "line".into(), "column".into(), "newName".into()],
        },
        ToolSpec {
            name: "lsp_symbols".into(),
            description: "List document symbols for a file.".into(),
            permission: "read".into(),
            aliases: vec!["lspSymbols".into()],
            required: vec!["path".into()],
        },
    ]
}

/// ast-grep 도구 스펙 — 원본 `astGrepTools`(3종).
pub fn ast_grep_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "ast_grep_search".into(),
            description: "Search code using structural pattern matching (ast-grep). Finds code matching a syntactic pattern, ignoring formatting differences.".into(),
            permission: "read".into(),
            aliases: vec!["astGrepSearch".into()],
            required: vec!["pattern".into()],
        },
        ToolSpec {
            name: "ast_grep_preview".into(),
            description: "Preview ast-grep rewrite matches without modifying files (dry-run, read-only).".into(),
            permission: "read".into(),
            aliases: vec!["astGrepPreview".into()],
            required: vec!["pattern".into(), "rewrite".into()],
        },
        ToolSpec {
            name: "ast_grep_replace".into(),
            description: "Replace code using structural pattern matching (ast-grep). Applies a rewrite pattern to all matches. Use ast_grep_preview for a read-only dry-run.".into(),
            permission: "write".into(),
            aliases: vec!["astGrepReplace".into()],
            required: vec!["pattern".into(), "rewrite".into()],
        },
    ]
}

/// 웹 검색 도구 스펙 — 원본 `DuckDuckGoClient`(1종).
pub fn web_search_specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "web_search".into(),
        description: "Search the configured web search provider.".into(),
        permission: "read".into(),
        aliases: vec!["webSearch".into()],
        required: vec!["query".into()],
    }]
}

/// 통합 상태 도구 스펙 — 원본 `EXTRA_TOOL_SPECS` 의 5종 (카운트 테스트가 46→51).
/// permission 은 원본 값 (calendar_*/telegram_status=network, otel_status/oauth_status=read).
pub fn integration_status_specs() -> Vec<ToolSpec> {
    let spec = |name: &str, description: &str, permission: &str| ToolSpec {
        name: name.into(),
        description: description.into(),
        permission: permission.into(),
        aliases: vec![],
        required: vec![],
    };
    vec![
        spec("calendar_status", "Report Google Calendar integration state before calendar network access.", "network"),
        spec(
            "calendar_list_events",
            "List upcoming Google Calendar events when calendar integration is configured.",
            "network",
        ),
        spec("telegram_status", "Report Telegram bot integration state without exposing the bot token.", "network"),
        spec(
            "otel_status",
            "Report OpenTelemetry status without emitting prompts, file content, messages, or secrets.",
            "read",
        ),
        spec("oauth_status", "Report OAuth credential status without exposing token values.", "read"),
    ]
}

/// 작업 위임 도구 스펙 — 원본 `delegateTaskTool`(1종).
pub fn delegate_task_specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "delegate_task".into(),
        description: "Hand off a self-contained code change to a sub-agent that has file and shell tools. It works in an isolated git worktree and returns its final report; bring its result into the workspace with apply_agent_merge. Good for independent changes you can describe completely; start several at once with background=true. background=true starts it without blocking and returns ids at once. The worktree starts from the last commit: uncommitted workspace changes are not visible to the sub-agent, and a git repository with at least one commit is required. depends_on (background only): task ids (the `taskId` of earlier delegate_task results) that must COMPLETE first — the new task waits for them and fails if one of them failed; with exactly one, it starts from that task's unmerged result. write_scope: files the task will touch (used to detect merge conflicts; it does not restrict the sub-agent). agent_id must be a known agent id or category; otherwise the call is rejected.".into(),
        permission: "write-light".into(),
        aliases: vec!["delegateTask".into()],
        required: vec!["title".into(), "prompt".into()],
    }]
}

/// 컨텍스트 저장소 도구 스펙 — 원본 `contextStore`(3종).
pub fn context_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "context_search".into(),
            description: "Search stored tool outputs, files you read, and earlier conversation in this workspace.".into(),
            permission: "read".into(),
            aliases: vec!["contextSearch".into()],
            required: vec!["queries".into()],
        },
        ToolSpec {
            name: "context_restore".into(),
            description: "Restore the stored original (tool output, file excerpt, earlier message) by id. Large originals come back in pieces: pass lineStart (and optionally lineEnd); the reply gives totalLines and nextLineStart.".into(),
            permission: "read".into(),
            aliases: vec!["contextRestore".into()],
            required: vec!["artifactId".into()],
        },
        ToolSpec {
            name: "context_status".into(),
            description: "Show the context store status for this workspace: availability, stored count.".into(),
            permission: "read".into(),
            aliases: vec!["contextStatus".into()],
            required: vec![],
        },
    ]
}

/// 워커 작업 도구 스펙 — 원본 `WorkerTaskStore`(3종).
pub fn worker_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "worker_task".into(),
            description: "Start a sub-agent worker task in the background (title+prompt) and read its result with background_output; without a title, list existing tasks. It works in an isolated git worktree that starts from the last commit: uncommitted workspace changes are not visible to it, and its changes come into the workspace with apply_agent_merge.".into(),
            permission: "write-light".into(),
            aliases: vec!["workerTask".into()],
            required: vec![],
        },
        ToolSpec {
            name: "worker_task_output".into(),
            description: "Append output to a worker task (transitions pending→running).".into(),
            permission: "write-light".into(),
            aliases: vec!["workerTaskOutput".into()],
            required: vec!["id".into(), "text".into()],
        },
        ToolSpec {
            name: "worker_task_stop".into(),
            description: "Stop a worker task (sets status=stopped).".into(),
            permission: "write-light".into(),
            aliases: vec!["workerTaskStop".into()],
            required: vec!["id".into()],
        },
        ToolSpec {
            name: "background_output".into(),
            description: "Get the status and output of a background task by its task ID. While the task is still running this waits up to 30 seconds for news, so to keep waiting just call it again; do not use sleep commands.".into(),
            permission: "read".into(),
            aliases: vec!["backgroundOutput".into()],
            required: vec!["id".into()],
        },
        ToolSpec {
            name: "background_cancel".into(),
            description: "Cancel a running background worker task.".into(),
            permission: "write-light".into(),
            aliases: vec!["backgroundCancel".into()],
            required: vec!["id".into()],
        },
    ]
}

/// 실행 이력 도구 스펙 — 원본 `RunHistoryService`(1종).
pub fn run_log_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "run_log_lookup".into(),
            description: "Look up a past run: request, timeline, stop reason, final response. Pass runId or 'last'.".into(),
            permission: "read".into(),
            aliases: vec!["runLogLookup".into()],
            required: vec![],
        },
        // G-04 (p5) — 원본 EXTRA_TOOL_SPECS 의 skill_mcp_* 3종.
        ToolSpec {
            name: "skill_mcp_list".into(),
            description: "List all skill-embedded MCP server configs and their current status (stopped/running). Does not start any servers.".into(),
            permission: "read".into(),
            aliases: vec!["skillMcpList".into()],
            required: vec![],
        },
        ToolSpec {
            name: "skill_mcp_start".into(),
            description: "Start a skill-embedded MCP server. Requires explicit permission approval. Once started, its tools appear in your tool list as mcp_skill_<skillName>_<toolName>.".into(),
            permission: "write".into(),
            aliases: vec!["skillMcpStart".into()],
            required: vec!["skillName".into()],
        },
        ToolSpec {
            name: "skill_mcp_stop".into(),
            description: "Stop a running skill-embedded MCP server.".into(),
            permission: "write-light".into(),
            aliases: vec!["skillMcpStop".into()],
            required: vec!["skillName".into()],
        },
        // 2026-12-04 신규 — skill_mcp_start 로 띄운 서버에 실제 tools/call.
        ToolSpec {
            name: "skill_mcp_call".into(),
            description: "Call a tool on an already-started skill-embedded MCP server (see skill_mcp_start). Prefer the mcp_skill_* tool when it is in your tool list. Fails if the server isn't running.".into(),
            permission: "write".into(),
            aliases: vec!["skillMcpCall".into()],
            required: vec!["skillName".into(), "toolName".into()],
        },
        // G-03 — 원본 EXTRA_TOOL_SPECS 의 apply_agent_merge (write-light).
        ToolSpec {
            name: "apply_agent_merge".into(),
            description: "Main-agent mode: integrate completed sub-agent work into the working tree. Safety-gated: only merges when nothing is staged, uncommitted changes do not touch the files being merged, and the merge is conflict-free; otherwise it says why and changes nothing. Merge before you edit files yourself. Pass the taskIds that delegate_task returned; { all: true } covers only the tasks of the current request.".into(),
            permission: "write".into(),
            aliases: vec!["applyAgentMerge".into()],
            required: vec![],
        },
    ]
}

/// Second Brain 도구 스펙 — 원본 `OkfVaultStore`(3종).
pub fn brain_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "brain_write".into(),
            description: "Save a concept note (title+tags+body) into the Second Brain vault.".into(),
            permission: "write-light".into(),
            aliases: vec!["brainWrite".into()],
            required: vec!["title".into()],
        },
        ToolSpec {
            name: "brain_query".into(),
            description: "Search the Second Brain vault for concepts matching a query.".into(),
            permission: "read".into(),
            aliases: vec!["brainQuery".into()],
            required: vec!["query".into()],
        },
        ToolSpec {
            name: "brain_read".into(),
            description: "List recent notes, or read one by id.".into(),
            permission: "read".into(),
            aliases: vec!["brainRead".into()],
            required: vec![],
        },
    ]
}

/// 오피스 문서 도구 스펙 — 원본 `officeTools`(7종).
pub fn office_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "excel_describe".into(),
            description: "List the sheets in a workspace .xlsx file with their row and column extents.".into(),
            permission: "read".into(),
            aliases: vec!["excelDescribe".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "excel_read".into(),
            description: "Read cell values from one sheet of a workspace .xlsx file (A1 range). Omit sheet to read the first one; the result lists all sheet names. Dates and times come back as 2026-12-27 / 13:45 with the stored number in `raw`; a formula that has not been calculated yet comes back without a value.".into(),
            permission: "read".into(),
            aliases: vec!["excelRead".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "excel_create".into(),
            description: "Create a NEW .xlsx workbook in the workspace (refuses to overwrite). For a real date or time pass a cell like {\"type\":\"date\",\"value\":\"2026-12-27\"} (also \"time\": \"13:45\", \"datetime\").".into(),
            permission: "write".into(),
            aliases: vec!["excelCreate".into()],
            required: vec!["path".into(), "sheets".into()],
        },
        ToolSpec {
            name: "excel_edit_cells".into(),
            description: "Change specific cells in an EXISTING workspace .xlsx file, preserving every other part. For a real date or time use type \"date\" (value \"2026-12-27\"), \"time\" (\"13:45\") or \"datetime\".".into(),
            permission: "write".into(),
            aliases: vec!["excelEditCells".into()],
            required: vec!["path".into(), "sheet".into(), "edits".into()],
        },
        ToolSpec {
            name: "ppt_create".into(),
            description: "Create a NEW .pptx presentation in the workspace (refuses to overwrite). Content that does not fit a slide continues on further slides.".into(),
            permission: "write".into(),
            aliases: vec!["pptCreate".into()],
            required: vec!["path".into(), "slides".into()],
        },
        ToolSpec {
            name: "ppt_describe".into(),
            description: "List the slides in a workspace .pptx file with their leading text.".into(),
            permission: "read".into(),
            aliases: vec!["pptDescribe".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "ppt_read_text".into(),
            description: "Read the text of a workspace .pptx file: every text run per slide, plus speaker notes.".into(),
            permission: "read".into(),
            aliases: vec!["pptReadText".into()],
            required: vec!["path".into()],
        },
    ]
}

/// Cowork 문서·이미지 도구 스펙 — 원본 `src/cowork/` (document·image, 6종).
pub fn cowork_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "docx_create".into(),
            description: "Create a NEW .docx document in the workspace from a list of paragraphs.".into(),
            permission: "write".into(),
            aliases: vec!["docxCreate".into()],
            required: vec!["path".into(), "paragraphs".into()],
        },
        ToolSpec {
            name: "docx_read".into(),
            description: "Read the text of a workspace .docx file: paragraphs, table rows as | cell | cell |, plus headers, footers, footnotes and text boxes.".into(),
            permission: "read".into(),
            aliases: vec!["docxRead".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "pdf_create".into(),
            description: "Create a NEW .pdf in the workspace from a list of text lines (wraps long lines, adds pages, embeds fonts for Korean/CJK text). Characters no installed font has are replaced with ? and reported.".into(),
            permission: "write".into(),
            aliases: vec!["pdfCreate".into()],
            required: vec!["path".into(), "lines".into()],
        },
        ToolSpec {
            name: "pdf_read".into(),
            description: "Read the text of a workspace .pdf file. Long documents come 20 pages at a time (pass pages like \"21-40\").".into(),
            permission: "read".into(),
            aliases: vec!["pdfRead".into()],
            required: vec!["path".into()],
        },
        ToolSpec {
            name: "image_create".into(),
            description: "Create a NEW .png image in the workspace (solid RGB color, given width/height).".into(),
            permission: "write".into(),
            aliases: vec!["imageCreate".into()],
            required: vec!["path".into(), "width".into(), "height".into()],
        },
        ToolSpec {
            name: "image_read".into(),
            description: "Read the metadata (width/height/bitDepth/colorType) of a workspace .png file.".into(),
            permission: "read".into(),
            aliases: vec!["imageRead".into()],
            required: vec!["path".into()],
        },
    ]
}

/// 스펙 → provider 도구 정의(JSON 스키마).
fn spec_to_definition(spec: &ToolSpec) -> Value {
    let mut props = serde_json::Map::new();
    for k in &spec.required {
        props.insert(k.clone(), json!({ "type": "string" }));
    }
    // 도구별 추가 파라미터.
    match spec.name.as_str() {
        "read_file" => {
            props.insert("offset".into(), json!({ "type": "number" }));
            props.insert("limit".into(), json!({ "type": "number" }));
        }
        "edit_file" => {
            props.insert("search".into(), json!({ "type": "string" }));
            props.insert("replace".into(), json!({ "type": "string" }));
            props.insert("replaceAll".into(), json!({ "type": "boolean" }));
            props.insert(
                "edits".into(),
                json!({ "type": "array", "items": { "type": "object" } }),
            );
        }
        "bash" => {
            props.insert("timeout".into(), json!({ "type": "number" }));
        }
        "todo_write" => {
            props.insert("items".into(), json!({ "type": "array" }));
        }
        "ask_user_question" => {
            props.insert("choices".into(), json!({ "type": "array", "items": { "type": "string" } }));
            props.insert("defaultAnswer".into(), json!({ "type": "string" }));
        }
        "lsp_query" => {
            props.insert("path".into(), json!({ "type": "string" }));
            props.insert("line".into(), json!({ "type": "number" }));
            props.insert("column".into(), json!({ "type": "number" }));
            props.insert("newName".into(), json!({ "type": "string" }));
        }
        "lsp_diagnostics" | "lsp_symbols" => {
            props.insert("path".into(), json!({ "type": "string" }));
        }
        "lsp_goto_definition" | "lsp_find_references" | "lsp_prepare_rename" => {
            props.insert("path".into(), json!({ "type": "string" }));
            props.insert("line".into(), json!({ "type": "number" }));
            props.insert("column".into(), json!({ "type": "number" }));
        }
        "lsp_rename" => {
            props.insert("path".into(), json!({ "type": "string" }));
            props.insert("line".into(), json!({ "type": "number" }));
            props.insert("column".into(), json!({ "type": "number" }));
            props.insert("newName".into(), json!({ "type": "string" }));
        }
        "ast_grep_search" => {
            props.insert("lang".into(), json!({ "type": "string" }));
            props.insert("paths".into(), json!({ "type": "array", "items": { "type": "string" } }));
        }
        "ast_grep_preview" | "ast_grep_replace" => {
            props.insert("rewrite".into(), json!({ "type": "string" }));
            props.insert("lang".into(), json!({ "type": "string" }));
            props.insert("paths".into(), json!({ "type": "array", "items": { "type": "string" } }));
        }
        "web_search" => {
            props.insert("limit".into(), json!({ "type": "number" }));
        }
        "delegate_task" => {
            props.insert("category".into(), json!({ "type": "string" }));
            props.insert("agent_id".into(), json!({ "type": "string" }));
            props.insert("background".into(), json!({ "type": "boolean" }));
            props.insert("write_scope".into(), json!({ "type": "array", "items": { "type": "string" } }));
            props.insert("depends_on".into(), json!({ "type": "array", "items": { "type": "string" } }));
            props.insert("acceptance".into(), json!({ "type": "array", "items": { "type": "string" } }));
            props.insert("verify_command".into(), json!({ "type": "string" }));
        }
        "glob" => {
            props.insert("path".into(), json!({ "type": "string" }));
            props.insert("offset".into(), json!({ "type": "number" }));
            props.insert("limit".into(), json!({ "type": "number" }));
        }
        "grep" => {
            props.insert("path".into(), json!({ "type": "string" }));
            props.insert("caseSensitive".into(), json!({ "type": "boolean" }));
            props.insert("fixed".into(), json!({ "type": "boolean", "description": "Treat pattern as plain text, not a regex (default false)." }));
            props.insert("output_mode".into(), json!({ "type": "string", "enum": ["content", "files_with_matches", "count"], "description": "files_with_matches is the cheapest way to find which files mention something (default content)." }));
            props.insert("glob".into(), json!({ "type": "string", "description": "Only search files matching this glob, e.g. *.rs" }));
            props.insert("context".into(), json!({ "type": "number", "description": "Lines to show before and after each match (0-10)." }));
            props.insert("head_limit".into(), json!({ "type": "number", "description": "Maximum results (default 200)." }));
            props.insert("offset".into(), json!({ "type": "number", "description": "Skip this many results." }));
        }
        "excel_read" => {
            props.insert(
                "sheet".into(),
                json!({ "type": "string", "description": "Sheet name to read (optional; defaults to the first sheet)." }),
            );
            props.insert("range".into(), json!({ "type": "string" }));
        }
        "excel_create" => {
            props.insert(
                "sheets".into(),
                json!({
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string" },
                            "rows": { "type": "array", "items": { "type": "array" } }
                        }
                    }
                }),
            );
        }
        "excel_edit_cells" => {
            props.insert(
                "edits".into(),
                json!({
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "cell": { "type": "string" },
                            "type": { "type": "string", "enum": ["string", "number", "boolean", "blank", "date", "time", "datetime"] },
                            "value": {}
                        },
                        "required": ["cell"]
                    }
                }),
            );
        }
        // RC5-14(실행 QA 5차): 슬라이드 필드를 밝힌다 — 예전엔 속성 없는 객체라 모델이 `body` 같은
        // 필드를 알 길이 없었고, 지원하지 않는 필드는 말없이 버려졌다 (`office::PPT_SLIDE_FIELDS`).
        "ppt_create" => {
            props.insert(
                "slides".into(),
                json!({
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "description": "Slide title." },
                            "bullets": { "type": "array", "items": { "type": "string" }, "description": "One line per bullet." },
                            "body": { "type": "string", "description": "Body text; each line becomes a paragraph." },
                            "table": {
                                "type": "object",
                                "properties": {
                                    "headers": { "type": "array", "items": { "type": "string" } },
                                    "rows": { "type": "array", "items": { "type": "array", "items": { "type": "string" } } }
                                }
                            }
                        }
                    }
                }),
            );
        }
        "docx_create" => {
            props.insert("paragraphs".into(), json!({ "type": "array", "items": { "type": "string" } }));
        }
        "pdf_create" => {
            props.insert("lines".into(), json!({ "type": "array", "items": { "type": "string" } }));
        }
        "image_create" => {
            props.insert("width".into(), json!({ "type": "number" }));
            props.insert("height".into(), json!({ "type": "number" }));
            props.insert("r".into(), json!({ "type": "number" }));
            props.insert("g".into(), json!({ "type": "number" }));
            props.insert("b".into(), json!({ "type": "number" }));
        }
        "brain_write" => {
            props.insert("tags".into(), json!({ "type": "array", "items": { "type": "string" } }));
            props.insert("body".into(), json!({ "type": "string" }));
        }
        "brain_read" => {
            props.insert("id".into(), json!({ "type": "string" }));
            props.insert("limit".into(), json!({ "type": "number" }));
        }
        "worker_task" => {
            props.insert("title".into(), json!({ "type": "string" }));
            props.insert("prompt".into(), json!({ "type": "string" }));
            props.insert("agent".into(), json!({ "type": "string" }));
        }
        "ppt_read_text" => {
            props.insert("slide".into(), json!({ "type": "number" }));
        }
        "context_search" => {
            props.insert("queries".into(), json!({ "type": "array", "items": { "type": "string" } }));
            props.insert("topK".into(), json!({ "type": "number" }));
        }
        "context_restore" => {
            props.insert("lineStart".into(), json!({ "type": "number" }));
            props.insert("lineEnd".into(), json!({ "type": "number" }));
        }
        "skill_lookup" => {
            props.insert("name".into(), json!({ "type": "string" }));
            props.insert("query".into(), json!({ "type": "string" }));
            props.insert("limit".into(), json!({ "type": "number" }));
        }
        "skill" => {
            props.insert("action".into(), json!({ "type": "string", "enum": ["list", "read"] }));
            props.insert("name".into(), json!({ "type": "string" }));
        }
        "skill_mcp_list" | "skill_mcp_start" => {
            props.insert("skillName".into(), json!({ "type": "string" }));
        }
        "skill_mcp_call" => {
            props.insert("skillName".into(), json!({ "type": "string" }));
            props.insert("toolName".into(), json!({ "type": "string" }));
            props.insert("arguments".into(), json!({ "type": "object" }));
        }
        "apply_agent_merge" => {
            props.insert("taskIds".into(), json!({ "type": "array", "items": { "type": "string" } }));
            props.insert("all".into(), json!({ "type": "boolean" }));
        }
        "list_dir" | "docx_read" | "image_read" => {
            props.insert("path".into(), json!({ "type": "string" }));
        }
        "pdf_read" => {
            props.insert("path".into(), json!({ "type": "string" }));
            props.insert("pages".into(), json!({ "type": "string", "description": "Page range such as \"3\" or \"2-5\" (at most 20 pages)." }));
        }
        "web_fetch" => {
            props.insert("maxChars".into(), json!({ "type": "number" }));
        }
        "run_log_lookup" => {
            props.insert("limit".into(), json!({ "type": "number" }));
            props.insert("runId".into(), json!({ "type": "string" }));
        }
        _ => {}
    }
    json!({
        "type": "function",
        "function": {
            "name": spec.name,
            "description": spec.description,
            "parameters": {
                "type": "object",
                "properties": props,
                "required": spec.required,
            }
        }
    })
}

fn sandbox_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "sandbox_probe".into(),
            description: "Inspect runtime sandbox capabilities.".into(),
            permission: "read".into(),
            required: vec![],
            aliases: vec![],
        },
    ]
}

fn skill_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "skill_lookup".into(),
            description: "Search loaded SKILL.md files by name, trigger phrase, or body content.".into(),
            permission: "read".into(),
            required: vec![],
            aliases: vec![],
        },
        // 원본 `RegistryTools.ts` 의 `skill` — 동봉 gstack 스킬 목록/본문 (GstackLoader).
        ToolSpec {
            name: "skill".into(),
            description: "List or read bundled gstack workflow skill prompts.".into(),
            permission: "read".into(),
            required: vec![],
            aliases: vec![],
        },
    ]
}

/// 도구 정의(모델에게 주는 스키마) — 기본 10종 + LSP 7종 + ast-grep 3종 + web_search 1종 + 통합 상태 5종 + delegate_task 1종 + office 7종 + context 3종 + worker 3종 + brain 3종 + sandbox 1종 + skill 2종.
pub fn tool_definitions() -> Vec<Value> {
    let all: Vec<ToolSpec> = base_specs()
        .into_iter()
        .chain(lsp_specs())
        .chain(ast_grep_specs())
        .chain(web_search_specs())
        .chain(integration_status_specs())
        .chain(delegate_task_specs())
        .chain(office_specs())
        .chain(cowork_specs())
        .chain(context_specs())
        .chain(worker_specs())
        .chain(brain_specs())
        .chain(run_log_specs())
        .chain(sandbox_specs())
        .chain(skill_specs())
        .collect();
    all.iter().map(spec_to_definition).collect()
}

/// 도구 가시성 정책 — 원본 `ToolVisibilityPolicy` 핵심.
/// 모드(권한)에 따라 모델을 위해 노출할 도구를 걸러낸다.
/// - `readOnly` — 읽기 도구와 할 일 목록(모델의 내부 메모).
/// - PLAN — 위에 더해 질문(`ask_user_question`). PLAN 이 거절하는 도구는 처음부터 보이지 않는다 (49차 BUG-025).
/// - 그 외 — 전부(쓰기·인터랙티브 포함).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibilityMode {
    ReadOnly,
    Plan,
    Full,
}

/// `mode` 에서 모델에게 줄 도구인가.
fn tool_offered(mode: VisibilityMode, reg: &ToolRegistry, name: &str) -> bool {
    if mode == VisibilityMode::Full || name == "todo_write" {
        return true;
    }
    reg.get(name).is_some_and(|s| s.permission == "read" || (mode == VisibilityMode::Plan && s.permission == "interactive"))
}

/// `mode` 에 맞는 도구 정의만 반환 — 원본 `ToolVisibilityPolicy`.
pub fn visible_definitions(mode: VisibilityMode) -> Vec<Value> {
    match mode {
        VisibilityMode::Full => tool_definitions(),
        VisibilityMode::ReadOnly | VisibilityMode::Plan => {
            let reg = base_registry();
            tool_definitions()
                .into_iter()
                .filter(|d| tool_offered(mode, &reg, d["function"]["name"].as_str().unwrap_or("")))
                .collect()
        }
    }
}

/// "Second Brain 활성화"(`secondBrain.enabled`) — 설정 창처럼 적지 않았으면 꺼짐.
pub(crate) fn second_brain_on(raw: &Value) -> bool {
    raw.pointer("/secondBrain/enabled").and_then(Value::as_bool) == Some(true)
}

/// 설정 상태를 반영해 미구성/비활성 통합 스텁 도구를 스키마에서 숨긴다 (`BUG-027`).
pub fn visible_definitions_with_settings(mode: VisibilityMode, raw: &Value) -> Vec<Value> {
    let cal_on = raw.pointer("/integrations/calendar/enabled").and_then(|v| v.as_bool()) == Some(true)
        || raw.pointer("/optional/calendar/enabled").and_then(|v| v.as_bool()) == Some(true)
        || std::env::var("GOOGLE_CALENDAR_TOKEN").map(|s| !s.is_empty()).unwrap_or(false);
    let tg_on = raw.pointer("/integrations/telegram/enabled").and_then(|v| v.as_bool()) == Some(true)
        || raw.pointer("/optional/telegram/enabled").and_then(|v| v.as_bool()) == Some(true)
        || std::env::var("TELEGRAM_BOT_TOKEN").map(|s| !s.is_empty()).unwrap_or(false);
    let otel_on = raw.pointer("/otel/enabled").and_then(|v| v.as_bool()) == Some(true)
        || raw.pointer("/optional/otel/enabled").and_then(|v| v.as_bool()) == Some(true)
        || std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").map(|s| !s.is_empty()).unwrap_or(false);
    let oauth_on = raw.pointer("/oauth/enabled").and_then(|v| v.as_bool()) == Some(true)
        || raw.pointer("/optional/oauth/enabled").and_then(|v| v.as_bool()) == Some(true);
    let mut defs: Vec<Value> = visible_definitions(mode)
        .into_iter()
        .filter(|d| {
            let name = d["function"]["name"].as_str().unwrap_or("");
            match name {
                "calendar_status" | "calendar_list_events" => cal_on,
                "telegram_status" => tg_on,
                "otel_status" => otel_on,
                "oauth_status" => oauth_on,
                // 49차 BUG-121: Second Brain 을 끄면 노트 도구를 주지 않는다.
                "brain_write" | "brain_query" | "brain_read" => second_brain_on(raw),
                _ => true,
            }
        })
        .collect();
    // qwen-code 비교조사(2026-12-05, plan/03 §3.2 점1) — 도구 이름순으로 안정 정렬한다.
    // MCP 서버 연결/재연결 순서가 턴마다 달라져도 요청 JSON의 `tools` 배열 순서(=KV-캐시/
    // Prompt-Cache 프리픽스)가 바뀌지 않게 한다.
    defs.sort_by(|a, b| {
        let na = a["function"]["name"].as_str().unwrap_or("");
        let nb = b["function"]["name"].as_str().unwrap_or("");
        na.cmp(nb)
    });
    defs
}

/// 이 환경에서는 호출해도 실패만 하는 도구 이름 — plan/09 D-2.
///
/// - `lsp_*`(7종): 언어 서버(`rust-analyzer`)가 PATH 에 없을 때
/// - `ast_grep_*`(3종): `ast-grep` 실행 파일이 작업 폴더 `node_modules` · PATH 어디에도 없을 때
/// - `web_search`: `integrations.webSearch.enabled` 가 켜져 있지 않을 때
///
/// 설정 `tools.exposeUnavailable=true` 면 비어 있다(예전처럼 전부 노출). 판정은 요청 본문을
/// 만들 때마다 같은 환경에서 같은 결과이므로 한 실행 안에서 도구 목록이 흔들리지 않는다.
pub fn unavailable_tool_names(raw: &Value, cwd: &Path) -> Vec<&'static str> {
    if raw.pointer("/tools/exposeUnavailable").and_then(Value::as_bool) == Some(true) {
        return Vec::new();
    }
    let mut out: Vec<&'static str> = Vec::new();
    if !crate::lsp::server_available() {
        out.extend(LSP_TOOL_NAMES);
    }
    if !crate::ast_grep::binary_available(cwd) {
        out.extend(["ast_grep_preview", "ast_grep_replace", "ast_grep_search"]);
    }
    if raw.pointer("/integrations/webSearch/enabled").and_then(Value::as_bool) != Some(true) {
        out.push("web_search");
    }
    out
}

/// 별도 스레드로 돌릴 수 있게 소유한 입력으로 묶은 도구 작업 (`ToolExecutor::detach_slow_readonly`).
pub type DetachedJob = Box<dyn FnOnce() -> ToolOutcome + Send + 'static>;

/// H-1: 네트워크 · 언어 서버 · 외부 프로세스를 기다려 수십 초 걸릴 수 있는 읽기 전용 도구.
/// 노트 검색 · 읽기는 볼트 전체를 읽는다(49차 BUG-055) — 큰 볼트 · 느린 드라이브에서 중지가 들어야 한다.
pub fn is_slow_readonly_tool(name: &str) -> bool {
    matches!(
        name,
        "web_fetch"
            | "web_search"
            | "ast_grep_search"
            | "lsp_diagnostics"
            | "lsp_find_references"
            | "lsp_goto_definition"
            | "lsp_prepare_rename"
            | "lsp_query"
            | "lsp_symbols"
            | "grep"
            | "glob"
            // 큰 · 망가진 문서는 읽는 데 몇 초가 걸린다 — 그동안에도 중지가 들어야 한다.
            | "excel_describe"
            | "excel_read"
            | "ppt_describe"
            | "ppt_read_text"
            | "docx_read"
            | "pdf_read"
            | "brain_query"
            | "brain_read"
            // 아직 도는 작업의 소식을 기다린다.
            | "background_output"
    )
}

const LSP_TOOL_NAMES: [&str; 7] = [
    "lsp_diagnostics",
    "lsp_find_references",
    "lsp_goto_definition",
    "lsp_prepare_rename",
    "lsp_query",
    "lsp_rename",
    "lsp_symbols",
];

/// 도구 가용성 — `doctor` JSON 용 (plan/09 4-4). 도구가 안 보이는 이유를 사용자가 확인할 수 있게 한다.
pub fn tool_availability(raw: &Value, cwd: &Path) -> Value {
    let lsp = crate::lsp::server_available();
    let ast = crate::ast_grep::binary_available(cwd);
    let web = raw.pointer("/integrations/webSearch/enabled").and_then(Value::as_bool) == Some(true);
    json!({
        "lsp": lsp,
        "astGrep": ast,
        "webSearch": web,
        "exposeUnavailable": raw.pointer("/tools/exposeUnavailable").and_then(Value::as_bool) == Some(true),
        "hidden": unavailable_tool_names(raw, cwd),
    })
}

/// 한 줄 요약 — `/status` · `doctor` 텍스트용. 언어는 UI 언어를 따른다.
pub fn tool_availability_line(lang: crate::config::Language, raw: &Value, cwd: &Path) -> String {
    let a = tool_availability(raw, cwd);
    let on = |k: &str| a[k].as_bool().unwrap_or(false);
    let t = |ko: &str, en: &str| crate::i18n::pick(lang, ko, en);
    let word = |ok: bool, yes: &str, no: &str| if ok { yes.to_string() } else { no.to_string() };
    let hidden = a["hidden"].as_array().map_or(0, Vec::len);
    format!(
        "{}: LSP {} · ast-grep {} · {} {}{}",
        t("도구", "Tools"),
        word(on("lsp"), &t("사용 가능", "available"), &t("없음", "not found")),
        word(on("astGrep"), &t("사용 가능", "available"), &t("없음", "not found")),
        t("웹 검색", "web search"),
        word(on("webSearch"), &t("켜짐", "on"), &t("꺼짐", "off")),
        if hidden > 0 {
            t(&format!(" (모델에게는 숨김 {hidden}종)"), &format!(" ({hidden} hidden from the model)"))
        } else {
            String::new()
        },
    )
}

/// [`visible_definitions_with_settings`] + 이 환경에서 쓸 수 없는 도구 제외 ([`unavailable_tool_names`]).
/// 모델에게 도구 목록을 줄 때는 이 함수를 쓴다 — 쓸 수 없는 도구는 매 요청 토큰만 쓰고 실패 턴을 만든다.
pub fn visible_definitions_for_workspace(mode: VisibilityMode, raw: &Value, cwd: &Path) -> Vec<Value> {
    let hidden = unavailable_tool_names(raw, cwd);
    let mut defs = visible_definitions_with_settings(mode, raw);
    if !hidden.is_empty() {
        defs.retain(|d| !hidden.contains(&d["function"]["name"].as_str().unwrap_or("")));
    }
    defs
}

/// 8K 등 소형 컨텍스트 창용 경량 코어 도구 스키마 (BUG-001).
pub fn visible_definitions_compact(mode: VisibilityMode) -> Vec<Value> {
    const CORE_TOOLS: &[&str] = &[
        "read_file",
        "write_file",
        "edit_file",
        "patch_file",
        "glob",
        "grep",
        "list_dir",
        "bash",
        "todo_write",
        "ask_user_question",
    ];
    let reg = base_registry();
    tool_definitions()
        .into_iter()
        .filter(|d| {
            let name = d["function"]["name"].as_str().unwrap_or("");
            // 아주 작은 창의 읽기 전용은 읽기 도구만 싣는다(할 일 목록은 불러도 동작한다).
            let spare = mode == VisibilityMode::ReadOnly && name == "todo_write";
            CORE_TOOLS.contains(&name) && !spare && tool_offered(mode, &reg, name)
        })
        .map(|mut d| {
            if let Some(desc) = d["function"]["description"].as_str() {
                let short: String = desc.chars().take(80).collect();
                d["function"]["description"] = Value::String(short);
            }
            d
        })
        .collect()
}

/// `tool_search` 의 모델용 스키마 (사용자 지시, 2026-12-03) — 창이 작아 `visible_definitions_compact`
/// 로 도구 수를 줄였을 때만 이 자리에 섞인다(`agent.rs` 의 턴 루프). 그 전까지는 매번
/// "도구를 줄였습니다" 안내를 띄웠는데, 그 대신 모델이 필요할 때 직접 찾아 쓰게 한다 — 검색으로
/// 찾은 도구는 다음 턴부터 그대로 호출할 수 있다(실제 실행은 `agent.rs` 가 전체 카탈로그 +
/// MCP·서브에이전트 도구까지 포함해 처리한다 — 여기선 스키마만).
pub fn tool_search_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "tool_search",
            "description": "Find hidden tools by `query`, or invoke a known hidden tool directly via `call` + `arguments` without mutating the tool schema.",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keyword to search hidden tools." },
                    "call": { "type": "string", "description": "Optional hidden tool name to invoke directly through this fixed bridge." },
                    "arguments": { "type": "object", "description": "Arguments JSON object when `call` is set." }
                },
                "required": [],
            },
        },
    })
}

/// plan/03 §3.2: 고정 스키마 지연 도구 호출 브리지 정의 (`call_deferred_tool`).
pub fn call_deferred_tool_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "call_deferred_tool",
            "description": "Invoke a deferred/hidden tool by exact name and JSON arguments without mutating the active tool schema.",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "arguments": { "type": "object" }
                },
                "required": ["name"],
            },
        },
    })
}

// ---------------------------------------------------------------- 이름 정규화

/// camelCase/kebab-case/공백 → snake_case.
pub fn to_snake_case(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let prev = if i > 0 { chars.get(i - 1).copied() } else { None };
            if matches!(prev, Some(p) if p.is_ascii_alphanumeric() && p != '_' && p != '-' && p != ' ')
            {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c == '-' || c == ' ' {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    out.trim_start_matches('_').to_string()
}

/// alias → canonical.
const ALIASES: [(&str, &str); 12] = [
    ("readFile", "read_file"),
    ("writeFile", "write_file"),
    ("edit", "edit_file"),
    ("shell", "bash"),
    ("todoWrite", "todo_write"),
    ("askUserQuestion", "ask_user_question"),
    ("readfile", "read_file"),
    ("writefile", "write_file"),
    ("editfile", "edit_file"),
    ("patchfile", "patch_file"),
    ("todowrite", "todo_write"),
    ("askuserquestion", "ask_user_question"),
];

/// 도구 이름 정규화 — alias · snake_case.
pub fn normalize_tool_name(name: &str) -> String {
    if let Some((_, canonical)) = ALIASES.iter().find(|(a, _)| *a == name) {
        return canonical.to_string();
    }
    let snake = to_snake_case(name);
    if let Some((_, canonical)) = ALIASES.iter().find(|(a, _)| *a == snake) {
        return canonical.to_string();
    }
    snake
}

/// qwen-code 비교조사(2026-12-05, plan/01 §3.1~3.2) — 도구 호출 하나가 다른 호출과 동시에 실행돼도
/// 안전한지 보수적으로(fail-closed) 분류한다. `agent.rs`(`run_command` · `run_subagent`)는
/// [`partition_tool_calls`]로 연속된 `SafeReadOnly` 호출을 묶어 `JoinSet` + `Semaphore` 로 병렬 실행한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolConcurrency {
    /// 다른 Safe 호출과 병렬 실행해도 안전(읽기 전용).
    SafeReadOnly,
    /// 단독 순차 실행이 필요(쓰기/상태 변이).
    UnsafeMutating,
}

pub fn classify_tool_concurrency(name: &str, input: &Value) -> ToolConcurrency {
    match normalize_tool_name(name).as_str() {
        "read_file"
        | "list_dir"
        | "glob"
        | "grep"
        | "web_fetch"
        | "web_search"
        | "brain_query"
        | "brain_read"
        | "lsp_diagnostics"
        | "lsp_goto_definition"
        | "lsp_find_references"
        | "lsp_definition"
        | "lsp_references"
        | "lsp_hover"
        | "lsp_symbols"
        | "skill_lookup"
        | "context_restore"
        | "call_sub_agent" => ToolConcurrency::SafeReadOnly,
        "bash" | "shell" | "powershell" => {
            let cmd = input["command"].as_str().unwrap_or("");
            if crate::shell_readonly::is_shell_command_readonly(cmd) {
                ToolConcurrency::SafeReadOnly
            } else {
                ToolConcurrency::UnsafeMutating
            }
        }
        // write_file/edit_file/patch_file/delete_file, skill(훅·권한 변이), mcp_*, delegate_task 등
        // — 분류가 애매하면 전부 여기로 떨어진다(fail-closed).
        _ => ToolConcurrency::UnsafeMutating,
    }
}

/// 순서를 보존하면서 연속된 `SafeReadOnly` 호출만 병렬 배치로 묶고, `UnsafeMutating`은
/// 단독 순차 배치로 분리한다. 예: `[Read, Read, Edit, Read]` → `[Parallel([Read,Read]),
/// Sequential(Edit), Sequential(Read)]`(마지막 `Read`는 앞의 `Edit` 때문에 별도 배치가 된다 —
/// "연속된" 것만 합친다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionBatch {
    Parallel(Vec<usize>),
    Sequential(usize),
}

pub fn partition_tool_calls(calls: &[(String, Value)]) -> Vec<ExecutionBatch> {
    let mut batches = Vec::new();
    let mut i = 0usize;
    while i < calls.len() {
        let (name, input) = &calls[i];
        if classify_tool_concurrency(name, input) == ToolConcurrency::SafeReadOnly {
            // 하위 에이전트 호출은 자기들끼리만 묶는다 — 함께 사전 실행되므로 앞의 읽기 도구를 앞지르지 않게.
            let sub_agent = name == "call_sub_agent";
            let mut group = vec![i];
            let mut j = i + 1;
            while j < calls.len() {
                let (n2, in2) = &calls[j];
                if (n2 == "call_sub_agent") == sub_agent && classify_tool_concurrency(n2, in2) == ToolConcurrency::SafeReadOnly {
                    group.push(j);
                    j += 1;
                } else {
                    break;
                }
            }
            batches.push(ExecutionBatch::Parallel(group));
            i = j;
        } else {
            batches.push(ExecutionBatch::Sequential(i));
            i += 1;
        }
    }
    batches
}

/// 입력의 최상위 키를 snake_case 로.
pub fn normalize_tool_input(input: &Value) -> Value {
    match input {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(to_snake_case(k), crate::tool_name::integral_numbers(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

// ---------------------------------------------------------------- 레지스트리

/// 도구 레지스트리 — 이름/alias 충돌 거부, 등록/조회(원본 `ToolRegistry`).
pub struct ToolRegistry {
    tools: HashMap<String, ToolSpec>,
    aliases: HashMap<String, String>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        ToolRegistry {
            tools: HashMap::new(),
            aliases: HashMap::new(),
        }
    }

    /// 스펙 등록 — canonical 이름 또는 alias 충돌이면 에러.
    pub fn register(&mut self, spec: ToolSpec) -> Result<(), String> {
        let canonical = normalize_tool_name(&spec.name);
        if self.tools.contains_key(&canonical) {
            return Err(format!("Tool already registered: {canonical}"));
        }
        for a in &spec.aliases {
            let na = normalize_tool_name(a);
            if self.tools.contains_key(&na) {
                return Err(format!("Tool alias conflicts with an existing tool: {a}"));
            }
            if let Some(existing) = self.aliases.get(&na) {
                if *existing != canonical {
                    return Err(format!("Tool alias conflicts with an existing tool: {a}"));
                }
            }
        }
        for a in &spec.aliases {
            let na = normalize_tool_name(a);
            if na != canonical {
                self.aliases.insert(na, canonical.clone());
            }
        }
        self.tools.insert(canonical, spec);
        Ok(())
    }

    /// 이름(또는 alias)으로 스펙 조회.
    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        let canonical = normalize_tool_name(name);
        let canonical = self.aliases.get(&canonical).unwrap_or(&canonical);
        self.tools.get(canonical)
    }

    /// 등록된 스펙 목록.
    pub fn specs(&self) -> Vec<&ToolSpec> {
        self.tools.values().collect()
    }

    /// canonical 이름(정렬).
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.tools.keys().cloned().collect();
        v.sort();
        v
    }
}

/// 기본 도구로 채운 레지스트리(기본 10종 + LSP 7종 + ast-grep 3종 + web_search 1종 + delegate_task 1종 + office 7종 + context 3종).
pub fn base_registry() -> ToolRegistry {
    let mut r = ToolRegistry::new();
    for spec in base_specs()
        .into_iter()
        .chain(lsp_specs())
        .chain(ast_grep_specs())
        .chain(web_search_specs())
        .chain(integration_status_specs())
        .chain(delegate_task_specs())
        .chain(office_specs())
        .chain(cowork_specs())
        .chain(context_specs())
        .chain(worker_specs())
        .chain(brain_specs())
        .chain(run_log_specs())
        // `tool_definitions()` 에 있는 두 묶음도 레지스트리가 알아야 한다 — 빠져 있으면 읽기 전용·계획 모드의 도구 목록에서
        // `skill_lookup`·`skill`·`sandbox_probe`(모두 읽기)가 사라진다(plan/43 R-03).
        .chain(sandbox_specs())
        .chain(skill_specs())
    {
        // 기본 스펙은 충돌 없음 — 실패하면 버그.
        r.register(spec).expect("base spec conflict");
    }
    r
}

// ---------------------------------------------------------------- 쓰기 신선도

/// 쓰기 신선도 판정.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreshnessVerdict {
    /// 새 파일이거나 지문 일치 — 통과.
    Ok,
    /// 이 대화에서 읽은 적 없음 — 차단.
    NotRead,
    /// 읽은 뒤 디스크가 바뀌었음 — 차단.
    Changed,
    /// 일부 줄만 읽었음 — 통째 덮어쓰기는 차단.
    Partial,
}

/// 쓰기 신선도 기억 — scope → (경로 → 지문)(원본 `WriteFreshnessMemory`).
#[derive(Default)]
pub struct WriteFreshnessMemory {
    scopes: HashMap<String, HashMap<String, String>>,
    /// scope → (경로 → 지금까지 본 줄 구간). 항목이 있으면 아직 파일 전체를 보지 못한 것이다.
    partial: HashMap<String, HashMap<String, Vec<(usize, usize)>>>,
}

impl WriteFreshnessMemory {
    pub fn new() -> Self {
        WriteFreshnessMemory::default()
    }

    /// `path` 의 지문을 `scope` 에 기록한다.
    pub fn record_seen(&mut self, scope: &str, path: &str, fingerprint: &str) {
        self.scopes
            .entry(scope.to_string())
            .or_default()
            .insert(path.to_lowercase(), fingerprint.to_string());
    }

    /// 읽은 구간(1부터, `end` 포함 안 함)을 남긴다. `total` 은 전체 줄 수(모르면 `None`).
    pub fn record_read(&mut self, scope: &str, path: &str, fingerprint: &str, start: usize, end: usize, total: Option<usize>) {
        let key = path.to_lowercase();
        let same = self.scopes.get(scope).and_then(|m| m.get(&key)).is_some_and(|f| f == fingerprint);
        let ranges = self.partial.get(scope).and_then(|m| m.get(&key)).cloned();
        // 같은 내용을 이미 전부 본 파일이면 일부를 다시 읽어도 그대로다.
        let fully_seen = same && ranges.is_none();
        self.record_seen(scope, path, fingerprint);
        if fully_seen {
            return;
        }
        let mut ranges = if same { ranges.unwrap_or_default() } else { Vec::new() };
        ranges.push((start, end));
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (s, e) in ranges {
            match merged.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        let complete = total.is_some_and(|t| merged.first().is_some_and(|r| r.0 <= 1 && r.1 > t));
        let entry = self.partial.entry(scope.to_string()).or_default();
        if complete {
            entry.remove(&key);
        } else {
            entry.insert(key, merged);
        }
    }

    /// 편집 도구가 바꾼 뒤의 지문 — 본 범위는 넓어지지 않는다(읽지 않고 고친 파일은 여전히 일부만 본 것).
    pub fn record_edit(&mut self, scope: &str, path: &str, fingerprint: &str) {
        let key = path.to_lowercase();
        if !self.scopes.get(scope).is_some_and(|m| m.contains_key(&key)) {
            self.partial.entry(scope.to_string()).or_default().insert(key, Vec::new());
        }
        self.record_seen(scope, path, fingerprint);
    }

    /// 내용 전체를 모델이 썼다 — 전부 본 것으로 친다.
    pub fn record_written(&mut self, scope: &str, path: &str, fingerprint: &str) {
        if let Some(m) = self.partial.get_mut(scope) {
            m.remove(&path.to_lowercase());
        }
        self.record_seen(scope, path, fingerprint);
    }

    /// `path` 쓰기를 판정한다. `current` 이 `None` 이면 파일 없음(새 파일 → 통과).
    pub fn check_write(&self, scope: &str, path: &str, current: Option<&str>) -> FreshnessVerdict {
        let key = path.to_lowercase();
        match current {
            None => FreshnessVerdict::Ok,
            Some(fp) => match self.scopes.get(scope).and_then(|m| m.get(&key)) {
                None => FreshnessVerdict::NotRead,
                Some(seen) if seen == fp => {
                    if self.partial.get(scope).is_some_and(|m| m.contains_key(&key)) {
                        FreshnessVerdict::Partial
                    } else {
                        FreshnessVerdict::Ok
                    }
                }
                Some(_) => FreshnessVerdict::Changed,
            },
        }
    }

    /// `scope` 의 기억 전부 잊는다.
    pub fn forget(&mut self, scope: &str) {
        self.scopes.remove(scope);
        self.partial.remove(scope);
    }
}

/// 파일 내용 지문 — `sha256:<hex>` (10MiB 초과면 `stat:<size>`).
/// qwen-code 비교조사(2026-12-05, plan/02 §3 B.1) — 이미 메모리에 있는 바이트로 지문을
/// 계산한다(디스크 재읽기 없음). 10MiB 초과면 해시 대신 크기만 쓴다(원본 `file_fingerprint`
/// 규칙과 동일, 단 호출부가 가진 바이트를 그대로 써서 중복 `fs::read`를 피한다).
pub fn file_fingerprint_from_bytes(data: &[u8]) -> Option<String> {
    if data.len() > 10 * 1024 * 1024 {
        return Some(format!("stat:{}", data.len()));
    }
    let mut h = Sha256::new();
    h.update(data);
    Some(format!("sha256:{:x}", h.finalize()))
}

/// plan/02 §B.3(2026-12-06): `read_file` 캐시 조회용 — 내용을 읽지 않고 `stat`만으로
/// `(len, mtime_nanos)` 서명을 얻는다. `fs::metadata`가 실패하면(파일 없음 등) `None`.
fn stat_signature(cwd: &Path, path: &str) -> Option<(u64, u128)> {
    let p = resolve(cwd, path);
    let meta = std::fs::metadata(&p).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime_nanos))
}

pub fn file_fingerprint(cwd: &Path, path: &str) -> Option<String> {
    let p = resolve(cwd, path);
    // qwen-code 비교조사(2026-12-05, plan/02 §3 B.1): 10MiB 초과 여부를 먼저 메타데이터로
    // 확인한다 — 예전엔 그 판정을 하기 위해서조차 10MiB+ 파일 전체를 `fs::read`로 메모리에
    // 올렸다.
    if let Ok(meta) = std::fs::metadata(&p) {
        if meta.len() > 10 * 1024 * 1024 {
            return Some(format!("stat:{}", meta.len()));
        }
    }
    let data = std::fs::read(&p).ok()?;
    file_fingerprint_from_bytes(&data)
}

// ---------------------------------------------------------------- 실행기

/// 도구 실행기 — 정규화 → 검증 → 신선도 → 실행 → 지문 기록(원본 `ToolExecutor` 핵심).
pub struct ToolExecutor {
    registry: ToolRegistry,
    freshness: WriteFreshnessMemory,
    scope: String,
    /// `delegate_task` 용 설정 — 없으면 sub-agent 은 실행되지 않는다.
    settings: Option<crate::config::Settings>,
    /// 플러그인 도구 → 매니페스트 (샌드박스가 어댑터를 보려면 매니페스트가 필요).
    plugin_tools: HashMap<String, crate::plugin::PluginManifest>,
    /// 그 가운데 작업 폴더에서 온 도구 — 어댑터 실행 전에 승인이 필요하다.
    workspace_plugins: std::collections::HashSet<String>,
    /// plan/02 §B.3(2026-12-06 배선): `read_file` 재읽기 단축 캐시 — 세션 동안 이 실행기가
    /// 소유한다. 퇴거(`mark_file_evicted`)는 `agent.rs`가 압축 결과를 보고 호출한다.
    file_read_cache: crate::file_read_cache::FileReadCache,
    /// plan/02 §B.2(2026-12-06 잔여): 세션 동안 재사용하는 단일 `ContextStore` WAL 커넥션 —
    /// 매 `read_file`/`write_file`/`edit_file`/`patch_file` 성공마다 새 커넥션을 열지 않는다.
    /// 작업공간이 바뀌면(드문 경우) 새로 연다(`context_store_for`).
    context_store: Option<crate::context_store::ContextStore>,
}

impl ToolExecutor {
    pub fn new(scope: impl Into<String>) -> Self {
        ToolExecutor {
            registry: base_registry(),
            freshness: WriteFreshnessMemory::new(),
            scope: scope.into(),
            settings: None,
            plugin_tools: HashMap::new(),
            workspace_plugins: Default::default(),
            file_read_cache: crate::file_read_cache::FileReadCache::new(),
            context_store: None,
        }
    }

    /// 세션 동안 재사용하는 `ContextStore` 커넥션 — 없거나 다른 작업공간이면 새로 연다.
    /// 여는 데 실패하면(디스크 오류 등) `None` — 호출부는 색인을 조용히 생략한다(기존 동작).
    fn context_store_for(&mut self, cwd: &Path) -> Option<&crate::context_store::ContextStore> {
        let stale = match &self.context_store {
            Some(s) => s.workspace_root() != cwd,
            None => true,
        };
        if stale {
            self.context_store = crate::context_store::ContextStore::open(cwd).ok();
        }
        self.context_store.as_ref()
    }

    /// `agent.rs`의 Second Brain 자동 색인(`read_file`/`write_file`/`edit_file`/`patch_file`
    /// 성공 후)이 이 실행기의 캐시된 `ContextStore` 커넥션을 쓰게 한다(plan/02 §B.2 잔여) —
    /// 매 호출마다 새 SQLite WAL 커넥션을 여는 대신 세션 동안 하나를 재사용한다. 여는 데
    /// 실패하면(디스크 오류 등) 조용히 생략한다(기존 `ContextStore::open` 호출부와 동일한 동작).
    pub fn store_file_fact(&mut self, cwd: &Path, path: &str, fingerprint: &str, content: &str) {
        // 저장을 끄면 어느 경로로 불러도 파일 내용을 남기지 않는다.
        if self.settings.as_ref().is_some_and(|s| !crate::context_store::enabled(&s.raw)) || !crate::context_store::keeps_file_facts(cwd) {
            return;
        }
        if let Some(store) = self.context_store_for(cwd) {
            let _ = store.store_file_fact(path, fingerprint, content);
        }
    }

    /// 압축이 이 경로의 `read_file` 결과를 히스토리에서 지웠다 — 다음 번 호출부터는
    /// 다시 디스크를 읽어야 한다(plan/02 §B.3).
    pub fn mark_file_evicted(&mut self, path: &str) {
        self.file_read_cache.mark_evicted(path);
    }

    /// 수동·오버플로 압축 등 전체 이력 재구축 시 캐시된 모든 `read_file` 항목을 퇴거한다.
    pub fn mark_all_files_evicted(&mut self) {
        self.file_read_cache.mark_all_evicted();
    }

    /// 이 실행기가 소유한 레지스트리 — 원본은 권한 판정에 **실행기의 레지스트리 조회 결과**를 쓴다
    /// (`ToolExecutor.ts:604` → `permissions.evaluate(tool.spec, …)`). 동적으로 등록된
    /// 플러그인·MCP 도구의 권한을 보려면 이 쪽이어야 한다 (`base_registry()` 는 기본 스펙만 안다).
    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }

    /// 등록된 플러그인 도구를 모델에게 보일 스키마로 — Q-19. `register_plugin_tools` 는 레지스트리와 실행 경로만
    /// 채워서, 이 목록을 `defs` 에 섞지 않으면 모델은 플러그인 도구를 알 수 없었다. 플러그인 매니페스트는 입력
    /// 스키마를 싣지 않으므로 속성 없는 객체(`additionalProperties`)로 알린다. 읽기 전용 모드는 `read` 권한만 보인다.
    pub fn plugin_definitions(&self, mode: VisibilityMode) -> Vec<Value> {
        let mut names: Vec<&String> = self.plugin_tools.keys().collect();
        names.sort();
        names
            .into_iter()
            .filter_map(|name| self.registry.get(name))
            .filter(|spec| mode == VisibilityMode::Full || spec.permission == "read")
            .map(|spec| {
                json!({
                    "type": "function",
                    "function": {
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": {
                            "type": "object",
                            "properties": {},
                            "additionalProperties": true,
                        }
                    }
                })
            })
            .collect()
    }

    /// 설정을 다시 읽어 실행기를 새로 만들 때, 이 대화가 쌓은 상태 — 읽은 파일의 신선도 기억 · 재읽기 캐시 · 색인 연결 ·
    /// 쓰기 신선도의 범위 이름 — 를 `old` 에서 넘겨받는다. 넘기지 않으면 상주 엔진이 설정을 바꿀 때마다 모델이 이미 읽은
    /// 파일을 "읽은 적 없음" 으로 거절당한다(plan/43 R-10).
    pub fn carry_over_session_state(&mut self, old: ToolExecutor) {
        self.freshness = old.freshness;
        self.file_read_cache = old.file_read_cache;
        self.context_store = old.context_store;
        self.scope = old.scope;
    }

    /// `delegate_task` 가 실제 sub-agent 을 돌리도록 설정을 준다.
    pub fn with_settings(mut self, settings: crate::config::Settings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// MCP 브리지 도구를 레지스트리에 등록한다.
    pub fn register_mcp(&mut self, server: &str, tools: &[Value]) -> usize {
        crate::mcp::register_bridge_tools(&mut self.registry, server, tools)
    }

    /// 이름이 이미 정해진 MCP 도구 하나를 등록한다.
    pub fn register_mcp_tool(&mut self, name: &str, server: &str, tool: &Value) -> bool {
        // 목록이 바뀐 서버가 같은 이름을 다시 등록하면 새 정의로 바꾼다.
        let key = normalize_tool_name(name);
        if self.registry.tools.get(&key).is_some_and(|spec| spec.permission == "mcp") {
            self.registry.tools.remove(&key);
        }
        self.registry.register(crate::mcp::bridge_spec_named(name, server, tool)).is_ok()
    }

    /// 제거된 MCP 도구를 레지스트리에서도 뺀다(P2-6).
    pub fn unregister_mcp_tool(&mut self, name: &str) {
        let key = normalize_tool_name(name);
        if self.registry.tools.get(&key).is_some_and(|spec| spec.permission == "mcp") {
            self.registry.tools.remove(&key);
        }
    }

    /// 플러그인 도구 등록 — 원본 `createRuntimeEnvironment`:
    /// `PluginLoader().load(settings.integrations.plugins.paths)` → `createPluginTools` → registerTool.
    /// 설정 경로 목록을 순회하며 manifest 를 찾고, 도구 스펙을 레지스트리에 올리고,
    /// 실행은 플러그인 매니페스트를 통해 샌드박스로 라우팅한다.
    pub fn register_plugin_tools(&mut self, workspace_root: &Path) -> usize {
        let null = serde_json::Value::Null;
        let raw = self.settings.as_ref().map(|s| &s.raw).unwrap_or(&null);
        // 49차 BUG-022: 스위치를 끄거나 `/plugin disable` 한 플러그인의 도구는 등록하지 않는다.
        let mut paths = crate::claude_compat::active_plugin_paths(workspace_root, raw);
        // Claude Code 호환 계층에서 탐색된 애드온 중 tools 선언이 있는 경로도 합류한다
        // (전역 ~/.claude 플러그인은 opt-in 설정이 켜졌을 때만 포함).
        let scope = crate::claude_compat::Scope::of(raw);
        // 사용자 것: 설정이 가리키는 작업 폴더 밖 경로와 Claude Code 에 설치된 전역 플러그인.
        // 그 밖(작업 폴더 안, 작업 폴더의 등록 목록)은 작업 폴더에서 온 것이다.
        let mut from_workspace: Vec<std::path::PathBuf> = paths
            .iter()
            .filter(|p| crate::exec_trust::is_inside(workspace_root, p))
            .cloned()
            .collect();
        for addon in crate::claude_compat::discover_claude_addons_scoped(workspace_root, None, scope) {
            if addon.has_plugin_tools {
                let pb = std::path::PathBuf::from(&addon.root_dir);
                if !addon.source.starts_with("claude-")
                    || crate::exec_trust::is_inside(workspace_root, &pb)
                {
                    from_workspace.push(pb.clone());
                }
                if !paths.contains(&pb) {
                    paths.push(pb);
                }
            }
        }
        if paths.is_empty() {
            return 0;
        }
        let result = crate::plugin::PluginLoader::new().load(&paths);
        let tools = crate::plugin::create_plugin_tools(&result);
        let mut registered = 0;
        for tool in tools {
            let spec = ToolSpec {
                name: tool.spec.name.clone(),
                description: tool.spec.description.clone(),
                permission: tool.spec.permission.clone(),
                aliases: vec![],
                required: vec![],
            };
            if self.registry.register(spec).is_err() {
                continue; // 레지스트리 충돌 — 원본 registerTool 과 같은 거부.
            }
            let workspace_origin = tool.manifest.root_directory.as_deref().map_or(true, |root| {
                let root = std::path::Path::new(root);
                crate::exec_trust::is_inside(workspace_root, root)
                    || from_workspace.iter().any(|p| crate::exec_trust::is_inside(p, root))
            });
            if workspace_origin {
                self.workspace_plugins.insert(tool.spec.name.clone());
            }
            // 매니페스트를 실행 라우팅에 필요하니 보관 (도구명 → 매니페스트).
            self.plugin_tools
                .insert(tool.spec.name.clone(), tool.manifest.clone());
            registered += 1;
        }
        registered
    }

    /// 이 호출 전에 승인받아야 하는 작업 폴더의 실행 항목.
    pub fn exec_item(&self, name: &str, input: &Value, cwd: &Path) -> Option<crate::exec_trust::ExecItem> {
        let name = normalize_tool_name(name);
        if self.plugin_tools.contains_key(&name) {
            return self.plugin_exec_item(&name, cwd);
        }
        let input = normalize_tool_input(input);
        crate::workspace_exec::item_for_tool(&name, &input, cwd, self.settings.as_ref())
    }

    /// 작업 폴더에서 온 플러그인 도구의 승인 대상.
    fn plugin_exec_item(&self, name: &str, cwd: &Path) -> Option<crate::exec_trust::ExecItem> {
        if !self.workspace_plugins.contains(name) {
            return None;
        }
        crate::workspace_exec::plugin_item(cwd, self.plugin_tools.get(name)?, name)
    }

    /// 등록된 플러그인 도구 가운데 승인이 필요한 것 — `/hooks trust` 목록용.
    pub fn workspace_plugin_items(&self, cwd: &Path) -> Vec<crate::exec_trust::ExecItem> {
        let mut names: Vec<&String> = self.workspace_plugins.iter().collect();
        names.sort();
        names
            .into_iter()
            .filter_map(|name| self.plugin_exec_item(name, cwd))
            .collect()
    }

    /// 성공한 파일 도구가 본(쓴) 범위를 신선도 기억에 남긴다.
    fn record_freshness(&mut self, tool: &str, input: &Value, result: &Value, path: &str, fingerprint: &str) {
        match tool {
            "read_file" => {
                let start = whole_number(&input["offset"]).unwrap_or(1).max(1) as usize;
                let total = result["totalLines"].as_u64().map(|t| t as usize);
                let truncated = result["truncated"].as_bool().unwrap_or(false);
                let end = if truncated {
                    result["nextOffset"].as_u64().map(|n| n as usize).unwrap_or(start)
                } else {
                    total.map(|t| t + 1).unwrap_or(usize::MAX)
                };
                // 전체 줄 수를 모르는 큰 파일 구간 읽기는 처음부터 끝까지 읽은 경우에만 전체로 본다.
                let total = total.or_else(|| (start <= 1 && !truncated).then_some(0));
                self.freshness.record_read(&self.scope, path, fingerprint, start, end, total);
            }
            "write_file" => self.freshness.record_written(&self.scope, path, fingerprint),
            _ => self.freshness.record_edit(&self.scope, path, fingerprint),
        }
    }

    /// H-1: 실행기 상태(쓰기 신선도 · 읽기 캐시 · 컨텍스트 저장소)를 쓰지 않는 **읽기 전용** 느린 도구
    /// (`web_fetch` · `web_search` · `ast_grep_search` · `lsp_*` 조회 · `grep` · `glob`)는 소유한 입력으로 묶은
    /// 작업(`DetachedJob`)을 돌려준다 — 호출자가 별도 스레드에서 돌리며 중지 신호와 경주시키고 대기 안내를
    /// 낼 수 있다. 검증을 통과하지 못하거나 해당 도구가 아니거나 플러그인 도구면 `None`(기존 `execute` 경로).
    /// 별도 스레드의 작업은 중지돼도 스스로 끝날 때까지 돈다(도구별 자체 제한 시간 안) — 결과는 버려진다.
    pub fn detach_slow_readonly(
        &self,
        name: &str,
        input: &Value,
        cwd: &Path,
        permission: PermissionMode,
    ) -> Option<DetachedJob> {
        let name = normalize_tool_name(name);
        if !is_slow_readonly_tool(&name) || self.plugin_tools.contains_key(&name) {
            return None;
        }
        let input = normalize_tool_input(input);
        if validate_input(&name, &input).is_some() {
            return None;
        }
        let cwd = cwd.to_path_buf();
        let settings = self.settings.clone();
        Some(Box::new(move || {
            execute_with_options(&name, &input, &cwd, permission, settings.as_ref(), false)
        }))
    }

    /// 도구를 실행한다.
    pub fn execute(
        &mut self,
        name: &str,
        input: &Value,
        cwd: &Path,
        permission: PermissionMode,
    ) -> ToolOutcome {
        let name = normalize_tool_name(name);
        let input = normalize_tool_input(input);
        // 스키마 검증.
        if let Some(err) = validate_input(&name, &input) {
            return ToolOutcome::err(err, json!({}));
        }
        // 플러그인 도구 — 레지스트리에 오른 플러그인 도구는 샌드박스로 라우팅
        // (원본 createPluginTools 의 execute). static 디스패치는 매니페스트를 모른다.
        if let Some(manifest) = self.plugin_tools.get(&name).cloned() {
            if let Some(item) = self.plugin_exec_item(&name, cwd) {
                if !crate::exec_gate::is_approved(cwd, &item) {
                    return ToolOutcome::denied(crate::exec_gate::refusal(&item));
                }
            }
            let (ok, result) = crate::plugin::execute_plugin_tool(&manifest, &name, &input);
            let message = result
                .get("message")
                .and_then(|v| v.as_str())
                .or_else(|| result.get("error").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            return if ok {
                ToolOutcome::ok(message, result)
            } else {
                ToolOutcome::err(message, result)
            };
        }
        // 쓰기 신선도 가드 — write_file.
        if name == "write_file" {
            let path = input["path"].as_str().unwrap_or("");
            let fp = file_fingerprint(cwd, path);
            match self.freshness.check_write(&self.scope, path, fp.as_deref()) {
                FreshnessVerdict::Ok => {}
                FreshnessVerdict::NotRead => {
                    return ToolOutcome::denied(format!(
                        "write_file would overwrite {path}, which has not been read in this conversation — read it first"
                    ));
                }
                FreshnessVerdict::Changed => {
                    return ToolOutcome::denied(format!(
                        "write_file would overwrite {path}, which changed on disk since you last read it — read it again"
                    ));
                }
                FreshnessVerdict::Partial => {
                    return ToolOutcome::denied(format!(
                        "write_file would overwrite {path}, but only part of it has been read — read the remaining lines first, or change it with edit_file"
                    ));
                }
            }
        }
        // plan/02 §B.3(2026-12-06 배선): 같은 파일·같은 범위를 다시 읽으려 하는데 그
        // 결과가 아직 대화 히스토리에 남아 있다면(퇴거되지 않았다면), `stat`만으로
        // 변경 여부를 확인하고 디스크 재읽기·FTS5 재색인을 건너뛴다. (freshness 기록은
        // 건드리지 않는다 — 지난 실제 읽기 때 이미 기록된 지문이 그대로 유효하다.)
        if name == "read_file" {
            let path = input["path"].as_str().unwrap_or("");
            let offset = whole_number(&input["offset"]).unwrap_or(1).max(1) as usize;
            let limit = whole_number(&input["limit"]).map(|l| l as usize);
            if !path.is_empty() {
                if let Some((len, mtime_nanos)) = stat_signature(cwd, path) {
                    if self.file_read_cache.is_unchanged(path, len, mtime_nanos, offset, limit) {
                        self.file_read_cache.mark_shortcut_used(path);
                        return unchanged_read(path);
                    }
                }
            }
        }
        let outcome = execute_with_options(
            &name,
            &input,
            cwd,
            permission,
            self.settings.as_ref(),
            false,
        );
        // 성공 후 지문 기록 — 쓰기/읽기 도구.
        if outcome.ok {
            match name.as_str() {
                // Y-09: `patch_file` 입력에는 `path` 가 없다 — 바뀐 파일은 결과의 `files` 에 있다. 기록하지 않으면
                // 바로 이어지는 `write_file` 이 방금 자기가 낸 패치를 "읽은 뒤 외부에서 바뀐 것"으로 오인해 막는다.
                "patch_file" => {
                    let files: Vec<String> = outcome
                        .result
                        .get("files")
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    for f in files {
                        if let Some(fp) = file_fingerprint(cwd, &f) {
                            self.record_freshness(&name, &input, &outcome.result, &f, &fp);
                        }
                    }
                }
                "read_file" | "write_file" | "edit_file" => {
                    let path = input["path"].as_str().unwrap_or("");
                    if !path.is_empty() {
                        // qwen-code 비교조사(2026-12-05, plan/02 §3 B.1): `read_file`은 이미
                        // 계산한 지문을 결과에 실어 보낸다 — 있으면 재사용하고(디스크 재읽기
                        // 0회), 없으면(write_file/edit_file/patch_file) 기존처럼 다시 잰다.
                        let fp = outcome
                            .result
                            .get("fingerprint")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .or_else(|| file_fingerprint(cwd, path));
                        if let Some(ref fp) = fp {
                            self.record_freshness(&name, &input, &outcome.result, path, fp);
                            // plan/02 §B.2: `read_file`이 매번 새 SQLite WAL 커넥션을 열지 않고
                            // 세션에 캐시된 `ToolExecutor::context_store`로 1회만 색인한다.
                            if name == "read_file" {
                                if let Some(body) = outcome.result.get("content").and_then(|v| v.as_str()) {
                                    self.store_file_fact(cwd, path, fp, body);
                                }
                            }
                        }
                    }
                    if name == "read_file" {
                        // plan/02 §B.3: 이번 라운드가 실제로 디스크를 읽었으니, 다음 번
                        // 같은 범위 재읽기를 단축할 수 있게 서명을 남긴다.
                        let offset = whole_number(&input["offset"]).unwrap_or(1).max(1) as usize;
                        let limit = whole_number(&input["limit"]).map(|l| l as usize);
                        if let Some((len, mtime_nanos)) = stat_signature(cwd, path) {
                            self.file_read_cache.mark_read(path, len, mtime_nanos, offset, limit);
                        }
                    }
                }
                _ => {}
            }
        }
        outcome
    }
    /// plan/01 §3.2: 병렬 읽기 전용 배치에서 `read_file` 실행 전 캐시 히트를 검사한다.
    pub(crate) fn try_read_file_cached(&self, cwd: &Path, raw_input: &Value) -> Option<ToolOutcome> {
        let input = normalize_tool_input(raw_input);
        let path = input["path"].as_str().unwrap_or("");
        let offset = whole_number(&input["offset"]).unwrap_or(1).max(1) as usize;
        let limit = whole_number(&input["limit"]).map(|l| l as usize);
        if path.is_empty() {
            return None;
        }
        let (len, mtime_nanos) = stat_signature(cwd, path)?;
        if self.file_read_cache.is_unchanged(path, len, mtime_nanos, offset, limit) {
            return Some(unchanged_read(path));
        }
        None
    }

    /// plan/01 §3.2: 병렬 실행이 끝난 `read_file` 결과를 `freshness`·`FileReadCache`·캐시된 `ContextStore` 에 반영한다.
    pub(crate) fn record_read_file_outcome(&mut self, cwd: &Path, raw_input: &Value, outcome: &ToolOutcome) {
        if !outcome.ok {
            return;
        }
        let input = normalize_tool_input(raw_input);
        if outcome.result.get("unchanged").and_then(|v| v.as_bool()) == Some(true) {
            self.file_read_cache.mark_shortcut_used(input["path"].as_str().unwrap_or(""));
            return;
        }
        let path = input["path"].as_str().unwrap_or("");
        if path.is_empty() {
            return;
        }
        let fp = outcome
            .result
            .get("fingerprint")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| file_fingerprint(cwd, path));
        if let Some(ref fp) = fp {
            self.record_freshness("read_file", &input, &outcome.result, path, fp);
            if let Some(body) = outcome.result.get("content").and_then(|v| v.as_str()) {
                self.store_file_fact(cwd, path, fp, body);
            }
        }
        let offset = whole_number(&input["offset"]).unwrap_or(1).max(1) as usize;
        let limit = whole_number(&input["limit"]).map(|l| l as usize);
        if let Some((len, mtime_nanos)) = stat_signature(cwd, path) {
            self.file_read_cache.mark_read(path, len, mtime_nanos, offset, limit);
        }
    }
}

/// 같은 범위를 다시 읽었을 때의 짧은 답. 한 번만 준다 — 모델이 그래도 다시 읽으면 내용을 돌려준다.
fn unchanged_read(path: &str) -> ToolOutcome {
    let note = "file_unchanged: this file has not changed since you last read this range, and that read_file result is still in the conversation. Use it and go on with the next step. If you cannot find it, call read_file again and the content will be returned.";
    ToolOutcome::ok(note, json!({ "path": path, "unchanged": true, "note": note }))
}

/// plan/01 §3.2: `ToolExecutor` 의 가변 상태를 건드리지 않는 순수 읽기 전용 도구 실행기.
/// `tokio::task::spawn_blocking` 워커에서 여러 도구를 안전하게 병렬 실행할 때 사용한다.
pub(crate) fn execute_stateless_readonly(
    raw_name: &str,
    raw_input: &Value,
    cwd: &Path,
    permission: PermissionMode,
    settings: Option<&crate::config::Settings>,
) -> ToolOutcome {
    let name = normalize_tool_name(raw_name);
    let input = normalize_tool_input(raw_input);
    if let Some(err) = validate_input(&name, &input) {
        return ToolOutcome::err(err, json!({ "tool": name }));
    }
    execute_with_options(&name, &input, cwd, permission, settings, false)
}

/// `ToolExecutor::execute` 밖에서 실행되는 도구(`agent.rs` 의 `bash` · `delegate_task`)용 —
/// `execute` 와 같은 이름 · 입력 정규화 뒤 같은 필수 파라미터 검사 (RC-10).
pub(crate) fn validate_tool_input(name: &str, input: &Value) -> Option<String> {
    validate_input(&normalize_tool_name(name), &normalize_tool_input(input))
}

/// `todo_write` 의 `items` — 배열, 또는 JSON 배열을 담은 문자열(모델이 자주 이렇게 보낸다).
/// `[]` 는 명시적 비우기로 그대로 받는다. 그 밖의 값은 목록을 지우지 않도록 거부한다 (W-1).
pub(crate) fn todo_items(input: &Value) -> Result<Vec<Value>, String> {
    let raw = input.get("items").unwrap_or(&Value::Null);
    if let Some(a) = raw.as_array() {
        return Ok(a.clone());
    }
    if let Some(s) = raw.as_str() {
        if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(s.trim()) {
            return Ok(a);
        }
    }
    Err("items must be an array of todo objects (a JSON-encoded array string is also accepted); the todo list was left unchanged".to_string())
}

/// 0 이상의 정수 인자. 글자로 준 숫자(`"20"`)도 받는다.
pub(crate) fn whole_number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// 할 일 항목의 글 — 모델마다 다른 이름을 쓴다 (49차 BUG-074: 화면과 이어 가기 안내에 `?` 가 보였다).
pub(crate) fn todo_text(item: &Value) -> String {
    if let Some(s) = item.as_str() {
        return s.to_string();
    }
    ["title", "content", "text", "task", "description", "step", "name", "activeForm"]
        .iter()
        .find_map(|k| item[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("(untitled)")
        .to_string()
}

/// 스키마 검증 — 필수 파라미터 존재.
fn validate_input(name: &str, input: &Value) -> Option<String> {
    let required: &[&str] = match name {
        "read_file" => &["path"],
        "write_file" => &["path", "content"],
        "edit_file" => &["path"],
        "patch_file" => &["patch"],
        "glob" => &["pattern"],
        "grep" => &["pattern"],
        "bash" => &["command"],
        "list_dir" => &[],
        "todo_write" => &["items"],
        "ask_user_question" => &["question"],
        "lsp_query" => &["action", "path"],
        "lsp_diagnostics" | "lsp_symbols" => &["path"],
        "lsp_goto_definition" | "lsp_find_references" | "lsp_prepare_rename" => &["path", "line", "column"],
        "lsp_rename" => &["path", "line", "column", "newName"],
        "ast_grep_search" => &["pattern"],
        "ast_grep_preview" | "ast_grep_replace" => &["pattern", "rewrite"],
        "web_search" => &["query"],
        "delegate_task" => &["title", "prompt"],
        "excel_describe" => &["path"],
        "excel_read" => &["path"],
        "excel_create" => &["path", "sheets"],
        "excel_edit_cells" => &["path", "sheet", "edits"],
        "ppt_create" => &["path", "slides"],
        "ppt_describe" => &["path"],
        "ppt_read_text" => &["path"],
        "docx_create" => &["path", "paragraphs"],
        "docx_read" => &["path"],
        "pdf_create" => &["path", "lines"],
        "pdf_read" => &["path"],
        "image_create" => &["path", "width", "height"],
        "image_read" => &["path"],
        "context_search" => &["queries"],
        "context_restore" => &["artifactId"],
        "context_status" => &[],
        "worker_task_output" => &["id", "text"],
        "worker_task_stop" => &["id"],
        "background_output" => &["id"],
        "background_cancel" => &["id"],
        "brain_write" => &["title"],
        "brain_query" => &["query"],
        "run_log_lookup" => &[],
        _ => return None,
    };
    for k in required {
        let snake = to_snake_case(k);
        if !input
            .get(k)
            .or_else(|| input.get(&snake))
            .map(|v| !v.is_null())
            .unwrap_or(false)
        {
            return Some(format!("missing required parameter: {k}"));
        }
    }
    // W-3(plan/09): 빈 셸 명령은 `exitCode: 0` 성공으로 끝났다 — 모델이 명령을 만들지 못한 사실이 가려졌다.
    if name == "bash" {
        let cmd = input.get("command").or_else(|| input.get("cmd"));
        // 배열·숫자·객체는 `as_str()` 이 `None` 이라 위 검사를 빠져나가 빈 명령으로 실행돼 `exitCode: 0` 성공이 됐다(plan/43 R-18).
        if cmd.is_some_and(|v| !v.is_string() && !v.is_null()) {
            return Some("parameter command must be a string (give the shell command as text); nothing was run".to_string());
        }
        if cmd.and_then(Value::as_str).is_some_and(|c| c.trim().is_empty()) {
            return Some("command is empty — give the shell command to run".to_string());
        }
    }
    // W-1(plan/09): 배열이 아닌 `items` 는 빈 목록으로 읽혀 진행 중이던 할 일 목록을 지웠다.
    if name == "todo_write" {
        if let Err(e) = todo_items(input) {
            return Some(e);
        }
    }
    // 읽지 못하는 숫자는 말없이 무시되어 다른 구간이 나왔다(BUG-114).
    let numbers: &[&str] = match name {
        "read_file" | "glob" => &["offset", "limit"],
        "grep" => &["offset", "head_limit", "context"],
        "bash" => &["timeout"],
        _ => &[],
    };
    for k in numbers {
        let left_out = |v: &Value| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty());
        if input.get(*k).is_some_and(|v| !left_out(v) && whole_number(v).is_none()) {
            return Some(format!("parameter {k} must be a whole number (0 or more), got {}; nothing was done", input[*k]));
        }
    }
    // 문자열이어야 하는 값에 객체·배열 등이 오면 빈 문자열로 읽혀 파일이 비워졌다(BUG-002).
    let strings: &[&str] = match name {
        "write_file" => &["path", "content"],
        "edit_file" => &["path", "patch"],
        "patch_file" => &["patch"],
        _ => &[],
    };
    for k in strings {
        if input.get(*k).is_some_and(|v| !v.is_string()) {
            return Some(format!("parameter {k} must be a string (encode objects or arrays as text yourself); nothing was written"));
        }
    }
    if name == "edit_file" {
        for (i, edit) in input.get("edits").and_then(|v| v.as_array()).into_iter().flatten().enumerate() {
            // `replace` 가 빠지면 삭제로 처리됐다(BUG-004) — 지우려면 `"replace": ""` 로 명시해야 한다.
            for k in ["search", "replace"] {
                if !edit.get(k).is_some_and(Value::is_string) {
                    return Some(format!("edits[{i}] requires a string \"{k}\" (use \"replace\": \"\" to delete); nothing was changed"));
                }
            }
        }
        let has_single = input.get("search").and_then(|v| v.as_str()).is_some()
            && input.get("replace").and_then(|v| v.as_str()).is_some();
        let has_batch = input
            .get("edits")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        // Y-09: 실행 쪽(`execute_with_options`)이 구현한 `patch` 모드(한 파일 unified diff)도 통과시킨다.
        let has_patch = input.get("patch").and_then(|v| v.as_str()).is_some();
        if !has_single && !has_batch && !has_patch {
            return Some("edit_file requires search+replace, a non-empty edits array, or a patch".into());
        }
    }
    None
}

// ---------------------------------------------------------------- 실행

/// 도구가 결과와 함께 내는 이미지 — 메모리에만 있고 직렬화하지 않는다 (plan_skydive P0).
#[derive(Debug, Clone)]
pub struct ToolImage {
    pub mime: &'static str,
    pub b64: String,
    pub width: u32,
    pub height: u32,
    /// 이미지를 만든 쪽 — 기록에 남는 표지의 이름이 달라진다(스크린샷 / 도구 이미지).
    pub kind: crate::desktop::image_store::MarkerKind,
}

/// 도구 실행 결과.
pub struct ToolOutcome {
    pub ok: bool,
    /// 구조화 결과.
    pub result: Value,
    /// 사람이 읽는 문구.
    pub message: String,
    /// 정책 거부 사유 — 있으면 `refused` 로 번역된다.
    pub policy_denied: Option<String>,
    /// 모델에 이미지로 보낼 것 (plan_skydive P0). 대부분의 도구는 비어 있다.
    pub images: Vec<ToolImage>,
}

impl ToolOutcome {
    /// 이미지를 결과에 붙인다 — 결과 JSON 에는 base64 를 넣지 않는다.
    pub fn with_image(mut self, image: ToolImage) -> Self {
        self.images.push(image);
        self
    }
    pub fn ok(message: impl Into<String>, result: Value) -> Self {
        ToolOutcome {
            ok: true,
            result,
            message: message.into(),
            policy_denied: None,
            images: Vec::new(),
        }
    }
    pub fn denied(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        ToolOutcome {
            ok: false,
            result: json!({}),
            message: reason.clone(),
            policy_denied: Some(reason),
            images: Vec::new(),
        }
    }
    pub fn err(message: impl Into<String>, result: Value) -> Self {
        ToolOutcome {
            ok: false,
            result,
            message: message.into(),
            policy_denied: None,
            images: Vec::new(),
        }
    }
}

/// 원본 런타임이 도구 구현에 주는 settings+secrets 컨텍스트 — p20 의 ToolContext.
/// secrets 는 vscode_secret_store (파일 저장소, 원본 ApiKeyStore 대응) 를 cwd 에서 연다.
pub fn integration_tool_context(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
) -> crate::p20_integrations::ToolContext {
    crate::p20_integrations::ToolContext {
        settings: settings.map(|s| s.raw.clone()).unwrap_or(Value::Null),
        secrets: Some(std::boxed::Box::new({
            // 박스된 콜백은 'static — cwd 를 owned 로 캡처한다.
            let cwd = cwd.to_string_lossy().into_owned();
            move |k: &str| {
                crate::vscode_secret_store::VscodeSecretStore::new(std::path::Path::new(&cwd), false)
                    .get(k)
            }
        })),
    }
}

/// 도구를 실행한다. `cwd` 는 작업공간 루트. `settings` 는 `delegate_task` 용.
pub fn execute(
    name: &str,
    input: &Value,
    cwd: &Path,
    permission: PermissionMode,
    settings: Option<&crate::config::Settings>,
) -> ToolOutcome {
    execute_with_options(name, input, cwd, permission, settings, true)
}

fn execute_with_options(
    name: &str,
    input: &Value,
    cwd: &Path,
    permission: PermissionMode,
    settings: Option<&crate::config::Settings>,
    index_read_file_inline: bool,
) -> ToolOutcome {
    if let Some(item) = crate::workspace_exec::item_for_tool(name, input, cwd, settings) {
        if !crate::exec_gate::is_approved(cwd, &item) {
            return ToolOutcome::denied(crate::exec_gate::refusal(&item));
        }
    }
    match name {
        "read_file" => {
            let path = input["path"].as_str().unwrap_or("");
            let offset = whole_number(&input["offset"]).unwrap_or(1).max(1) as usize;
            let limit = whole_number(&input["limit"]).map(|l| l as usize);
            // B-07: limit 0 은 빈 내용에 `nextOffset` 만 돌려줘 같은 호출을 되풀이하게 만든다.
            if limit == Some(0) {
                return ToolOutcome::err("limit must be at least 1", json!({ "path": path }));
            }
            let p = resolve(cwd, path);
            if p.is_dir() {
                return ToolOutcome::err(
                    format!("path is a directory (use list_dir): {path}"),
                    json!({ "path": path, "isDir": true }),
                );
            }
            // plan/02 §3 B.1: 2 MiB 초과 파일에 offset/limit 이 지정된 경우 전체 파일을 메모리에
            // 올리지 않고 BufReader 스트리밍으로 요청 구간만 읽는다(UTF-16 BOM 은 기존 안전 경로 폴백).
            // 바이너리를 글자로 풀면 깨진 텍스트가 대화에 들어간다.
            if looks_binary_file(&p) {
                return ToolOutcome::err(
                    format!("binary file, not shown as text: {path} (use image_read / docx_read / pdf_read / excel_read for those formats)"),
                    json!({ "path": path, "binary": true }),
                );
            }
            const LARGE_STREAM_THRESHOLD_BYTES: u64 = 2 * 1024 * 1024;
            // Y-08: 위치·길이 없이 64 MiB 넘는 파일을 읽으면 통째로 메모리에 올렸다 — 앞부분만 줄 단위로 읽고 `nextOffset` 으로 잇게 한다.
            const WHOLE_READ_MAX_BYTES: u64 = 64 * 1024 * 1024;
            const WHOLE_READ_FALLBACK_LINES: usize = 2000;
            let file_len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let stream_limit = if file_len > WHOLE_READ_MAX_BYTES && limit.is_none() {
                Some(WHOLE_READ_FALLBACK_LINES)
            } else {
                limit
            };
            if file_len > LARGE_STREAM_THRESHOLD_BYTES && (offset > 1 || stream_limit.is_some()) {
                if let Some(streamed) = try_read_file_streaming_slice(
                    &p,
                    path,
                    offset,
                    stream_limit,
                    file_len,
                    cwd,
                    settings,
                    index_read_file_inline,
                ) {
                    return streamed;
                }
            }
            // 여기까지 왔는데 64 MiB 를 넘는다면 스트리밍이 못 읽는 UTF-16 BOM 파일이다 — 통째로 올리지 않고 거절한다(plan/43 R-01).
            if file_len > WHOLE_READ_MAX_BYTES {
                return ToolOutcome::err(
                    format!(
                        "file too large to read as UTF-16 text: {path} ({} MiB, limit {} MiB). Convert it to UTF-8 first, or read a smaller file.",
                        file_len / (1024 * 1024),
                        WHOLE_READ_MAX_BYTES / (1024 * 1024)
                    ),
                    json!({ "path": path, "tooLarge": true, "bytes": file_len }),
                );
            }
            match std::fs::read(&p) {
                Ok(raw) => match decode_file_with_meta(&raw) {
                Ok(decoded) => {
                    let lines: Vec<&str> = decoded.text.lines().collect();
                    let total = lines.len();
                    let start = (offset - 1).min(total);
                    let end = limit
                        .map(|l| start.saturating_add(l).min(total))
                        .unwrap_or(total);
                    let content: String = lines[start..end].join("\n");
                    let truncated = end < total;
                    let next_offset: Value = if truncated { json!(end + 1) } else { Value::Null };
                    // 원본 `FileFactTracking` — 읽은 파일의 지문을 저장소에 남긴다 (검색이
                    // 나중에 그 파일을 다시 잰다). 게이트는 원본 `contextStore.enabled` (기본 켜짐).
                    // qwen-code 비교조사(2026-12-05, plan/02 §3 B.1): 방금 읽은 `raw` 바이트로
                    // 지문을 계산한다 — `file_fingerprint(cwd, path)`를 또 불러 파일을 2번째
                    // 읽는 중복을 없앤다.
                    let fp = settings
                        .filter(|s| {
                            s.raw
                                .get("contextStore")
                                .and_then(|c| c.get("enabled"))
                                .and_then(|v| v.as_bool())
                                .unwrap_or(true)
                        })
                        .and_then(|_| file_fingerprint_from_bytes(&raw));
                    let fact = fp.clone().map(|fp| (fp, content.clone()));
                    let mut res = json!({
                        "path": path,
                        "content": content,
                        "totalLines": total,
                        "truncated": truncated,
                        "nextOffset": next_offset,
                        "encoding": decoded.encoding.as_str(),
                        "lineEnding": decoded.line_ending.as_str(),
                        "lossy": decoded.lossy,
                    });
                    if decoded.lossy {
                        res["warning"] = json!(damage_warning(path, &decoded.text, decoded.encoding, 1));
                    }
                    // qwen-code 비교조사(2026-12-05, plan/02 §3 B.1): 이미 계산한 지문을 결과에
                    // 실어 보내, `ToolExecutor::execute`의 사후 `record_seen`이 또 디스크를 읽어
                    // 재계산하지 않고 이 값을 그대로 쓸 수 있게 한다.
                    if let Some(ref fp) = fp {
                        res["fingerprint"] = json!(fp);
                    }
                    let msg = if decoded.lossy {
                        format!("read {} of {} lines (warning: lossy decode)", end - start, total)
                    } else {
                        format!("read {} of {} lines", end - start, total)
                    };
                    let outcome = ToolOutcome::ok(msg, res);
                    if index_read_file_inline && crate::context_store::keeps_file_facts(cwd) {
                        if let Some((fp, body)) = fact {
                            if let Ok(store) = crate::context_store::ContextStore::open(cwd) {
                                let _ = store.store_file_fact(path, &fp, &body);
                            }
                        }
                    }
                    outcome
                }
                Err(e) => ToolOutcome::err(format!("read failed: {e}"), json!({ "path": path })),
                },
                Err(e) => ToolOutcome::err(format!("read failed: {e}"), json!({ "path": path })),
            }
        }
        "write_file" => {
            if permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: writes are disabled");
            }
            let path = input["path"].as_str().unwrap_or("");
            if let Err(e) = crate::workspace_guard::validate_safe_write_path(path) {
                return ToolOutcome::err(e, json!({ "path": path }));
            }
            let Some(content) = input["content"].as_str() else {
                return ToolOutcome::err("parameter content must be a string; nothing was written", json!({ "path": path }));
            };
            let p = resolve(cwd, path);
            if let Some(parent) = p.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return ToolOutcome::err(format!("mkdir failed: {e}"), json!({ "path": path }));
                }
            }
            let mut result = json!({ "path": path });
            let out_bytes: Vec<u8> = if p.is_file() {
                // 지금 내용을 모르면 인코딩과 줄바꿈을 지킬 수 없다.
                let orig = match std::fs::read(&p).and_then(|existing| decode_file_with_meta(&existing)) {
                    Ok(orig) => orig,
                    Err(e) => {
                        return ToolOutcome::err(
                            format!("nothing was written: the existing file could not be read — {}", io_error_reason(&e)),
                            json!({ "path": path }),
                        )
                    }
                };
                let marks = content.matches('\u{FFFD}').count();
                if orig.lossy {
                    if orig.encoding == FileEncoding::AnsiCodePage || marks > 0 {
                        return damaged_file_refusal(&orig, path);
                    }
                    let (count, _) = damaged_places(&orig.text);
                    result["warning"] = json!(crate::i18n::tr(
                        &format!("'{path}' 에 있던 깨진 글자 {count}곳이 이번 저장으로 없어졌습니다. 원래 파일은 되돌리기로 되살릴 수 있습니다."),
                        &format!("This save removed the {count} damaged character(s) that '{path}' had. Undo brings the original file back."),
                    ));
                } else if marks > orig.text.matches('\u{FFFD}').count() {
                    return ToolOutcome::err(
                        "refusing to overwrite intact file with U+FFFD replacement characters",
                        json!({ "path": path }),
                    );
                }
                let (text, line_ending) = if keeps_own_line_endings(&orig) {
                    (restore_line_endings(&orig.text, content), LineEnding::Mixed)
                } else {
                    (content.to_string(), orig.line_ending)
                };
                match encode_or_refuse(&text, orig.encoding, line_ending, path) {
                    Ok(b) => b,
                    Err(refused) => return refused,
                }
            } else {
                content.as_bytes().to_vec()
            };
            match crate::storage::write_user_file(&p, &out_bytes) {
                Ok(()) => ToolOutcome::ok(format!("wrote {} bytes", out_bytes.len()), result),
                Err(e) => ToolOutcome::err(format!("write failed: {}", io_error_reason(&e)), json!({ "path": path })),
            }
        }
        "edit_file" => {
            if permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: writes are disabled");
            }
            let path = input["path"].as_str().unwrap_or("");
            if let Err(e) = crate::workspace_guard::validate_safe_write_path(path) {
                return ToolOutcome::err(e, json!({ "path": path }));
            }
            let p = resolve(cwd, path);
            if p.is_dir() {
                return ToolOutcome::err(
                    format!("path is a directory, not a file: {path} (use list_dir)"),
                    json!({ "path": path, "isDir": true }),
                );
            }
            let raw_bytes = match std::fs::read(&p) {
                Ok(b) => b,
                Err(e) => return ToolOutcome::err(format!("read failed: {e}"), json!({ "path": path })),
            };
            let decoded = match decode_file_with_meta(&raw_bytes) {
                Ok(d) => d,
                Err(e) => return ToolOutcome::err(format!("decode failed: {e}"), json!({ "path": path })),
            };
            if decoded.lossy {
                return damaged_file_refusal(&decoded, path);
            }
            let original = decoded.text.replace("\r\n", "\n");
            // unified patch 지원 — patch 필드가 있으면 patch_file 로 처리.
            if let Some(patch) = input["patch"].as_str() {
                let sections = patch_sections(patch);
                if sections.len() > 1 {
                    return ToolOutcome::err("edit_file patches one file — use patch_file for a multi-file patch", json!({ "path": path }));
                }
                if sections.first().is_some_and(|s| s.create) && !original.is_empty() {
                    return create_refusal(path);
                }
                let applied = if decoded.line_ending == LineEnding::Mixed {
                    apply_patch_preserving_mixed(&decoded.text, patch)
                } else {
                    apply_patch(&original, patch)
                };
                match applied {
                    Ok(new_content) => {
                        let out_bytes = match encode_or_refuse(&new_content, decoded.encoding, decoded.line_ending, path) {
                            Ok(b) => b,
                            Err(refused) => return refused,
                        };
                        match crate::storage::write_user_file(&p, &out_bytes) {
                            Ok(()) => ToolOutcome::ok("patch applied", json!({ "path": path })),
                            Err(e) => ToolOutcome::err(format!("write failed: {}", io_error_reason(&e)), json!({ "path": path })),
                        }
                    }
                    Err(e) => ToolOutcome::err(e, json!({ "path": path })),
                }
            } else {
                // 배치 vs 단일 (CRLF 파일에서도 LF 검색문이 매칭되도록 정규화).
                let edits: Vec<(String, String, bool)> = if let Some(arr) = input["edits"].as_array() {
                    arr.iter()
                        .map(|e| {
                            (
                                e["search"].as_str().unwrap_or("").replace("\r\n", "\n"),
                                e["replace"].as_str().unwrap_or("").replace("\r\n", "\n"),
                                e["replace_all"]
                                    .as_bool()
                                    .or(e["replaceAll"].as_bool())
                                    .unwrap_or(false),
                            )
                        })
                        .collect()
                } else {
                    vec![(
                        input["search"].as_str().unwrap_or("").replace("\r\n", "\n"),
                        input["replace"].as_str().unwrap_or("").replace("\r\n", "\n"),
                        input["replace_all"]
                            .as_bool()
                            .or(input["replaceAll"].as_bool())
                            .unwrap_or(false),
                    )]
                };
                // qwen-code 비교조사(2026-12-05, plan/04 §3.2): 혼합 줄바꿈 파일은
                // `apply_mixed_edit`가 자체적으로 정확 일치만 보므로(각 줄의 원래 개행을
                // 보존해야 해서 더 섬세한 처리가 필요) 그대로 둔다. 일반 파일은
                // `locate_edit_ranges`로 정확 일치가 안 되면 유니코드 구두점/공백 정규화로
                // 한 번 더 찾는다 — 둘 다 "모두 성공해야 적용" 사전 검증 규칙은 그대로.
                let is_mixed = decoded.line_ending == LineEnding::Mixed;
                // 1) M-2: 편집을 순서대로 **직전 편집이 반영된 내용**(`working`) 위에서 검증하고 바로 적용한다.
                //    예전에는 모든 `search` 를 수정 전 원문으로만 검증한 뒤 순차 적용해, 앞선 편집이 지운 자리를
                //    가리키는 겹치는 편집이 조용히 건너뛰어졌는데도 "applied N edit(s)" 로 성공했고, 앞선 편집이
                //    만든 문장을 다음 편집이 찾는 연쇄 편집은 거짓으로 실패했다. 하나라도 실패하면 파일에는
                //    아무것도 쓰지 않는다(`working` 은 메모리에만 있다).
                let mut working: String = if is_mixed { decoded.text.clone() } else { original };
                let before_edits = working.clone();
                for (i, (search, replace, replace_all)) in edits.iter().enumerate() {
                    // 빈 검색문은 파일 끝에 덧붙이는 것으로 처리됐다(BUG-003).
                    if search.is_empty() {
                        return ToolOutcome::err(
                            format!("edit {}: search text is empty — quote the text to replace; nothing was changed", i + 1),
                            json!({ "path": path }),
                        );
                    }
                    let view: std::borrow::Cow<str> = if is_mixed {
                        std::borrow::Cow::Owned(working.replace("\r\n", "\n"))
                    } else {
                        std::borrow::Cow::Borrowed(working.as_str())
                    };
                    let count = if is_mixed {
                        view.matches(search.as_str()).count()
                    } else {
                        let exact_count = locate_edit_ranges(&view, search).len();
                        // Pass 3(plan/04 §3.2) — 정확/유니코드 정규화 일치가 0건이고
                        // replaceAll이 아닐 때만, 줄 끝 공백 무시 매칭도 확인한다. 검증 단계가
                        // `apply_fuzzy_edit`가 실제로 쓸 매칭 규칙과 똑같아야 "찾음/모호" 판정이
                        // 어긋나지 않는다.
                        if exact_count == 0
                            && !replace_all
                            && locate_edit_range_by_trimmed_lines(&view, search).is_some()
                        {
                            1
                        } else {
                            exact_count
                        }
                    };
                    drop(view);
                    let after_note = if i > 0 { " (after the previous edits in this call were applied)" } else { "" };
                    if count == 0 {
                        return ToolOutcome::err(
                            format!("edit {}: search text not found{after_note}; nothing was changed", i + 1),
                            json!({ "path": path }),
                        );
                    }
                    if count > 1 && !replace_all {
                        return ToolOutcome::err(
                            format!(
                                "edit {}: search text matches {count} locations{after_note} — provide longer context or replaceAll=true; nothing was changed",
                                i + 1
                            ),
                            json!({ "path": path }),
                        );
                    }
                    working = if is_mixed {
                        apply_mixed_edit(&working, search, replace, *replace_all)
                    } else {
                        apply_fuzzy_edit(&working, search, replace, *replace_all)
                    };
                }
                // 2) 원래 인코딩 · BOM · 줄바꿈으로 기록(혼합 줄바꿈은 손대지 않은 줄 보존).
                let content = working;
                // B-07: 바꿀 글이 같아 실제 변경이 없으면 알린다(오류는 아니다).
                let changed = content != before_edits;
                let out_bytes = match encode_or_refuse(&content, decoded.encoding, decoded.line_ending, path) {
                    Ok(b) => b,
                    Err(refused) => return refused,
                };
                match crate::storage::write_user_file(&p, &out_bytes) {
                    Ok(()) => ToolOutcome::ok(
                        if changed {
                            format!("applied {} edit(s)", edits.len())
                        } else {
                            format!("applied {} edit(s) — the file content did not change", edits.len())
                        },
                        json!({ "path": path, "changed": changed }),
                    ),
                    Err(e) => ToolOutcome::err(format!("write failed: {}", io_error_reason(&e)), json!({ "path": path })),
                }
            }
        }
        "patch_file" => {
            if permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: writes are disabled");
            }
            run_patch_file(input["patch"].as_str().unwrap_or(""), cwd)
        }
        "glob" => {
            let raw_pattern = input["pattern"].as_str().unwrap_or("");
            let offset = whole_number(&input["offset"]).unwrap_or(0) as usize;
            let limit = whole_number(&input["limit"]).map(|l| l as usize).unwrap_or(1000);
            let sub_path = input["path"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let search_root = match sub_path {
                Some(p) => {
                    let resolved = resolve(cwd, p);
                    if !resolved.exists() {
                        return ToolOutcome::err(
                            format!("glob path does not exist: {p}"),
                            json!({ "path": p }),
                        );
                    }
                    resolved
                }
                None => cwd.to_path_buf(),
            };
            // `path` 안의 상대 패턴과 작업 폴더 기준 패턴을 둘 다 받으므로, 바깥인지도 두 기준으로 본다.
            let relative = relative_glob(&search_root, raw_pattern).or_else(|why| relative_glob(cwd, raw_pattern).map_err(|_| why));
            let pattern = match &relative {
                Ok(p) => p.as_str(),
                Err(why) => return ToolOutcome::err(why.clone(), json!({ "pattern": raw_pattern })),
            };
            // plan/04 §3.1: 루프 진입 전 `globset::GlobSet`을 1회만 선형 DFA로 컴파일해
            // 매 파일 중괄호 전개 + O(2^n) 백트래킹을 완전히 제거한다.
            let glob_set = match compile_glob_set(pattern) {
                Ok(gs) => gs,
                Err(e) => {
                    return ToolOutcome::err(
                        format!("invalid glob pattern: {e}"),
                        json!({ "pattern": pattern }),
                    );
                }
            };
            let now_nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let recent_cutoff = now_nanos.saturating_sub(24 * 3600 * 1_000_000_000);
            let mut matched: Vec<(String, u128)> = Vec::new();
            let mut walk_truncated = false;
            let relative_to = |base: &Path, f: &Path| {
                let rel = f.strip_prefix(base).unwrap_or(f).to_string_lossy().replace('\\', "/");
                rel.trim_start_matches("./").to_string()
            };
            let wanted = |f: &Path| {
                (sub_path.is_some() && glob_set.is_match(relative_to(&search_root, f))) || glob_set.is_match(relative_to(cwd, f))
            };
            let push_if_match = |f: &Path, meta: Option<std::fs::Metadata>, matched: &mut Vec<(String, u128)>| {
                if wanted(f) {
                    let rel_from_cwd = f.strip_prefix(cwd).unwrap_or(f).to_string_lossy().replace('\\', "/");
                    let mtime = meta
                        .or_else(|| std::fs::metadata(f).ok())
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    matched.push((rel_from_cwd, mtime));
                }
            };
            // plan2 P2-28: `a/b/**/*.rs` 는 `a/b` 만 돌면 된다 — 일치 규칙은 그대로, 순회 범위만 줄인다.
            let walk_root = match sub_path {
                Some(_) => search_root.clone(),
                None => glob_base_dir(cwd, pattern).unwrap_or_else(|| search_root.clone()),
            };
            if search_root.is_file() {
                push_if_match(&search_root, None, &mut matched);
            } else {
                let walker = workspace_walk_builder(&walk_root).build();
                let walk_started = std::time::Instant::now();
                let mut visited = 0usize;
                for result in walker {
                    // The match cap alone never fires when nothing matches (A-03):
                    // also cap visited entries and wall time.
                    visited += 1;
                    if matched.len() >= WALK_MAX_FILES
                        || visited > WALK_MAX_VISITED
                        || (visited % 256 == 0 && walk_started.elapsed() > WALK_MAX_TIME)
                    {
                        walk_truncated = true;
                        break;
                    }
                    let Ok(entry) = result else { continue };
                    if entry.depth() == 0 {
                        continue;
                    }
                    let path = entry.path();
                    if entry.path_is_symlink() || is_symlink_or_junction(path) {
                        continue;
                    }
                    let Some(ft) = entry.file_type() else { continue };
                    if !ft.is_file() {
                        continue;
                    }
                    push_if_match(path, entry.metadata().ok(), &mut matched);
                }
            }
            // plan/04 §3.1: 최근 24시간 내 수정 파일을 최신순으로 우선 정렬, 나머지는 사전순.
            matched.sort_by(|(pa, ma), (pb, mb)| {
                let ra = *ma >= recent_cutoff;
                let rb = *mb >= recent_cutoff;
                match (ra, rb) {
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    (true, true) => mb.cmp(ma).then_with(|| pa.cmp(pb)),
                    (false, false) => pa.cmp(pb),
                }
            });
            let total = matched.len();
            let offset = offset.min(total);
            let end = offset.saturating_add(limit).min(total);
            let page: Vec<String> = matched[offset..end].iter().map(|(p, _)| p.clone()).collect();
            let is_truncated = walk_truncated || end < total;
            let next_offset: Value = if end < total { json!(end) } else { Value::Null };
            let mut result = json!({
                "paths": page,
                "total": total,
                "truncated": is_truncated,
                "nextOffset": next_offset,
            });
            let mut message = format!("{total} matches");
            if total == 0 {
                let missing = || sub_path.is_none().then(|| missing_folder(cwd, pattern)).flatten();
                if let Some(note) = missing().or_else(|| why_nothing_matched(&search_root, pattern, wanted)) {
                    message = format!("{message}; {note}");
                    result["note"] = json!(note);
                }
            }
            ToolOutcome::ok(message, result)
        }
        "grep" => {
            let pattern = input["pattern"].as_str().unwrap_or("");
            let sub_path = input["path"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let search_root = match sub_path {
                Some(p) => {
                    let resolved = resolve(cwd, p);
                    if !resolved.exists() {
                        return ToolOutcome::err(
                            format!("grep path does not exist: {p}"),
                            json!({ "path": p }),
                        );
                    }
                    resolved
                }
                None => cwd.to_path_buf(),
            };
            let case_sensitive = input["case_sensitive"]
                .as_bool()
                .or_else(|| input["caseSensitive"].as_bool())
                .unwrap_or(true);
            // B-03: `fixed=true` 면 글자 그대로 찾는다 — 기본은 정규식(기존 동작·시험 유지).
            let literal;
            let pattern = if input["fixed"].as_bool().unwrap_or(false) {
                literal = regex::escape(pattern);
                literal.as_str()
            } else {
                pattern
            };
            let number = |key: &str| whole_number(&input[key]).map(|n| n.min(usize::MAX as u64) as usize);
            let mut filter = None;
            let glob = match input["glob"].as_str().or_else(|| input["include"].as_str()).map(str::trim).filter(|g| !g.is_empty()) {
                Some(g) => match relative_glob(&search_root, g)
                    .or_else(|why| relative_glob(cwd, g).map_err(|_| why))
                    .and_then(|g| {
                        let set = compile_glob_set(&g).map_err(|e| format!("invalid glob pattern: {e}"));
                        filter = Some(g);
                        set
                    })
                {
                    Ok(set) => Some(set),
                    Err(e) => return ToolOutcome::err(e, json!({ "glob": g })),
                },
                None => None,
            };
            let mode = match input["output_mode"].as_str().unwrap_or("content") {
                "content" => GrepMode::Content,
                "files_with_matches" => GrepMode::Files,
                "count" => GrepMode::Count,
                other => return ToolOutcome::err(format!("unknown output_mode: {other} (content, files_with_matches or count)"), json!({})),
            };
            let options = GrepOptions {
                mode,
                context: number("context").unwrap_or(0).min(GREP_MAX_CONTEXT),
                offset: number("offset").unwrap_or(0).min(100_000),
                limit: number("head_limit").unwrap_or(GREP_DEFAULT_LIMIT).clamp(1, GREP_MAX_LIMIT),
                glob,
                secrets: (!may_read_secrets(settings)).then(Default::default),
            };
            match grep_workspace_in(cwd, &search_root, pattern, case_sensitive, &options) {
                Ok(found) => {
                    let key = match options.mode {
                        GrepMode::Content => "matches",
                        GrepMode::Files => "files",
                        GrepMode::Count => "counts",
                    };
                    let noun = if options.mode == GrepMode::Content { "matches" } else { "matching files" };
                    let mut message = format!("{} {noun} in {} files", found.matches.len(), found.scanned);
                    let mut result = json!({ "scannedFiles": found.scanned, "truncated": found.truncated });
                    result[key] = json!(found.matches);
                    let skipped_secrets = options.secrets.as_ref().and_then(|s| s.lock().ok()).is_some_and(|s| !s.is_empty());
                    if let Some(filter) = filter.filter(|_| found.scanned == 0 && found.skipped_large.is_empty() && !skipped_secrets && search_root.is_dir()) {
                        if let Some(note) = why_nothing_matched(&search_root, &filter, |f| glob_wants(f, cwd, &search_root, &options)) {
                            message = format!("{message}; {note}");
                            result["note"] = json!(note);
                        }
                    }
                    if !found.skipped_large.is_empty() {
                        let shown: Vec<&String> = found.skipped_large.iter().take(20).collect();
                        let note = format!(
                            "{} file(s) were too large and NOT searched: {} — pass one as `path` to search it",
                            found.skipped_large.len(),
                            shown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                        );
                        message = format!("{message}; {note}");
                        result["warning"] = json!(note);
                        result["skippedLargeFiles"] = json!(shown);
                    }
                    let secrets = options.secrets.as_ref().and_then(|s| s.lock().ok()).map(|s| s.iter().take(20).cloned().collect::<Vec<_>>()).unwrap_or_default();
                    if !secrets.is_empty() {
                        let note = format!(
                            "{} sensitive file(s) (keys, passwords) were NOT searched: {} — pass one as `path` to search it (the user is asked first)",
                            options.secrets.as_ref().and_then(|s| s.lock().ok()).map_or(0, |s| s.len()),
                            secrets.join(", ")
                        );
                        message = format!("{message}; {note}");
                        result["warning"] = json!(match result["warning"].as_str() {
                            Some(earlier) => format!("{earlier}; {note}"),
                            None => note,
                        });
                        result["skippedSensitiveFiles"] = json!(secrets);
                    }
                    ToolOutcome::ok(message, result)
                }
                Err(e) => ToolOutcome::err(format!("invalid regex pattern: {e} (to search plain text, set fixed=true)"), json!({ "pattern": pattern })),
            }
        }
        "bash" => {
            if permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: bash is disabled");
            }
            let command = input["command"].as_str().unwrap_or("");
            let timeout = clamp_timeout(whole_number(&input["timeout"]));
            run_bash(command, cwd, Duration::from_secs(timeout))
        }
        "list_dir" => {
            let path = input["path"].as_str().unwrap_or("");
            let p = resolve(cwd, path);
            if p.is_file() {
                return ToolOutcome::err(
                    format!("path is a file, not a directory: {path} (use read_file)"),
                    json!({ "path": path, "isFile": true }),
                );
            }
            match std::fs::read_dir(&p) {
                Ok(entries) => {
                    // S-04: 폴더를 먼저, 이름순으로 — 폴더 이름은 `dirs` 에 따로 싣고(`entries` 는 예전처럼 이름 배열),
                    // 항목이 아주 많은 폴더가 한 응답으로 컨텍스트를 채우지 않게 상한을 둔다.
                    let mut listed: Vec<(bool, String)> = entries
                        .flatten()
                        .map(|e| {
                            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                            (is_dir, e.file_name().to_string_lossy().into_owned())
                        })
                        .collect();
                    listed.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
                    let total = listed.len();
                    let truncated = total > LIST_DIR_MAX_ENTRIES;
                    listed.truncate(LIST_DIR_MAX_ENTRIES);
                    let dirs: Vec<&String> = listed.iter().filter(|(d, _)| *d).map(|(_, n)| n).collect();
                    let names: Vec<&String> = listed.iter().map(|(_, n)| n).collect();
                    let message = if truncated {
                        format!("{total} entries (showing the first {LIST_DIR_MAX_ENTRIES}; folders first — narrow it with glob or a sub-folder path)")
                    } else {
                        format!("{total} entries")
                    };
                    ToolOutcome::ok(
                        message,
                        json!({ "path": path, "entries": names, "dirs": dirs, "total": total, "truncated": truncated }),
                    )
                }
                Err(e) => ToolOutcome::err(format!("list failed: {e}"), json!({ "path": path })),
            }
        }
        "todo_write" => {
            let items = match todo_items(input) {
                Ok(items) => items,
                Err(e) => return ToolOutcome::err(e, json!({})),
            };
            let dir = crate::storage::root(&cwd);
            if let Err(e) = std::fs::create_dir_all(&dir) {
                return ToolOutcome::err(format!("mkdir failed: {e}"), json!({}));
            }
            let raw = serde_json::to_string_pretty(&json!({
                "items": items,
                "updatedAt": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs().to_string())
                    .unwrap_or_default(),
            }))
            .unwrap_or_default();
            match crate::storage::atomic_write(&dir.join("todos.json"), raw.as_bytes()) {
                Ok(()) => ToolOutcome::ok(
                    format!("{} todo(s) saved", items.len()),
                    json!({ "count": items.len(), "items": items }),
                ),
                Err(e) => ToolOutcome::err(format!("write failed: {}", io_error_reason(&e)), json!({})),
            }
        }
        "ask_user_question" => {
            let question = input["question"].as_str().unwrap_or("");
            // A-05: a blank question would raise an empty card and wait for the full timeout.
            if question.trim().is_empty() {
                return ToolOutcome::err("question is required", json!({}));
            }
            ToolOutcome::ok("question prepared", json!({ "question": question }))
        }
        // LSP 도구 — 원본 `lspTools`(lsp.rs).
        "lsp_query" => {
            let r = crate::lsp::lsp_query(input, cwd);
            ToolOutcome {
                ok: r.ok,
                result: r.result,
                message: r.message,
                policy_denied: None,
                images: Vec::new(),
            }
        }
        "lsp_diagnostics" => match crate::lsp::lsp_diagnostics(input, cwd) {
            Ok(v) => ToolOutcome::ok("diagnostics ok", v),
            Err(e) => ToolOutcome::err(e, json!({})),
        },
        "lsp_goto_definition" => match crate::lsp::lsp_goto_definition(input, cwd) {
            Ok(v) => ToolOutcome::ok("definition ok", v),
            Err(e) => ToolOutcome::err(e, json!({})),
        },
        "lsp_find_references" => match crate::lsp::lsp_find_references(input, cwd) {
            Ok(v) => ToolOutcome::ok("references ok", v),
            Err(e) => ToolOutcome::err(e, json!({})),
        },
        "lsp_prepare_rename" => match crate::lsp::lsp_prepare_rename(input, cwd) {
            Ok(v) => ToolOutcome::ok("prepare rename ok", v),
            Err(e) => ToolOutcome::err(e, json!({})),
        },
        "lsp_rename" => {
            if permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: writes are disabled");
            }
            match crate::lsp::lsp_rename(input, cwd, None) {
                Ok(v) => ToolOutcome::ok("rename applied", v),
                Err(e) => ToolOutcome::err(e, json!({})),
            }
        }
        "lsp_symbols" => match crate::lsp::lsp_symbols(input, cwd) {
            Ok(v) => ToolOutcome::ok("symbols ok", v),
            Err(e) => ToolOutcome::err(e, json!({})),
        },
        // ast-grep 도구 — 원본 `astGrepTools`(ast_grep.rs).
        "ast_grep_search" => {
            let (ok, mut v) = crate::ast_grep::ast_grep_search(input, cwd);
            if !may_read_secrets(settings) {
                crate::ast_grep::withhold_secret_files(&mut v, input, cwd);
            }
            ToolOutcome {
                ok,
                result: v,
                message: if ok { "search ok".into() } else { "ast-grep search failed".into() },
                policy_denied: None,
                images: Vec::new(),
            }
        }
        "ast_grep_preview" => {
            let (ok, mut v) = crate::ast_grep::ast_grep_preview(input, cwd);
            if !may_read_secrets(settings) {
                crate::ast_grep::withhold_secret_files(&mut v, input, cwd);
            }
            ToolOutcome {
                ok,
                result: v,
                message: if ok { "preview ok".into() } else { "ast-grep preview failed".into() },
                policy_denied: None,
                images: Vec::new(),
            }
        }
        "ast_grep_replace" => {
            if permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: writes are disabled");
            }
            let (ok, v) = crate::ast_grep::ast_grep_replace(input, cwd);
            ToolOutcome {
                ok,
                result: v,
                message: if ok { "replace ok".into() } else { "ast-grep replace failed".into() },
                policy_denied: None,
                images: Vec::new(),
            }
        }
        // 통합 상태 도구 — 원본 `extraTools` 디스패치 (settings + secrets 조회).
        // ok 규칙도 원본 그대로: calendar_status/telegram_status/otel_status 는 configured,
        // oauth_status 는 configured||refresh_required, calendar_list_events 는 호출 성공.
        "calendar_status" | "calendar_list_events" | "telegram_status" | "otel_status" | "oauth_status" => {
            let ctx = integration_tool_context(cwd, settings);
            let v = match name {
                "calendar_status" => crate::p20_integrations::calendar_status_tool(input, &ctx),
                "calendar_list_events" => crate::p20_integrations::calendar_list_events_tool(input, &ctx),
                "telegram_status" => crate::p20_integrations::telegram_status_tool(input, &ctx),
                "otel_status" => crate::p20_integrations::otel_status_tool(input, &ctx),
                _ => crate::p20_integrations::oauth_status_tool(input, &ctx),
            };
            let state = v["state"].as_str().unwrap_or("");
            let ok = match name {
                "calendar_list_events" => state == "configured" && v.get("message").is_none(),
                "oauth_status" => state == "configured" || state == "refresh_required",
                _ => state == "configured",
            };
            let message = v
                .get("message")
                .and_then(|m| m.as_str())
                .map(String::from)
                .unwrap_or_else(|| format!("{name}: {state}"));
            ToolOutcome {
                ok,
                result: v,
                message,
                policy_denied: None,
                images: Vec::new(),
            }
        }
        // 웹 검색 — 원본 `runWebSearch`(provider 분기: duckduckgo/firecrawl). settings+secrets.
        "web_search" => {
            if settings.map(|s| !s.raw_bool("integrations.webSearch.enabled", true)).unwrap_or(false) {
                return ToolOutcome::err(
                    "web_search is disabled by setting (integrations.webSearch.enabled = false)",
                    json!({ "disabled": true }),
                );
            }
            let ctx = integration_tool_context(cwd, settings);
            let (ok, v) = crate::web_search::web_search_sync(input, &ctx.settings, ctx.secrets.as_deref());
            ToolOutcome {
                ok,
                result: v,
                message: if ok { "web search ok".into() } else { "web search failed".into() },
                policy_denied: None,
                images: Vec::new(),
            }
        }
        // 작업 위임 — 원본 `delegateTaskTool` + `SubagentRunner`(multiedit.rs).
        // SH-10(코드감사 2026-12-01): 이 분기는 포그라운드 위임에 취소 채널을 줄 수 없다
        // (`execute()`는 그걸 모른다) — `agent.rs`가 실제 `cancel_rx`를 쥔 채 이 이름을
        // 직접(이 디스패처를 거치지 않고) 부른다. 여기서는 그 경로가 없을 때를 위해
        // `None`으로 대신한다(동작은 이전과 같다).
        "delegate_task" => dispatch_delegate_task(input, cwd, settings, None),
        // 오피스 문서 — 원본 `officeTools`(office.rs).
        "excel_describe" | "excel_read" | "excel_create" | "excel_edit_cells"
        | "ppt_create" | "ppt_describe" | "ppt_read_text" => {
            let rel_p = input["path"].as_str().unwrap_or("");
            if matches!(name, "excel_create" | "excel_edit_cells" | "ppt_create") {
                if permission == PermissionMode::ReadOnly {
                    return ToolOutcome::denied("Permission denied by readOnly mode.");
                }
                if let Err(e) = crate::workspace_guard::validate_safe_write_path(rel_p) {
                    return ToolOutcome::err(e, json!({ "path": rel_p }));
                }
            }
            let path = cwd.join(rel_p);
            let r = match name {
                "excel_describe" => crate::office::excel_describe(&path),
                "excel_read" => crate::office::excel_read(
                    &path,
                    input["sheet"].as_str().unwrap_or(""),
                    input["range"].as_str().unwrap_or(""),
                ),
                "excel_create" => crate::office::excel_create(&path, &input["sheets"]),
                "excel_edit_cells" => crate::office::excel_edit_cells(
                    &path,
                    input["sheet"].as_str().unwrap_or(""),
                    &input["edits"],
                ),
                "ppt_create" => crate::office::ppt_create(&path, &input["slides"]),
                "ppt_describe" => crate::office::ppt_describe(&path),
                "ppt_read_text" => match crate::office::parse_slide_number(&input["slide"]) {
                    Ok(slide) => crate::office::ppt_read_text(&path, slide),
                    Err(e) => crate::office::OfficeResult::err(e),
                },
                _ => unreachable!("office tool"),
            };
            ToolOutcome {
                ok: r.ok,
                result: r.value,
                message: r.message,
                policy_denied: None,
                images: Vec::new(),
            }
        }
        // 컨텍스트 저장소 — 원본 `contextStore`(context_store.rs).
        "worker_task" => {
            let title = input["title"].as_str().unwrap_or("").trim();
            let prompt = input["prompt"].as_str().unwrap_or("").trim();
            // 제목이 없으면 목록.
            if title.is_empty() {
                let (ok, result, message) = crate::background::run_tool(name, input, cwd);
                return ToolOutcome { ok, result, message, policy_denied: None, images: Vec::new() };
            }
            // Q-18: 읽기 전용 모드는 새 작업을 만들지 않는다 (목록 조회는 위에서 이미 끝났다).
            if permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: starting a worker task is disabled");
            }
            if prompt.is_empty() {
                return ToolOutcome::err("worker_task requires a prompt with the title", json!({}));
            }
            // 만든 작업은 실행한다 — 기록만 남기면 "맡겼다"고 보이면서 아무것도 하지 않는다 (`BUG-010`).
            if delegate_runner().lock().unwrap_or_else(|e| e.into_inner()).is_none() && settings.is_none() {
                return ToolOutcome::err(
                    "worker_task requires engine settings (provider) to run a sub-agent",
                    json!({}),
                );
            }
            if let Some(why) = sandbox_refusal(cwd, settings) {
                return ToolOutcome::err(why, json!({}));
            }
            let agent = input["agent"].as_str().unwrap_or("executor").to_string();
            if let Some(refused) = unknown_agent_name("agent", &agent) {
                return refused;
            }
            let task_id = uuid::Uuid::new_v4().simple().to_string();
            let objective = crate::multiedit::SubagentRunner::build_objective(title, prompt, &[], &[], "");
            let unseen = unseen_changes_note(cwd);
            let shown = crate::agent_manager::ShownDelegation { name: title.to_string(), instruction: prompt.to_string(), background: true, images: 0 };
            match spawn_background_delegate(cwd, settings, title, &agent, &task_id, &objective, &[], &[], shown) {
                Ok(wid) => {
                    let mut value = json!({ "id": wid, "taskId": task_id, "agent": agent, "status": "running" });
                    if let Some(note) = unseen {
                        value["note"] = json!(note);
                    }
                    ToolOutcome::ok(format!("worker task started: {wid}"), value)
                }
                Err(msg) => ToolOutcome::err(msg, json!({ "agent": agent })),
            }
        }
        "worker_task_output" | "worker_task_stop" | "background_output" | "background_cancel" => {
            let id = input["id"].as_str().unwrap_or("");
            let mut note = None;
            if matches!(name, "worker_task_stop" | "background_cancel") {
                if permission == PermissionMode::ReadOnly {
                    return ToolOutcome::denied("readOnly mode: cancelling a background job is disabled");
                }
                if cancel_background_job(id) {
                    note = Some("it is saving what it did so far; background_output shows its last report and the branch with its unfinished changes, if any");
                } else if let Some(pid) = crate::background::WorkerTaskStore::load(cwd).running_elsewhere(id) {
                    // 중지 신호는 이 프로세스의 작업에만 간다 — 기록만 "중지" 로 바꾸면 도는 작업을 멈췄다고 말하는 것이 된다.
                    return ToolOutcome::err(
                        format!("task {id} was not cancelled: it is running in another Connect Code window or program (process {pid}). It can only be cancelled there."),
                        json!({ "id": id, "status": "running" }),
                    );
                }
            }
            let waited = name == "background_output" && {
                let limit = Duration::from_millis(BACKGROUND_OUTPUT_WAIT_MS.load(std::sync::atomic::Ordering::Relaxed));
                crate::background::wait_for_news(cwd, id, limit, || background_cancels().lock().is_ok_and(|map| map.contains_key(id)))
            };
            let (ok, mut result, message) = crate::background::run_tool(name, input, cwd);
            if waited {
                // 반복 판정이 이 표시를 본다(`ToolLoopGuard::forgive_waits`).
                result["waited"] = json!(true);
                if matches!(result["status"].as_str(), Some(crate::background::PENDING | crate::background::RUNNING)) {
                    note = Some("still running; call background_output again to keep waiting, or go on with other work");
                }
            }
            if ok && matches!(result["status"].as_str(), Some(crate::background::COMPLETED | crate::background::FAILED)) {
                finished_job_was_seen(id);
            }
            if let Some(note) = note.filter(|_| ok) {
                result["note"] = json!(note);
            }
            ToolOutcome { ok, result, message, policy_denied: None, images: Vec::new() }
        }
        "brain_write" | "brain_query" | "brain_read" => {
            if settings.is_some_and(|s| !second_brain_on(&s.raw)) {
                return ToolOutcome::denied("Second Brain is turned off (setting secondBrain.enabled), so note tools are unavailable and nothing was saved. Continue without them.");
            }
            if name == "brain_write" && permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: writes are disabled");
            }
            let (ok, result, message) = crate::brain::run_tool(name, input, cwd, settings);
            ToolOutcome { ok, result, message, policy_denied: None, images: Vec::new() }
        }
        "run_log_lookup" => {
            let (ok, result, message) = crate::run_history::run_tool(input, cwd);
            ToolOutcome { ok, result, message, policy_denied: None, images: Vec::new() }
        }
        "docx_create" | "docx_read" | "pdf_create" | "pdf_read" | "image_create" | "image_read" | "image_generate" => {
            if matches!(name, "docx_create" | "pdf_create" | "image_create" | "image_generate") {
                if permission == PermissionMode::ReadOnly {
                    return ToolOutcome::denied("Permission denied by readOnly mode.");
                }
                let rel_p = input["path"].as_str().unwrap_or("");
                if !rel_p.is_empty() {
                    if let Err(e) = crate::workspace_guard::validate_safe_write_path(rel_p) {
                        return ToolOutcome::err(e, json!({ "path": rel_p }));
                    }
                }
            }
            let r = crate::cowork::run_tool(name, input, cwd, None);
            ToolOutcome {
                ok: r.ok,
                result: r.value,
                message: r.message,
                policy_denied: None,
                images: Vec::new(),
            }
        }
        "context_search" | "context_restore" | "context_status" => {
            let (ok, v) = crate::context_store::run_tool(name, &input, cwd);
            let message = if ok {
                "context store ok".into()
            } else {
                v["error"].as_str().unwrap_or("context store failed").to_string()
            };
            ToolOutcome {
                ok,
                result: v,
                message,
                policy_denied: None,
                images: Vec::new(),
            }
        }
        "sandbox_probe" => {
            ToolOutcome::ok(
                "sandbox probe ok",
                json!({
                    "capabilities": ["fs", "shell", "network", "child_process"],
                    "restricted": false,
                    "tempDir": std::env::temp_dir().to_string_lossy().to_string(),
                }),
            )
        }
        "skill_mcp_list" | "skill_mcp_start" | "skill_mcp_stop" | "skill_mcp_call" => {
            if name == "skill_mcp_stop" && permission == PermissionMode::ReadOnly {
                return ToolOutcome::denied("readOnly mode: stopping a skill MCP server is disabled");
            }
            // G-04 (p5) — 원본 파이프라인: SKILL.md → SkillRecord.mcp → SkillIndex
            // → SkillMcpManager → 도구. 매니저는 원본처럼 생명주기 동안 살아있다.
            // 입력 키는 snake_case 로 정규화되므로 두 형태 다 읽는다.
            let skill = input["skill_name"]
                .as_str()
                .or_else(|| input["skillName"].as_str())
                .unwrap_or("");
            // 인덱스를 다시 조립해서 매니저에 반영 (원본: 매니저는 인덱스를 본다 — Claude Code 스킬 포함).
            let index = build_active_skill_index(cwd, settings);
            let mgr = crate::p15_mcp_skill::shared_manager();
            let mut mgr = mgr.lock().unwrap_or_else(|e| e.into_inner());
            // 원본: 매니저는 인덱스를 "본다" — lifecycles 는 생명주기 동안 살아있다.
            // 호출마다 인덱스를 다시 읽고 없는 것만 등록한다 (기존 running 보존).
            mgr.sync_from_index(&index);
            // 시작할 때는 지금 스킬 파일의 설정을 쓴다 — 승인한 내용과 실행하는 내용이 같아야 한다.
            if name == "skill_mcp_start" {
                if let Some(config) = index.list().iter().find(|r| r.name == skill).and_then(|r| r.model_mcp().cloned()) {
                    mgr.register(skill, config);
                }
            }
            match name {
                "skill_mcp_list" => {
                    let entries = mgr.list_all();
                    ToolOutcome::ok(
                        format!("skill mcp list ok — {} 서버", entries.len()),
                        json!({
                            // 원본 로그 계약: 명령줄·인자·URL 은 남기지 않는다 (transport 만).
                            // 8차 QA(M-RT-04B, 2026-12-04): running 서버는 도구 이름+설명(스키마
                            // 전체는 아님, 같은 절제)을 같이 보낸다 — 전엔 running 이어도 모델이
                            // skill_mcp_call 에 뭘 넘길 수 있는지 알 길이 없었다.
                            "servers": entries.iter().map(|e| json!({
                                "skillName": e.skill_name,
                                "mcpName": e.config.name,
                                "transport": e.config.transport,
                                "status": e.status,
                                "tools": e.tools,
                                // 지원하지 않아 무시한 `mcp:` 키(plan/16 SM-9) — 있을 때만 보인다.
                                "ignoredKeys": e.config.ignored_keys,
                            })).collect::<Vec<_>>(),
                            "total": entries.len(),
                        }),
                    )
                }
                "skill_mcp_start" => {
                    if skill.is_empty() {
                        return ToolOutcome::err("skillName is required", json!({}));
                    }
                    match mgr.start(skill, cwd) {
                        Ok(id) => ToolOutcome::ok(
                            format!("MCP server for '{skill}' started."),
                            // M-RT-04B: 시작 성공 결과에도 도구 목록을 실어 바로 skill_mcp_call 을
                            // 쓸 수 있게 한다.
                            json!({ "serverId": id, "tools": mgr.tools_for(skill) }),
                        ),
                        // 원본: 도구 결과는 content.reason 원문 (URL 뺀 요약을 traceStep 에 남긴다 —
                        // Rust 에는 traceStep 배선이 없어 여기선 원문만)."
                        Err(reason) => ToolOutcome::err(&reason, json!({ "reason": reason })),
                    }
                }
                "skill_mcp_call" => {
                    // 2026-12-04 신규 — explan/07-tools.md 의 원본엔 "call" 이 없었다(목록/시작/정지
                    // 3종만). 하지만 start 로 띄운 서버와 실제로 말을 섞을 길이 없으면 skill-mcp
                    // 생명주기 전체가 생명주기 추적만 하는 죽은 기능이라, 현재 구조(McpLifecycle/
                    // McpClient)에 맞춰 신규로 배선한다.
                    if skill.is_empty() {
                        return ToolOutcome::err("skillName is required", json!({}));
                    }
                    let tool_name = input["tool_name"]
                        .as_str()
                        .or_else(|| input["toolName"].as_str())
                        .unwrap_or("");
                    if tool_name.is_empty() {
                        return ToolOutcome::err("toolName is required", json!({}));
                    }
                    let args = input.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    match mgr.call(skill, tool_name, &args) {
                        Ok(result) => ToolOutcome::ok(
                            format!("MCP tool '{tool_name}' on '{skill}' called."),
                            json!({ "result": result }),
                        ),
                        Err(reason) => ToolOutcome::err(&reason, json!({ "reason": reason })),
                    }
                }
                _ => {
                    if skill.is_empty() {
                        return ToolOutcome::err("skillName is required", json!({}));
                    }
                    match mgr.stop(skill) {
                        Ok(()) => ToolOutcome::ok(
                            format!("MCP server for '{skill}' stopped."),
                            json!({ "ok": true }),
                        ),
                        Err(reason) => ToolOutcome::err(&reason, json!({ "reason": reason })),
                    }
                }
            }
        }
        "apply_agent_merge" => dispatch_apply_agent_merge_with_cancel(input, cwd, None, None),
        "skill_lookup" => {
            // 원본 `RuntimeSkillCatalog` 조립점: 스킬 경로(워크스페이스 + .connect-code/skills + settings.skills.paths)
            // → generated(promoted) → skills.disabled 필터 → 검색.
            let query = input["query"].as_str().unwrap_or("");
            let name = input["name"].as_str().unwrap_or("");
            let mut index = build_active_skill_index(cwd, settings);
            index.retain_model_invocable();
            let r = index.search_input(name, query, whole_number(&input["limit"]).map(|l| l as usize));
            ToolOutcome::ok(
                format!("skill lookup ok — {}", r["total"].as_u64().unwrap_or(0)),
                r,
            )
        }
        // 원본 `RegistryTools.ts::skill` — 활성 스킬 카탈로그 + 동봉 gstack 스킬.
        "skill" => {
            let action = input["action"].as_str().unwrap_or("list");
            let sname = input["name"].as_str().unwrap_or("");
            let mut index = build_active_skill_index(cwd, settings);
            index.retain_model_invocable();
            let gstack = crate::skill::GstackLoader::new(cwd).without(&disabled_skill_names(settings));
            if action == "list" {
                // 8차 QA(S-RT-03, 2026-12-04): `skill_tool(..., {action:"list"})`는 배열을
                // 그대로 돌려준다(`Value::Array`, 객체가 아니다) — `combined.get_mut("skills")`
                // 는 배열엔 문자열 키가 없어 항상 `None`이라, 매번 else 분기로 떨어져 Gstack
                // 스킬 목록 전체를 버리고 워크스페이스 스킬만 남겼다. 배열로 바로 합친다.
                let (_, gstack_result, _) = crate::skill::skill_tool(&gstack, input);
                let mut all: Vec<Value> = gstack_result.as_array().cloned().unwrap_or_default();
                all.extend(index.list().iter().map(|s| json!({ "name": s.name, "description": s.description, "path": s.path })));
                let count = all.len();
                ToolOutcome::ok(format!("{count} skill(s) available"), json!({ "skills": all }))
            } else if action == "read" && !sname.is_empty() {
                let r = index.search_input(sname, "", Some(1));
                // AG-03: 정확한 이름이 먼저다 — `search_input` 은 정확한 이름이 없으면 앞부분이 맞는 스킬을 돌려준다.
                let found = r["matches"][0]["name"].as_str();
                if found.is_some_and(|n| n.to_lowercase() == sname.to_lowercase()) {
                    ToolOutcome::ok(format!("loaded skill: {sname}"), r["matches"][0].clone())
                } else {
                    let (ok, result, message) = crate::skill::skill_tool(&gstack, input);
                    if ok {
                        ToolOutcome::ok(message, result)
                    } else if let Some(name) = found {
                        ToolOutcome::ok(format!("loaded skill: {name}"), r["matches"][0].clone())
                    } else {
                        ToolOutcome::err(message, result)
                    }
                }
            } else {
                let (ok, result, message) = crate::skill::skill_tool(&gstack, input);
                if ok {
                    ToolOutcome::ok(message, result)
                } else {
                    ToolOutcome::err(message, result)
                }
            }
        }
        other => ToolOutcome::err(format!("unknown tool: {other}"), json!({})),
    }
}

/// plan/04 §3.3: 스킬 인덱스 프로세스 캐시 — 설정·루트 디렉터리 및 SKILL.md 의 `stat` 지문이
/// 변하지 않았으면 7개 루트 재귀 탐색과 YAML 재파싱 없이 캐시된 `Arc<SkillIndex>` 를 반환한다.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SkillIndexCacheKey {
    cwd: PathBuf,
    settings_sig: String,
    stamps: Vec<(PathBuf, Option<u128>, u64)>,
}

const SKILL_INDEX_CACHE_CAP: usize = 8;

fn skill_index_cache() -> &'static std::sync::Mutex<Vec<(SkillIndexCacheKey, std::sync::Arc<crate::p11_runtime::SkillIndex>)>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<Vec<(SkillIndexCacheKey, std::sync::Arc<crate::p11_runtime::SkillIndex>)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn stat_stamp(path: &Path) -> (Option<u128>, u64) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos());
            (mtime, meta.len())
        }
        Err(_) => (None, 0),
    }
}

/// 스킬을 찾을 때 들어가지 않는 폴더 — 로더와 캐시 지문이 같은 목록을 써야 지문이 로더를 따라간다.
fn skips_skill_dir(path: &Path) -> bool {
    path.file_name().is_some_and(|n| matches!(n.to_string_lossy().as_ref(), ".git" | "target" | "node_modules"))
}

/// 디렉터리 자체의 `mtime` + 최대 depth 2 하위 디렉터리 및 `SKILL.md` 파일의 `stat` 지문을 모은다.
/// Windows NTFS 는 하위 파일 수정 시 상위 디렉터리 mtime 을 올리지 않으므로 `SKILL.md` stat 을 함께 본다.
fn collect_skill_root_stamps(root: &Path, depth: usize, out: &mut Vec<(PathBuf, Option<u128>, u64)>) {
    if !root.exists() {
        out.push((root.to_path_buf(), None, 0));
        return;
    }
    if root.is_file() {
        let (m, l) = stat_stamp(root);
        out.push((root.to_path_buf(), m, l));
        return;
    }
    let (m, _) = stat_stamp(root);
    let Ok(rd) = std::fs::read_dir(root) else {
        out.push((root.to_path_buf(), m, 0));
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    out.push((root.to_path_buf(), m, entries.len() as u64));
    // 로더가 링크·정션을 따라가므로 지문도 따라간다(순환은 depth 가 막는다). 매니페스트(.json)도 본다.
    for p in entries {
        if p.is_file() {
            let is_skill_md = p
                .file_name()
                .map(|n| {
                    let s = n.to_string_lossy().to_lowercase();
                    s.ends_with(".md") || s.ends_with(".json")
                })
                .unwrap_or(false);
            if is_skill_md {
                let (fm, fl) = stat_stamp(&p);
                out.push((p, fm, fl));
            }
        } else if p.is_dir() && depth < 6 && !skips_skill_dir(&p) {
            collect_skill_root_stamps(&p, depth + 1, out);
        }
    }
}

type SkillStamps = Vec<(PathBuf, Option<u128>, u64)>;

fn stamp_workspace_root_skills(cwd: &Path, stamps: &mut SkillStamps) {
    // cwd 직속 SKILL.md 및 `load_skills_directory(cwd)`가 스캔하는 1단계 하위 폴더의 SKILL.md 스탬프.
    if let Ok(rd) = std::fs::read_dir(cwd) {
        let mut top: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        top.sort();
        let (cm, _) = stat_stamp(cwd);
        stamps.push((cwd.to_path_buf(), cm, top.len() as u64));
        for p in top {
            if p.is_file()
                && p.file_name()
                    .map(|n| n.to_string_lossy().eq_ignore_ascii_case("SKILL.md"))
                    .unwrap_or(false)
            {
                let (fm, fl) = stat_stamp(&p);
                stamps.push((p, fm, fl));
            } else if p.is_dir() {
                let sub_skill = p.join("SKILL.md");
                if sub_skill.is_file() {
                    let (fm, fl) = stat_stamp(&sub_skill);
                    stamps.push((sub_skill, fm, fl));
                }
            }
        }
    }
}

fn stamp_generated_skills(cwd: &Path, stamps: &mut SkillStamps) {
    // GeneratedSkillStore::load 실제 경로: `.connect-code/skills-generated/index.json`
    let gen_index = crate::storage::root(&cwd).join("skills-generated").join("index.json");
    let (gm, gl) = stat_stamp(&gen_index);
    stamps.push((gen_index, gm, gl));
}

/// 애드온·플러그인 — 공용 폴더와 등록 목록(`claude-addons.json`), 등록한 바깥 경로.
fn stamp_addon_sources(cwd: &Path, stamps: &mut Vec<(PathBuf, Option<u128>, u64)>) {
    let shared = crate::storage::settings_root(cwd);
    collect_skill_root_stamps(&shared.join("addons"), 0, stamps);
    collect_skill_root_stamps(&shared.join("plugins"), 0, stamps);
    let registry = crate::claude_compat::registry_file_path(cwd);
    let (mtime, len) = stat_stamp(&registry);
    stamps.push((registry, mtime, len));
    for entry in crate::claude_compat::load_registry(cwd).entries {
        collect_skill_root_stamps(&resolve(cwd, &entry.path), 0, stamps);
    }
}

fn stamp_installed_plugin_roots(user_plugins: &Path, stamps: &mut SkillStamps) {
    let installed_json = user_plugins.join("installed_plugins.json");
    let Ok(raw) = std::fs::read_to_string(&installed_json) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
        return;
    };
    let Some(plugins_map) = val.get("plugins").and_then(|v| v.as_object()) else {
        return;
    };
    let mut keys: Vec<&String> = plugins_map.keys().collect();
    keys.sort();
    for k in keys {
        let Some(arr) = plugins_map.get(k).and_then(|v| v.as_array()) else {
            continue;
        };
        for item in arr {
            if let Some(ip) = item.get("installPath").and_then(|v| v.as_str()) {
                if !ip.is_empty() {
                    collect_skill_root_stamps(Path::new(ip), 0, stamps);
                }
            }
        }
    }
}

fn stamp_claude_skill_sources(cwd: &Path, home_opt: Option<&Path>, stamps: &mut SkillStamps) {
    collect_skill_root_stamps(&cwd.join(".claude").join("skills"), 0, stamps);
    collect_skill_root_stamps(&cwd.join(".claude").join("plugins"), 0, stamps);
    collect_skill_root_stamps(&cwd.join(".claude-plugin"), 0, stamps);
    for cfg_file in [
        cwd.join(".claude").join("settings.json"),
        cwd.join(".claude").join("settings.local.json"),
    ] {
        let (m, l) = stat_stamp(&cfg_file);
        stamps.push((cfg_file, m, l));
    }
    if let Some(home) = home_opt {
        collect_skill_root_stamps(&home.join(".claude").join("skills"), 0, stamps);
        let user_plugins = home.join(".claude").join("plugins");
        collect_skill_root_stamps(&user_plugins, 0, stamps);
        stamp_installed_plugin_roots(&user_plugins, stamps);
        let home_settings = home.join(".claude").join("settings.json");
        let (m, l) = stat_stamp(&home_settings);
        stamps.push((home_settings, m, l));
    }
}

fn compute_skill_index_cache_key(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
) -> SkillIndexCacheKey {
    let mut stamps = Vec::new();
    stamp_workspace_root_skills(cwd, &mut stamps);
    collect_skill_root_stamps(&crate::storage::settings_root(&cwd).join("skills"), 0, &mut stamps);
    stamp_generated_skills(cwd, &mut stamps);
    let include_global = settings.is_some_and(|s| crate::claude_compat::auto_load_global_claude_plugins(&s.raw));
    let home_opt = if include_global {
        crate::claude_compat::user_home_dir()
    } else {
        None
    };
    stamp_claude_skill_sources(cwd, home_opt.as_deref(), &mut stamps);
    stamp_addon_sources(cwd, &mut stamps);

    if let Some(s) = settings {
        if let Some(paths) = s.raw.get("skills").and_then(|sk| sk.get("paths")).and_then(|a| a.as_array()) {
            for p in paths.iter().filter_map(|v| v.as_str()) {
                collect_skill_root_stamps(&resolve(cwd, p), 0, &mut stamps);
            }
        }
        if let Some(ppaths) = s.raw.pointer("/integrations/plugins/paths").and_then(|a| a.as_array()) {
            for p in ppaths.iter().filter_map(|v| v.as_str()) {
                collect_skill_root_stamps(&resolve(cwd, p), 0, &mut stamps);
            }
        }
    }
    let bundled_root = crate::bundled_skills::root(settings);
    if let Some(ref br) = bundled_root {
        collect_skill_root_stamps(br, 0, &mut stamps);
    }
    let settings_sig = format!(
        "skills={}|plugins={}|claude={}|bundled={:?}|env_b={:?}|env_d={:?}",
        settings.and_then(|s| s.raw.get("skills")).map(|v| v.to_string()).unwrap_or_default(),
        settings.and_then(|s| s.raw.pointer("/integrations/plugins")).map(|v| v.to_string()).unwrap_or_default(),
        settings.and_then(|s| s.raw.pointer("/integrations/claudeCompat")).map(|v| v.to_string()).unwrap_or_default(),
        bundled_root,
        std::env::var("CONNECT_CODE_BUNDLED_SKILLS").ok(),
        std::env::var("CONNECT_CODE_DATA_DIR").ok(),
    );
    SkillIndexCacheKey {
        cwd: cwd.to_path_buf(),
        settings_sig,
        stamps,
    }
}

/// 캐시된 활성 스킬 인덱스(`Arc<SkillIndex>`)를 반환한다.
pub fn build_active_skill_index_cached(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
) -> std::sync::Arc<crate::p11_runtime::SkillIndex> {
    let key = compute_skill_index_cache_key(cwd, settings);
    if let Ok(cache) = skill_index_cache().lock() {
        if let Some((_, idx)) = cache.iter().find(|(k, _)| k == &key) {
            return std::sync::Arc::clone(idx);
        }
    }
    let built = std::sync::Arc::new(build_active_skill_index_uncached(cwd, settings));
    if let Ok(mut cache) = skill_index_cache().lock() {
        if let Some(pos) = cache.iter().position(|(k, _)| k.cwd == key.cwd && k.settings_sig == key.settings_sig) {
            cache.remove(pos);
        }
        while cache.len() >= SKILL_INDEX_CACHE_CAP {
            cache.remove(0);
        }
        cache.push((key, std::sync::Arc::clone(&built)));
    }
    built
}

/// 프로세스 내 스킬 인덱스 캐시를 즉시 무효화한다(데스크톱 스킬 편집·생성·삭제 직후 호출).
pub fn invalidate_skill_index_cache() {
    if let Ok(mut cache) = skill_index_cache().lock() {
        cache.clear();
    }
}

/// plan/07 §3.2: 데스크톱 `skills_view()`가 엔진과 동일한 `SkillIndexCache` + `parse_skill`
/// 캐시를 공유하도록 모든(비활성 포함) 스킬 목록을 캐시 조회한다.
pub fn build_desktop_skills_index_cached(
    cwd: &Path,
    cfg: &Value,
    include_bundled: bool,
    claude_home: Option<&Path>,
) -> std::sync::Arc<crate::p11_runtime::SkillIndex> {
    let mut stamps = Vec::new();
    stamp_workspace_root_skills(cwd, &mut stamps);
    stamp_generated_skills(cwd, &mut stamps);
    collect_skill_root_stamps(&crate::storage::settings_root(&cwd).join("skills"), 0, &mut stamps);
    if let Some(paths) = cfg.get("skills").and_then(|sk| sk.get("paths")).and_then(|a| a.as_array()) {
        for p in paths.iter().filter_map(|v| v.as_str()) {
            collect_skill_root_stamps(&resolve(cwd, p), 0, &mut stamps);
        }
    }
    for p in crate::claude_compat::active_plugin_paths(cwd, cfg) {
        collect_skill_root_stamps(&p, 0, &mut stamps);
    }
    let claude_compat_skills_on = cfg.pointer("/integrations/claudeCompat/enabled").and_then(|v| v.as_bool()).unwrap_or(true)
        && cfg.pointer("/integrations/claudeCompat/loadSkills").and_then(|v| v.as_bool()).unwrap_or(true);
    let include_global = crate::claude_compat::auto_load_global_claude_plugins(cfg);
    if claude_compat_skills_on {
        stamp_addon_sources(cwd, &mut stamps);
        let home_opt = if include_global {
            claude_home.map(PathBuf::from).or_else(crate::claude_compat::user_home_dir)
        } else {
            None
        };
        stamp_claude_skill_sources(cwd, home_opt.as_deref(), &mut stamps);
    }
    let bundled_root = if include_bundled && cfg.pointer("/skills/bundled").and_then(|v| v.as_bool()) != Some(false) {
        crate::bundled_skills::root(None)
    } else {
        None
    };
    if let Some(ref br) = bundled_root {
        collect_skill_root_stamps(br, 0, &mut stamps);
    }
    let settings_sig = format!(
        "desktop_view|skills={}|plugins={}|claude={}|bundled={:?}|chome={:?}",
        cfg.get("skills").and_then(|s| s.get("paths")).map(|v| v.to_string()).unwrap_or_default(),
        cfg.pointer("/integrations/plugins").map(|v| v.to_string()).unwrap_or_default(),
        cfg.pointer("/integrations/claudeCompat").map(|v| v.to_string()).unwrap_or_default(),
        bundled_root,
        claude_home,
    );
    let key = SkillIndexCacheKey {
        cwd: cwd.to_path_buf(),
        settings_sig,
        stamps,
    };
    if let Ok(cache) = skill_index_cache().lock() {
        if let Some((_, idx)) = cache.iter().find(|(k, _)| k == &key) {
            return std::sync::Arc::clone(idx);
        }
    }

    let mut index = crate::p11_runtime::SkillIndex::new();
    let mut seen_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    fn add_file_for_view(
        pb: &Path,
        seen_paths: &mut std::collections::HashSet<String>,
        idx: &mut crate::p11_runtime::SkillIndex,
    ) {
        let canon = std::fs::canonicalize(pb)
            .unwrap_or_else(|_| pb.to_path_buf())
            .to_string_lossy()
            .to_lowercase();
        if !seen_paths.insert(canon) {
            return;
        }
        if let Ok(raw) = crate::p11_runtime::read_skill_text(pb) {
            if let Some(rec) = crate::p11_runtime::parse_skill(&raw, &pb.to_string_lossy()) {
                idx.add(rec);
            }
        }
    }
    fn collect_dir_for_view(
        dir: &Path,
        depth: usize,
        seen_paths: &mut std::collections::HashSet<String>,
        idx: &mut crate::p11_runtime::SkillIndex,
    ) {
        if depth > 3 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case("SKILL.md"))
                    .unwrap_or(false)
            {
                add_file_for_view(&p, seen_paths, idx);
            } else if p.is_dir() && !skips_skill_dir(&p) {
                collect_dir_for_view(&p, depth + 1, seen_paths, idx);
            }
        }
    }

    // 엔진 목록과 같게 — 작업 폴더의 `SKILL.md`(바로 아래 한 단계까지)도 보인다.
    if let Ok(entries) = std::fs::read_dir(cwd) {
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            let file = if path.is_dir() { path.join("SKILL.md") } else { path };
            if file.is_file() && is_skill_md(&file) {
                add_file_for_view(&file, &mut seen_paths, &mut index);
            }
        }
    }
    let mut roots: Vec<PathBuf> = vec![crate::storage::settings_root(&cwd).join("skills")];
    if let Some(paths) = cfg.get("skills").and_then(|sk| sk.get("paths")).and_then(|a| a.as_array()) {
        for p in paths.iter().filter_map(|v| v.as_str()) {
            roots.push(resolve(cwd, p));
        }
    }
    {
        let resolved_paths = crate::claude_compat::active_plugin_paths(cwd, cfg);
        if !resolved_paths.is_empty() {
            let mut loader = crate::plugin::PluginLoader::new();
            for plugin in loader.load(&resolved_paths).loaded {
                if !plugin.skill_paths.is_empty() {
                    for sp in plugin.skill_paths {
                        roots.push(PathBuf::from(sp));
                    }
                } else if let Some(root) = plugin.root_directory {
                    roots.push(Path::new(&root).join("skills"));
                }
            }
        }
    }
    for root in roots {
        if root.is_file() {
            add_file_for_view(&root, &mut seen_paths, &mut index);
        } else if root.is_dir() {
            collect_dir_for_view(&root, 0, &mut seen_paths, &mut index);
        }
    }
    index.add_promoted_generated(cwd);
    if claude_compat_skills_on {
        let mut existing_names: std::collections::HashSet<String> = index
            .list()
            .iter()
            .map(|r| r.name.trim().to_lowercase())
            .filter(|n| !n.is_empty())
            .collect();
        let scope = crate::claude_compat::Scope { global_home: include_global, plugins: crate::claude_compat::plugins_enabled(cfg) };
        for rec in crate::claude_compat::discover_claude_skills_scoped(cwd, claude_home, scope) {
            let p = PathBuf::from(&rec.path);
            let canon = std::fs::canonicalize(&p)
                .unwrap_or(p)
                .to_string_lossy()
                .to_lowercase();
            let key = rec.name.trim().to_lowercase();
            if seen_paths.insert(canon) && (key.is_empty() || existing_names.insert(key)) {
                index.add(rec);
            }
        }
    }
    if let Some(ref br) = bundled_root {
        let known: std::collections::HashSet<String> = index
            .list()
            .iter()
            .map(|r| r.name.trim().to_lowercase())
            .collect();
        let mut bundled_idx = crate::p11_runtime::SkillIndex::new();
        collect_dir_for_view(br, 0, &mut seen_paths, &mut bundled_idx);
        for rec in bundled_idx.list() {
            if !known.contains(&rec.name.trim().to_lowercase()) {
                index.add(rec.clone());
            }
        }
    }

    let built = std::sync::Arc::new(index);
    if let Ok(mut cache) = skill_index_cache().lock() {
        if let Some(pos) = cache.iter().position(|(k, _)| k.cwd == key.cwd && k.settings_sig == key.settings_sig) {
            cache.remove(pos);
        }
        while cache.len() >= SKILL_INDEX_CACHE_CAP {
            cache.remove(0);
        }
        cache.push((key, std::sync::Arc::clone(&built)));
    }
    built
}

/// plan/02 §3 B.1: 2 MiB 초과 대용량 파일의 `offset`/`limit` 구간을 전체 메모리 적재 없이
/// `BufReader` 단일 패스로 읽어 반환한다. UTF-16 BOM 이 감지되면 `None` 을 돌려 기존 디코더로 폴백한다.
/// UTF-8 인지 ANSI 코드 페이지인지는 끝까지 읽은 뒤 `decode_file_with_meta` 와 같은 기준으로 정한다.
#[allow(clippy::too_many_arguments)]
fn try_read_file_streaming_slice(
    p: &Path,
    path: &str,
    offset: usize,
    limit: Option<usize>,
    file_len: u64,
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
    index_read_file_inline: bool,
) -> Option<ToolOutcome> {
    use sha2::Digest;
    use std::io::{BufRead, Read};

    let mut file = std::fs::File::open(p).ok()?;
    let mut head = [0u8; 4];
    let n = file.read(&mut head).ok()?;
    // UTF-16 LE/BE BOM 감지 시 기존 decode_file_with_meta 경로로 폴백
    if n >= 2 && ((head[0] == 0xFF && head[1] == 0xFE) || (head[0] == 0xFE && head[1] == 0xFF)) {
        return None;
    }
    let has_utf8_bom = n >= 3 && head[0] == 0xEF && head[1] == 0xBB && head[2] == 0xBF;

    // 처음으로 되감고 단일 패스로 라인 스킵/수집 + (10MiB 이하일 때만) SHA-256 계산
    let file = std::fs::File::open(p).ok()?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let context_store_on = settings
        .map(|s| {
            s.raw
                .get("contextStore")
                .and_then(|c| c.get("enabled"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        })
        .unwrap_or(false);
    let mut hasher = if context_store_on && file_len <= 10 * 1024 * 1024 {
        Some(sha2::Sha256::new())
    } else {
        None
    };

    let start_idx = offset.saturating_sub(1);
    let end_idx = limit.map(|l| start_idx.saturating_add(l));
    let mut total_lines: usize = 0;
    let mut window: Vec<Vec<u8>> = Vec::new();
    let mut saw_crlf = false;
    let mut saw_lf = false;
    let mut evidence = (0usize, 0usize);
    let mut fits_ansi = !has_utf8_bom;
    let mut raw_buf: Vec<u8> = Vec::with_capacity(4096);

    loop {
        raw_buf.clear();
        let read_n = match reader.read_until(b'\n', &mut raw_buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Some(ToolOutcome::err(format!("read failed: {e}"), json!({ "path": path }))),
        };
        if let Some(ref mut h) = hasher {
            h.update(&raw_buf[..read_n]);
        }
        let mut slice = &raw_buf[..read_n];
        if total_lines == 0 && has_utf8_bom && slice.len() >= 3 {
            slice = &slice[3..];
        }
        if slice.ends_with(b"\r\n") {
            saw_crlf = true;
            slice = &slice[..slice.len() - 2];
        } else if slice.ends_with(b"\n") {
            saw_lf = true;
            slice = &slice[..slice.len() - 1];
        }
        if !slice.is_ascii() {
            let (good, broken) = utf8_evidence(slice);
            evidence = (evidence.0 + good, evidence.1 + broken);
            fits_ansi = fits_ansi && !decode_acp_bytes(slice).1;
        }
        let in_window = total_lines >= start_idx && end_idx.map(|e| total_lines < e).unwrap_or(true);
        if in_window {
            window.push(slice.to_vec());
        }
        total_lines += 1;
    }

    let encoding = if has_utf8_bom {
        FileEncoding::Utf8Bom
    } else if evidence.1 == 0 || is_damaged_utf8(evidence, fits_ansi) {
        FileEncoding::Utf8
    } else {
        FileEncoding::AnsiCodePage
    };
    let mut lossy = false;
    let collected: Vec<String> = window
        .into_iter()
        .map(|line| {
            if encoding == FileEncoding::AnsiCodePage {
                let (text, line_lossy) = decode_acp_bytes(&line);
                lossy |= line_lossy;
                return text;
            }
            String::from_utf8(line).unwrap_or_else(|e| {
                lossy = true;
                String::from_utf8_lossy(e.as_bytes()).into_owned()
            })
        })
        .collect();

    let line_ending = if saw_crlf && !saw_lf { "crlf" } else { "lf" };
    let actual_end = start_idx + collected.len();
    let truncated = actual_end < total_lines;
    let next_offset: Value = if truncated { json!(actual_end + 1) } else { Value::Null };
    let content = collected.join("\n");
    let fp = hasher.map(|h| format!("sha256:{:x}", h.finalize()));

    let mut res = json!({
        "path": path,
        "content": content,
        "totalLines": total_lines,
        "truncated": truncated,
        "nextOffset": next_offset,
        "encoding": encoding.as_str(),
        "lineEnding": line_ending,
        "lossy": lossy,
    });
    if lossy {
        res["warning"] = json!(damage_warning(path, &content, encoding, start_idx + 1));
    }
    if let Some(ref fp_hex) = fp {
        res["fingerprint"] = json!(fp_hex);
    }
    let msg = if lossy {
        format!("read {} of {} lines (warning: lossy decode)", collected.len(), total_lines)
    } else {
        format!("read {} of {} lines", collected.len(), total_lines)
    };
    let outcome = ToolOutcome::ok(msg, res);
    if index_read_file_inline && crate::context_store::keeps_file_facts(cwd) {
        if let Some(fp_hex) = fp {
            if let Ok(store) = crate::context_store::ContextStore::open(cwd) {
                let _ = store.store_file_fact(path, &fp_hex, &content);
            }
        }
    }
    Some(outcome)
}

/// plan/01 §3.3: `apply_agent_merge` 실행기 — `spawn_blocking` 워커에서 호출되며 `cancel_rx` 가
/// 켜지면 최대 20초 백그라운드 위임 대기 루프를 즉시 탈출한다.
/// 병합할 작업 id. 스키마가 알리는 이름은 `taskIds` 다. `task_ids` 도 받는다.
fn merge_task_ids(input: &Value) -> Vec<String> {
    input["taskIds"]
        .as_array()
        .or_else(|| input["task_ids"].as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(resolve_task_id)).collect())
        .unwrap_or_default()
}

/// 작업 브랜치가 바꾸는 것 중 확인이 필요한 것.
#[derive(Default)]
struct BranchRisks {
    /// 민감한 이름의 파일.
    sensitive: Vec<String>,
    /// 지우는 파일.
    deleted: Vec<String>,
    /// 이름으로는 알 수 없는 것 — 심볼릭 링크, 내용을 읽지 못한 브랜치.
    opaque: Vec<String>,
}

impl BranchRisks {
    fn is_empty(&self) -> bool {
        self.sensitive.is_empty() && self.deleted.is_empty() && self.opaque.is_empty()
    }
}

fn agent_branch_risks(cwd: &Path, task_id: &str) -> BranchRisks {
    let branch = format!("connect-medit/{task_id}");
    let range = format!("HEAD...{branch}");
    let out = crate::safe_git::output_within(
        crate::safe_git::SafeGit::new(cwd).command().args(["diff", "--raw", "--no-renames", "-z", range.as_str()]),
        crate::safe_git::GIT_QUICK_TIMEOUT,
    );
    let mut risks = BranchRisks::default();
    let Some(out) = out.ok().filter(|o| o.status.success()) else {
        // 바뀌는 내용을 읽지 못한 브랜치가 병합될 수 있으면 "위험 없음" 으로 보지 않는다(확인을 받는다).
        if crate::p13_merge::is_git_repo_in(cwd)
            && matches!(crate::p13_merge::branch_state(cwd, &branch), crate::p13_merge::BranchState::Open(_) | crate::p13_merge::BranchState::Unknown)
        {
            risks.opaque.push(format!("(could not inspect {branch})"));
        }
        return risks;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split('\0');
    // 항목 = ":<옛 모드> <새 모드> <옛 id> <새 id> <상태>" 다음에 경로.
    while let (Some(meta), Some(file)) = (parts.next(), parts.next()) {
        let mut cols = meta.split(' ');
        let new_mode = cols.nth(1).unwrap_or("");
        if cols.last() == Some("D") {
            risks.deleted.push(file.to_string());
        }
        // 심볼릭 링크(120000)는 작업공간 밖을 가리킬 수 있다.
        if new_mode == "120000" {
            risks.opaque.push(file.to_string());
        }
        if crate::permissions::is_sensitive_write_target(&json!({ "path": file }), cwd) {
            risks.sensitive.push(file.to_string());
        }
    }
    risks
}

/// 지금 "completed" 인 위임 작업 — 승인을 묻기 직전에 찍어 두면, 승인을 기다리는 동안 끝난 작업을 가려낼 수 있다.
pub fn completed_agent_task_ids(cwd: &Path) -> Vec<String> {
    crate::p18_compact::ParallelAgentTaskStore::load(cwd)
        .list()
        .iter()
        .filter(|t| t.status == "completed")
        .map(|t| t.id.clone())
        .collect()
}

/// 작업 폴더(상태 폴더)별로, 지금 지시가 시작될 때 이미 있던 위임 작업.
static OLDER_TASKS: std::sync::Mutex<Vec<(PathBuf, std::collections::HashSet<String>)>> = std::sync::Mutex::new(Vec::new());

/// 49차 BUG-026: 지시가 시작될 때 부른다 — `all:true` 가 앞 지시가 남긴 작업을 말없이 합치거나 그것에 걸려 늘 거절되지 않게 한다.
pub(crate) fn note_prompt_start(cwd: &Path) {
    let mut ids: std::collections::HashSet<String> =
        crate::p18_compact::ParallelAgentTaskStore::load(cwd).list().iter().map(|t| t.id.clone()).collect();
    ids.extend(background_task_ids().lock().unwrap_or_else(|e| e.into_inner()).keys().cloned());
    let key = crate::storage::root(cwd);
    let mut older = OLDER_TASKS.lock().unwrap_or_else(|e| e.into_inner());
    older.retain(|(k, _)| k != &key);
    older.push((key, ids));
}

fn older_tasks(cwd: &Path) -> std::collections::HashSet<String> {
    let key = crate::storage::root(cwd);
    let older = OLDER_TASKS.lock().unwrap_or_else(|e| e.into_inner());
    older.iter().find(|(k, _)| k == &key).map(|(_, ids)| ids.clone()).unwrap_or_default()
}

/// 기록에 있는 위임 작업의 id.
pub fn agent_task_ids(cwd: &Path) -> std::collections::HashSet<String> {
    crate::p18_compact::ParallelAgentTaskStore::load(cwd).list().iter().map(|t| t.id.clone()).collect()
}

/// 하위 에이전트가 바꿨지만 작업 폴더에 들어오지 않은 것 — 어느 브랜치 · 폴더에 있는지 사용자에게 알린다.
/// `known`(이미 있었거나 알린 작업)에 없는 작업만 보고, 본 것은 `known` 에 넣는다.
pub fn unmerged_agent_work_notice(cwd: &Path, known: &mut std::collections::HashSet<String>) -> Option<String> {
    let worktrees = crate::storage::root(cwd).join("worktrees");
    let (mut lines, mut on_branch, mut stashed) = (Vec::new(), false, false);
    for t in crate::p18_compact::ParallelAgentTaskStore::load(cwd).list() {
        if !known.insert(t.id.clone()) {
            continue;
        }
        for name in t.left_elsewhere.iter().filter(|name| !is_taken_over(cwd, name)) {
            let stash = name.starts_with(crate::multiedit::STASH);
            *(if stash { &mut stashed } else { &mut on_branch }) = true;
            lines.push(format!("- {name}"));
        }
        if t.status == "merged" {
            continue;
        }
        let unfinished = if t.status == "completed" { String::new() } else { crate::i18n::tr(" (끝내지 못한 작업)", " (unfinished)") };
        let (branch, dir) = (format!("connect-medit/{}", t.id), worktrees.join(&t.id));
        if !t.changed_paths.is_empty() {
            use crate::p13_merge::BranchState::{Open, Unknown};
            if matches!(crate::p13_merge::branch_state(cwd, &branch), Open(_) | Unknown) {
                on_branch = true;
                lines.push(format!("- {branch}: {}{unfinished}", crate::multiedit::short_list(&t.changed_paths, 5)));
            }
        } else if non_git_worktree_has_files(&dir) && (t.status != "completed" || !dir.join(".git").exists()) {
            lines.push(format!("- {}{unfinished}", dir.display()));
        }
    }
    if lines.is_empty() {
        return None;
    }
    let mut message = crate::i18n::tr(
        "하위 에이전트가 바꾼 것이 작업 폴더에 들어오지 않고 아래에 남아 있습니다.",
        "Changes made by sub-agents are not in the workspace. They are kept here:",
    );
    message.push_str(&format!("\n{}", lines.join("\n")));
    if on_branch {
        message.push_str(&crate::i18n::tr(
            "\n`git diff HEAD...<브랜치>` 로 보고 `git merge <브랜치>` 로 합칠 수 있습니다. 합쳐 달라고 요청해도 됩니다.",
            "\nLook at a branch with `git diff HEAD...<branch>` and merge it with `git merge <branch>`, or ask for it to be merged.",
        ));
    }
    if stashed {
        message.push_str(&crate::i18n::tr(
            "\nstash 는 `git stash show -p -u <번호>` 로 보고 `git stash apply <번호>` 로 가져옵니다.",
            "\nLook at a stash with `git stash show -p -u <id>` and take it with `git stash apply <id>`.",
        ));
    }
    Some(message)
}

/// 하위 에이전트가 따로 남긴 것(`left_elsewhere`)이 이미 작업 폴더의 브랜치에 들어왔거나 없어졌는가. git 이 답하지 않으면 아니다.
fn is_taken_over(cwd: &Path, name: &str) -> bool {
    let git = |args: &[&str]| {
        crate::safe_git::output_within(crate::safe_git::SafeGit::new(cwd).command().args(args), crate::safe_git::GIT_QUICK_TIMEOUT).ok()
    };
    match name.strip_prefix(crate::multiedit::STASH) {
        Some(id) => git(&["stash", "list", "--format=%H"])
            .is_some_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).lines().any(|line| line.starts_with(id))),
        // 1 은 "들어 있지 않다" 다. 없는 이름은 128 이다.
        None => git(&["merge-base", "--is-ancestor", name, "HEAD"]).is_some_and(|o| o.status.code() != Some(1)),
    }
}

/// 아직 끝을 기록하지 않은 하위 에이전트의 폴더(`since` 뒤에 만들었고 비어 있지 않은 것) — 지금 일하고 있거나, 엔진이
/// 강제로 끝났다.
pub fn unrecorded_agent_folders(cwd: &Path, since: std::time::SystemTime) -> Vec<PathBuf> {
    let known = agent_task_ids(cwd);
    let Ok(folders) = std::fs::read_dir(crate::storage::root(cwd).join("worktrees")) else { return Vec::new() };
    folders
        .flatten()
        .filter(|e| !known.contains(&*e.file_name().to_string_lossy()))
        .filter(|e| e.metadata().is_ok_and(|m| m.is_dir() && m.created().is_ok_and(|at| at >= since)))
        .map(|e| e.path())
        .filter(|dir| non_git_worktree_has_files(dir))
        .collect()
}

/// 엔진이 강제로 끝나 기록되지 못한 하위 에이전트의 작업 — 하던 일이 커밋되지 않은 채 그 폴더에 있다.
pub fn cut_off_agent_work_notice(cwd: &Path, since: std::time::SystemTime) -> Option<String> {
    let left: Vec<String> =
        unrecorded_agent_folders(cwd, since).iter().filter(|dir| !is_untouched_checkout(dir)).map(|dir| format!("- {}", dir.display())).collect();
    (!left.is_empty()).then(|| {
        format!(
            "{}\n{}",
            crate::i18n::tr(
                "하위 에이전트가 일을 끝내기 전에 실행이 멈춰, 하던 작업이 병합되지 않고 아래 폴더에 남아 있습니다.",
                "The run ended before the sub-agents finished, so their unfinished work was not merged. It is kept in:",
            ),
            left.join("\n")
        )
    })
}

/// 하위 에이전트가 아무것도 바꾸지 않은 git 워크트리인가(읽기만 하는 에이전트, 아직 쓰기 전에 끊긴 것). git 이 답하지
/// 않으면 아니다 — 있는 작업을 말하지 않는 것보다 낫다.
fn is_untouched_checkout(dir: &Path) -> bool {
    if !dir.join(".git").exists() {
        return false;
    }
    let lines = |args: &[&str]| {
        crate::safe_git::output_within(crate::safe_git::SafeGit::new(dir).command().args(args), crate::safe_git::GIT_QUICK_TIMEOUT)
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).lines().filter(|line| !line.trim().is_empty()).count())
    };
    // 만들 때 HEAD 기록에 까닭이 적힌 줄은 하나뿐이다(git 에 따라 빈 줄이 하나 더 있다). 커밋·브랜치 바꾸기·stash 는 줄을
    // 더한다. 기록을 남기지 않는 설정이면 알 수 없다.
    lines(&["status", "--porcelain", "-uall", "--ignored"]) == Some(0)
        && lines(&["reflog", "--format=%H", "HEAD"]).is_some_and(|n| n > 0)
        && lines(&["reflog", "--format=%gs", "HEAD"]).is_some_and(|n| n <= 1)
}

/// 병합 대상인가 — 이름을 댄 작업이거나, `all` 일 때 이번 지시의 작업.
fn merge_selects(id: &str, ids: &[String], all: bool, older: &std::collections::HashSet<String>) -> bool {
    ids.iter().any(|i| i == id) || (all && !older.contains(id))
}

/// git 이 답한 경로(저장소 맨 위 기준)를 작업 폴더 기준으로 바꾼다 — git 프로세스를 늘리지 않고 맨 위를 찾는다.
fn workspace_relative(cwd: &Path, files: Vec<String>) -> Vec<String> {
    let prefix = crate::multiedit::repo_root(cwd)
        .and_then(|root| cwd.strip_prefix(root).ok())
        .map(|below| below.components().map(|c| format!("{}/", c.as_os_str().to_string_lossy())).collect::<String>())
        .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for file in files {
        let path = match file.strip_prefix(&prefix) {
            Some(inside) => inside.to_string(),
            None => format!("{}{file}", "../".repeat(prefix.matches('/').count())),
        };
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// 병합하라고 한 작업 가운데 아직 끝나지 않은 것이 있는가(배경 위임).
pub(crate) fn agent_merge_is_waiting(input: &Value, cwd: &Path) -> bool {
    let ids = merge_task_ids(input);
    if ids.is_empty() || running_background_jobs() == 0 {
        return false;
    }
    let store = crate::p18_compact::ParallelAgentTaskStore::load(cwd);
    ids.iter().any(|id| !store.list().iter().any(|t| &t.id == id) && dependency_state(cwd, id) != DependencyState::Unknown)
}

/// `apply_agent_merge` 가 바꿀 파일(작업 폴더 기준 경로) — 병합 전 상태를 되돌리기에 남긴다 (49차 BUG-026).
pub(crate) fn agent_merge_changed_files(input: &Value, cwd: &Path) -> Vec<String> {
    let (ids, all) = (merge_task_ids(input), input["all"].as_bool().unwrap_or(false));
    let older = older_tasks(cwd);
    let mut out: Vec<String> = Vec::new();
    for t in crate::p18_compact::ParallelAgentTaskStore::load(cwd).list() {
        if t.status != "completed" || !merge_selects(&t.id, &ids, all, &older) {
            continue;
        }
        // 병합이 실제로 바꿀 것 — HEAD 가 이름을 바꾼 파일은 새 이름이다. 이미 합친 브랜치는 빈 목록이 나온다.
        // git 이 답하지 못하면 작업 기록의 목록을 쓴다.
        match crate::p13_merge::merge_changes(cwd, &format!("connect-medit/{}", t.id)) {
            Some((_, changes)) => out.extend(changes.into_iter().map(|(_, path)| path)),
            None => out.extend(t.effective_changed_paths().to_vec()),
        }
    }
    // 지금 폴더인 자리도 담는다 — 병합이 폴더를 파일로 바꾸면 되돌리기가 그 파일을 지워야 한다.
    workspace_relative(cwd, out)
}

/// `apply_agent_merge` 의 입력에는 파일이 없어 확인 규칙(삭제 · 민감 파일)이 걸리지 않는다 — 병합될 브랜치의 그런
/// 파일을 권한 판정(과 승인 카드)용 입력에만 채운다.
pub fn agent_merge_permission_input(input: &Value, cwd: &Path) -> Value {
    let mut out = input.clone();
    if !out.is_object() {
        return out;
    }
    let (ids, all) = (merge_task_ids(input), input["all"].as_bool().unwrap_or(false));
    let (mut sensitive, mut deleted, mut opaque) = (Vec::new(), Vec::new(), Vec::new());
    let older = older_tasks(cwd);
    for t in crate::p18_compact::ParallelAgentTaskStore::load(cwd).list() {
        if t.status == "completed" && merge_selects(&t.id, &ids, all, &older) {
            let r = agent_branch_risks(cwd, &t.id);
            sensitive.extend(r.sensitive);
            deleted.extend(r.deleted);
            opaque.extend(r.opaque);
        }
    }
    // 모델이 적어 보낸 값은 쓰지 않는다 — 여기서 확인한 것만 판정에 넘긴다.
    if let Some(o) = out.as_object_mut() {
        o.remove("mergeRisks");
    }
    if !opaque.is_empty() {
        out["mergeRisks"] = json!(opaque);
    }
    if !sensitive.is_empty() {
        out["paths"] = json!(sensitive);
    }
    if !deleted.is_empty() {
        out["patch"] = json!(deleted.iter().map(|f| format!("--- a/{f}\n+++ /dev/null\n")).collect::<String>());
    }
    out
}

fn unknown_task_note(ids: &[String]) -> String {
    format!("unknown task id(s), no such delegated task: {}. Use the taskId that delegate_task returned; do not retry these ids", ids.join(", "))
}

pub fn dispatch_apply_agent_merge_with_cancel(
    input: &Value,
    cwd: &Path,
    cancel_rx: Option<&tokio::sync::watch::Receiver<bool>>,
    // 승인을 물을 때 이미 끝나 있던 작업(`completed_agent_task_ids`). `None` 이면 지금 끝난 것 전부.
    reviewed: Option<&[String]>,
) -> ToolOutcome {
    let ids = merge_task_ids(input);
    let all = input["all"].as_bool().unwrap_or(false);
    if ids.is_empty() && !all {
        return ToolOutcome::err(
            "Provide taskIds (array) of completed agent tasks to merge, or all=true.",
            json!({}),
        );
    }
    let older = older_tasks(cwd);
    // 앞 지시가 남긴 미병합 작업 — `all` 에는 넣지 않고 이름을 알린다.
    let left_out: Vec<String> = if all {
        crate::p18_compact::ParallelAgentTaskStore::load(cwd)
            .list()
            .iter()
            .filter(|t| t.status == "completed" && !t.changed_paths.is_empty() && !merge_selects(&t.id, &ids, all, &older))
            // git 이 답하지 못한 것도 이름을 알린다 — 없는 셈 치면 아직 남은 작업을 말하지 않는다.
            .filter(|t| {
                let state = crate::p13_merge::branch_state(cwd, &format!("connect-medit/{}", t.id));
                matches!(state, crate::p13_merge::BranchState::Open(_) | crate::p13_merge::BranchState::Unknown)
            })
            .map(|t| format!("{} ({})", t.id, t.title))
            .collect()
    } else {
        Vec::new()
    };
    let left_note = (!left_out.is_empty()).then(|| {
        format!(
            "Not included — left from an earlier request: {}. Merge them only if the user wants that, by passing these taskIds.",
            left_out.join(", ")
        )
    });
    let load_records = |ids: &[String]| -> Vec<crate::p18_compact::ParallelAgentTask> {
        crate::p18_compact::ParallelAgentTaskStore::load(cwd)
            .list()
            .iter()
            .filter(|t| matches!(t.status.as_str(), "completed" | "merged"))
            .filter(|t| merge_selects(&t.id, ids, all, &older))
            .cloned()
            .collect()
    };
    // 실패로 끝난 작업은 "아직 실행 중" 이 아니다 — 기다리거나 `still running` 으로 알리지 않고 따로 알린다(plan/43 R-09).
    let failed_of = |ids: &[String]| -> Vec<String> {
        crate::p18_compact::ParallelAgentTaskStore::load(cwd)
            .list()
            .iter()
            .filter(|t| t.status == "failed" && ids.iter().any(|i| i == &t.id))
            .map(|t| t.id.clone())
            .collect()
    };
    let failed_tasks: Vec<String> = if all { Vec::new() } else { failed_of(&ids) };
    let mut records = load_records(&ids);
    let at_approval: Vec<String> = match reviewed {
        Some(seen) => seen.to_vec(),
        None => records.iter().map(|t| t.id.clone()).collect(),
    };
    let mut pending: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    if !all {
        pending = ids
            .iter()
            .filter(|i| !records.iter().any(|t| &t.id == *i) && !failed_tasks.contains(*i))
            .cloned()
            .collect();
        // 기록도 없고 돌고 있지도 않은 id 는 "아직 실행 중" 이 아니다(plan/46 K-10).
        unknown = pending.iter().filter(|i| dependency_state(cwd, i) == DependencyState::Unknown).cloned().collect();
        pending.retain(|i| !unknown.contains(i));
        if !pending.is_empty() && running_background_jobs() > 0 {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !pending.is_empty() && running_background_jobs() > 0 && Instant::now() < deadline {
                if cancel_rx.map(|rx| *rx.borrow()).unwrap_or(false) {
                    return ToolOutcome::err(&crate::i18n::stopped_by_user(), json!({ "aborted": true, "pending": pending }));
                }
                std::thread::sleep(Duration::from_millis(300));
                records = load_records(&ids);
                pending = ids
                    .iter()
                    .filter(|i| !records.iter().any(|t| &t.id == *i) && !failed_tasks.contains(*i) && !unknown.contains(*i))
                    .cloned()
                    .collect();
            }
        }
    }
    // 기다리는 동안 끝난 작업은 승인 때 보지 못했다 — 삭제·민감 파일이 있으면 다음 호출(새 확인)로 미룬다.
    let mut deferred: Vec<String> = Vec::new();
    records.retain(|t| {
        let seen = at_approval.contains(&t.id) || t.status != "completed" || {
            agent_branch_risks(cwd, &t.id).is_empty()
        };
        if !seen {
            deferred.push(t.id.clone());
        }
        seen
    });
    records.iter().map(|t| &t.id).chain(&failed_tasks).for_each(|id| finished_job_was_seen(id));
    // 병합할 것만 고른다 — 이미 들어간 작업·바꾼 것이 없는 작업·브랜치가 사라진 작업은 충돌 판정에 넣지 않는다.
    let in_repo = crate::p13_merge::is_git_repo_in(cwd);
    let mut branches: Vec<crate::p13_merge::BranchChanges> = Vec::new();
    // 병합이 바꿀 파일을 git 에서 못 읽은 브랜치가 있으면 커밋 안 한 변경과 겹치는지 판단할 수 없다.
    let mut files_unknown = false;
    let (mut already, mut no_changes, mut missing): (Vec<String>, Vec<String>, Vec<String>) = Default::default();
    let mut landed: Vec<String> = Vec::new();
    for t in &records {
        if t.status == "merged" {
            if !all {
                already.push(t.id.clone());
            }
            continue;
        }
        let branch = format!("connect-medit/{}", t.id);
        let mut files = t.effective_changed_paths().to_vec();
        if in_repo {
            match crate::p13_merge::branch_state(cwd, &branch) {
                crate::p13_merge::BranchState::Missing => {
                    if t.changed_paths.is_empty() {
                        no_changes.push(t.id.clone());
                    } else {
                        missing.push(branch);
                    }
                    continue;
                }
                crate::p13_merge::BranchState::Merged => {
                    landed.push(t.id.clone());
                    already.push(t.id.clone());
                    continue;
                }
                crate::p13_merge::BranchState::Open(actual) => {
                    files_unknown |= actual.is_none();
                    files = actual.unwrap_or(files);
                }
                crate::p13_merge::BranchState::Unknown => files_unknown = true,
            }
        }
        branches.push(crate::p13_merge::BranchChanges { branch, task_id: t.id.clone(), files, depends_on: t.depends_on.clone() });
    }
    mark_tasks_merged(cwd, &landed);
    // 바꾼 것이 없거나 이미 합쳐서 함께 병합하지 않는 작업이 사이에 있어도 이어서 한 작업임을 안다 — 모르면 같은 파일을 고친 것을
    // 충돌로 보고 거절한다.
    let store = crate::p18_compact::ParallelAgentTaskStore::load(cwd);
    let merging: std::collections::HashSet<String> = branches.iter().map(|b| b.task_id.clone()).collect();
    for b in &mut branches {
        b.depends_on = store.nearest_dependencies(&b.depends_on, |t| merging.contains(&t.id));
    }
    // 49차 BUG-026: 무시되는 이름으로 쓴 파일은 병합해도 오지 않는다 — 남겨 둔 워크트리에서 읽어 결과에도 적는다.
    let not_arrived = || -> Option<String> {
        let worktrees = crate::storage::root(cwd).join("worktrees");
        let notes: Vec<String> = crate::p18_compact::ParallelAgentTaskStore::load(cwd)
            .list()
            .iter()
            .filter(|t| merge_selects(&t.id, &ids, all, &older))
            .map(|t| worktrees.join(&t.id))
            .filter(|dir| dir.join(".git").exists())
            .filter_map(|dir| match crate::multiedit::ignored_new_files(&dir) {
                Some(files) if files.is_empty() => None,
                Some(files) => Some(format!("{} (in {})", crate::multiedit::short_list(&files, 10), dir.display())),
                None => Some(format!("git did not answer, so look for such files in {}", dir.display())),
            })
            .collect();
        (!notes.is_empty()).then(|| format!("NOT merged, because git ignores these names: {}. Copy the ones that are needed into the workspace.", notes.join("; ")))
    };
    if branches.is_empty() {
        let mut result = json!({ "merged": [], "failed": [] });
        let ignored_note = not_arrived();
        if let Some(note) = &ignored_note {
            result["not_merged_ignored_files"] = json!(note);
        }
        let noted = |message: String| match &left_note {
            Some(note) => format!("{message} {note}"),
            None => message,
        };
        if let Some(note) = &left_note {
            result["left_from_earlier_requests"] = json!(left_out);
            result["note"] = json!(note);
        }
        for (key, list) in [("unknown", &unknown), ("pending", &pending), ("failed_tasks", &failed_tasks), ("needs_confirmation", &deferred), ("already_merged", &already), ("no_changes", &no_changes), ("missing", &missing)] {
            if !list.is_empty() {
                result[key] = json!(list);
            }
        }
        if !missing.is_empty() {
            let message = format!("apply_agent_merge: nothing merged — branch not found: {}", missing.join(", "));
            return ToolOutcome { ok: false, result, message, policy_denied: None, images: Vec::new() };
        }
        if !unknown.is_empty() && records.is_empty() && pending.is_empty() && deferred.is_empty() && failed_tasks.is_empty() {
            let message = format!("apply_agent_merge: {}", unknown_task_note(&unknown));
            return ToolOutcome { ok: false, result, message, policy_denied: None, images: Vec::new() };
        }
        // 대상이 있었는데 남은 게 없으면 "없음"이 아니라 "이미 끝남"이다.
        if pending.is_empty() && deferred.is_empty() && unknown.is_empty() && !records.is_empty() {
            let message = "apply_agent_merge: nothing to merge — every matching task is already merged or changed no files.";
            // 성공한 도구는 모델에게 `result` 만 간다 — 왜 비었는지 거기에도 적는다.
            result["note"] = json!(noted(message.to_string()));
            return ToolOutcome::ok(noted(message.to_string()), result);
        }
        let mut waiting = Vec::new();
        if !deferred.is_empty() {
            waiting.push(format!(
                "finished after the approval and delete or touch sensitive files: {} — call apply_agent_merge again to confirm",
                deferred.join(", ")
            ));
        }
        if !pending.is_empty() {
            waiting.push(format!("still running: {} — call apply_agent_merge again once it finishes", pending.join(", ")));
        }
        if !failed_tasks.is_empty() {
            waiting.push(format!(
                "failed, so not merged: {} (work it did before failing, if any, is on branch connect-medit/<taskId>)",
                failed_tasks.join(", ")
            ));
        }
        if !unknown.is_empty() {
            waiting.push(unknown_task_note(&unknown));
        }
        let message = if waiting.is_empty() {
            "No matching completed agent tasks to merge.".to_string()
        } else {
            format!("No matching completed agent tasks to merge yet. {}.", waiting.join("; "))
        };
        let message = match &ignored_note {
            Some(note) => format!("{message} {note}"),
            None => message,
        };
        return ToolOutcome::ok(noted(message), result);
    }
    let mut tree = if in_repo {
        match crate::p13_merge::execute_git_status_in(Some(cwd)) {
            Ok(files) => crate::p13_merge::TreeStatus { modified_files: files },
            Err(e) => return ToolOutcome::err(e, json!({})),
        }
    } else {
        crate::p13_merge::TreeStatus { modified_files: vec![] }
    };
    if !tree.is_clean() && files_unknown {
        // 겹치는지 모르는 채로 사용자의 변경을 탓하지 않는다.
        let again: Vec<&str> = branches.iter().map(|b| b.task_id.as_str()).collect();
        return ToolOutcome::err(
            &format!(
                "apply_agent_merge: nothing merged — git did not say which files the sub-agents changed, so it is not known whether they overlap the uncommitted changes in the workspace. Call apply_agent_merge again with taskIds [{}]. Do not redo the sub-agents' work.",
                again.join(", ")
            ),
            json!({ "merged": [], "failed": branches.iter().map(|b| b.branch.as_str()).collect::<Vec<_>>() }),
        );
    }
    // 49차 BUG-026: 같은 턴에 메인이 다른 파일을 고쳤다고 합치지 못하면 위임한 일이 버려진다. 겹치지 않으면 그대로 두고 합친다.
    let mut kept_changes = false;
    if !tree.is_clean() {
        let merging: Vec<String> = branches.iter().flat_map(|b| b.files.iter().cloned()).collect();
        match crate::p13_merge::blocking_changes(cwd, &merging) {
            Ok(blocking) if blocking.is_empty() => {
                kept_changes = true;
                tree.modified_files.clear();
            }
            Ok(blocking) => tree.modified_files = blocking,
            Err(e) => return ToolOutcome::err(e, json!({})),
        }
    }
    let mut r = crate::p13_merge::apply_agent_merge_in(Some(cwd), &tree, &branches, &ids, all);
    let ok = r["ok"].as_bool().unwrap_or(false);
    let merged_ids: Vec<String> = r["merged"]
        .as_array()
        .map(|a| a.iter().filter_map(|b| b.as_str()?.strip_prefix("connect-medit/").map(str::to_string)).collect())
        .unwrap_or_default();
    mark_tasks_merged(cwd, &merged_ids);
    missing.extend(r["missing"].as_array().into_iter().flatten().filter_map(|b| b.as_str().map(str::to_string)));
    for (key, list) in [("unknown", &unknown), ("pending", &pending), ("failed_tasks", &failed_tasks), ("needs_confirmation", &deferred), ("already_merged", &already), ("no_changes", &no_changes), ("missing", &missing), ("left_from_earlier_requests", &left_out)] {
        if !list.is_empty() {
            r[key] = json!(list);
        }
    }
    // 병합이 실제로 바꾼 파일(HEAD 가 이름을 바꿨으면 새 이름). 모르면 브랜치의 목록.
    let merged_paths: Vec<String> = match r.as_object_mut().and_then(|o| o.remove("changed")) {
        Some(list) => serde_json::from_value(list).unwrap_or_default(),
        None => branches.iter().filter(|b| merged_ids.contains(&b.task_id)).flat_map(|b| b.files.iter().cloned()).collect(),
    };
    let changed_files = workspace_relative(cwd, merged_paths);
    if !changed_files.is_empty() {
        r["changed_files"] = json!(changed_files);
    }
    if r["reason"].as_str() == Some("working tree not clean") {
        let shown: Vec<&str> = tree.modified_files.iter().take(5).map(|l| l.trim()).collect();
        let more = tree.modified_files.len().saturating_sub(shown.len());
        let tail = if more > 0 { format!(" (+{more} more)") } else { String::new() };
        let again: Vec<&str> = branches.iter().map(|b| b.task_id.as_str()).collect();
        r["reason"] = json!(format!(
            "working tree not clean — these uncommitted changes are staged or touch files the sub-agents changed: {}{tail}. Commit or stash exactly those, then call apply_agent_merge again with taskIds [{}]. Do not redo the sub-agents' work.",
            shown.join(", "),
            again.join(", ")
        ));
    }
    let mut skipped_non_git = r["skipped"].as_str() == Some("workspace is not a git repo");
    if skipped_non_git && crate::multiedit::repo_root(cwd).is_some() {
        skipped_non_git = false;
        r["reason"] = json!("git did not answer in time — call apply_agent_merge again. Do not redo the sub-agents' work.");
    }
    if skipped_non_git {
        let dir = crate::storage::root(&cwd).join("worktrees");
        r["warning"] = json!(non_git_delegate_warning(&dir.to_string_lossy()));
    }
    let pending_suffix = if pending.is_empty() {
        String::new()
    } else {
        format!(" (still running, call again later: {})", pending.join(", "))
    };
    let message = if skipped_non_git {
        format!("apply_agent_merge: nothing merged — {}", r["warning"].as_str().unwrap_or(""))
    } else if ok {
        let failed = r["failed"].as_array().map(|a| a.len()).unwrap_or(0);
        let mut message = format!(
            "apply_agent_merge: merged {} / failed {failed}{pending_suffix}",
            merged_ids.len(),
        );
        if failed > 0 {
            message = format!("{message} — {}", r["reason"].as_str().unwrap_or(""));
        }
        if !changed_files.is_empty() {
            let shown: Vec<&str> = changed_files.iter().take(20).map(String::as_str).collect();
            let more = changed_files.len() - shown.len();
            let tail = if more > 0 { format!(" (+{more} more)") } else { String::new() };
            message.push_str(&format!(". Changed files: {}{tail}", shown.join(", ")));
        }
        if kept_changes {
            message.push_str(". Your other uncommitted changes were left as they are");
        }
        if !merged_ids.is_empty() {
            // `/undo` 는 파일 체크포인트만 되돌린다 — 병합 커밋은 git 으로 되돌려야 한다.
            let note = "/undo restores the merged files; the merge commit itself stays (use `git revert -m 1 <commit>` to remove it).";
            r["note"] = json!(note);
            message.push_str(&format!(". Note: {note}"));
        }
        message
    } else {
        let reason = r["reason"].as_str().unwrap_or("");
        crate::i18n::tr(&format!("apply_agent_merge 거절: {reason}"), &format!("apply_agent_merge refused: {reason}"))
    };
    let message = match &left_note {
        Some(note) => {
            r["earlier_note"] = json!(note);
            format!("{message} {note}")
        }
        None => message,
    };
    let message = match not_arrived() {
        Some(note) => {
            r["not_merged_ignored_files"] = json!(note);
            format!("{message} {note}")
        }
        None => message,
    };
    ToolOutcome { ok, result: r, message, policy_denied: None, images: Vec::new() }
}

/// 병합이 끝난 작업을 `merged` 로 기록하고 브랜치를 지운다 — 다음 `all:true` 가 다시 대상으로 삼지 않는다.
fn mark_tasks_merged(cwd: &Path, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    crate::p18_compact::ParallelAgentTaskStore::update(cwd, |store| {
        let mut tasks = store.list().to_vec();
        for t in tasks.iter_mut().filter(|t| ids.contains(&t.id)) {
            t.status = "merged".to_string();
        }
        store.save_all(tasks);
    });
    for id in ids {
        crate::p13_merge::delete_merged_branch(cwd, &format!("connect-medit/{id}"));
    }
}

/// 워크스페이스 · `.connect-code/skills` · 설정 `skills.paths` 를 스캔하고 `skills.disabled` 를 제외한 활성 스킬 인덱스 생성.
pub fn build_active_skill_index(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
) -> crate::p11_runtime::SkillIndex {
    (*build_active_skill_index_cached(cwd, settings)).clone()
}

fn build_active_skill_index_uncached(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
) -> crate::p11_runtime::SkillIndex {
    let mut index = crate::p11_runtime::SkillIndex::new();
    load_skills_directory(&mut index, cwd);
    let ws_skills = crate::storage::settings_root(&cwd).join("skills");
    if ws_skills.is_dir() {
        load_skills_recursive(&mut index, &ws_skills, 0);
    }
    if let Some(s) = settings {
        if let Some(paths) = s
            .raw
            .get("skills")
            .and_then(|sk| sk.get("paths"))
            .and_then(|a| a.as_array())
        {
            // 8차 QA(S-RT-04, 2026-12-04): 상대경로를 `PathBuf::from(p)`로 그대로 쓰면 엔진
            // 프로세스의 실제 현재 디렉터리(호출 위치마다 다르다) 기준으로 풀려, `--cwd`로
            // 지정한 워크스페이스에 둔 상대경로 `skills.paths`가 못 찾아졌다. 바로 아래의
            // `integrations.plugins.paths` 처리와 같은 `resolve(cwd, p)`를 쓴다.
            for p in paths.iter().filter_map(|v| v.as_str()) {
                let pb = resolve(cwd, p);
                if pb.is_file() {
                    if let Ok(raw) = crate::p11_runtime::read_skill_text(&pb) {
                        if let Some(rec) = crate::p11_runtime::parse_skill(&raw, &pb.to_string_lossy()) {
                            index.add(rec);
                        }
                    }
                } else if pb.is_dir() {
                    load_skills_recursive(&mut index, &pb, 0);
                }
            }
        }
    }
    if let Some(s) = settings {
        // integrations.plugins.paths 에 지정된 모든 플러그인(Claude plugin · marketplace.json · Codex · 표준)의 스킬 경로 병합.
        {
            let resolved_paths = crate::claude_compat::active_plugin_paths(cwd, &s.raw);
            if !resolved_paths.is_empty() {
                let mut loader = crate::plugin::PluginLoader::new();
                let res = loader.load(&resolved_paths);
                for plugin in res.loaded {
                    if !plugin.skill_paths.is_empty() {
                        for sp in &plugin.skill_paths {
                            let pb = std::path::PathBuf::from(sp);
                            if pb.is_file() {
                                if let Ok(raw) = crate::p11_runtime::read_skill_text(&pb) {
                                    if let Some(rec) = crate::p11_runtime::parse_skill(&raw, &pb.to_string_lossy()) {
                                        index.add(rec);
                                    }
                                }
                            } else if pb.is_dir() {
                                load_skills_recursive(&mut index, &pb, 0);
                            }
                        }
                    } else if let Some(ref root) = plugin.root_directory {
                        let sdir = std::path::Path::new(root).join("skills");
                        if sdir.is_dir() {
                            load_skills_recursive(&mut index, &sdir, 0);
                        }
                    }
                }
            }
        }
    }
    index.add_promoted_generated(cwd);
    // Claude Code 호환 계층 — 기본은 워크스페이스(.claude/skills · 등록 스킬)만 수집하고,
    // 전역(~/.claude/skills · ~/.claude/plugins)은 `integrations.claudeCompat.autoLoadGlobalPlugins: true` 일 때만 포함한다.
    // 8차 QA(S-RT-06C, 2026-12-04): 원본 설계(`explan/15-features-integrations.md` 의
    // `resolveSkillPaths`)는 `claudeCompat.enabled`가 켜져 있고 `loadSkills`일 때만 이 계층을
    // 합류시킨다 — 이 포팅엔 그 두 확인이 전혀 없어 `loadSkills: false`(심지어
    // `claudeCompat.enabled: false`)를 꺼도 항상 스캔했다.
    let claude_compat_skills_on = settings
        .map(|s| {
            s.raw.pointer("/integrations/claudeCompat/enabled").and_then(|v| v.as_bool()).unwrap_or(true)
                && s.raw.pointer("/integrations/claudeCompat/loadSkills").and_then(|v| v.as_bool()).unwrap_or(true)
        })
        .unwrap_or(true);
    let include_global_claude = settings
        .map(|s| crate::claude_compat::auto_load_global_claude_plugins(&s.raw))
        .unwrap_or(false);
    let mut existing_names: std::collections::HashSet<String> = index
        .list()
        .iter()
        .map(|r| r.name.trim().to_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    if claude_compat_skills_on {
        let scope = crate::claude_compat::Scope {
            global_home: include_global_claude,
            plugins: settings.map_or(true, |s| crate::claude_compat::plugins_enabled(&s.raw)),
        };
        for rec in crate::claude_compat::discover_claude_skills_scoped(cwd, None, scope) {
            let key = rec.name.trim().to_lowercase();
            if !key.is_empty() && !existing_names.insert(key) {
                continue;
            }
            index.add(rec);
        }
    }
    // 번들 기본 스킬 — 바이너리에 내장돼 어느 PC 에서든 등록된다. 사용자 스킬과 이름이 겹치면 사용자 것이 우선.
    if let Some(root) = crate::bundled_skills::root(settings) {
        add_bundled_skills(&mut index, &root);
    }
    index.retain_enabled(&disabled_skill_names(settings));
    index
}

/// 설정 `skills.disabled`.
fn disabled_skill_names(settings: Option<&crate::config::Settings>) -> Vec<String> {
    settings
        .and_then(|s| s.raw.pointer("/skills/disabled"))
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

/// 작업 폴더 밖이지만 읽기 도구가 묻지 않고 읽는 곳 — 이 작업 폴더의 첨부 복사본, 켜진 스킬,
/// 그리고 `.connect-code/worktrees/<id>` 에서 도는 하위 에이전트에게는 원래 프로젝트.
/// `SKILL.md` 는 그 폴더(참고 파일 포함), 낱개 스킬 파일은 그 파일만 연다.
pub fn outside_read_roots(cwd: &Path, settings: &crate::config::Settings) -> Vec<PathBuf> {
    let mut roots = vec![
        crate::session::attachments_dir(&cwd.to_string_lossy()),
        crate::session::legacy_attachments_dir(&cwd.to_string_lossy()),
    ];
    roots.extend(worktree_project(cwd));
    // 이미지 서버가 만든 그림 — 다음 요청의 `image_paths` 로 다시 고칠 수 있어야 한다 (plan/41 Q-23).
    roots.push(crate::storage::root(cwd).join("generated-images"));
    // SEC-H06: 작업 폴더의 `.connect-code/claude-addons.json` 이 임의 외부 경로를 읽기 루트에 끼워 넣지
    // 못하도록, 작업 폴더 밖 스킬은 사용자 스킬 폴더 · 데이터 폴더 · `~/.claude` 의 것만 연다.
    let mut own_bases: Vec<PathBuf> = vec![crate::session::data_root()];
    own_bases.extend(crate::claude_compat::user_home_dir().map(|home| home.join(".claude")));
    for skill in build_active_skill_index(cwd, Some(settings)).list() {
        let file = Path::new(&skill.path);
        if skill.path.is_empty() {
            continue;
        }
        let is_skill_folder = file
            .file_name()
            .map(|name| name.eq_ignore_ascii_case("SKILL.md"))
            .unwrap_or(false);
        let Some(root) = (if is_skill_folder { file.parent() } else { Some(file) }) else {
            continue;
        };
        if crate::workspace_guard::is_within_workspace(cwd, root)
            || crate::workspace_exec::is_in_user_skill_dir(cwd, &settings.raw, root)
            || own_bases.iter().any(|base| crate::workspace_guard::is_within_workspace(base, root))
        {
            roots.push(root.to_path_buf());
        }
    }
    roots
}

/// 작업 폴더가 `<사용자 폴더>/workspaces/<프로젝트>/worktrees/<id>` 이면 그 프로젝트 —
/// 사용자 폴더의 `workspace.json` 에 적어 둔 원래 작업 폴더를 돌려준다.
pub(crate) fn worktree_project(cwd: &Path) -> Option<PathBuf> {
    // 작업 폴더가 저장소 아래이면 하위 에이전트는 워크트리 안의 같은 하위 폴더에서 일한다.
    cwd.ancestors().find_map(|dir| {
        let worktrees = dir.parent()?;
        if !worktrees.file_name().is_some_and(|n| n == "worktrees") {
            return None;
        }
        crate::storage::recorded_workspace_root(worktrees.parent()?)
    })
}

/// 번들 스킬 루트(`<root>/<skill>/SKILL.md`)를 인덱스에 더한다. 이미 같은 이름(대소문자 무시)의 스킬이
/// 있으면 건너뛴다 — 워크스페이스 · 사용자 설정 · 플러그인 스킬이 번들 기본값을 가린다.
pub fn add_bundled_skills(index: &mut crate::p11_runtime::SkillIndex, root: &Path) {
    let existing: std::collections::HashSet<String> = index.list().iter().map(|r| r.name.to_lowercase()).collect();
    let mut bundled = crate::p11_runtime::SkillIndex::new();
    load_skills_recursive(&mut bundled, root, 0);
    for rec in bundled.list() {
        if !existing.contains(&rec.name.to_lowercase()) {
            index.add(rec.clone());
        }
    }
}

/// 스킬 목록이 읽는 곳의 `SKILL.md` 가운데 **목록에 오르지 못한** 것과 그 사유(`(경로, 사유)`) — 본문이
/// 없거나 너무 크거나 읽을 수 없는 파일. 화면이 "건너뛴 스킬" 로 보여 준다(plan/16 SM-5).
/// 읽는 곳은 `build_desktop_skills_index_cached` 와 같아야 한다.
pub fn unloadable_skill_files(cwd: &Path, cfg: &Value) -> Vec<(String, String)> {
    fn check(path: &Path, seen: &mut std::collections::HashSet<String>, out: &mut Vec<(String, String)>) {
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !seen.insert(canon.to_string_lossy().to_lowercase()) {
            return;
        }
        let shown = path.to_string_lossy().into_owned();
        match crate::p11_runtime::read_skill_text(path) {
            Err(e) => out.push((shown, crate::i18n::tr(&format!("읽을 수 없습니다: {e}"), &format!("Cannot be read: {e}")))),
            Ok(raw) => {
                if crate::p11_runtime::parse_skill(&raw, &shown).is_none() {
                    out.push((
                        shown,
                        crate::i18n::tr(
                            "본문이 비어 있어 목록에서 제외되었습니다 — 본문을 채워 저장하세요.",
                            "Left out because the body is empty — add some instructions and save.",
                        ),
                    ));
                }
            }
        }
    }
    fn walk(dir: &Path, depth: usize, seen: &mut std::collections::HashSet<String>, out: &mut Vec<(String, String)>) {
        if depth > 3 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for path in entries.flatten().map(|e| e.path()) {
            if path.is_dir() && !skips_skill_dir(&path) {
                walk(&path, depth + 1, seen, out);
            } else if path.is_file() && is_skill_md(&path) {
                check(&path, seen, out);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    // 작업 폴더의 `SKILL.md` 는 바로 아래 한 단계까지만 읽는다.
    if let Ok(entries) = std::fs::read_dir(cwd) {
        for path in entries.flatten().map(|e| e.path()) {
            let file = if path.is_dir() { path.join("SKILL.md") } else { path };
            if file.is_file() && is_skill_md(&file) {
                check(&file, &mut seen, &mut out);
            }
        }
    }
    let mut roots = vec![crate::storage::settings_root(cwd).join("skills")];
    if let Some(paths) = cfg.pointer("/skills/paths").and_then(|a| a.as_array()) {
        roots.extend(paths.iter().filter_map(|v| v.as_str()).map(|p| resolve(cwd, p)));
    }
    let plugin_paths = crate::claude_compat::active_plugin_paths(cwd, cfg);
    if !plugin_paths.is_empty() {
        for plugin in crate::plugin::PluginLoader::new().load(&plugin_paths).loaded {
            if !plugin.skill_paths.is_empty() {
                roots.extend(plugin.skill_paths.into_iter().map(PathBuf::from));
            } else if let Some(root) = plugin.root_directory {
                roots.push(Path::new(&root).join("skills"));
            }
        }
    }
    let on = |key: &str| cfg.pointer(key).and_then(|v| v.as_bool()).unwrap_or(true);
    if on("/integrations/claudeCompat/enabled") && on("/integrations/claudeCompat/loadSkills") {
        roots.push(cwd.join(".claude").join("skills"));
        if crate::claude_compat::auto_load_global_claude_plugins(cfg) {
            roots.extend(crate::claude_compat::user_home_dir().map(|h| h.join(".claude").join("skills")));
        }
    }
    for root in roots {
        if root.is_file() {
            check(&root, &mut seen, &mut out);
        } else {
            walk(&root, 0, &mut seen, &mut out);
        }
    }
    out.sort();
    out
}

fn is_skill_md(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
}

/// 사용자의 스킬(공용 스킬 폴더 · 작업 폴더의 `SKILL.md`) 가운데 이름이 `name` 인 파일.
/// 이름이 같은 스킬은 먼저 읽힌 하나만 쓰이므로, 새로 만들거나 이름을 바꿀 때 거절한다.
pub fn user_skill_named(cwd: &Path, name: &str, except: Option<&Path>) -> Option<PathBuf> {
    let mut index = crate::p11_runtime::SkillIndex::new();
    load_skills_directory(&mut index, cwd);
    load_skills_recursive(&mut index, &crate::storage::settings_root(cwd).join("skills"), 0);
    let wanted = name.trim().to_lowercase();
    let except = except.and_then(|p| std::fs::canonicalize(p).ok());
    index
        .list()
        .iter()
        .filter(|r| r.name.trim().to_lowercase() == wanted)
        .map(|r| PathBuf::from(&r.path))
        .find(|p| except.is_none() || std::fs::canonicalize(p).ok() != except)
}

fn load_skills_recursive(index: &mut crate::p11_runtime::SkillIndex, dir: &Path, depth: usize) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // 이름이 같으면 먼저 읽은 것이 쓰인다 — 화면 목록과 같은 순서로 읽는다.
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("SKILL.md"))
                .unwrap_or(false)
        {
            if let Ok(raw) = crate::p11_runtime::read_skill_text(&path) {
                if let Some(rec) = crate::p11_runtime::parse_skill(&raw, &path.to_string_lossy()) {
                    index.add(rec);
                }
            }
        } else if path.is_dir() && !skips_skill_dir(&path) {
            load_skills_recursive(index, &path, depth + 1);
        }
    }
}

/// `SkillIndex` 에 디렉터리의 SKILL.md 추가 — 파싱 실패는 건너뛴다 (원본: 한 경로가 읽히지
/// 않아도 던지지 않고 나머지 스킬은 쓸 수 있다).
fn load_skills_directory(index: &mut crate::p11_runtime::SkillIndex, dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        let file = if path.is_dir() { path.join("SKILL.md") } else { path.clone() };
        let fname = file.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
        if fname != "skill.md" {
            continue;
        }
        let Ok(raw) = crate::p11_runtime::read_skill_text(&file) else { continue };
        if let Some(record) = crate::p11_runtime::parse_skill(&raw, &file.to_string_lossy()) {
            index.add(record);
            count += 1;
        }
    }
    count
}

/// 파일 텍스트 인코딩 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileEncoding {
    Utf8,
    Utf8Bom,
    Utf16LeBom,
    Utf16BeBom,
    AnsiCodePage,
}

impl FileEncoding {
    pub fn as_str(self) -> &'static str {
        match self {
            FileEncoding::Utf8 => "utf-8",
            FileEncoding::Utf8Bom => "utf-8-bom",
            FileEncoding::Utf16LeBom => "utf-16le",
            FileEncoding::Utf16BeBom => "utf-16be",
            FileEncoding::AnsiCodePage => "ansi-cp",
        }
    }
}

/// 줄바꿈 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
    Mixed,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "lf",
            LineEnding::CrLf => "crlf",
            LineEnding::Mixed => "mixed",
        }
    }
}

/// 디코딩된 텍스트 파일 + 원본 인코딩/BOM/줄바꿈 메타데이터.
#[derive(Debug, Clone)]
pub struct DecodedTextFile {
    pub text: String,
    pub encoding: FileEncoding,
    pub line_ending: LineEnding,
    pub lossy: bool,
}

/// 파일 앞부분을 `max` 바이트 이하로 자르되 글자 중간에서 자르지 않는다.
///
/// 중간에서 자르면 UTF-8 검사가 실패해 **앞부분 전체**가 ANSI 코드 페이지로 읽힌다(한글 모지바케).
pub fn text_prefix(data: &[u8], max: usize) -> &[u8] {
    if data.len() <= max {
        return data;
    }
    let head = &data[..max];
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        let mut end = max & !1;
        // 짝을 잃은 상위 서로게이트는 남기지 않는다.
        if end >= 4 {
            let high_byte = if head[0] == 0xFF { head[end - 1] } else { head[end - 2] };
            if (0xD8..=0xDB).contains(&high_byte) {
                end -= 2;
            }
        }
        return &head[..end];
    }
    let body = if head.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
    match std::str::from_utf8(&head[body..]) {
        Ok(_) => head,
        // 끝이 덜 온 글자 하나뿐이면 UTF-8 이다 — 그 글자만 뺀다.
        Err(e) if e.error_len().is_none() => &head[..body + e.valid_up_to()],
        // ANSI 코드 페이지: 줄 끝이 가장 안전하고, 한 줄짜리면 두 바이트 글자를 세어 자른다.
        Err(_) => match head.iter().rposition(|&b| b == b'\n') {
            Some(newline) => &head[..=newline],
            None => {
                let mut end = 0;
                while end < max {
                    let width = if head[end] >= 0x81 { 2 } else { 1 };
                    if end + width > max {
                        break;
                    }
                    end += width;
                }
                &head[..end]
            }
        },
    }
}

/// (여러 바이트 UTF-8 글자 수, 깨진 조각 수).
pub(crate) fn utf8_evidence(data: &[u8]) -> (usize, usize) {
    data.utf8_chunks().fold((0, 0), |(good, broken), chunk| {
        (
            good + chunk.valid().chars().filter(|c| !c.is_ascii()).count(),
            broken + usize::from(!chunk.invalid().is_empty()),
        )
    })
}

/// 올바른 UTF-8 이 아닌 글이 깨진 UTF-8 인가, ANSI 코드 페이지(예: CP949)인가.
///
/// 짧은 CP949 글에도 UTF-8 로 맞는 글자가 우연히 섞이므로, 코드 페이지로 온전히 읽히면(`fits_ansi`)
/// 증거가 더 뚜렷해야 한다.
fn is_damaged_utf8((good, broken): (usize, usize), fits_ansi: bool) -> bool {
    if fits_ansi {
        good > broken * 2
    } else {
        good > 0 && good >= broken
    }
}

/// 한 바이트가 깨졌다고 파일 전체를 코드 페이지로 읽으면 한글이 모두 깨져 보이고, 그 글을 다시
/// 저장하면 원문을 잃는다(BUG-003). 그런 파일은 UTF-8 로 읽고 깨진 자리만 U+FFFD 로 보인다.
fn decode_non_utf8(data: &[u8]) -> (String, FileEncoding, bool) {
    let (ansi, ansi_lossy) = decode_acp_bytes(data);
    if is_damaged_utf8(utf8_evidence(data), !ansi_lossy) {
        (String::from_utf8_lossy(data).into_owned(), FileEncoding::Utf8, true)
    } else {
        (ansi, FileEncoding::AnsiCodePage, ansi_lossy)
    }
}

/// (글, 손실 여부). 짝 잃은 서로게이트와 홀로 남은 마지막 바이트도 손실이다.
fn decode_utf16(data: &[u8], unit: fn([u8; 2]) -> u16) -> (String, bool) {
    let mut pairs = data.chunks_exact(2);
    let units: Vec<u16> = pairs.by_ref().map(|c| unit([c[0], c[1]])).collect();
    let (mut text, mut lossy) = match String::from_utf16(&units) {
        Ok(text) => (text, false),
        Err(_) => (String::from_utf16_lossy(&units), true),
    };
    if !pairs.remainder().is_empty() {
        text.push('\u{FFFD}');
        lossy = true;
    }
    (text, lossy)
}

/// 손실 있게 읽은 글의 (깨진 자리 수, 첫 자리의 줄 번호).
fn damaged_places(text: &str) -> (usize, usize) {
    let first_line = text.find('\u{FFFD}').map_or(0, |at| text[..at].matches('\n').count() + 1);
    (text.matches('\u{FFFD}').count(), first_line)
}

/// 손실 있게 읽었다는 안내. 모델과 사용자에게 같은 글이 간다. `line_base` 는 `text` 첫 줄의 번호.
fn damage_warning(path: &str, text: &str, encoding: FileEncoding, line_base: usize) -> String {
    if encoding == FileEncoding::AnsiCodePage {
        return crate::i18n::tr(
            &format!("'{path}': UTF-8 도 이 PC 의 문자표(예: CP949)도 아닌 글자가 있어 내용을 제대로 읽지 못했습니다."),
            &format!("'{path}' is neither UTF-8 nor text in this PC's code page, so it was not read correctly."),
        );
    }
    let (count, line) = damaged_places(text);
    let line = line + line_base - 1;
    crate::i18n::tr(
        &format!("'{path}' 에 깨진 글자가 {count}곳 있습니다(첫 자리: {line}줄). 그 자리는 U+FFFD(\u{FFFD})로 보입니다."),
        &format!("'{path}' has {count} damaged character(s), first on line {line}. They are shown as U+FFFD (\u{FFFD})."),
    )
}

/// 손실 있게 읽히는 파일은 고치지 않는다 — 다시 저장하면 깨진 자리의 원래 바이트가 사라진다.
fn damaged_file_refusal(file: &DecodedTextFile, path: &str) -> ToolOutcome {
    let message = if file.encoding == FileEncoding::AnsiCodePage {
        format!("nothing was changed: {path} is neither UTF-8 nor text in the system code page, so its real characters cannot be shown. Saving the text you read would destroy the file. Tell the user; to replace the file on purpose, delete it first.")
    } else {
        let (count, line) = damaged_places(&file.text);
        format!("nothing was changed: {path} has {count} damaged character(s) (shown as U+FFFD, first on line {line}), and saving would destroy the original bytes there. Tell the user. To repair the file, write its complete text with write_file and without U+FFFD.")
    };
    ToolOutcome::err(message, json!({ "path": path }))
}

/// 바이트 배열을 인코딩 · BOM · 줄바꿈 메타데이터와 함께 디코딩한다.
pub fn decode_file_with_meta(data: &[u8]) -> Result<DecodedTextFile, std::io::Error> {
    let (raw_text, encoding, lossy) = if data.starts_with(&[0xFF, 0xFE]) {
        let (text, lossy) = decode_utf16(&data[2..], u16::from_le_bytes);
        (text, FileEncoding::Utf16LeBom, lossy)
    } else if data.starts_with(&[0xFE, 0xFF]) {
        let (text, lossy) = decode_utf16(&data[2..], u16::from_be_bytes);
        (text, FileEncoding::Utf16BeBom, lossy)
    } else if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        match std::str::from_utf8(&data[3..]) {
            Ok(s) => (s.to_string(), FileEncoding::Utf8Bom, false),
            // BOM 뒤를 코드 페이지로 이어 쓴 파일(PowerShell 5.1 의 `Add-Content`)도 있다.
            Err(_) => {
                let (text, _, lossy) = decode_non_utf8(&data[3..]);
                (text, FileEncoding::Utf8Bom, lossy)
            }
        }
    } else {
        match std::str::from_utf8(data) {
            Ok(s) => (s.to_string(), FileEncoding::Utf8, false),
            Err(_) => decode_non_utf8(data),
        }
    };
    let clean = raw_text.strip_prefix('\u{feff}').unwrap_or(&raw_text).to_string();
    let has_crlf = clean.contains("\r\n");
    let clean_bytes = clean.as_bytes();
    let has_bare_lf = clean_bytes
        .iter()
        .enumerate()
        .any(|(i, &b)| b == b'\n' && (i == 0 || clean_bytes[i - 1] != b'\r'));
    let line_ending = if has_crlf && has_bare_lf {
        LineEnding::Mixed
    } else if has_crlf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    };
    Ok(DecodedTextFile {
        text: clean,
        encoding,
        line_ending,
        lossy,
    })
}

/// 한 가지 줄바꿈으로 되돌릴 수 없는 파일인가 — 혼합이거나 `\r` 만 쓰는 줄이 있다.
pub fn keeps_own_line_endings(file: &DecodedTextFile) -> bool {
    let bytes = file.text.as_bytes();
    file.line_ending == LineEnding::Mixed
        || bytes.iter().enumerate().any(|(i, &b)| b == b'\r' && bytes.get(i + 1) != Some(&b'\n'))
}

/// `(내용, 줄바꿈)` 목록. 마지막 줄의 줄바꿈은 빈 문자열이다.
fn split_lines(text: &str) -> Vec<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < bytes.len() {
        let width = match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        out.push((&text[start..i], &text[i..i + width]));
        i += width;
        start = i;
    }
    out.push((&text[start..], ""));
    out
}

/// 줄 단위 최단 편집(Myers)에서 서로 같은 줄의 `(원본, 새 글)` 번호. 차이가 너무 크면 `None`.
fn common_lines(old: &[&str], new: &[&str]) -> Option<Vec<(usize, usize)>> {
    const MAX_DIFFERENCES: isize = 2_000;
    let (n, m) = (old.len() as isize, new.len() as isize);
    let max = (n + m).min(MAX_DIFFERENCES);
    let offset = max + 1;
    let mut v = vec![0isize; (2 * max + 3) as usize];
    // `trace[d]` 는 `d - 1` 까지의 결과 중 대각선 -d..=d 이다.
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for d in 0..=max {
        trace.push(v[(offset - d) as usize..=(offset + d) as usize].to_vec());
        let mut k = -d;
        while k <= d {
            let down = k == -d || (k != d && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize]);
            let mut x = if down { v[(offset + k + 1) as usize] } else { v[(offset + k - 1) as usize] + 1 };
            let mut y = x - k;
            while x < n && y < m && old[x as usize] == new[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n && y >= m {
                let mut pairs = Vec::new();
                let (mut x, mut y) = (n, m);
                for step in (1..=d).rev() {
                    let row = &trace[step as usize];
                    let at = |k: isize| row[(k + step) as usize];
                    let k = x - y;
                    let down = k == -step || (k != step && at(k - 1) < at(k + 1));
                    let previous_k = if down { k + 1 } else { k - 1 };
                    let previous_x = at(previous_k);
                    let snake_start = if down { previous_x } else { previous_x + 1 };
                    while x > snake_start {
                        x -= 1;
                        y -= 1;
                        pairs.push((x as usize, y as usize));
                    }
                    x = previous_x;
                    y = previous_x - previous_k;
                }
                while x > 0 && y > 0 {
                    x -= 1;
                    y -= 1;
                    pairs.push((x as usize, y as usize));
                }
                pairs.reverse();
                return Some(pairs);
            }
            k += 2;
        }
    }
    None
}

/// 편집한 글에 원본의 줄바꿈을 되돌려 붙인다.
///
/// 편집 칸과 모델은 모든 줄바꿈을 `\n` 으로 다룬다. 그대로 저장하면 혼합 · `\r` 파일의 줄바꿈이
/// 전부 바뀐다(BUG-002). 손대지 않은 줄은 원래 줄바꿈을, 고치거나 새로 넣은 줄은 그 자리의 것을 쓴다.
pub fn restore_line_endings(original: &str, edited: &str) -> String {
    let normalized = edited.replace("\r\n", "\n").replace('\r', "\n");
    let old = split_lines(original);
    let new: Vec<&str> = normalized.split('\n').collect();
    let old_text: Vec<&str> = old.iter().map(|l| l.0).collect();
    // 원본에 줄바꿈이 하나도 없으면 `\n`.
    let dominant = ["\r\n", "\n", "\r"]
        .into_iter()
        .map(|e| (old.iter().filter(|l| l.1 == e).count(), e))
        .filter(|(count, _)| *count > 0)
        .max_by_key(|(count, _)| *count)
        .map_or("\n", |(_, e)| e);
    // 새 줄 번호 → 원본 줄 번호. 같은 줄을 먼저 맞추고, 그 사이의 바뀐 줄은 순서대로 짝짓는다.
    let mut source: Vec<Option<usize>> = vec![None; new.len()];
    match common_lines(&old_text, &new) {
        Some(pairs) => {
            let (mut next_old, mut next_new) = (0, 0);
            for (o, n) in pairs.into_iter().chain([(old.len(), new.len())]) {
                for (i, j) in (next_old..o).zip(next_new..n) {
                    source[j] = Some(i);
                }
                if n < new.len() {
                    source[n] = Some(o);
                }
                next_old = o + 1;
                next_new = n + 1;
            }
        }
        None => {
            for (j, slot) in source.iter_mut().enumerate().take(old.len()) {
                *slot = Some(j);
            }
        }
    }
    let mut out = String::with_capacity(original.len().max(edited.len()));
    let mut previous = dominant;
    for (j, line) in new.iter().enumerate() {
        out.push_str(line);
        if j + 1 == new.len() {
            break;
        }
        let own = source[j].map(|i| old[i].1).filter(|e| !e.is_empty());
        previous = own.unwrap_or(previous);
        out.push_str(previous);
    }
    out
}

/// 원래 인코딩으로 쓸 수 없으면 파일을 바꾸지 않는다 — 조용히 UTF-8 로 바꾸지 않는다(BUG-003).
fn encode_or_refuse(text: &str, encoding: FileEncoding, line_ending: LineEnding, path: &str) -> Result<Vec<u8>, ToolOutcome> {
    encode_file_with_meta(text, encoding, line_ending).map_err(|e| {
        let message = if encoding == FileEncoding::AnsiCodePage {
            format!("nothing was written: the file uses the ANSI code page (for example CP949) and the new text has characters it cannot store: {e}. Remove those characters, or ask the user before converting the file to UTF-8.")
        } else {
            format!("encode failed: {e}")
        };
        ToolOutcome::err(message, json!({ "path": path }))
    })
}

/// 텍스트를 원래의 인코딩 · BOM · 줄바꿈 규칙대로 바이트로 인코딩한다.
pub fn encode_file_with_meta(
    text: &str,
    encoding: FileEncoding,
    line_ending: LineEnding,
) -> Result<Vec<u8>, std::io::Error> {
    let normalized = match line_ending {
        LineEnding::CrLf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        LineEnding::Lf => text.replace("\r\n", "\n"),
        LineEnding::Mixed => text.to_string(),
    };
    let clean = normalized.strip_prefix('\u{feff}').unwrap_or(&normalized);
    match encoding {
        FileEncoding::Utf8 => Ok(clean.as_bytes().to_vec()),
        FileEncoding::Utf8Bom => {
            let mut out = Vec::with_capacity(3 + clean.len());
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(clean.as_bytes());
            Ok(out)
        }
        FileEncoding::Utf16LeBom => {
            let mut out = vec![0xFF, 0xFE];
            for u in clean.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            Ok(out)
        }
        FileEncoding::Utf16BeBom => {
            let mut out = vec![0xFE, 0xFF];
            for u in clean.encode_utf16() {
                out.extend_from_slice(&u.to_be_bytes());
            }
            Ok(out)
        }
        FileEncoding::AnsiCodePage => encode_acp_bytes(clean),
    }
}

/// 원본 `PromptFile`/`AtomicFile` 규칙 — UTF-16 BOM / UTF-8 BOM / ACP(CP949) 를 디코딩한다.
pub fn decode_file_bytes(data: &[u8]) -> Result<String, std::io::Error> {
    decode_file_with_meta(data).map(|d| d.text)
}

#[cfg(windows)]
pub(crate) fn decode_acp_bytes(data: &[u8]) -> (String, bool) {
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            src: *const u8,
            src_len: i32,
            dst: *mut u16,
            dst_len: i32,
        ) -> i32;
    }
    const CP_ACP: u32 = 0;
    const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
    if data.is_empty() {
        return (String::new(), false);
    }
    let Ok(len) = i32::try_from(data.len()) else {
        return (String::from_utf8_lossy(data).into_owned(), true);
    };
    let strict_need = unsafe {
        MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, data.as_ptr(), len, std::ptr::null_mut(), 0)
    };
    if strict_need > 0 {
        let mut buf = vec![0u16; strict_need as usize];
        let got = unsafe {
            MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, data.as_ptr(), len, buf.as_mut_ptr(), strict_need)
        };
        if got > 0 {
            buf.truncate(got as usize);
            return (String::from_utf16_lossy(&buf), false);
        }
    }
    let lossy_need = unsafe {
        MultiByteToWideChar(CP_ACP, 0, data.as_ptr(), len, std::ptr::null_mut(), 0)
    };
    if lossy_need > 0 {
        let mut buf = vec![0u16; lossy_need as usize];
        let got = unsafe {
            MultiByteToWideChar(CP_ACP, 0, data.as_ptr(), len, buf.as_mut_ptr(), lossy_need)
        };
        if got > 0 {
            buf.truncate(got as usize);
            return (String::from_utf16_lossy(&buf), true);
        }
    }
    (String::from_utf8_lossy(data).into_owned(), true)
}

#[cfg(not(windows))]
pub(crate) fn decode_acp_bytes(data: &[u8]) -> (String, bool) {
    (String::from_utf8_lossy(data).into_owned(), true)
}

/// (바이트, 코드 페이지에 없는 글자가 있었는가).
#[cfg(windows)]
fn text_to_acp(text: &str) -> std::io::Result<(Vec<u8>, bool)> {
    #[link(name = "kernel32")]
    extern "system" {
        fn WideCharToMultiByte(
            code_page: u32,
            flags: u32,
            src: *const u16,
            src_len: i32,
            dst: *mut u8,
            dst_len: i32,
            default_char: *const u8,
            used_default_char: *mut i32,
        ) -> i32;
    }
    const CP_ACP: u32 = 0;
    /// 없으면 Windows 가 `é` 를 `e` 로, `₩` 를 `\` 로 말없이 바꾼다(BUG-002).
    const WC_NO_BEST_FIT_CHARS: u32 = 0x0000_0400;
    if text.is_empty() {
        return Ok((Vec::new(), false));
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let Ok(wide_len) = i32::try_from(wide.len()) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "text too large"));
    };
    let convert = |dst: *mut u8, dst_len: i32, replaced: &mut i32| unsafe {
        WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS, wide.as_ptr(), wide_len, dst, dst_len, std::ptr::null(), replaced)
    };
    let mut replaced: i32 = 0;
    let need = convert(std::ptr::null_mut(), 0, &mut replaced);
    if need <= 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut out = vec![0u8; need as usize];
    let got = convert(out.as_mut_ptr(), need, &mut replaced);
    if got <= 0 {
        return Err(std::io::Error::last_os_error());
    }
    out.truncate(got as usize);
    Ok((out, replaced != 0))
}

#[cfg(windows)]
pub(crate) fn code_page_number() -> u32 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetACP() -> u32;
    }
    unsafe { GetACP() }
}

#[cfg(not(windows))]
pub(crate) fn code_page_number() -> u32 {
    65001
}

/// 시스템 코드 페이지의 바이트. 거기 없는 글자는 `?` 가 되고, 어떤 글자였는지 함께 돌려준다.
#[cfg(windows)]
pub(crate) fn encode_code_page(text: &str) -> Result<(Vec<u8>, Option<String>), std::io::Error> {
    if code_page_number() == 65001 {
        return Ok((text.as_bytes().to_vec(), None));
    }
    let (bytes, replaced) = text_to_acp(text)?;
    if !replaced {
        return Ok((bytes, None));
    }
    // 무엇을 빼야 하는지 알 수 있게 앞의 몇 글자를 적는다.
    const SHOWN: usize = 5;
    let mut seen = std::collections::HashSet::new();
    let mut outside = text
        .chars()
        .filter(|c| !c.is_ascii() && seen.insert(*c))
        .filter(|c| !matches!(text_to_acp(c.encode_utf8(&mut [0; 4])), Ok((_, false))));
    let mut names: Vec<String> = outside.by_ref().take(SHOWN).map(|c| format!("{c} (U+{:04X})", c as u32)).collect();
    if outside.next().is_some() {
        names.push("…".to_string());
    }
    Ok((bytes, Some(names.join(", "))))
}

#[cfg(not(windows))]
pub(crate) fn encode_code_page(text: &str) -> Result<(Vec<u8>, Option<String>), std::io::Error> {
    Ok((text.as_bytes().to_vec(), None))
}

/// 시스템 코드 페이지의 바이트. 거기 없는 글자가 있으면 그 글자들을 적은 오류.
fn encode_acp_bytes(text: &str) -> Result<Vec<u8>, std::io::Error> {
    match encode_code_page(text)? {
        (bytes, None) => Ok(bytes),
        (_, Some(missing)) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, missing)),
    }
}

/// `delegate_task` 의 sub-agent 실행 seam — 테스트는 `set_delegate_runner` 로 fake 주입.
type DelegateFn = Box<dyn Fn(&str, &str, &str) -> (bool, String) + Send + Sync>;
// 잠금을 쥔 채 fake 를 부르지 않도록 Arc 로 꺼내 쓴다 — 동시 위임이 잠금에서 줄 서지 않는다.
type SharedDelegateFn = std::sync::Arc<dyn Fn(&str, &str, &str) -> (bool, String) + Send + Sync>;
static DELEGATE_RUNNER: std::sync::OnceLock<std::sync::Mutex<Option<SharedDelegateFn>>> =
    std::sync::OnceLock::new();

fn delegate_runner() -> &'static std::sync::Mutex<Option<SharedDelegateFn>> {
    DELEGATE_RUNNER.get_or_init(|| std::sync::Mutex::new(None))
}

/// 동기 호출 경계 전용(plan/08 P-8). 호출 스레드가 이미 Tokio 런타임 안일 수 있어(`block_on`
/// 중첩 패닉) 새 OS 스레드에서 1회용 `current_thread` 런타임으로 돌린다. 에이전트 루프는 이
/// 함수를 거치지 않고 `dispatch_delegate_task_async` 를 직접 `.await` 한다.
fn block_on_sync_boundary<T, Fut, F>(make: F, fail: fn(String) -> T) -> T
where
    F: FnOnce() -> Fut + Send,
    Fut: std::future::Future<Output = T>,
    T: Send,
{
    std::thread::scope(|s| {
        s.spawn(move || match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt.block_on(make()),
            Err(e) => fail(format!("delegate runtime failed: {e}")),
        })
        .join()
        .unwrap_or_else(|_| fail("delegate worker thread panicked".to_string()))
    })
}

/// `delegate_task` 도구 전체 — `execute()`의 "delegate_task" 분기에서 뽑아냈다(SH-10,
/// 코드감사 2026-12-01). `cancel_rx`는 포그라운드 경로에만 쓴다 — `agent.rs`가 실제 턴의
/// 취소 채널을 쥐고 있을 때 이 함수를 직접 부르면(디스패처를 거치지 않고) 하위 에이전트의
/// LLM 호출·재시도가 Stop 에 즉시 반응한다. `execute()`를 거치는 호출(배경 위임 포함)은
/// `None`을 넘기던 것과 동작이 같다.
///
/// 동기 진입점(`execute()`)용 경계 래퍼 — 본체는 `dispatch_delegate_task_async`.
pub fn dispatch_delegate_task(
    input: &Value,
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> ToolOutcome {
    block_on_sync_boundary(
        || dispatch_delegate_task_async(input, cwd, settings, cancel_rx),
        |msg| ToolOutcome::err(msg, json!({})),
    )
}

/// plan/08 P-8: 에이전트 루프가 직접 `.await` 하는 본체 — 중첩 런타임·`thread::scope` 없이
/// 호출한 런타임 위에서 하위 에이전트를 돌린다.
pub async fn dispatch_delegate_task_async(
    input: &Value,
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> ToolOutcome {
    let title = input["title"].as_str().unwrap_or("").to_string();
    let mut prompt = input["prompt"].as_str().unwrap_or("").to_string();
    let instruction = prompt.clone();
    // 등록 에이전트(구현 · 디버거)의 역할 프롬프트 — 대화 이력에는 남기지 않고 실행할 때만 지시문 앞에 붙는다.
    if let Some(role) = input[crate::agent_manager::ROLE_PROMPT_KEY].as_str().filter(|r| !r.trim().is_empty()) {
        prompt = format!("{role}\n\n{prompt}");
    }
    // 함께 보낼 이미지 — 메인의 지시와 같은 표시로 싣는다. 걸러 낸 것은 결과에 적는다.
    let images = &input[crate::agent_manager::IMAGES_KEY];
    let paths = |key: &str| -> Vec<&str> { images[key].as_array().into_iter().flatten().filter_map(Value::as_str).collect() };
    for path in paths("send") {
        prompt.push_str(&format!("\n\n[Attachment: {path}]"));
    }
    let sent_images = paths("send").len();
    let skipped_images = paths("skipped").join(", ");
    // 등록 에이전트에 따로 정한 온도·최대 토큰이 있으면 이 위임에만 적용한다.
    let generation = &input[crate::agent_manager::GENERATION_KEY];
    let mut own_settings = None;
    if let Some(st) = settings.filter(|_| generation.is_object()) {
        let mut s = st.clone();
        if let Some(t) = generation["temperature"].as_f64() {
            s.temperature = t;
        }
        if let Some(n) = generation["max_tokens"].as_u64().and_then(|n| u32::try_from(n).ok()) {
            s.max_tokens = n;
            s.max_tokens_explicit = true;
        }
        own_settings = Some(s);
    }
    let settings = own_settings.as_ref().or(settings);
    let background = input["background"].as_bool().unwrap_or(false);
    let write_scope: Vec<String> = input["write_scope"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let depends_on: Vec<String> = input["depends_on"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let acceptance: Vec<String> = input["acceptance"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let verify_command = input["verify_command"].as_str().unwrap_or("").to_string();
    // 에이전트 카탈로그 — 원본 `AgentCatalog`. `agent_id` 는 유효성 검증,
    // `category` 는 그대로(역할 이름). 둘 다 없으면 기본 `executor`.
    let catalog = crate::agents::AgentCatalog::default_catalog();
    let agent = match input["agent_id"].as_str() {
        Some(id) if catalog.is_valid(id) => id.to_string(),
        // 카테고리 이름(`executor` 등)도 받는다 — 모델이 흔히 그렇게 부른다.
        Some(id) if catalog.resolve(id).is_some() => id.to_string(),
        // M-9(plan/17): 없는 id 는 라벨로 통과시키지 않고 돌려보내 모델이 고치게 한다.
        Some(id) => {
            return ToolOutcome::err(
                &format!(
                    "unknown agent_id '{id}'. Known agent ids: {}; known categories: executor, readonly-advisor, research, search, media, planner, reviewer, orchestrator.",
                    catalog.ids().join(", ")
                ),
                json!({ "agent_id": id }),
            );
        }
        None => {
            let category = input["category"].as_str().unwrap_or("executor");
            if let Some(refused) = unknown_agent_name("category", category) {
                return refused;
            }
            category.to_string()
        }
    };
    // 배경 실행 기록 id 로 적은 의존도 작업 id 로 맞춘다 — 병합 순서·시작점이 작업 id 를 쓴다.
    let depends_on: Vec<String> = depends_on.iter().map(|d| resolve_task_id(d)).collect();
    let task_id = uuid::Uuid::new_v4().simple().to_string();
    let objective = crate::multiedit::SubagentRunner::build_objective(
        &title,
        &prompt,
        &depends_on,
        &acceptance,
        &verify_command,
    );
    // git 호출은 블로킹 풀에서 — 런타임 워커를 붙잡으면 동시에 시작한 위임이 줄을 선다.
    let (cwd_o, settings_o) = (cwd.to_path_buf(), settings.cloned());
    let (refusal, unseen) = await_blocking(move || match sandbox_refusal(&cwd_o, settings_o.as_ref()) {
        Some(why) => (Some(why), None),
        None => (None, unseen_changes_note(&cwd_o)),
    })
    .await;
    if let Some(why) = refusal {
        return ToolOutcome::err(why, json!({}));
    }
    let notes: Vec<String> = unseen
        .into_iter()
        .chain((!skipped_images.is_empty()).then(|| format!("Images not sent to the sub-agent (missing file, outside the workspace, or a name with ']'): {skipped_images}.")))
        .collect();
    let result_note = (!notes.is_empty()).then(|| notes.join(" "));
    let shown = crate::agent_manager::ShownDelegation { name: title.clone(), instruction, background, images: sent_images };
    if background {
        let has_runner = delegate_runner().lock().unwrap_or_else(|e| e.into_inner()).is_some() || settings.is_some();
        if !has_runner {
            return ToolOutcome::err(
                "delegate_task requires engine settings (provider) to run a sub-agent",
                json!({}),
            );
        }
        // M-9: 기다릴 작업 id 는 이미 알려진 것(기록되었거나 지금 돌고 있는 것)이어야 한다 — 모르는 id 는 영원히 기다리게 두지 않는다.
        if let Err(msg) = validate_background_dependencies(cwd, &depends_on) {
            return ToolOutcome::err(&msg, json!({ "depends_on": depends_on }));
        }
        let wid = match spawn_background_delegate(
            cwd,
            settings,
            if title.is_empty() { &agent } else { &title },
            &agent,
            &task_id,
            &objective,
            &write_scope,
            &depends_on,
            shown,
        ) {
            Ok(id) => id,
            Err(msg) => return ToolOutcome::err(msg, json!({ "agent": agent })),
        };
        let mut value = json!({
            "id": wid,
            "taskId": task_id,
            "agent": agent,
            "status": "running",
            "background": true,
        });
        if let Some(note) = &result_note {
            value["note"] = json!(note);
        }
        return ToolOutcome::ok(format!("background delegate started: {wid}"), value);
    }
    // Q-25: 앞에서 돌린(또는 돌고 있는) 작업에 기대는 전경 위임도 배경 위임과 같은 규칙을 따른다 — 모르는 id 는 되돌려 보내고,
    // 아직 도는 의존은 끝날 때까지 기다리며, 실패한 의존 위에서는 시작하지 않는다. 예전엔 검사 없이 바로 시작해
    // 끝나지 않은·실패한 작업의 결과를 바탕으로 일하곤 했다.
    if !depends_on.is_empty() {
        if let Err(msg) = validate_background_dependencies(cwd, &depends_on) {
            return ToolOutcome::err(&msg, json!({ "depends_on": depends_on }));
        }
        let mut wait_rx = cancel_rx.clone().unwrap_or_else(|| tokio::sync::watch::channel(false).1);
        if let Err(why) = wait_for_dependencies(cwd, &depends_on, &mut wait_rx).await {
            return ToolOutcome::err(&why, json!({ "depends_on": depends_on }));
        }
    }
    match delegate_run_with_meta_async(
        cwd,
        settings,
        &agent,
        &task_id,
        &objective,
        &write_scope,
        &depends_on,
        cancel_rx,
        shown,
    )
    .await
    {
        Some(r) => {
            let mut value = serde_json::to_value(&r).unwrap_or(json!({}));
            // RC5-4(실행 QA 5차): git 저장소가 아닌 작업 폴더에서는 위임 결과가 작업 폴더로 옮겨지지
            // 않는다(원본도 non-git 은 디렉터리 폴백뿐이고 되옮기는 단계가 없다). 그 사실을 숨기지 않는다.
            let wt = Path::new(&r.worktree_path);
            // git 이 제때 답하지 않은 것을 "저장소가 아니다" 로 알리지 않는다 — `.git` 이 없을 때만 그렇게 말한다.
            if wt.is_dir() && (crate::multiedit::repo_root(cwd).is_none() || !wt.join(".git").exists()) && non_git_worktree_has_files(wt) {
                value["warning"] = json!(plain_folder_warning(cwd, &r.worktree_path));
            }
            if let Some(note) = &result_note {
                value["note"] = json!(note);
            }
            if r.status == "completed" {
                // D-12(plan/14): 한 줄 "delegated to" 만 보이면 하위 에이전트가 무엇을 보고했는지 카드에 없다.
                ToolOutcome::ok(delegate_success_summary(&agent, &r.message), value)
            } else {
                // RC5-3: 실패한 위임(커밋 실패 포함)을 성공으로 돌려주지 않는다.
                let why = r.error.clone().unwrap_or_else(|| r.message.clone());
                ToolOutcome::err(&format!("delegate_task to {agent} failed: {why}"), value)
            }
        }
        None => ToolOutcome::err(
            "delegate_task requires engine settings (provider) to run a sub-agent",
            json!({}),
        ),
    }
}

/// 하위 에이전트는 git 워크트리에서 일한다 — 커밋이 없으면 빈 폴더에서 시작해 프로젝트 파일을 하나도 못 본다.
/// 설정 없는 호출(시험용 fake 실행기)은 실제 하위 에이전트가 없어 막지 않는다.
fn sandbox_refusal(cwd: &Path, settings: Option<&crate::config::Settings>) -> Option<String> {
    let allow = settings.map(|s| s.raw_bool("parallelAgents.allowNonGit", false)).unwrap_or(true);
    if allow {
        return None;
    }
    match crate::multiedit::head_state(cwd) {
        crate::multiedit::HeadState::Commit => return None,
        crate::multiedit::HeadState::NoCommit => {}
        crate::multiedit::HeadState::Refused(why) => return Some(crate::multiedit::refused_text(&why)),
        crate::multiedit::HeadState::NoAnswer => {
            return Some(crate::i18n::tr(
                "git 이 제때 답하지 않아 위임하지 않았습니다. 잠시 뒤 다시 시도하거나 직접 작업하세요.",
                "git did not answer in time, so nothing was delegated. Try again in a moment or do the work yourself.",
            ));
        }
    }
    Some(crate::i18n::tr(
        "위임하려면 커밋이 하나 이상 있는 git 저장소가 필요합니다. 하위 에이전트는 git 워크트리에서 일하므로, 없으면 빈 폴더에서 시작해 프로젝트 파일을 하나도 보지 못합니다. `git init` 후 커밋하거나 설정 parallelAgents.allowNonGit 을 켜세요.",
        "Delegation needs a git repository with at least one commit. The sub-agent works in a git worktree; without one it starts in an empty folder and sees none of the project files. Run `git init` and commit, or turn on parallelAgents.allowNonGit.",
    ))
}

/// 하위 에이전트가 못 보는(커밋하지 않은) 변경이 있다는 안내 — 결과에 적어 메인 에이전트가 "검토했다"고 믿지 않게 한다.
/// git 이 답하지 않은 것을 "변경 없음" 으로 읽지 않는다.
fn unseen_changes_note(cwd: &Path) -> Option<String> {
    match crate::p13_merge::execute_git_status_in(Some(cwd)) {
        Ok(files) if files.is_empty() => None,
        Ok(files) => Some(format!(
            "{} uncommitted change(s) in the workspace were not visible to the sub-agent (it works from the last commit).",
            files.len()
        )),
        Err(_) => crate::multiedit::repo_root(cwd).map(|_| {
            "git did not say whether the workspace has uncommitted changes; if it does, the sub-agent does not see them (it works from the last commit).".to_string()
        }),
    }
}

/// 의존 id 가 배경 실행 기록 id(`wid`)이면 작업 id 로 바꾼다.
fn resolve_task_id(dep: &str) -> String {
    let map = background_task_ids().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((tid, _)) = map.iter().find(|(_, wid)| wid.as_str() == dep) {
        return tid.clone();
    }
    let finished = finished_task_aliases().lock().unwrap_or_else(|e| e.into_inner());
    finished.get(dep).cloned().unwrap_or_else(|| dep.to_string())
}

/// 위임 성공 한 줄 요약 — 하위 에이전트 보고문의 앞부분(한 줄로 접어 400자까지)을 덧붙인다.
fn delegate_success_summary(agent: &str, report: &str) -> String {
    let flat = report.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return format!("delegated to {agent}");
    }
    let excerpt: String = flat.chars().take(400).collect();
    let more = if flat.chars().count() > 400 { "…" } else { "" };
    format!("delegated to {agent}: {excerpt}{more}")
}

/// 비-git 폴백 워크트리에 파일이 남았는가 (`.connect-code` 같은 결과 폴더만 있으면 아니다).
fn non_git_worktree_has_files(wt: &Path) -> bool {
    std::fs::read_dir(wt)
        .map(|it| it.flatten().any(|e| e.file_name() != ".connect-code"))
        .unwrap_or(false)
}

/// RC5-4: 비-git 작업 폴더에서 위임 결과가 적용되지 않았다는 경고.
fn non_git_delegate_warning(worktree: &str) -> String {
    format!(
        "This workspace is not a git repository, so the delegated changes were NOT applied to the workspace. They remain in {worktree} — copy them over manually, or initialize git (`git init` + an initial commit) so delegated work can be merged."
    )
}

/// 워크트리가 아닌 폴더에서 일한 결과가 작업 폴더에 오지 않았다는 안내 — 저장소 안이면 git 이 워크트리를 만들지 못한 것이다.
fn plain_folder_warning(cwd: &Path, worktree: &str) -> String {
    if crate::multiedit::repo_root(cwd).is_none() {
        return non_git_delegate_warning(worktree);
    }
    format!(
        "git did not make a worktree for this task, so the delegated changes are on no branch and were NOT applied to the workspace. They remain in {worktree} — copy the ones that are needed into the workspace."
    )
}

/// `delegate_task` 실행 — 격리 git 워크트리를 먼저 만들고 그 안에서 sub-agent 루프를 돌린 뒤
/// 변경분을 커밋하고 `ParallelAgentTaskStore` (`.connect-code/agents.json`) 에 기록한다.
#[allow(dead_code)]
fn delegate_run(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
    agent: &str,
    task_id: &str,
    objective: &str,
) -> Option<crate::multiedit::SubagentResult> {
    block_on_sync_boundary(
        || run_delegation(cwd, settings, agent, task_id, objective, &[], &[], None),
        |_| None,
    )
}

/// SH-10(코드감사 2026-12-01): `cancel_rx`는 포그라운드(턴을 막는) 위임에만 쓴다 —
/// `spawn_background_delegate`(진짜 백그라운드)는 설계상 메인 턴의 중지에 영향받지
/// 않아야 하므로 자기 전용 채널을 넘긴다.
///
/// plan/08 P-8: 예전에는 `thread::scope` 로 새 OS 스레드를 열고 그 안에서 `current_thread`
/// 런타임을 만들어 `block_on` 했다 — 호출한 Tokio 워커가 하위 에이전트 전체 기간 동안 묶였다.
/// 이제 호출한 런타임 위에서 `.await` 한다. 패닉 격리는 `catch_unwind` 로 유지한다.
#[allow(clippy::too_many_arguments)]
async fn delegate_run_with_meta_async(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
    agent: &str,
    task_id: &str,
    objective: &str,
    write_scope: &[String],
    depends_on: &[String],
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
    shown: crate::agent_manager::ShownDelegation,
) -> Option<crate::multiedit::SubagentResult> {
    let stopped = cancel_rx.clone();
    let work = run_delegation(cwd, settings, agent, task_id, objective, write_scope, depends_on, cancel_rx);
    match settings {
        Some(st) => crate::agent_manager::show_delegation(agent, shown, st, stopped, work).await,
        None => work.await,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_delegation(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
    agent: &str,
    task_id: &str,
    objective: &str,
    write_scope: &[String],
    depends_on: &[String],
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> Option<crate::multiedit::SubagentResult> {
    use futures_util::FutureExt;
    let fake = delegate_runner().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if fake.is_none() && settings.is_none() {
        return None;
    }
    // git 워크트리 준비 · 정리는 프로세스 스폰이라 블로킹 풀에서 — 같은 태스크의 다른 future 도 막지 않는다.
    let (cwd_o, task_o, deps_o) = (cwd.to_path_buf(), task_id.to_string(), depends_on.to_vec());
    let (wt_dir, work_dir, branch, start, has_head) = await_blocking(move || {
        // 선행 작업이 하나이고 아직 병합 전이면 그 결과에서 이어서 시작한다. 검토만 해서 바꾼 것이 없는 작업은 브랜치가 없으므로
        // 그 작업이 이어받은 작업에서 시작한다 — 마지막 커밋에서 시작하면 앞서 고친 것을 보지 못한다.
        let deps = crate::p18_compact::ParallelAgentTaskStore::load(&cwd_o).nearest_dependencies(&deps_o, |t| !t.changed_paths.is_empty());
        let single_dep = match deps.as_slice() {
            [one] => Some(format!("connect-medit/{one}")),
            _ => None,
        };
        let base = single_dep.filter(|b| {
            // 모르면 그 브랜치에서 시작해 본다 — 선행 작업의 결과 없이 시작하는 것보다 만들지 못했다고 알리는 편이 낫다.
            matches!(crate::p13_merge::branch_state(&cwd_o, b), crate::p13_merge::BranchState::Open(_) | crate::p13_merge::BranchState::Unknown)
        });
        let (dir, mut branch) = crate::multiedit::WorktreeManager::new(&cwd_o).create_git_checked(&task_o, base.as_deref());
        // 49차 BUG-026: 작업 폴더가 저장소 아래(repo/app)면 하위 에이전트도 워크트리의 같은 폴더에서 일한다 —
        // 맨 위에서 일하면 `a.txt` 가 사용자의 폴더 밖(repo/a.txt)에 생긴다.
        let below = crate::multiedit::repo_root(&cwd_o).and_then(|root| cwd_o.strip_prefix(root).ok()).filter(|_| branch.is_ok());
        let work = below.map_or_else(|| dir.clone(), |below| dir.join(below));
        if let Err(e) = std::fs::create_dir_all(&work) {
            branch = Err(format!("cannot create {}: {e}", work.display()));
        }
        let start = branch.as_ref().ok().and_then(|_| crate::multiedit::rev_parse(&dir, "HEAD"));
        // git 이 늦게 답하거나 거절한 것은 "커밋 없음" 이 아니다 — 그렇게 보면 빈 폴더에서 일한 결과가 말없이 버려진다.
        let has_head = branch.is_ok() || crate::multiedit::head_state(&cwd_o) != crate::multiedit::HeadState::NoCommit;
        (dir, work, branch, start, has_head)
    })
    .await;
    // git 저장소인데 워크트리를 못 만들면 빈 폴더에서 일을 시키지 않는다.
    let blocked = branch.as_ref().err().filter(|_| has_head && fake.is_none()).cloned();
    let branch_opt = branch.ok();
    let (ok, out) = match fake {
        _ if blocked.is_some() => (false, format!("could not create an isolated git worktree: {}", blocked.unwrap_or_default())),
        Some(f) => {
            let (a, t, o) = (agent.to_string(), task_id.to_string(), objective.to_string());
            tokio::task::spawn_blocking(move || f(&a, &t, &o))
                .await
                .unwrap_or_else(|_| (false, "delegate worker thread panicked".to_string()))
        }
        None => match settings {
            Some(st) => {
                let cancelled = cancel_rx.clone();
                // `oracle` 은 카탈로그가 "읽기 전용 고문" 으로 알리는 에이전트다 — 파일 쓰기·셸을 주지 않는다.
                let mut read_only = None;
                // `search` 는 카탈로그가 탐색자(`explore`)에 붙인 분류 이름이다.
                let explore = matches!(agent, "explore" | "explore-high" | "search");
                if explore || matches!(agent, "oracle" | "readonly-advisor") {
                    let mut s = st.clone();
                    s.permission_mode = PermissionMode::ReadOnly;
                    // plan2 P2-20: 가벼운 탐색은 추론을 낮춰 빠르게 돌린다(`subagents.slimExplore`).
                    if matches!(agent, "explore" | "search") && st.raw_bool("subagents.slimExplore", true) {
                        s.think = "low".into();
                        s.reasoning_effort = Some("low".into());
                    }
                    read_only = Some(s);
                }
                let st = read_only.as_ref().unwrap_or(st);
                let run = crate::agent::run_subagent(st, &work_dir, objective, cancel_rx);
                match std::panic::AssertUnwindSafe(run).catch_unwind().await {
                    // 중지해도 `Ok` 로 돌아온다 — 완료로 적으면 반쯤 한 작업이 병합·후속 작업 대상이 된다.
                    Ok(Ok(text)) if cancelled.as_ref().is_some_and(|rx| *rx.borrow()) => (false, format!("stopped by the user before finishing. {text}")),
                    Ok(Ok(text)) => (true, text),
                    Ok(Err(e)) => (false, e.to_string()),
                    Err(_) => (false, "delegate worker thread panicked".to_string()),
                }
            }
            None => (false, "delegate_task requires engine settings".into()),
        },
    };
    let (cwd_o, agent_o, task_o, objective_o) =
        (cwd.to_path_buf(), agent.to_string(), task_id.to_string(), objective.to_string());
    let (scope_o, deps_o) = (write_scope.to_vec(), depends_on.to_vec());
    await_blocking(move || {
        let wm = crate::multiedit::WorktreeManager::new(&cwd_o);
        finish_delegate_run(&wm, &cwd_o, &agent_o, &task_o, &objective_o, &scope_o, &deps_o, wt_dir, branch_opt, start, ok, out)
    })
    .await
}

/// 블로킹 작업을 Tokio 블로킹 풀에서 기다린다. 작업 안의 패닉은 예전(동기 호출)처럼 호출자에게 다시 던진다.
async fn await_blocking<T, F>(f: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(v) => v,
        Err(e) => match e.try_into_panic() {
            Ok(payload) => std::panic::resume_unwind(payload),
            Err(e) => panic!("blocking delegate step did not finish: {e}"),
        },
    }
}

/// 하위 에이전트가 끝난 뒤의 동기 정리 — 워크트리 커밋 · 정리, 작업 기록.
#[allow(clippy::too_many_arguments)]
fn finish_delegate_run(
    wm: &crate::multiedit::WorktreeManager,
    cwd: &Path,
    agent: &str,
    task_id: &str,
    objective: &str,
    write_scope: &[String],
    depends_on: &[String],
    wt_dir: PathBuf,
    branch_opt: Option<String>,
    start: Option<String>,
    ok: bool,
    out: String,
) -> Option<crate::multiedit::SubagentResult> {
    let (mut ok, mut out, mut left_elsewhere) = (ok, out, Vec::new());
    // 폴더와 빈 브랜치는 작업 기록을 적은 **뒤에** 지운다 — 그사이 엔진이 강제로 끝나면 폴더도 기록도 없는 브랜치만 남아
    // 어디에 있는지 아무도 말하지 못한다.
    let (mut folder_done, mut empty_branch) = (false, None);
    let changed_paths = if let Some(branch) = &branch_opt {
        let committed = crate::multiedit::WorktreeManager::return_to_branch(&wt_dir, branch)
            .and_then(|()| crate::multiedit::WorktreeManager::commit_worktree(&wt_dir, &format!("connect-medit: {agent} ({task_id})")));
        left_elsewhere = crate::multiedit::WorktreeManager::work_left_elsewhere(&wt_dir, branch);
        if !left_elsewhere.is_empty() {
            let names = left_elsewhere.join(", ");
            out = format!(
                "{}\n\n{out}",
                crate::i18n::tr(
                    &format!("[delegate] 하위 에이전트가 따로 남긴 것은 이 작업의 결과에 들어 있지 않아 병합되지 않습니다: {names}. 커밋은 `git log HEAD..<이름>` 으로 보고 `git merge <이름>` 으로, stash 는 `git stash show -p -u <번호>` 로 보고 `git stash apply <번호>` 로 가져오세요."),
                    &format!("[delegate] NOT part of this task's result, so not merged: work the sub-agent put elsewhere ({names}). Look at commits with `git log HEAD..<name>` and take them with `git merge <name>`; look at a stash with `git stash show -p -u <id>` and take it with `git stash apply <id>`."),
                )
            );
        }
        match committed {
            Ok(committed) => {
                // 시작 커밋부터의 전체 변경 — 하위 에이전트가 직접 커밋한 것도 빠뜨리지 않는다.
                let since_start = start.as_ref().and_then(|s| crate::p13_merge::changed_files(&wt_dir, &format!("{s}..HEAD")));
                let knows_start = since_start.is_some();
                let paths = since_start.unwrap_or(committed);
                // QA14-10: git 워크트리는 커밋이 끝나면 브랜치 ref(`connect-medit/<task_id>`)만 있으면 병합할 수
                // 있으므로 작업 디렉터리를 정리해 디스크 누수를 막고, 변경이 없으면 빈 브랜치도 삭제한다.
                // 49차 BUG-026: 하위 모듈 폴더에 쓴 파일은 커밋되지 않는다 — 말없이 지우지 않고 남기고 알린다.
                let stray: Vec<String> = crate::multiedit::submodule_paths(&wt_dir)
                    .into_iter()
                    .filter(|p| std::fs::read_dir(wt_dir.join(p)).is_ok_and(|mut it| it.next().is_some()))
                    .collect();
                // 무시되는 이름으로 쓴 파일도 커밋되지 않는다 — 말없이 지우면 "완료" 인데 파일이 없다.
                let ignored = crate::multiedit::ignored_new_files(&wt_dir);
                if stray.is_empty() && ignored.as_ref().is_some_and(|files| files.is_empty()) {
                    folder_done = true;
                } else {
                    // 남긴 워크트리가 브랜치를 붙들면 병합 뒤에 브랜치를 지우지 못한다.
                    let _ = crate::safe_git::output_within(
                        crate::safe_git::SafeGit::new(&wt_dir).command().args(["checkout", "-q", "--detach"]),
                        crate::safe_git::GIT_QUICK_TIMEOUT,
                    );
                    // 무시되는 파일만 남긴 작업(시험을 돌려 보기만 한 경우 등)은 실패가 아니다 — 안내만 붙인다.
                    ok &= stray.is_empty() || !paths.is_empty();
                    let kept = wt_dir.display().to_string();
                    let mut notes = Vec::new();
                    if !stray.is_empty() {
                        let folders = stray.join(", ");
                        notes.push(crate::i18n::tr(
                            &format!("[delegate] git 하위 모듈 폴더({folders})에 쓴 파일은 병합되지 않습니다. {kept} 에 남겨 두었으니 작업 폴더에서 직접 고쳐 주세요."),
                            &format!("[delegate] NOT merged: files written in git submodule folder(s) {folders} cannot be committed. They are kept in {kept}; make those changes directly in the workspace."),
                        ));
                    }
                    match ignored {
                        Some(files) if files.is_empty() => {}
                        Some(files) => {
                            let files = crate::multiedit::short_list(&files, 10);
                            notes.push(crate::i18n::tr(
                                &format!("[delegate] git 이 무시하는 이름의 파일은 병합되지 않습니다: {files}. {kept} 에 남겨 두었으니 필요한 것은 작업 폴더로 옮겨 주세요."),
                                &format!("[delegate] NOT merged, because git ignores these names: {files}. They are kept in {kept}; copy the ones that are needed into the workspace."),
                            ));
                        }
                        None => notes.push(crate::i18n::tr(
                            &format!("[delegate] git 이 답하지 않아 병합되지 않는 파일(git 이 무시하는 이름)이 있는지 확인하지 못했습니다. 작업한 폴더를 {kept} 에 남겨 두었습니다."),
                            &format!("[delegate] git did not answer, so it is not known whether the sub-agent also wrote files that git ignores (those are not merged). Its folder is kept in {kept}."),
                        )),
                    }
                    out = format!("{}\n\n{out}", notes.join("\n"));
                }
                empty_branch = paths.is_empty().then_some(knows_start);
                paths
            }
            Err(why) => {
                // RC5-3(실행 QA 5차): 기록하지 못한 변경은 워크트리에만 있다 — 지우지 않고 남겨 두며,
                // 결과도 실패로 알린다(병합할 브랜치가 없으므로 `changed_paths` 는 비운다).
                ok = false;
                out = format!(
                    "{out}\n\n[delegate] The sub-agent's changes could not be committed ({why}). They were NOT merged and are kept uncommitted in {} — nothing was deleted.",
                    wt_dir.display()
                );
                Vec::new()
            }
        }
    } else {
        // 비-git 폴백 디렉터리는 아무 파일도 남기지 않았을 때만 정리한다.
        let is_empty_dir = std::fs::read_dir(&wt_dir)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if is_empty_dir {
            let _ = std::fs::remove_dir_all(&wt_dir);
        } else if non_git_worktree_has_files(&wt_dir) {
            // RC5-4: 백그라운드(worker_task) 기록에도 남도록 결과 문구에 싣는다.
            out = format!("{out}\n\n[delegate] {}", plain_folder_warning(cwd, &wt_dir.to_string_lossy()));
        }
        Vec::new()
    };

    let branch = if changed_paths.is_empty() { String::new() } else { format!("connect-medit/{task_id}") };
    if !ok && !branch.is_empty() {
        // `apply_agent_merge` 는 실패한 작업을 합치지 않는다 — 하던 일이 어디 있는지 알려야 다시 하지 않는다.
        let files = crate::multiedit::short_list(&changed_paths, 10);
        out = crate::i18n::tr(
            &format!("{out}\n\n[delegate] 끝내지 못한 변경은 브랜치 {branch} 에 있습니다({files}). `git diff HEAD...{branch}` 로 보고, 쓸 만하면 `git merge {branch}` 로 합치세요."),
            &format!("{out}\n\n[delegate] Its unfinished changes are on branch {branch} ({files}). Look at them with `git diff HEAD...{branch}`; if they are useful, merge them with `git merge {branch}`."),
        );
    }

    // RC-8(실행 QA 4차): 읽기·추가·저장을 한 잠금 안에서 — 동시에 끝난 다른 위임의 기록을 덮지 않는다.
    crate::p18_compact::ParallelAgentTaskStore::update(cwd, |store| {
        store.add(crate::p18_compact::ParallelAgentTask {
            id: task_id.to_string(),
            title: objective.lines().next().unwrap_or(agent).to_string(),
            objective: objective.to_string(),
            status: if ok { "completed" } else { "failed" }.to_string(),
            write_scope: write_scope.to_vec(),
            changed_paths,
            depends_on: depends_on.to_vec(),
            blocked_on_deps: Vec::new(),
            left_elsewhere,
        });
    });
    if folder_done {
        wm.remove(task_id);
    }
    if let Some(knows_start) = empty_branch {
        let branch = format!("connect-medit/{task_id}");
        if knows_start {
            // 시작점과 내용이 같다 — 선행 작업에서 이어 시작한 브랜치도 잃을 것이 없다.
            let _ = crate::safe_git::output_within(
                crate::safe_git::SafeGit::new(cwd).command().args(["branch", "-D", branch.as_str()]),
                crate::safe_git::GIT_QUICK_TIMEOUT,
            );
        } else {
            crate::p13_merge::delete_merged_branch(cwd, &branch);
        }
    }

    Some(crate::multiedit::SubagentResult {
        agent: agent.to_string(),
        task_id: task_id.to_string(),
        status: if ok { "completed" } else { "failed" }.to_string(),
        worktree_path: if wt_dir.is_dir() { wt_dir.to_string_lossy().into_owned() } else { String::new() },
        branch,
        message: out.clone(),
        error: if ok { None } else { Some(out) },
        rounds: 1,
        report: None,
    })
}

/// 이 프로세스에서 돌고 있는 백그라운드 위임 — (작업 id, 스레드, 작업공간).
type BackgroundJob = (String, std::thread::JoinHandle<()>, PathBuf);
static BACKGROUND_JOBS: std::sync::Mutex<Vec<BackgroundJob>> = std::sync::Mutex::new(Vec::new());
static BACKGROUND_CANCELS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, tokio::sync::watch::Sender<bool>>>,
> = std::sync::OnceLock::new();

fn background_cancels(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, tokio::sync::watch::Sender<bool>>> {
    BACKGROUND_CANCELS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 실행 중인 백그라운드 위임 스레드에 중지 신호를 보낸다 (`worker_task_stop` / `background_cancel`).
pub fn cancel_background_job(id: &str) -> bool {
    if let Ok(map) = background_cancels().lock() {
        if let Some(tx) = map.get(id) {
            let _ = tx.send(true);
            return true;
        }
    }
    false
}

/// 완료된 백그라운드 위임 JoinHandle 을 정리한다 (`--daemon` 수명 누적 방지 · `QA14-10`).
pub fn prune_finished_background_jobs() {
    let finished: Vec<BackgroundJob> = {
        let Ok(mut jobs) = BACKGROUND_JOBS.lock() else {
            return;
        };
        let mut done = Vec::new();
        let mut keep = Vec::new();
        for job in jobs.drain(..) {
            if job.1.is_finished() {
                done.push(job);
            } else {
                keep.push(job);
            }
        }
        *jobs = keep;
        done
    };
    for (_, handle, _) in finished {
        let _ = handle.join();
    }
}

/// 모든 백그라운드 위임 스레드에 중지 신호를 보내고 완료된 핸들을 정리한다 (`QA14-05` · `QA14-10`).
pub fn cancel_all_background_jobs() {
    if let Ok(map) = background_cancels().lock() {
        for tx in map.values() {
            let _ = tx.send(true);
        }
    }
    prune_finished_background_jobs();
}

/// 끝났지만 결과를 아무도 보지 않은 백그라운드 위임.
struct FinishedJob {
    workspace: PathBuf,
    wid: String,
    task_id: String,
    title: String,
    ok: bool,
}

static FINISHED_JOBS: std::sync::Mutex<Vec<FinishedJob>> = std::sync::Mutex::new(Vec::new());

/// 끝났지만 모델이 결과를 읽지 않은 이 작업공간의 백그라운드 위임(제목, 성공 여부). 한 번 돌려준 것은 다시 주지 않는다.
/// 모델이나 사용자가 중지한 것은 들지 않는다.
pub fn take_finished_background_jobs(cwd: &Path) -> Vec<(String, bool)> {
    let mut jobs = FINISHED_JOBS.lock().unwrap_or_else(|e| e.into_inner());
    let (mine, others): (Vec<_>, Vec<_>) = jobs.drain(..).partition(|job| job.workspace == cwd);
    *jobs = others;
    mine.into_iter().map(|job| (job.title, job.ok)).collect()
}

/// 모델이 끝난 작업의 결과를 읽었거나 병합했다 — 끝났다고 따로 알리지 않는다. `id` 는 기록 id 이거나 작업 id 다.
fn finished_job_was_seen(id: &str) {
    FINISHED_JOBS.lock().unwrap_or_else(|e| e.into_inner()).retain(|job| job.wid != id && job.task_id != id);
}

struct BgCancelCleanup(String, String);
impl Drop for BgCancelCleanup {
    fn drop(&mut self) {
        if let Ok(mut map) = background_cancels().lock() {
            map.remove(&self.0);
        }
        // 기록(agents.json)은 이미 써졌으므로 이 항목을 지워도 의존하는 작업이 결과를 놓치지 않는다.
        // `wid` 는 모델에게 이미 돌려준 id 라 끝난 뒤에도 작업 id 로 바꿀 수 있게 남긴다.
        if let Ok(mut map) = background_task_ids().lock() {
            if let Some(wid) = map.remove(&self.1) {
                remember_finished_alias(wid, self.1.clone());
            }
        }
    }
}

/// 지금 돌고 있는 백그라운드 위임의 `taskId → 작업 기록 id(wid)` — 의존하는 작업이 "아직 도는 중"과 "모르는 id"를 구분한다.
static BACKGROUND_TASK_IDS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::OnceLock::new();

fn background_task_ids() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    BACKGROUND_TASK_IDS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 끝난 백그라운드 위임의 `wid → taskId`.
fn finished_task_aliases() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static ALIASES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    ALIASES.get_or_init(Default::default)
}

/// 끝난 배경 위임의 `wid → taskId` 별칭을 기억한다. 상주 엔진에서 끝없이 쌓이지 않게 가장 오래된 것부터 잊는다(plan/44 S-08) —
/// 별칭은 "방금 끝난 작업의 id 로 의존을 건 작업"이 쓰는 것이라 최근 것만 있으면 된다.
const MAX_FINISHED_ALIASES: usize = 1000;

fn remember_finished_alias(wid: String, task_id: String) {
    static ORDER: std::sync::OnceLock<std::sync::Mutex<std::collections::VecDeque<String>>> = std::sync::OnceLock::new();
    let mut order = ORDER.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    let mut map = finished_task_aliases().lock().unwrap_or_else(|e| e.into_inner());
    if map.insert(wid.clone(), task_id).is_none() {
        order.push_back(wid);
    }
    while order.len() > MAX_FINISHED_ALIASES {
        if let Some(oldest) = order.pop_front() {
            map.remove(&oldest);
        }
    }
}

/// 의존하는 작업을 기다리는 최대 시간(밀리초) — 기본 30분. 시험이 줄여 쓴다.
static DEPENDENCY_WAIT_LIMIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(30 * 60 * 1000);
/// `background_output` 이 아직 도는 작업의 소식을 기다리는 최대 시간(밀리초). 시험이 줄여 쓴다.
static BACKGROUND_OUTPUT_WAIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(30_000);

#[derive(Debug, PartialEq, Eq)]
enum DependencyState {
    /// 끝났고 성공했다.
    Done,
    /// 아직 돌고 있다.
    Running,
    /// 끝났으나 실패했다.
    Failed(String),
    /// 기록도 없고 돌고 있지도 않다.
    Unknown,
}

/// 의존 id(= `taskId`, 또는 `background: true` 호출이 돌려준 작업 기록 id) 의 현재 상태.
fn dependency_state(cwd: &Path, dep: &str) -> DependencyState {
    let task_id = {
        let map = background_task_ids().lock().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(dep) {
            // 돌고 있다 — 단, 끝나는 순간 기록이 먼저 써지고 이 항목이 나중에 지워지므로 기록을 먼저 본다.
            Some(dep.to_string())
        } else {
            map.iter().find(|(_, wid)| wid.as_str() == dep).map(|(tid, _)| tid.clone())
        }
    };
    // 끝난 배경 실행의 `wid` 는 작업 id 로 바꿔 기록을 찾는다(기록이 없으면 여전히 "모르는 id").
    let finished = finished_task_aliases().lock().unwrap_or_else(|e| e.into_inner()).get(dep).cloned();
    let lookup = task_id.as_deref().or(finished.as_deref()).unwrap_or(dep);
    let store = crate::p18_compact::ParallelAgentTaskStore::load(cwd);
    if let Some(rec) = store.get(lookup) {
        return match rec.status.as_str() {
            "failed" | "cancelled" | "canceled" => DependencyState::Failed(format!("task {lookup} {}", rec.status)),
            "pending" | "running" => DependencyState::Running,
            _ => DependencyState::Done,
        };
    }
    if task_id.is_some() {
        DependencyState::Running
    } else {
        DependencyState::Unknown
    }
}

fn validate_background_dependencies(cwd: &Path, depends_on: &[String]) -> Result<(), String> {
    for dep in depends_on {
        if dependency_state(cwd, dep) == DependencyState::Unknown {
            let mut known: Vec<String> = crate::p18_compact::ParallelAgentTaskStore::load(cwd)
                .list()
                .iter()
                .map(|t| t.id.clone())
                .collect();
            known.extend(background_task_ids().lock().unwrap_or_else(|e| e.into_inner()).keys().cloned());
            known.sort();
            known.dedup();
            let shown: Vec<String> = known.into_iter().rev().take(12).collect();
            return Err(format!(
                "depends_on: unknown task id '{dep}'. Use the `taskId` returned by an earlier delegate_task call. Known task ids: [{}]",
                shown.join(", ")
            ));
        }
    }
    Ok(())
}

/// 의존하는 작업이 모두 **성공**으로 끝날 때까지 기다린다 — 하나라도 실패하면 곧바로 실패(연쇄), 취소·시간 초과도 실패.
async fn wait_for_dependencies(
    cwd: &Path,
    deps: &[String],
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let limit = Duration::from_millis(DEPENDENCY_WAIT_LIMIT_MS.load(std::sync::atomic::Ordering::Relaxed));
    let deadline = Instant::now() + limit;
    loop {
        let mut all_done = true;
        for dep in deps {
            match dependency_state(cwd, dep) {
                DependencyState::Done => {}
                DependencyState::Running => all_done = false,
                DependencyState::Failed(why) => return Err(format!("dependency '{dep}' failed ({why}); this task was not started")),
                DependencyState::Unknown => {
                    return Err(format!("dependency '{dep}' ended without a result; this task was not started"))
                }
            }
        }
        if all_done {
            return Ok(());
        }
        if *cancel.borrow() {
            return Err("cancelled while waiting for dependencies; this task was not started".to_string());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out after {}s waiting for dependencies; this task was not started",
                limit.as_secs()
            ));
        }
        // 취소 알림이 오면 바로 깨고, 보낸 쪽이 사라졌으면(Err) 단순 대기로 돌아간다.
        if let Ok(Err(_)) = tokio::time::timeout(Duration::from_millis(500), cancel.changed()).await {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

/// 카탈로그에 없는 에이전트·분류 이름이면 거절 — 오타가 쓰기 가능한 위임으로 조용히 실행되지 않게(plan/46 K-12).
fn unknown_agent_name(field: &str, name: &str) -> Option<ToolOutcome> {
    let catalog = crate::agents::AgentCatalog::default_catalog();
    if catalog.is_valid(name) || catalog.resolve(name).is_some() || name == "explore-high" {
        return None;
    }
    Some(ToolOutcome::err(
        &format!(
            "unknown {field} '{name}'. Known agent ids: {}; known categories: executor, readonly-advisor, research, search, media, planner, reviewer, orchestrator.",
            catalog.ids().join(", ")
        ),
        json!({ field: name }),
    ))
}

/// 작업 기록을 만들고 별도 스레드에서 하위 에이전트를 돌린다. 기록 id 를 돌려준다.
#[allow(clippy::too_many_arguments)]
fn spawn_background_delegate(
    cwd: &Path,
    settings: Option<&crate::config::Settings>,
    title: &str,
    agent: &str,
    task_id: &str,
    objective: &str,
    write_scope: &[String],
    depends_on: &[String],
    shown: crate::agent_manager::ShownDelegation,
) -> Result<String, String> {
    prune_finished_background_jobs();
    // 한도 검사부터 등록(`BACKGROUND_JOBS`)까지 한 잠금 — 동시에 들어온 두 호출이 같은 빈 자리를 보고 한도를 넘지 않게(plan/44 S-09).
    let _spawn_guard = BACKGROUND_SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let max_concurrency = settings
        .map(|s| s.raw_u64("backgroundTasks.defaultConcurrency", 2).clamp(1, 16) as usize)
        .unwrap_or(4);
    // 의존하는 작업을 기다리는 중인 스레드는 아직 일을 하지 않는다 — 실행 한도에 세지 않는다(plan/44 S-09).
    // 기다리는 작업이 실행 자리를 차지하면 의존 사슬(A→B)만으로 한도가 차 독립 작업 C 가 거절됐다.
    let waiting = BACKGROUND_WAITING.load(std::sync::atomic::Ordering::SeqCst);
    // 의존하는 작업은 자리가 없어도 접수한다 — 의존이 풀린 뒤 자리가 날 때까지 `wait_for_execution_slot` 이 기다린다.
    if depends_on.is_empty() && running_background_jobs().saturating_sub(waiting) >= max_concurrency {
        return Err(format!(
            "backgroundTasks.defaultConcurrency limit ({max_concurrency}) reached"
        ));
    }
    // 기다리는 스레드가 끝없이 쌓이지 않게 따로 상한을 둔다(각자 최대 30분 동안 0.5초마다 기록을 읽는다).
    if !depends_on.is_empty() && waiting >= MAX_WAITING_BACKGROUND_JOBS {
        return Err(format!(
            "too many background tasks are waiting for dependencies ({waiting}); wait for some to finish"
        ));
    }
    // E-5(QA 3차): 읽기·수정·저장을 한 잠금 안에서 — 동시에 끝나는 다른 위임의 기록을 덮지 않는다.
    let wid = crate::background::WorkerTaskStore::update(cwd, |store| {
        let wid = store.create(title, objective);
        store.claim(&wid);
        let _ = store.append_output(&wid, &format!("started delegate agent '{agent}' ({task_id})"));
        wid
    });
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    if let Ok(mut map) = background_cancels().lock() {
        map.insert(wid.clone(), cancel_tx);
    }
    if let Ok(mut map) = background_task_ids().lock() {
        map.insert(task_id.to_string(), wid.clone());
    }
    if !depends_on.is_empty() {
        crate::background::WorkerTaskStore::update(cwd, |store| {
            let _ = store.append_output(&wid, &format!("waiting for dependencies: {}", depends_on.join(", ")));
        });
    }
    let (cwd_bg, settings_bg) = (cwd.to_path_buf(), settings.cloned());
    let (agent_bg, objective_bg) = (agent.to_string(), objective.to_string());
    let (wid_bg, task_bg, title_bg) = (wid.clone(), task_id.to_string(), title.to_string());
    let stopped = cancel_rx.clone();
    let max_bg = max_concurrency;
    let (scope_bg, deps_bg) = (write_scope.to_vec(), depends_on.to_vec());
    // 스레드가 시작하기 전에 센다 — 시작 직후의 틈에 다른 호출이 이 작업을 "실행 중"으로 세지 않게.
    let mut waiting_slot = (!depends_on.is_empty()).then(WaitingSlot::new);
    let handle = std::thread::spawn(move || {
        let _cleanup = BgCancelCleanup(wid_bg.clone(), task_bg.clone());
        // SX-5(코드감사 2026-12-02 2차): `delegate_run_with_meta` 가 패닉하면 아래 `store.complete`
        // 가 영원히 호출되지 않아 `workers.json` 레코드가 "status":"running" 에 영구 고정된다
        // (SX-1 과 같은 패턴, 엔진 백그라운드 위임 쪽에는 격리가 없었다). catch_unwind 로 감싸
        // 패닉도 실패 완료로 기록한다.
        // plan/08 P-8: 이 스레드는 Tokio 컨텍스트가 없는 새 OS 스레드라 여기가 런타임 경계다(1회 생성).
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
            rt.block_on(async {
                // M-9: 의존하는 작업이 끝나기를 먼저 기다린다. 실패·취소·시간 초과면 시작하지 않고 실패로 기록해
                // 이 작업에 의존하는 다음 작업도 연쇄로 실패하게 한다.
                if !deps_bg.is_empty() {
                    let mut wait_rx = cancel_rx.clone();
                    let mut waited = wait_for_dependencies(&cwd_bg, &deps_bg, &mut wait_rx).await;
                    if waited.is_ok() {
                        // 의존이 풀렸다 — 실행 한도에 자리가 날 때까지 더 기다린 뒤 시작한다. 한도는 새로 들어오는 호출만이 아니라
                        // 풀려 나오는 작업에도 적용돼야 한다(안 그러면 한꺼번에 풀린 작업이 한도를 넘어 동시에 돈다).
                        waited = wait_for_execution_slot(max_bg, &mut waiting_slot, &mut wait_rx).await;
                    }
                    drop(waiting_slot.take()); // 어떤 경로로든 기다림이 끝났다.
                    if let Err(why) = waited {
                        crate::p18_compact::ParallelAgentTaskStore::update(&cwd_bg, |store| {
                            store.add(crate::p18_compact::ParallelAgentTask {
                                id: task_bg.clone(),
                                title: objective_bg.lines().next().unwrap_or(&agent_bg).to_string(),
                                objective: objective_bg.clone(),
                                status: "failed".to_string(),
                                write_scope: scope_bg.clone(),
                                changed_paths: Vec::new(),
                                depends_on: deps_bg.clone(),
                                blocked_on_deps: deps_bg.clone(),
                                left_elsewhere: Vec::new(),
                            });
                        });
                        return Some(crate::multiedit::SubagentResult {
                            agent: agent_bg.clone(),
                            task_id: task_bg.clone(),
                            status: "failed".to_string(),
                            worktree_path: String::new(),
                            branch: String::new(),
                            message: why.clone(),
                            error: Some(why),
                            rounds: 0,
                            report: None,
                        });
                    }
                }
                delegate_run_with_meta_async(
                    &cwd_bg,
                    settings_bg.as_ref(),
                    &agent_bg,
                    &task_bg,
                    &objective_bg,
                    &scope_bg,
                    &deps_bg,
                    Some(cancel_rx),
                    shown,
                )
                .await
            })
        }));
        let (ok, message) = match result {
            Ok(Some(r)) => (r.status == "completed", r.message),
            Ok(None) => (false, "delegate runner unavailable".to_string()),
            Err(panic) => {
                let msg = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "delegate task panicked".to_string());
                eprintln!("[background-delegate] task {wid_bg} panicked: {msg}");
                (false, format!("delegate task panicked: {msg}"))
            }
        };
        // 기록보다 먼저 올린다 — 기록을 보고 결과를 읽은 모델이 이 목록에서 지울 수 있게.
        if !*stopped.borrow() {
            let job = FinishedJob { workspace: cwd_bg.clone(), wid: wid_bg.clone(), task_id: task_bg.clone(), title: title_bg, ok };
            FINISHED_JOBS.lock().unwrap_or_else(|e| e.into_inner()).push(job);
        }
        // E-5(QA 3차): 완료 기록은 최신 파일 위에서, 한 잠금 안에서 (낡은 스냅샷으로 덮지 않는다).
        crate::background::WorkerTaskStore::update(&cwd_bg, |store| {
            let _ = store.complete(&wid_bg, ok, &message);
        });
    });
    if let Ok(mut jobs) = BACKGROUND_JOBS.lock() {
        jobs.push((wid.clone(), handle, cwd.to_path_buf()));
    }
    Ok(wid)
}

/// 한도 검사 → 등록 사이를 직렬화한다(S-09).
static BACKGROUND_SPAWN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// 의존하는 작업을 기다리는 중인 백그라운드 위임 스레드 수.
static BACKGROUND_WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// 기다리는 백그라운드 위임의 동시 상한.
const MAX_WAITING_BACKGROUND_JOBS: usize = 16;

/// `BACKGROUND_WAITING` 에 한 자리 — 놓으면(drop, 패닉 포함) 자동으로 돌려준다.
struct WaitingSlot;
impl WaitingSlot {
    fn new() -> Self {
        BACKGROUND_WAITING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        WaitingSlot
    }
}
impl Drop for WaitingSlot {
    fn drop(&mut self) {
        BACKGROUND_WAITING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 의존이 풀린 작업이 실행 자리가 날 때까지 기다린다. 자리가 나면(= 나를 뺀 실행 중 작업 수가 한도 미만) 대기 자리를 놓고 `Ok`.
/// 한도 검사와 자리 이동은 `BACKGROUND_SPAWN_LOCK` 안에서 해, 새 작업의 한도 검사와 엇갈리지 않는다.
async fn wait_for_execution_slot(
    max_concurrency: usize,
    slot: &mut Option<WaitingSlot>,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    loop {
        {
            let _guard = BACKGROUND_SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            // `running` 과 `waiting` 모두 나 자신을 포함한다 — 빼면 나를 뺀 실행 중 수다.
            let executing = running_background_jobs().saturating_sub(BACKGROUND_WAITING.load(std::sync::atomic::Ordering::SeqCst));
            if executing < max_concurrency {
                drop(slot.take());
                return Ok(());
            }
        }
        if *cancel.borrow() {
            return Err("cancelled while waiting for a free execution slot; this task was not started".to_string());
        }
        if let Ok(Err(_)) = tokio::time::timeout(Duration::from_millis(200), cancel.changed()).await {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// 아직 끝나지 않은 백그라운드 위임 수.
pub fn running_background_jobs() -> usize {
    BACKGROUND_JOBS
        .lock()
        .map(|jobs| jobs.iter().filter(|(_, h, _)| !h.is_finished()).count())
        .unwrap_or(0)
}

/// `workspace` 에서 맡긴 것 가운데 아직 끝나지 않은 백그라운드 위임의 id.
pub fn unfinished_background_jobs(workspace: &Path) -> Vec<String> {
    BACKGROUND_JOBS
        .lock()
        .map(|jobs| jobs.iter().filter(|(_, h, dir)| dir == workspace && !h.is_finished()).map(|(id, _, _)| id.clone()).collect())
        .unwrap_or_default()
}

/// 멈추라고 한 백그라운드 위임이 하던 일을 브랜치에 저장하도록 기다리는 최대 시간. 보통 1~2초면 끝난다.
const SAVE_GRACE: Duration = Duration::from_secs(10);

/// 프로세스를 끝내기 전에 `workspace` 의 백그라운드 위임을 기다린다 — 끝내면 스레드가 죽어 일이 사라진다.
/// `limit` 이 지나거나 `stop` 이 참이면 남은 작업에 중지를 알리고, 하던 일을 저장할 시간을 준 뒤 그 수를 돌려준다.
pub fn finish_background_jobs(workspace: &Path, limit: Duration, stop: &dyn Fn() -> bool) -> usize {
    let deadline = Instant::now() + limit;
    while !unfinished_background_jobs(workspace).is_empty() && Instant::now() < deadline && !stop() {
        std::thread::sleep(Duration::from_millis(100));
    }
    // Q-40: 기록만 실패로 바꾸고 스레드를 그냥 두면 하위 에이전트가 계속 돌며 워크트리·프로세스를 붙잡는다 —
    // 먼저 중지 신호를 보내 스스로 정리하며 끝나게 한다.
    let told = unfinished_background_jobs(workspace);
    for id in &told {
        cancel_background_job(id);
    }
    let deadline = Instant::now() + SAVE_GRACE;
    while !told.is_empty() && !unfinished_background_jobs(workspace).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let Ok(mut jobs) = BACKGROUND_JOBS.lock() else {
        return told.len();
    };
    let (mine, others) = jobs.drain(..).partition::<Vec<_>, _>(|(_, _, dir)| dir == workspace);
    *jobs = others;
    for (id, handle, _) in mine {
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            crate::background::WorkerTaskStore::update(workspace, |store| {
                let _ = store.complete(&id, false, "실행이 끝나 작업을 마치지 못하고 중단했습니다.");
            });
        }
    }
    told.len()
}

/// 테스트용 — `delegate_task` 의 sub-agent 실행을 fake 로 교체한다.
pub fn set_delegate_runner(f: Option<DelegateFn>) {
    *delegate_runner().lock().unwrap_or_else(|e| e.into_inner()) = f.map(std::sync::Arc::from);
}

// ---------------------------------------------------------------- 헬퍼

/// 셸 명령 하나가 기다리는 최대 시간(초).
const MAX_BASH_TIMEOUT_SECS: u64 = crate::shell_timeouts::EXTENDED_MAX_SECS;

/// bash timeout — `None` 은 60초. 600초를 넘는 값은 시간 초과 뒤 허락받은 명령에만 남는다(`shell_timeouts::admit`).
pub fn clamp_timeout(v: Option<u64>) -> u64 {
    v.map(|t| t.clamp(1, MAX_BASH_TIMEOUT_SECS)).unwrap_or(60)
}

/// 셸 명령을 실행할 때 프로세스 트리를 함께 종료할 수 있도록 자식과 손자 프로세스를 정리한다 (`BUG-001` · `BUG-007`).
pub fn kill_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(target_os = "windows")]
    crate::process_tree::kill(pid);
    #[cfg(not(target_os = "windows"))]
    {
        let _ = std::process::Command::new("pkill")
            .args(["-TERM", "-P", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// `pid` 가 띄운 프로세스들. 이 OS 에서 알 수 없으면 `None`.
pub(crate) fn child_processes(pid: u32) -> Option<std::collections::HashSet<u32>> {
    #[cfg(target_os = "windows")]
    return Some(crate::process_tree::descendants(pid));
    #[cfg(not(target_os = "windows"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(target_os = "windows")]
pub(crate) struct ChildJobGuard(isize);

#[cfg(target_os = "windows")]
#[repr(C)]
#[derive(Default)]
struct JobAccounting {
    times: [i64; 4],
    page_faults: u32,
    total_processes: u32,
    active_processes: u32,
    terminated_processes: u32,
}

#[cfg(target_os = "windows")]
impl ChildJobGuard {
    pub(crate) fn attach(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct BasicLimitInfo {
            per_process_user_time_limit: i64,
            per_job_user_time_limit: i64,
            limit_flags: u32,
            minimum_working_set_size: usize,
            maximum_working_set_size: usize,
            active_process_limit: u32,
            affinity: usize,
            priority_class: u32,
            scheduling_class: u32,
        }
        #[repr(C)]
        struct IoCounters {
            read_operation_count: u64,
            write_operation_count: u64,
            other_operation_count: u64,
            read_transfer_count: u64,
            write_transfer_count: u64,
            other_transfer_count: u64,
        }
        #[repr(C)]
        struct ExtendedLimitInfo {
            basic: BasicLimitInfo,
            io: IoCounters,
            process_memory_limit: usize,
            job_memory_limit: usize,
            peak_process_memory_used: usize,
            peak_job_memory_used: usize,
        }
        extern "system" {
            fn CreateJobObjectW(attrs: *const core::ffi::c_void, name: *const u16) -> isize;
            fn SetInformationJobObject(
                job: isize,
                class: u32,
                info: *const core::ffi::c_void,
                len: u32,
            ) -> i32;
            fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
            fn TerminateJobObject(job: isize, exit_code: u32) -> i32;
            fn CloseHandle(handle: isize) -> i32;
        }
        const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
        const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
        unsafe {
            let job = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if job == 0 {
                return None;
            }
            let mut info: ExtendedLimitInfo = core::mem::zeroed();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<ExtendedLimitInfo>() as u32,
            );
            let proc_handle = child.as_raw_handle() as isize;
            if AssignProcessToJobObject(job, proc_handle) == 0 {
                let _ = TerminateJobObject(job, 1);
                let _ = CloseHandle(job);
                return None;
            }
            Some(ChildJobGuard(job))
        }
    }

    /// 직접 띄운 셸이 끝난 뒤에도 작업 객체에 살아 있는 프로세스 수.
    fn lingering(&self) -> u32 {
        /// 막 끝나는 중인 프로세스를 남은 것으로 세지 않기 위한 여유.
        const SETTLE: std::time::Duration = std::time::Duration::from_millis(300);
        if self.active_processes() == 0 {
            return 0;
        }
        std::thread::sleep(SETTLE);
        self.active_processes()
    }

    pub(crate) fn active_processes(&self) -> u32 {
        self.accounting().map_or(0, |a| a.active_processes)
    }

    /// 작업에 속한 프로세스(끝난 것 포함)가 쓴 사용자+커널 CPU 시간.
    fn cpu_time(&self) -> Option<std::time::Duration> {
        let a = self.accounting()?;
        // 100ns 단위.
        Some(std::time::Duration::from_nanos((a.times[0].max(0) as u64).saturating_add(a.times[1].max(0) as u64).saturating_mul(100)))
    }

    fn accounting(&self) -> Option<JobAccounting> {
        // `JOBOBJECT_BASIC_ACCOUNTING_INFORMATION`.
        extern "system" {
            fn QueryInformationJobObject(job: isize, class: i32, info: *mut core::ffi::c_void, length: u32, returned: *mut u32) -> i32;
        }
        const BASIC_ACCOUNTING: i32 = 1;
        let mut info = JobAccounting::default();
        // SAFETY: 살아 있는 작업 핸들과 크기를 적어 넘기는 지역 버퍼.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0,
                BASIC_ACCOUNTING,
                &mut info as *mut _ as *mut core::ffi::c_void,
                core::mem::size_of::<JobAccounting>() as u32,
                core::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(info)
    }

    pub(crate) fn terminate(&self) {
        extern "system" {
            fn TerminateJobObject(job: isize, exit_code: u32) -> i32;
        }
        if self.0 != 0 {
            unsafe {
                let _ = TerminateJobObject(self.0, 1);
            }
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ChildJobGuard {
    fn drop(&mut self) {
        extern "system" {
            fn CloseHandle(handle: isize) -> i32;
        }
        if self.0 != 0 {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = 0;
        }
    }
}

/// 셸 실행 최대 수집 바이트(스트림당 머리 128KB + 꼬리 128KB) (`BUG-007`).
const MAX_BASH_STREAM_COLLECT_BYTES: usize = 256 * 1024;
const MAX_BASH_HALF_BYTES: usize = MAX_BASH_STREAM_COLLECT_BYTES / 2;
/// plan2 P2-23: 잘린 출력의 전체를 보관하는 상한.
const MAX_BASH_SPILL_BYTES: usize = 8 * 1024 * 1024;
/// 보관본이 상한에서 끊겼다는 표시 — 뒤에는 아무것도 붙이지 않는다.
const BASH_SPILL_CUT_MARK: &str = "[output cut at 8 MiB]";

struct BoundedLineCollector {
    head: Vec<String>,
    head_bytes: usize,
    tail: std::collections::VecDeque<String>,
    tail_bytes: usize,
    omitted_lines: usize,
    omitted_bytes: usize,
    truncated: bool,
}

impl BoundedLineCollector {
    fn new() -> Self {
        Self {
            head: Vec::new(),
            head_bytes: 0,
            tail: std::collections::VecDeque::new(),
            tail_bytes: 0,
            omitted_lines: 0,
            omitted_bytes: 0,
            truncated: false,
        }
    }

    fn push(&mut self, line: String) {
        let len = line.len().saturating_add(1);
        if !self.truncated && self.head_bytes + len <= MAX_BASH_HALF_BYTES {
            self.head_bytes += len;
            self.head.push(line);
            return;
        }
        self.truncated = true;
        // 단일 줄이 너무 길면 꼬리 한도 안으로 잘라 저장해 메모리 폭증을 막는다.
        let clipped = if line.len() > MAX_BASH_HALF_BYTES {
            let cut: String = line.chars().take(MAX_BASH_HALF_BYTES / 2).collect();
            self.omitted_bytes += line.len().saturating_sub(cut.len());
            format!("{cut}…[line truncated]")
        } else {
            line
        };
        let c_len = clipped.len().saturating_add(1);
        self.tail_bytes += c_len;
        self.tail.push_back(clipped);
        while self.tail_bytes > MAX_BASH_HALF_BYTES && self.tail.len() > 1 {
            if let Some(old) = self.tail.pop_front() {
                self.tail_bytes = self.tail_bytes.saturating_sub(old.len().saturating_add(1));
                self.omitted_lines += 1;
                self.omitted_bytes += old.len().saturating_add(1);
            }
        }
    }

    fn into_vec(mut self) -> Vec<String> {
        if self.truncated && (self.omitted_lines > 0 || self.omitted_bytes > 0) {
            self.head.push(format!(
                "... [output truncated: omitted {} line(s) / {} bytes due to 256KB stream cap] ...",
                self.omitted_lines, self.omitted_bytes
            ));
        }
        self.head.extend(self.tail);
        self.head
    }
}

/// 스트리밍 셸 실행 결과 — 원본 `StreamedExecFile`.
#[derive(Debug, Clone)]
pub struct BashStream {
    /// stdout 라인(순서 보존).
    pub stdout: Vec<String>,
    /// stderr 라인(순서 보존).
    pub stderr: Vec<String>,
    /// 종료 코드 — 실패면 -1.
    pub exit_code: i32,
    /// `timeout` 초과로 kill 여부.
    pub timed_out: bool,
    /// CPU 를 쓰고 있어 제한 시간을 미룬 횟수.
    pub extensions: u32,
    /// 시간 초과로 끊었을 때 그 직전의 활동.
    pub activity: Option<crate::shell_timeouts::Activity>,
    /// 사용자/제어 채널 중지 요청으로 kill 여부 (`BUG-001`).
    pub aborted: bool,
    /// 가운데가 잘렸을 때의 전체 출력(stdout·stderr 도착 순서, 최대 8 MiB).
    pub full_output: Option<String>,
    /// 셸이 끝났는데도 남아 있어 함께 종료한 프로세스 수 (Windows 작업 객체).
    pub background_processes: u32,
    /// 명령이 쓴 파일의 글 형식에 대해 알릴 것 (`shell_text`).
    pub warnings: Vec<String>,
}

/// Windows PowerShell 5.1 의 파일 cmdlet 은 인코딩을 **파일마다 보지 않는다**(읽기·쓰기는 ANSI,
/// `>`·`Out-File` 은 UTF-16LE). 하나로 강제하면 한쪽 파일이 깨진다 — UTF-8 강제는 CP949 파일의
/// 한글을 파괴했다 (`BUG-004`). 머리말은 `Get/Set/Add-Content` · `Import/Export-Csv` 가 대상 파일의
/// 인코딩을 판별해 그대로 읽고 쓰게 하고, 새 파일은 UTF-8 로 만든다 (`BUG-011`).
const POWERSHELL_PRELUDE: &str = include_str!("ps_prelude.ps1");

/// 명령줄에 실을 머리말 — 명령줄은 32,767자까지라 설명 줄과 들여쓰기를 뺀다.
fn powershell_prelude() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        let code = POWERSHELL_PRELUDE.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
        code.collect::<Vec<_>>().join("\n")
    })
}

/// Windows PowerShell 5.1 의 절대 경로 — PATH 에 그 폴더가 없어도(IDE · 서비스 · 정리된 환경) 셸 도구가 돈다(B-08).
/// 파일이 없으면 종전처럼 이름만 돌려줘 PATH 탐색에 맡긴다. 데스크톱 터미널·설치기와 같은 규칙이다.
pub(crate) fn windows_powershell() -> std::path::PathBuf {
    std::env::var_os("SystemRoot")
        .map(|root| std::path::PathBuf::from(root).join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe"))
        .filter(|exe| exe.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("powershell"))
}

/// PowerShell `-Command` 에 넘길 스크립트 — 머리말 + 사용자 명령 + 종료 코드 보존(`$LASTEXITCODE` ·
/// `$?`, `BUG-020`). 마지막 명령의 성공 여부를 머리말 함수 호출이 가리지 않도록 명령은 그대로 둔다.
pub fn powershell_script(command: &str) -> String {
    powershell_script_then(command, "")
}

/// `powershell_script` + 명령이 끝난 뒤 종료 코드를 정하기 전에 돌릴 줄(내장 터미널의 위치 기록).
///
/// `$?` 는 바로 앞 문장의 것이라 명령 직후에 잡는다. PowerShell 5.1 은 stderr 를 돌리면(`2>&1`·`2>$null`) 종료 코드
/// 0 인 프로그램에도 `$?` 를 거짓으로 둔다 — 그 문장에 남은 오류가 프로그램의 stderr 뿐이면 성공이다
/// (`Get-Content 없는파일 | python p.py 2>&1` 은 실패다).
pub fn powershell_script_then(command: &str, after: &str) -> String {
    let prelude = powershell_prelude();
    let tail = PS_SCRIPT_TAIL;
    // 이것들은 값 안에 CRLF 를 넣는다. 명령이 CR 을 직접 다루면 일부러 넣은 것이고, 이것들이 없으면 읽어 온 글의 것이다.
    let lower = command.to_ascii_lowercase();
    let adds_crlf = ["convertto-json", "convertto-xml", "out-string", "appendline"].iter().any(|name| lower.contains(name));
    let own_line_ends = lower.contains("`r") || crate::shell_text::names_carriage_return(&lower) || has_cr_escape(&lower);
    let any_crlf = if adds_crlf && !own_line_ends { ";$global:__ccAny=1" } else { "" };
    format!(
        "{prelude}\n$global:LASTEXITCODE=0{any_crlf}\n{command}\n$ccOk=$?; $ccCode=$LASTEXITCODE\n{PS_NATIVE_STDERR_IS_NOT_FAILURE}\n{after}\nif ($null -ne $ccCode -and $ccCode -ne 0) {{ exit $ccCode }}\n{tail}"
    )
}

/// 정규식이나 다른 언어의 `\r` 이 있는가. 글자가 이어지면 경로다(`.\report.json`).
fn has_cr_escape(command: &str) -> bool {
    command.match_indices("\\r").any(|(at, _)| !command[at + 2..].starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
}

/// 같은 줄에서 프로그램보다 앞에 있고 사이에 `;` 가 없는 cmdlet 의 오류는 같은 문장의 것이다.
const PS_NATIVE_STDERR_IS_NOT_FAILURE: &str = "$ccE=@($Error|%{[pscustomobject]@{N=$_.FullyQualifiedErrorId -like 'NativeCommandError*';I=$_.InvocationInfo}})
if (-not $ccOk -and $ccE.Count -and $ccE[0].N) { $n=$ccE[0].I; $ccOk=-not @($ccE|?{-not $_.N -and $_.I.ScriptLineNumber -eq $n.ScriptLineNumber -and $_.I.OffsetInLine -lt $n.OffsetInLine -and $n.Line.Substring($_.I.OffsetInLine,$n.OffsetInLine-$_.I.OffsetInLine) -notmatch ';'}).Count }";

/// 한 번에 넘길 수 있는 명령의 길이. Windows 의 한도는 명령줄 전체(32,767자)라 래퍼와 따옴표 앞에 붙는 `\` 를 뺀다.
fn command_length_limit() -> usize {
    if cfg!(windows) {
        let wrapper = powershell_script("");
        (32_600 - wrapper.chars().count() - wrapper.matches('"').count()) / 1_000 * 1_000
    } else {
        120_000
    }
}

/// 래퍼 스크립트의 마지막 줄 — `ScriptEchoFilter` 가 이 줄로 에코의 끝을 안다.
const PS_SCRIPT_TAIL: &str = "if (-not $ccOk) { exit 1 }";

/// `list_dir` 한 응답에 싣는 항목 수 상한.
const LIST_DIR_MAX_ENTRIES: usize = 500;

/// 파일 쓰기 실패 사유 — OS 가 화면 언어로 준 글(`액세스가 거부되었습니다. (os error 5)`)을 모델·로그가 읽는
/// 영어 한 줄로 바꾼다. 자주 만나는 것만 풀고 나머지는 원문을 그대로 둔다.
pub fn io_error_reason(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        PermissionDenied => "permission denied (the file may be read-only, or in use by another program)".to_string(),
        NotFound => "the folder or file does not exist".to_string(),
        StorageFull => "the disk is full".to_string(),
        _ => e.to_string(),
    }
}

/// 앱 자신의 API 키 환경변수 — 모델이 `env`·`Get-ChildItem env:` 로 읽으면 출력이 세션 파일과 모델 서버로 간다 (F-1).
pub const APP_SECRET_ENV_VARS: [&str; 3] = ["CONNECT_API_KEY", "CONNECT_CODE_API_KEY", "OPENAI_API_KEY"];

/// 에이전트 셸 자식에서 `APP_SECRET_ENV_VARS` 를 뺀다. 훅 컨텍스트 `env` 는 이 뒤에 다시 얹히므로 영향 없다.
pub fn strip_app_secrets(cmd: &mut std::process::Command) {
    for key in APP_SECRET_ENV_VARS {
        cmd.env_remove(key);
    }
}

/// 셸 자식의 파이썬이 표준 입출력을 UTF-8 로 쓰게 한다 (사용자가 정해 둔 값은 건드리지 않는다).
/// 한국어 Windows 의 파이썬은 파이프에 CP949 로 써서, UTF-8 로 읽는 PowerShell 의 `>`·파이프에서
/// 한글이 U+FFFD 로 바뀌어 저장됐고 `✓` 같은 글자는 `UnicodeEncodeError` 로 죽었다 (42차 QA).
pub fn set_python_utf8(cmd: &mut std::process::Command) {
    if cfg!(windows) && std::env::var_os("PYTHONIOENCODING").is_none() {
        cmd.env("PYTHONIOENCODING", "utf-8");
    }
}

/// PowerShell 의 `Write-Error` 는 `-Command` 문자열 **전체**를 오류 앞머리로 찍는다 — 머리말 함수
/// 소스 수백 줄이 stderr 에 섞이고 진짜 오류가 그 밑에 묻혔다 (42차 QA). stderr 를 줄 단위로 받아
/// 머리말 첫 줄부터 래퍼 끝 줄까지를 사용자 명령 한 줄로 바꾼다. 끝 줄이 안 나오면 그대로 내보낸다.
pub struct ScriptEchoFilter {
    command: String,
    held: Vec<String>,
}

impl ScriptEchoFilter {
    pub fn new(command: &str) -> Self {
        let first = command.trim().lines().next().unwrap_or("");
        ScriptEchoFilter { command: first.chars().take(200).collect(), held: Vec::new() }
    }

    /// 한 줄을 받아 내보낼 줄을 돌려준다. 에코 구간 안이면 `None`.
    pub fn push(&mut self, line: String) -> Option<String> {
        if self.held.is_empty() {
            if Some(line.trim_end()) != powershell_prelude().lines().next() {
                // BUG-007: "위치 줄:122 문자:1" 의 줄 번호는 머리말이 붙은 래퍼 스크립트 기준이라 사용자 명령과 무관하다.
                return if is_ps_position_line(&line) { None } else { Some(line) };
            }
            self.held.push(line);
            return None;
        }
        if let Some(rest) = line.strip_prefix(PS_SCRIPT_TAIL) {
            self.held.clear();
            return Some(format!("{}{rest}", self.command));
        }
        self.held.push(line);
        None
    }

    /// 끝 줄을 못 만난 경우 붙들고 있던 줄을 돌려준다 — 출력을 잃지 않는다.
    pub fn finish(&mut self) -> Vec<String> {
        std::mem::take(&mut self.held)
    }

    /// 이미 모인 stderr 전체에 적용한다 (내장 터미널).
    pub fn apply(command: &str, text: &str) -> String {
        let mut filter = Self::new(command);
        let mut out: Vec<String> = text.split('\n').filter_map(|l| filter.push(l.to_string())).collect();
        out.extend(filter.finish());
        out.join("\n")
    }
}

/// PowerShell 오류의 위치 줄 — `위치 줄:122 문자:1` (한국어) · `At line:122 char:1` (영어).
fn is_ps_position_line(line: &str) -> bool {
    let t = line.trim();
    let rest = t.strip_prefix("위치 줄:").or_else(|| t.strip_prefix("At line:"));
    let Some(rest) = rest else { return false };
    let Some((n, tail)) = rest.split_once(' ') else { return false };
    let tail = tail.strip_prefix("문자:").or_else(|| tail.strip_prefix("char:"));
    n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() && tail.is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
}

/// `... | Select-Object -First N` 이 N 개를 받고 앞 프로그램을 끊으면 PowerShell 5.1 은 종료 코드 -1 을
/// 남긴다 — 출력이 정상인데 실패로 보고돼 모델이 다시 시도했다 (43차 QA). 끊김은 **N 줄이 나온 뒤에만**
/// 생기므로, -1 · stderr 없음 · 출력 N 줄 이상일 때만 정상 종료로 본다. 파이프 동작은 바꾸지 않는다.
pub fn stopped_by_select_first(command: &str, exit_code: i32, stdout_lines: usize, stderr_empty: bool) -> bool {
    if !cfg!(windows) || exit_code != -1 || !stderr_empty {
        return false;
    }
    command.split('|').skip(1).any(|stage| {
        let mut words = stage.split_whitespace().map(str::to_ascii_lowercase);
        if !matches!(words.next().as_deref(), Some("select-object" | "select")) {
            return false;
        }
        // `-First` 는 `-f` 까지 줄여 쓸 수 있다.
        if words.find(|w| w.len() >= 2 && "-first".starts_with(w.as_str())).is_none() {
            return false;
        }
        let count = words.next().unwrap_or_default();
        let count = count.trim_end_matches([';', ')', '}']).parse::<usize>();
        count.is_ok_and(|n| n >= 1 && stdout_lines >= n)
    })
}

/// 자식 프로세스 출력 바이트를 문자열로 — UTF-8 이면 그대로, 아니면 (Windows) OEM 코드페이지로
/// 해석한다. 머리말이 적용되지 않는 경우(구문 오류로 스크립트 전체가 실행되지 않음, 네이티브
/// exe 가 직접 CP949 로 출력 등)에도 한글이 깨지거나 잘리지 않게 하는 대체 경로다.
pub fn decode_console_bytes(data: &[u8]) -> String {
    match std::str::from_utf8(data) {
        Ok(s) => s.to_string(),
        Err(_) => decode_oem_bytes(data).unwrap_or_else(|| String::from_utf8_lossy(data).into_owned()),
    }
}

#[cfg(windows)]
fn decode_oem_bytes(data: &[u8]) -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            src: *const u8,
            src_len: i32,
            dst: *mut u16,
            dst_len: i32,
        ) -> i32;
    }
    const CP_OEMCP: u32 = 1;
    if data.is_empty() {
        return Some(String::new());
    }
    let len = i32::try_from(data.len()).ok()?;
    // SAFETY: src 는 len 바이트 유효, dst 가 null 이고 길이 0 이면 필요한 길이만 돌려준다.
    let need = unsafe { MultiByteToWideChar(CP_OEMCP, 0, data.as_ptr(), len, std::ptr::null_mut(), 0) };
    if need <= 0 {
        return None;
    }
    let mut buf = vec![0u16; need as usize];
    // SAFETY: buf 는 need 개 u16 을 담을 수 있다.
    let got = unsafe { MultiByteToWideChar(CP_OEMCP, 0, data.as_ptr(), len, buf.as_mut_ptr(), need) };
    if got <= 0 {
        return None;
    }
    buf.truncate(got as usize);
    Some(String::from_utf16_lossy(&buf))
}

#[cfg(not(windows))]
fn decode_oem_bytes(_data: &[u8]) -> Option<String> {
    None
}

/// 줄 하나를 바이트로 읽어 디코딩한다 — `BufRead::lines()` 는 UTF-8 이 아닌 줄에서 `Err` 를
/// 내고, 그 지점에서 읽기를 멈추면 **나머지 출력이 조용히 사라진다**(QA 2026-11-21 BUG-020).
/// MCP stdio 읽기 스레드(`mcp.rs`)도 같은 이유로 이 함수를 쓴다 (E-2, QA 3차 2026-12-03).
pub(crate) fn read_console_lines(reader: impl std::io::Read, mut emit: impl FnMut(String) -> bool) {
    read_console_lines_flagged(reader, |line, _| emit(line));
}

/// 개행 없는 출력이 메모리를 채우지 않게 막는 한 줄의 길이.
pub(crate) const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// `read_console_lines` + 상한에서 잘린 조각인지(`true`) 알려 준다.
pub(crate) fn read_console_lines_flagged(reader: impl std::io::Read, mut emit: impl FnMut(String, bool) -> bool) {
    use std::io::{BufRead, Read};
    let mut reader = std::io::BufReader::new(reader);
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        match (&mut reader).take(MAX_LINE_BYTES as u64).read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let cut = buf.len() == MAX_LINE_BYTES && buf.last() != Some(&b'\n');
                while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
                    buf.pop();
                }
                if !emit(decode_console_bytes(&buf), cut) {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// 자식이 끝난 뒤 읽기 스레드의 마지막 줄을 기다리는 최대 시간 (E-6).
/// 자식이 띄운 손자 프로세스가 파이프를 계속 쥐고 있어도 이 시간 뒤엔 끝낸다.
const EXIT_DRAIN_GRACE: Duration = Duration::from_millis(500);

/// 채널이 닫힐 때까지(모든 읽기 스레드가 EOF) 받되 `grace` 를 넘기지 않는다.
/// 시간이 다 돼도 그때 이미 채널에 있는 줄은 마저 비운다 (E-6, QA 3차 2026-12-03).
fn drain_until_closed(
    rx: &std::sync::mpsc::Receiver<(String, String)>,
    grace: Duration,
    mut push: impl FnMut(String, String),
) {
    use std::sync::mpsc::RecvTimeoutError;
    let until = Instant::now() + grace;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((stream, line)) => push(stream, line),
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => break,
        }
    }
    while let Ok((stream, line)) = rx.try_recv() {
        push(stream, line);
    }
}

/// 셸 실행 — stdout/stderr 을 **라인 단위로 스트리밍**한다(원본 `StreamedExecFile`).
/// `on_line(stream, line)` — `stream` 은 `"stdout"`/`"stderr"`. `timeout` 초과 시 kill.
pub fn run_bash_streamed(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    on_line: &mut dyn FnMut(&str, &str),
) -> BashStream {
    run_bash_streamed_cancellable(command, cwd, timeout, None, None, on_line)
}

/// 취소/제어 파일/타임아웃(연속 출력 중 포함)/프로세스 트리 종료를 지원하는 셸 스트리밍 실행기 (`BUG-001` · `BUG-007`).
pub fn run_bash_streamed_cancellable(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    on_line: &mut dyn FnMut(&str, &str),
) -> BashStream {
    run_bash_streamed_cancellable_env(command, cwd, timeout, 0, control_file, cancel, &[], on_line, &mut |_| {})
}

/// `run_bash_streamed_cancellable` + 자식 프로세스에 줄 환경 변수 (`RC5-1`: 훅 컨텍스트 값은
/// 명령 문자열이 아니라 환경 변수로만 전달한다). `max_extensions` 는 `timeout` 에 CPU 를 쓰고 있는
/// 명령을 같은 길이만큼 더 기다리는 횟수.
#[allow(clippy::too_many_arguments)]
pub fn run_bash_streamed_cancellable_env(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    max_extensions: u32,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    env: &[(String, String)],
    on_line: &mut dyn FnMut(&str, &str),
    on_extend: &mut dyn FnMut(Duration),
) -> BashStream {
    use std::sync::mpsc;
    let is_windows = cfg!(windows);
    let mut cmd = if is_windows {
        let mut c = std::process::Command::new(windows_powershell());
        c.arg("-NoProfile").arg("-Command").arg(powershell_script(command));
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    set_python_utf8(&mut cmd);
    strip_app_secrets(&mut cmd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let formats = crate::shell_text::FileFormats::watch(command, cwd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            // Windows 206(ERROR_FILENAME_EXCED_RANGE)·Unix E2BIG: 명령 줄 한도(Windows 약 32K자)를 넘은 긴 명령 — 모델이 원인을 알고 파일로 나누게 한다.
            let too_long = (cfg!(windows) && e.raw_os_error() == Some(206)) || e.kind() == std::io::ErrorKind::ArgumentListTooLong;
            let msg = if too_long {
                format!("launch failed: the command is too long for the operating system ({} chars; limit is about {}). Save the script to a file with write_file and run that file instead. ({e})", command.chars().count(), command_length_limit())
            } else {
                format!("launch failed: {e}")
            };
            on_line("stderr", &msg);
            return BashStream {
                stdout: Vec::new(),
                stderr: vec![msg],
                exit_code: -1,
                timed_out: false,
                extensions: 0,
                activity: None,
                aborted: false,
                full_output: None,
                background_processes: 0,
                warnings: Vec::new(),
            };
        }
    };
    let child_pid = child.id();
    #[cfg(target_os = "windows")]
    let job_guard = ChildJobGuard::attach(&child);

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel::<(String, String)>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            read_console_lines(stdout, |l| tx.send(("stdout".into(), l)).is_ok());
        });
    }
    {
        let tx = tx.clone();
        let mut echo = ScriptEchoFilter::new(command);
        std::thread::spawn(move || {
            read_console_lines(stderr, |l| match echo.push(l) {
                Some(l) => tx.send(("stderr".into(), l)).is_ok(),
                None => true,
            });
            for l in echo.finish() {
                let _ = tx.send(("stderr".into(), l));
            }
        });
    }
    drop(tx);
    let started = Instant::now();
    let mut deadline = started + timeout;
    let mut extensions = 0;
    let window = crate::shell_timeouts::recent_window(timeout);
    let mut cpu = crate::shell_timeouts::CpuSampler::new(window, started);
    let last_output = std::cell::Cell::new(None::<Instant>);
    let mut activity = None;
    let mut stdout_col = BoundedLineCollector::new();
    let mut stderr_col = BoundedLineCollector::new();
    // 가운데를 버리더라도 다시 실행하지 않고 읽을 수 있게 전체를 따로 모은다.
    let mut full = String::new();
    let mut full_cut = false;
    let mut on_line = |stream: &str, line: &str| {
        last_output.set(Some(Instant::now()));
        on_line(stream, line);
        if full_cut {
            return;
        }
        // 넘친 줄만 빼고 뒤의 짧은 줄을 이으면 빠진 자리가 드러나지 않는다.
        full_cut = full.len() + line.len() >= MAX_BASH_SPILL_BYTES;
        full.push_str(if full_cut { BASH_SPILL_CUT_MARK } else { line });
        full.push('\n');
    };
    let mut timed_out = false;
    let mut aborted = false;
    let mut status: Option<std::process::ExitStatus> = None;
    let mut last_abort_probe = Instant::now() - Duration::from_millis(100);

    #[cfg(target_os = "windows")]
    let cpu_now = || job_guard.as_ref().and_then(ChildJobGuard::cpu_time);
    #[cfg(not(target_os = "windows"))]
    let cpu_now = || None::<Duration>;
    // 끊기 직전에 적는다 — 끊은 뒤에는 무엇을 하고 있었는지 알 수 없다.
    let snapshot = |cpu: &crate::shell_timeouts::CpuSampler| crate::shell_timeouts::Activity {
        since_output: last_output.get().map(|at| at.elapsed()),
        recent_cpu: cpu_now().map(|total| cpu.recent(total)),
        window,
    };
    // 제한 시간이 지났는가 — CPU 를 쓰고 있으면 같은 길이만큼 미룬다.
    let mut expired = |cpu: &crate::shell_timeouts::CpuSampler| {
        if Instant::now() <= deadline {
            return false;
        }
        let busy = || cpu_now().is_some_and(|total| crate::shell_timeouts::cpu_busy(cpu.recent(total), window));
        if extensions < max_extensions && busy() {
            extensions += 1;
            deadline += timeout;
            on_extend(timeout * (1 + extensions));
            return false;
        }
        true
    };
    let kill_all = |ch: &mut std::process::Child| {
        #[cfg(target_os = "windows")]
        if let Some(ref j) = job_guard {
            j.terminate();
        }
        kill_process_tree(child_pid);
        let _ = ch.kill();
        let _ = ch.wait();
    };

    loop {
        // 연속 출력이 들어오는 중에도 중단/타임아웃을 놓치지 않도록 매 반복마다 확인한다 (`BUG-001` · `BUG-007`).
        let is_aborted = cancel.map(|r| *r.borrow()).unwrap_or(false)
            || (last_abort_probe.elapsed() >= Duration::from_millis(40) && {
                last_abort_probe = Instant::now();
                control_file
                    .map(crate::control::has_pending_abort)
                    .unwrap_or(false)
            });
        if is_aborted {
            aborted = true;
            kill_all(&mut child);
            break;
        }
        if cpu.due(Instant::now()) {
            if let Some(total) = cpu_now() {
                cpu.push(Instant::now(), total);
            }
        }
        if expired(&cpu) {
            timed_out = true;
            activity = Some(snapshot(&cpu));
            kill_all(&mut child);
            break;
        }
        match rx.recv_timeout(Duration::from_millis(35)) {
            Ok((stream, line)) => {
                on_line(&stream, &line);
                if stream == "stdout" {
                    stdout_col.push(line);
                } else {
                    stderr_col.push(line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(s)) = child.try_wait() {
                    status = Some(s);
                    // E-6(QA 3차 2026-12-03): 예전엔 이 순간 채널에 있던 것만 비우고 끝냈다 — 읽기
                    // 스레드가 아직 보내는 중인 마지막 줄이 사라질 수 있었다. 읽기 스레드가 EOF 로
                    // 채널을 닫을 때까지(최대 `EXIT_DRAIN_GRACE`) 받는다.
                    drain_until_closed(&rx, EXIT_DRAIN_GRACE, |stream, line| {
                        on_line(&stream, &line);
                        if stream == "stdout" {
                            stdout_col.push(line);
                        } else {
                            stderr_col.push(line);
                        }
                    });
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                while let Ok((stream, line)) = rx.try_recv() {
                    on_line(&stream, &line);
                    if stream == "stdout" {
                        stdout_col.push(line);
                    } else {
                        stderr_col.push(line);
                    }
                }
                // QA14-10: 파이프가 닫힌 뒤 자식이 살아 있을 때 `child.wait()` 로 무한 대기하지 않도록
                // deadline · 취소 신호를 감시하며 `try_wait()` 로 대기한다.
                loop {
                    if let Ok(Some(s)) = child.try_wait() {
                        status = Some(s);
                        break;
                    }
                    let abort_now = cancel.map(|r| *r.borrow()).unwrap_or(false)
                        || (last_abort_probe.elapsed() >= Duration::from_millis(40) && {
                            last_abort_probe = Instant::now();
                            control_file
                                .map(crate::control::has_pending_abort)
                                .unwrap_or(false)
                        });
                    if abort_now {
                        aborted = true;
                        kill_all(&mut child);
                        break;
                    }
                    if cpu.due(Instant::now()) {
                        if let Some(total) = cpu_now() {
                            cpu.push(Instant::now(), total);
                        }
                    }
                    if expired(&cpu) {
                        timed_out = true;
                        activity = Some(snapshot(&cpu));
                        kill_all(&mut child);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                break;
            }
        }
    }
    let code = if timed_out || aborted {
        -1
    } else {
        status.and_then(|s| s.code()).unwrap_or(-1)
    };
    // 작업 객체를 닫기 전에 센다 — 닫으면 남은 프로세스가 함께 끝난다.
    #[cfg(target_os = "windows")]
    let background_processes = match &job_guard {
        Some(job) if !timed_out && !aborted => job.lingering(),
        _ => 0,
    };
    #[cfg(target_os = "windows")]
    drop(job_guard);
    #[cfg(not(target_os = "windows"))]
    let background_processes = 0;
    let truncated = stdout_col.truncated || stderr_col.truncated;
    let stdout = stdout_col.into_vec();
    let stderr = stderr_col.into_vec();
    let early_stop = !timed_out && !aborted && stopped_by_select_first(command, code, stdout.len(), stderr.is_empty());
    let code = if early_stop { 0 } else { code };
    let warnings = formats.keep();
    let full_output = truncated.then_some(full);
    BashStream {
        stdout,
        stderr,
        exit_code: code,
        timed_out,
        extensions,
        activity,
        aborted,
        full_output,
        background_processes,
        warnings,
    }
}

/// 셸 실행 — `run_bash_streamed` 호출(콜백 무시, 전체 수집). `timeout` 초과 시 kill.
fn run_bash(command: &str, cwd: &Path, timeout: Duration) -> ToolOutcome {
    run_bash_with_cancel(command, cwd, timeout, None, None).0
}

/// 취소·제어 파일을 감시하면서 bash 를 실행하고 `(ToolOutcome, aborted)` 를 반환한다 (`BUG-001` · `BUG-007`).
pub fn run_bash_with_cancel(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
) -> (ToolOutcome, bool) {
    run_bash_with_cancel_extending(command, cwd, timeout, control_file, cancel, &mut |_| {})
}

/// `run_bash_with_cancel` + 제한 시간을 늘릴 때마다 시작부터 허용한 전체 시간을 알린다.
pub fn run_bash_with_cancel_extending(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    on_extend: &mut dyn FnMut(Duration),
) -> (ToolOutcome, bool) {
    // 모델이 쓰는 셸 입구 — 자기 엔진·앱을 끝내는 명령은 권한 모드와 무관하게 실행하지 않는다.
    // 사용자가 적은 훅(`run_bash_with_cancel_env`)은 검사하지 않는다.
    let protected = crate::self_guard::protected_pids();
    if crate::self_guard::targets_self(command, protected) {
        let reason = crate::self_guard::refusal(protected);
        let result = json!({ "command": command, "exitCode": -1, "stdout": "", "stderr": reason, "blocked": true });
        return (ToolOutcome::err(reason, result), false);
    }
    let limit = match crate::shell_timeouts::admit(cwd, command, timeout) {
        Ok(limit) => limit,
        Err(refusal) => {
            let reason = crate::shell_timeouts::refusal_text(&refusal);
            let result = json!({ "command": command, "exitCode": -1, "stdout": "", "stderr": reason, "blocked": true });
            return (ToolOutcome::err(reason, result), false);
        }
    };
    let max_extensions = crate::shell_timeouts::extensions_for(limit);
    let (mut outcome, aborted, activity) = run_bash_collected(command, cwd, limit, max_extensions, control_file, cancel, &[], on_extend);
    if let Some(activity) = activity {
        let extensions = outcome.result["timeoutExtensions"].as_u64().unwrap_or(0) as u32;
        let verdict = crate::shell_timeouts::judge(&activity);
        let (advice, report) = crate::shell_timeouts::timed_out(cwd, command, limit, extensions, verdict);
        let mut note = crate::shell_timeouts::advice_text(advice, report);
        if extensions > 0 {
            note = format!("{} {note}", crate::shell_timeouts::extension_text(extensions, limit * (1 + extensions)));
        }
        outcome.result["note"] = json!(note);
        outcome.result["secondsSinceLastOutput"] = json!(activity.since_output.map(|d| d.as_secs()));
        outcome.result["recentCpuSeconds"] = json!(activity.recent_cpu.map(|d| (d.as_secs_f64() * 10.0).round() / 10.0));
    } else if !aborted {
        crate::shell_timeouts::finished(cwd, command);
    }
    (outcome, aborted)
}

/// `run_bash_with_cancel` + 자식 프로세스 환경 변수 (`RC5-1`).
pub fn run_bash_with_cancel_env(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    env: &[(String, String)],
) -> (ToolOutcome, bool) {
    let (outcome, aborted, _) = run_bash_collected(command, cwd, timeout, 0, control_file, cancel, env, &mut |_| {});
    (outcome, aborted)
}

fn run_bash_collected(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    max_extensions: u32,
    control_file: Option<&Path>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
    env: &[(String, String)],
    on_extend: &mut dyn FnMut(Duration),
) -> (ToolOutcome, bool, Option<crate::shell_timeouts::Activity>) {
    let stream = run_bash_streamed_cancellable_env(command, cwd, timeout, max_extensions, control_file, cancel, env, &mut |_, _| {}, on_extend);
    let stdout = stream.stdout.join("\n");
    let stderr = stream.stderr.join("\n");
    let code = stream.exit_code;
    let saved = stream.full_output.as_deref().and_then(|text| {
        let id = format!("art-bash-{}", uuid::Uuid::new_v4().simple());
        crate::gate::ArtifactRepository::open(cwd).put(&id, text).ok().map(|_| id)
    });
    let mut outcome = ToolOutcome {
        ok: code == 0 && !stream.timed_out && !stream.aborted,
        result: json!({
            "command": command,
            "exitCode": code,
            "stdout": stdout,
            "stderr": stderr,
            "timedOut": stream.timed_out,
            "aborted": stream.aborted,
        }),
        message: if stream.aborted {
            "command aborted by user".into()
        } else if stream.timed_out {
            format!("timeout after {}s", (timeout * (1 + stream.extensions)).as_secs())
        } else if code == 0 {
            "command succeeded".into()
        } else {
            format!("exit {code}")
        },
        policy_denied: None,
        images: Vec::new(),
    };
    if stream.extensions > 0 {
        outcome.result["timeoutExtensions"] = json!(stream.extensions);
    }
    if stream.background_processes > 0 {
        outcome.result["backgroundProcessesStopped"] = json!(stream.background_processes);
        outcome.result["note"] = json!(crate::i18n::tr(
            "이 명령이 뒤에 띄운 프로세스는 호출이 끝나면서 종료했습니다. 오래 걸리는 작업은 백그라운드로 띄우지 말고 timeout(초, 최대 600)을 지정해 끝날 때까지 실행하세요.",
            "Processes this command left running in the background were stopped when the call ended. Do not start long work in the background; run it in the foreground with timeout (seconds, up to 600).",
        ));
    }
    if !stream.warnings.is_empty() {
        outcome.result["warning"] = json!(stream.warnings.join(" "));
    }
    if let Some(id) = saved {
        outcome.result["fullOutputArtifactId"] = json!(id);
        let mut note = "The middle was cut. Read it with context_restore(artifactId, lineStart, lineEnd) instead of running the command again.".to_string();
        if stream.full_output.as_deref().is_some_and(|text| text.trim_end().ends_with(BASH_SPILL_CUT_MARK)) {
            note.push_str(" The saved copy stops at 8 MiB; later output was not kept.");
        }
        outcome.result["fullOutputNote"] = json!(note);
    }
    (outcome, stream.aborted, stream.activity)
}

/// `cwd` 기준 상대 경로 해석 — 절대 경로는 그대로.
pub fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

/// SH-04(코드감사 2026-12-01): `symlink_metadata().file_type().is_symlink()`는 Windows
/// NTFS Junction(`mklink /J`, 재구성 태그 `IO_REPARSE_TAG_MOUNT_POINT`)을 못 잡는다 —
/// 디렉터리 심볼릭 링크의 `IO_REPARSE_TAG_SYMLINK`만 본다. Junction 도 심볼릭 링크와
/// 똑같이 순환 구조(상위 폴더를 가리키는 링크 등)를 만들 수 있어, Windows 에서는 원시
/// `FILE_ATTRIBUTE_REPARSE_POINT`(0x400) 비트를 직접 본다.
pub fn is_symlink_or_junction(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// `walk_files` 깊이·파일 수 상한 — SH-04: 순환 구조에 빠지지 않아도(링크 차단으로
/// 막혀도) 비정상적으로 깊은 트리나 거대 외부 폴더 링크에 대한 안전망.
const WALK_MAX_DEPTH: usize = 64;
const WALK_MAX_FILES: usize = 200_000;
/// glob: most directory entries visited / wall time before the walk stops (result is marked truncated).
const WALK_MAX_VISITED: usize = 2_000_000;
const WALK_MAX_TIME: std::time::Duration = std::time::Duration::from_secs(20);

/// 검색이 늘 건너뛰는 폴더 이름.
const UNSEARCHED_FOLDERS: [&str; 6] = [".git", "target", "node_modules", "dist", "out", ".connect-code"];

pub(crate) fn workspace_walk_builder(root: &Path) -> ignore::WalkBuilder {
    let mut b = ignore::WalkBuilder::new(root);
    b.hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .follow_links(false)
        .add_custom_ignore_filename(".connectignore")
        .add_custom_ignore_filename(".qwenignore")
        .max_depth(Some(WALK_MAX_DEPTH))
        .filter_entry(|e| {
            e.depth() == 0
                || !UNSEARCHED_FOLDERS.contains(&e.file_name().to_string_lossy().as_ref())
        });
    b
}

/// plan/04 §3.1: `globset` 선형 DFA 기반 글롭 세트 컴파일러 (`O(2^n)` 재귀 백트래킹 및
/// 지수 중괄호 전개 제거 — 중첩 `{a,{b,c}}` 포함 `globset` 네이티브 DFA가 직접 처리).
/// 패턴에 `/` 나 `**` 가 없으면 파일명 또는 전체 경로(`*.txt` → `sub/b.txt`)를 매칭해 기존 규약과 호환한다.
/// `/` 로 시작하면 찾는 폴더 바로 아래만 본다(`relative_glob`).
fn compile_glob_set(pattern: &str) -> Result<globset::GlobSet, String> {
    let pat = pattern.trim().replace('\\', "/");
    let anchored = pat.starts_with('/');
    let pat = pat.trim_start_matches("./").trim_start_matches('/');
    let build = |p: &str| {
        globset::GlobBuilder::new(p)
            .literal_separator(true)
            // 파일 이름의 대소문자를 가리지 않는 Windows 에서 `*.txt` 는 `A.TXT` 도 찾는다(BUG-039).
            .case_insensitive(cfg!(windows))
            .build()
            .map_err(|e| e.to_string())
    };
    let mut builder = globset::GlobSetBuilder::new();
    let mut add = |pat: &str| -> Result<(), String> {
        builder.add(build(pat)?);
        if !anchored && !pat.contains('/') && !pat.contains("**") {
            builder.add(build(&format!("**/{pat}"))?);
        } else if let Some(stripped) = pat.strip_prefix("**/") {
            builder.add(build(stripped)?);
        }
        Ok(())
    };
    let as_written = add(pat);
    if pat.contains('[') && pat.matches('[').count() == pat.matches(']').count() {
        // `[id]` 는 글자 모음이면서 폴더 이름일 수도 있다 — 이름 그대로 읽은 패턴도 함께 찾는다(BUG-039).
        let mut literal = String::with_capacity(pat.len() + 8);
        for c in pat.chars() {
            match c {
                '[' | ']' => literal.extend(['[', c, ']']),
                _ => literal.push(c),
            }
        }
        add(&literal)?;
    } else {
        as_written?;
    }
    builder.build().map_err(|e| e.to_string())
}

/// `root` 아래의 상대 패턴으로 바꾼다. 절대 경로와 `..` 는 그대로 두면 어떤 파일과도 맞지 않아
/// "0개"로만 답했다(BUG-039). `root` 밖을 가리키면 이유를 돌려준다.
fn relative_glob(root: &Path, pattern: &str) -> Result<String, String> {
    let pat = pattern.trim().replace('\\', "/");
    if pat == "~" || pat.starts_with("~/") {
        return Err(format!("`~` is not expanded, so nothing was searched: {pattern}. Give the full folder as `path` and a pattern relative to it."));
    }
    let absolute = pat.starts_with('/') || pat.as_bytes().get(1) == Some(&b':');
    if !absolute && !pat.split('/').any(|part| part == "..") {
        return Ok(pat);
    }
    // `--cwd .` 이면 `root` 자체가 상대 경로다.
    let root_text = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf()).to_string_lossy().replace('\\', "/");
    let root_parts: Vec<&str> = root_text.split('/').filter(|part| !part.is_empty()).collect();
    let mut parts = if absolute { Vec::new() } else { root_parts.clone() };
    for part in pat.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_some_and(|last| last.contains(['*', '?', '{'])) {
                    return Err(format!("`..` after a wildcard is not supported: {pattern}"));
                }
            }
            name => parts.push(name),
        }
    }
    let same = |a: &str, b: &str| if cfg!(windows) { a.to_lowercase() == b.to_lowercase() } else { a == b };
    if parts.len() > root_parts.len() && root_parts.iter().zip(&parts).all(|(a, b)| same(a, b)) {
        return Ok(format!("/{}", parts[root_parts.len()..].join("/")));
    }
    Err(format!(
        "the pattern does not point below the searched folder {root_text}, so nothing was searched: {pattern}. Give the folder as `path` and a pattern relative to it."
    ))
}

/// 패턴에 적힌 폴더가 없으면 그렇게 말한다 — "0개" 만으로는 폴더 이름을 잘못 적은 것을 모른다.
fn missing_folder(cwd: &Path, pattern: &str) -> Option<String> {
    let pat = pattern.trim_start_matches("./").trim_start_matches('/');
    let fixed = &pat[..pat[..pat.find(['*', '?', '[', '{'])?].rfind('/')?];
    (!cwd.join(fixed).exists()).then(|| format!("the folder {fixed} does not exist"))
}

/// 맞는 파일이 없을 때, 검색에서 빼서 못 찾은 것이면 그 까닭 — "0개"가 "없다"로 읽히지 않게 한다.
fn why_nothing_matched(root: &Path, pattern: &str, matches: impl Fn(&Path) -> bool) -> Option<String> {
    let pat = pattern.trim_start_matches("./").trim_start_matches('/');
    let wildcard = pat.find(['*', '?', '[', '{']).unwrap_or(pat.len());
    if let Some(end) = pat[..wildcard].rfind('/') {
        let fixed = &pat[..end];
        let mut dir = root.to_path_buf();
        for part in fixed.split('/') {
            dir.push(part);
            if is_symlink_or_junction(&dir) {
                let link = dir.strip_prefix(root).unwrap_or(&dir).to_string_lossy().replace('\\', "/");
                return Some(format!("the folder {link} is a link and links are not followed — pass it as `path`"));
            }
        }
        if let Some(folder) = unsearched_folder(root, fixed) {
            return Some(format!("the folder {folder} exists but is not searched (build output, or excluded by an ignore file) — pass it as `path`, or use list_dir"));
        }
    }
    let excluded = excluded_matches(root, matches);
    (!excluded.is_empty()).then(|| {
        format!("matching files exist but are not searched, because an ignore file (.gitignore, .connectignore) or the built-in list (target, node_modules, dist, out) excludes them: {} — read them by their path, or use list_dir", excluded.join(", "))
    })
}

/// 무시 규칙을 끄고 잠깐 다시 돌아 맞는 파일을 몇 개만 찾는다.
fn excluded_matches(root: &Path, matches: impl Fn(&Path) -> bool) -> Vec<String> {
    const SHOWN: usize = 5;
    const MAX_VISITED: usize = 100_000;
    const MAX_TIME: std::time::Duration = std::time::Duration::from_secs(2);
    let started = std::time::Instant::now();
    let mut builder = ignore::WalkBuilder::new(root);
    builder.standard_filters(false).follow_links(false).max_depth(Some(WALK_MAX_DEPTH));
    builder.filter_entry(|e| e.depth() == 0 || ![".git", ".connect-code"].contains(&e.file_name().to_string_lossy().as_ref()));
    builder
        .build()
        .take(MAX_VISITED)
        .take_while(|_| started.elapsed() < MAX_TIME)
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && matches(e.path()))
        .take(SHOWN)
        .map(|e| e.path().strip_prefix(root).unwrap_or(e.path()).to_string_lossy().replace('\\', "/"))
        .collect()
}

/// 패턴의 고정 폴더 `fixed` 가 있는데도 순회에서 빠지면 그 이름.
fn unsearched_folder(root: &Path, fixed: &str) -> Option<String> {
    // 대소문자까지 실제 이름으로 맞춘 경로로 견준다.
    let root = std::fs::canonicalize(root).ok()?;
    let dir = std::fs::canonicalize(root.join(fixed)).ok().filter(|d| d.is_dir())?;
    let relative = dir.strip_prefix(&root).ok()?;
    let built = relative.components().any(|c| UNSEARCHED_FOLDERS.contains(&c.as_os_str().to_string_lossy().as_ref()));
    (built || !walk_reaches(&root, &dir)).then(|| fixed.to_string())
}

/// 평소 순회가 `dir` 까지 내려가는가 — `.gitignore`·`.connectignore` 로 빠지는 폴더를 가린다.
fn walk_reaches(cwd: &Path, dir: &Path) -> bool {
    let target = dir.to_path_buf();
    workspace_walk_builder(cwd)
        .filter_entry(move |e| target.starts_with(e.path()))
        .build()
        .flatten()
        .any(|e| e.path() == dir)
}

/// 패턴에서 첫 메타문자 앞의 고정 폴더. 순회에서 늘 빼는 폴더·`..`·링크·무시된 폴더면 좁히지 않는다.
fn glob_base_dir(cwd: &Path, pattern: &str) -> Option<PathBuf> {
    let pat = pattern.trim().replace('\\', "/");
    let pat = pat.trim_start_matches("./");
    let meta = pat.find(|c| matches!(c, '*' | '?' | '[' | '{'))?;
    let fixed = &pat[..pat[..meta].rfind('/')?];
    let mut dir = cwd.to_path_buf();
    for part in fixed.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') || UNSEARCHED_FOLDERS.contains(&part) {
            return None;
        }
        dir.push(part);
        if is_symlink_or_junction(&dir) {
            return None;
        }
    }
    (dir.is_dir() && walk_reaches(cwd, &dir)).then_some(dir)
}

const REGEX_CACHE_CAP: usize = 64;

fn cached_regex(pattern: &str, case_sensitive: bool) -> Result<regex::Regex, String> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<(String, bool, regex::Regex)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((_, _, re)) = guard
            .iter()
            .find(|(p, cs, _)| p == pattern && *cs == case_sensitive)
        {
            return Ok(re.clone());
        }
    }
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| e.to_string())?;
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= REGEX_CACHE_CAP {
            guard.remove(0);
        }
        guard.push((pattern.to_string(), case_sensitive, re.clone()));
    }
    Ok(re)
}

/// 파일 앞부분에 NUL 이 있으면(UTF-16 BOM 제외) 바이너리로 본다.
fn looks_binary_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut head = [0u8; 8192];
    let n = file.read(&mut head).unwrap_or(0);
    let head = &head[..n];
    !(head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF])) && head.contains(&0)
}

/// 폴더 검색에서 파일 하나의 상한 / 파일을 직접 지정했을 때의 상한.
const GREP_WALK_MAX_BYTES: u64 = 10 * 1024 * 1024;
const GREP_DIRECT_MAX_BYTES: u64 = 200 * 1024 * 1024;

struct GrepOutcome {
    matches: Vec<Value>,
    scanned: usize,
    truncated: bool,
    /// 크기 상한을 넘어 검색하지 않은 파일 — 말없이 빼면 "일치 없음" 으로 읽힌다(BUG-010).
    skipped_large: Vec<String>,
}

/// `grep` 이 무엇을 돌려줄지 (plan2 P2-27).
#[derive(Clone, Copy, PartialEq, Eq)]
enum GrepMode {
    Content,
    Files,
    Count,
}

struct GrepOptions {
    mode: GrepMode,
    /// 일치한 줄 앞뒤로 함께 보일 줄 수.
    context: usize,
    offset: usize,
    limit: usize,
    glob: Option<globset::GlobSet>,
    /// 폴더 검색에서 뺀 비밀값 파일을 모은다. `None` 이면 빼지 않는다(AUTO · 전체 권한 · `--yes`).
    secrets: Option<std::sync::Mutex<std::collections::BTreeSet<String>>>,
}

impl Default for GrepOptions {
    fn default() -> Self {
        GrepOptions { mode: GrepMode::Content, context: 0, offset: 0, limit: GREP_DEFAULT_LIMIT, glob: None, secrets: Some(Default::default()) }
    }
}

const GREP_DEFAULT_LIMIT: usize = 200;
const GREP_MAX_LIMIT: usize = 1_000;
const GREP_MAX_CONTEXT: usize = 10;
/// 한 줄에서 보이는 글자 수 — 압축된 `.min.js` 한 줄이 컨텍스트를 채우지 않게.
const GREP_MAX_COLUMNS: usize = 500;

struct GrepHit {
    path: String,
    line: usize,
    text: String,
    before: Vec<String>,
    after: Vec<String>,
    /// `count` 모드의 파일별 일치 줄 수.
    count: usize,
}

/// 긴 줄은 일치한 자리 둘레만 남긴다.
fn clip_line(line: &str, at: usize) -> String {
    if line.len() <= GREP_MAX_COLUMNS || line.chars().count() <= GREP_MAX_COLUMNS {
        return line.to_string();
    }
    let at_char = line.get(..at).map(|h| h.chars().count()).unwrap_or(0);
    let from = at_char.saturating_sub(GREP_MAX_COLUMNS / 5);
    let body: String = line.chars().skip(from).take(GREP_MAX_COLUMNS).collect();
    let head = if from > 0 { "... " } else { "" };
    format!("{head}{body} ... [line truncated]")
}

/// 파일 전체를 먼저 한 번 훑어 일치가 없으면 줄을 나누지 않는다. 줄 단위 판정과 결과가 달라질 수 있는
/// 패턴(`\A`·`\z`·인라인 플래그)은 선검사하지 않는다.
fn grep_prefilter(pattern: &str, case_sensitive: bool) -> Option<regex::Regex> {
    if pattern.contains("\\A") || pattern.contains("\\z") || pattern.contains("(?") {
        return None;
    }
    regex::RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .multi_line(true)
        .crlf(true)
        .build()
        .ok()
}

/// 단일 파일 grep 헬퍼 — `grep_workspace_in` 의 단일 파일 및 병렬 워커 공용.
fn grep_single_file(
    cwd: &Path,
    f: &Path,
    re: &regex::Regex,
    prefilter: Option<&regex::Regex>,
    options: &GrepOptions,
    remaining: usize,
) -> Option<Vec<GrepHit>> {
    let data = std::fs::read(f).ok()?;
    // UTF-16 BOM이 없는 파일에서만 null-byte 바이너리 스킵.
    let is_u16 = data.starts_with(&[0xFF, 0xFE]) || data.starts_with(&[0xFE, 0xFF]);
    if !is_u16 && data.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    // plan/04 §3.1 UTF-8 빠른 경로 — BOM 없는 순수 UTF-8 파일(대다수)은
    // `decode_file_with_meta`의 인코딩 판별·CRLF/LF 스캔을 건너뛰고 그대로 쓴다.
    let is_plain_utf8 = !is_u16
        && !data.starts_with(&[0xEF, 0xBB, 0xBF])
        && std::str::from_utf8(&data).is_ok();
    let text = if is_plain_utf8 {
        String::from_utf8(data).unwrap_or_default()
    } else {
        match decode_file_with_meta(&data) {
            Ok(d) => d.text,
            Err(_) => String::from_utf8_lossy(&data).into_owned(),
        }
    };
    if prefilter.is_some_and(|p| !p.is_match(&text)) {
        return Some(Vec::new());
    }
    let rel = f
        .strip_prefix(cwd)
        .unwrap_or(f)
        .to_string_lossy()
        .replace('\\', "/");
    let lines: Vec<&str> = text.lines().collect();
    let around = |from: usize, to: usize| lines[from..to].iter().map(|l| clip_line(l, 0)).collect::<Vec<_>>();
    let mut hits: Vec<GrepHit> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(found) = re.find(line) else { continue };
        match options.mode {
            GrepMode::Content => hits.push(GrepHit {
                path: rel.clone(),
                line: i + 1,
                text: clip_line(line, found.start()),
                before: around(i.saturating_sub(options.context), i),
                after: around(i + 1, (i + 1 + options.context).min(lines.len())),
                count: 1,
            }),
            GrepMode::Files | GrepMode::Count => match hits.first_mut() {
                Some(first) => first.count += 1,
                None => hits.push(GrepHit { path: rel.clone(), line: i + 1, text: String::new(), before: Vec::new(), after: Vec::new(), count: 1 }),
            },
        }
        let done = match options.mode {
            GrepMode::Content => hits.len() >= remaining,
            GrepMode::Files => true,
            GrepMode::Count => false,
        };
        if done {
            break;
        }
    }
    Some(hits)
}

/// 워크스페이스 정규식 텍스트 검색 (`BUG-011` + plan/04 §3.1) — 병렬 워커 + 상한 조기 종료 + 정규식 캐시.
fn grep_workspace_in(
    cwd: &Path,
    root: &Path,
    pattern: &str,
    case_sensitive: bool,
    options: &GrepOptions,
) -> Result<GrepOutcome, String> {
    let max_matches = options.offset.saturating_add(options.limit);
    let re = cached_regex(pattern, case_sensitive)?;
    let prefilter = grep_prefilter(pattern, case_sensitive);
    // 받은 순서 그대로 자른다 — 정렬은 순서가 정해지지 않은 결과에만 부른 쪽에서 한다.
    let page = |hits: Vec<GrepHit>| -> (Vec<Value>, bool) {
        let over = hits.len() > max_matches;
        let rows = hits
            .into_iter()
            .take(max_matches)
            .skip(options.offset)
            .map(|h| match options.mode {
                GrepMode::Content if options.context > 0 => {
                    json!({ "path": h.path, "line": h.line, "text": h.text, "before": h.before, "after": h.after })
                }
                GrepMode::Content => json!({ "path": h.path, "line": h.line, "text": h.text }),
                GrepMode::Files => json!(h.path),
                GrepMode::Count => json!({ "path": h.path, "count": h.count }),
            })
            .collect();
        (rows, over)
    };
    if root.is_file() {
        let mut hits = Vec::new();
        let mut scanned = 0usize;
        let len = std::fs::metadata(root).map(|m| m.len()).unwrap_or(0);
        let mut skipped_large = Vec::new();
        if len > GREP_DIRECT_MAX_BYTES {
            skipped_large.push(root.strip_prefix(cwd).unwrap_or(root).to_string_lossy().replace('\\', "/"));
        } else if let Some(found) = grep_single_file(cwd, root, &re, prefilter.as_ref(), options, max_matches + 1) {
            scanned = 1;
            hits = found;
        }
        let (matches, truncated) = page(hits);
        return Ok(GrepOutcome { matches, scanned, truncated, skipped_large });
    }

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(4))
        .unwrap_or(2);
    // plan/45 F-01: 병렬 순회는 상한에 닿으면 끝나 어느 일치가 모일지 정해지지 않는다. 잘리지 않는
    // 검색에만 쓰고, 잘리거나 `offset` 이 있으면 아래 순서 고정 순회로 찾는다.
    if options.offset > 0 {
        return Ok(grep_in_path_order(cwd, root, &re, prefilter.as_ref(), options, max_matches, threads, page));
    }
    let mut builder = workspace_walk_builder(root);
    builder.threads(threads);

    let match_count = AtomicUsize::new(0);
    let scanned = AtomicUsize::new(0);
    let truncated = AtomicBool::new(false);
    let skipped: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let collected: std::sync::Mutex<Vec<GrepHit>> = std::sync::Mutex::new(Vec::new());

    builder.build_parallel().run(|| {
        let re = re.clone();
        let prefilter = prefilter.clone();
        let cwd = cwd.to_path_buf();
        let match_count = &match_count;
        let scanned = &scanned;
        let truncated = &truncated;
        let collected = &collected;
        let skipped = &skipped;
        Box::new(move |entry_res| {
            if match_count.load(Ordering::Relaxed) > max_matches {
                truncated.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = entry_res else {
                return ignore::WalkState::Continue;
            };
            if !grep_wants(&entry, &cwd, root, options) {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            let cur = match_count.load(Ordering::Relaxed);
            if cur > max_matches {
                truncated.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            // 정확히 상한만큼일 때 `truncated: false`를 보장하기 위해 +1 까지 한 건 더 탐색한다.
            let remain = (max_matches + 1).saturating_sub(cur);
            if entry.metadata().map(|m| m.len()).unwrap_or(0) > GREP_WALK_MAX_BYTES {
                if let Ok(mut guard) = skipped.lock() {
                    guard.push(path.strip_prefix(&cwd).unwrap_or(path).to_string_lossy().replace('\\', "/"));
                }
                return ignore::WalkState::Continue;
            }
            if let Some(hits) = grep_single_file(&cwd, path, &re, prefilter.as_ref(), options, remain) {
                scanned.fetch_add(1, Ordering::Relaxed);
                let hits_len = hits.len();
                if hits_len > 0 {
                    let prev = match_count.fetch_add(hits_len, Ordering::Relaxed);
                    if prev + hits_len > max_matches {
                        truncated.store(true, Ordering::Relaxed);
                    }
                    if let Ok(mut guard) = collected.lock() {
                        guard.extend(hits);
                    }
                    if prev + hits_len > max_matches {
                        return ignore::WalkState::Quit;
                    }
                }
            }
            ignore::WalkState::Continue
        })
    });

    let mut hits = collected.into_inner().unwrap_or_else(|e| e.into_inner());
    if truncated.load(Ordering::Relaxed) || hits.len() > max_matches {
        return Ok(grep_in_path_order(cwd, root, &re, prefilter.as_ref(), options, max_matches, threads, page));
    }
    hits.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    let (matches, is_trunc) = page(hits);
    let mut skipped_large = skipped.into_inner().unwrap_or_else(|e| e.into_inner());
    skipped_large.sort();
    Ok(GrepOutcome { matches, scanned: scanned.load(Ordering::Relaxed), truncated: is_trunc, skipped_large })
}

/// 검색할 파일인가 — 폴더·링크와 `glob` 에 맞지 않는 이름은 열지 않는다.
fn grep_wants(entry: &ignore::DirEntry, cwd: &Path, root: &Path, options: &GrepOptions) -> bool {
    let path = entry.path();
    if entry.depth() == 0 || entry.path_is_symlink() || is_symlink_or_junction(path) || !entry.file_type().is_some_and(|t| t.is_file()) {
        return false;
    }
    if !glob_wants(path, cwd, root, options) {
        return false;
    }
    let relative = path.strip_prefix(cwd).unwrap_or(path).to_string_lossy().replace('\\', "/");
    // 키 · 비밀번호 파일은 폴더 검색으로 읽지 않는다 — 하나를 `path` 로 지정하면 승인을 받고 읽는다 (49차 BUG-018).
    let case = crate::permissions::SensitivePathOptions { case_insensitive: cfg!(any(windows, target_os = "macos")) };
    if let Some(secrets) = &options.secrets {
        if crate::permissions::is_secret_relative_path(&relative, case) {
            if let Ok(mut secrets) = secrets.lock() {
                secrets.insert(relative);
            }
            return false;
        }
    }
    true
}

/// 폴더 검색이 키 · 비밀번호 파일까지 읽어도 되는 실행인가 — 아니면 그 파일은 빼고 이름만 알린다.
fn may_read_secrets(settings: Option<&crate::config::Settings>) -> bool {
    settings.is_some_and(|s| s.mode.grants_all_permissions() || s.permission_mode == PermissionMode::DangerFullAccess || s.assume_yes)
}

/// `glob` 에 맞는 이름인가.
fn glob_wants(path: &Path, cwd: &Path, root: &Path, options: &GrepOptions) -> bool {
    let Some(glob) = &options.glob else { return true };
    let relative = |base: &Path| path.strip_prefix(base).unwrap_or(path).to_string_lossy().replace('\\', "/");
    glob.is_match(relative(root)) || glob.is_match(relative(cwd))
}

/// 한 번에 나눠 읽는 파일 수 — 상한에 닿아 멈출 때 더 읽는 양의 한도이기도 하다.
const GREP_ORDERED_BATCH: usize = 64;

/// 경로 순서로 찾는다 — 같은 검색은 늘 같은 순서라 `offset` 쪽 나눔이 빠지거나 겹치지 않는다.
/// 파일은 묶음마다 나눠 읽고 결과는 경로 순서로 잇는다.
#[allow(clippy::too_many_arguments)]
fn grep_in_path_order(
    cwd: &Path,
    root: &Path,
    re: &regex::Regex,
    prefilter: Option<&regex::Regex>,
    options: &GrepOptions,
    max_matches: usize,
    threads: usize,
    page: impl Fn(Vec<GrepHit>) -> (Vec<Value>, bool),
) -> GrepOutcome {
    let mut files = workspace_walk_builder(root)
        .sort_by_file_path(|a, b| a.cmp(b))
        .build()
        .flatten()
        .filter(|entry| grep_wants(entry, cwd, root, options));
    let mut hits = Vec::new();
    let mut scanned = 0usize;
    let mut skipped_large = Vec::new();
    'batches: loop {
        let batch: Vec<ignore::DirEntry> = files.by_ref().take(GREP_ORDERED_BATCH).collect();
        if batch.is_empty() {
            break;
        }
        let remain = max_matches + 1 - hits.len();
        // `Err` 는 너무 커서 건너뛴 파일이다.
        let search = |entry: &ignore::DirEntry, re: &regex::Regex| {
            let path = entry.path();
            if entry.metadata().map(|m| m.len()).unwrap_or(0) > GREP_WALK_MAX_BYTES {
                return Err(path.strip_prefix(cwd).unwrap_or(path).to_string_lossy().replace('\\', "/"));
            }
            Ok(grep_single_file(cwd, path, re, prefilter, options, remain))
        };
        let found = std::thread::scope(|scope| {
            let parts: Vec<_> = batch
                .chunks(batch.len().div_ceil(threads.max(1)))
                .map(|part| {
                    let (re, search) = (re.clone(), &search);
                    scope.spawn(move || part.iter().map(|entry| search(entry, &re)).collect::<Vec<_>>())
                })
                .collect();
            parts.into_iter().flat_map(|part| part.join().unwrap_or_default()).collect::<Vec<_>>()
        });
        for result in found {
            match result {
                Err(path) => skipped_large.push(path),
                Ok(Some(found)) => {
                    scanned += 1;
                    hits.extend(found);
                }
                Ok(None) => {}
            }
            if hits.len() > max_matches {
                break 'batches;
            }
        }
    }
    skipped_large.sort();
    let (matches, truncated) = page(hits);
    GrepOutcome { matches, scanned, truncated, skipped_large }
}

/// 패치 안의 파일 하나.
pub(crate) struct PatchSection<'a> {
    /// 대상 경로. 삭제면 `---` 쪽 경로.
    pub(crate) target: String,
    pub(crate) delete: bool,
    /// 옛 쪽이 `/dev/null` — 없던 파일을 만드는 패치.
    create: bool,
    body: &'a str,
}

/// `@@ -a[,b] +c[,d] @@` 의 (옛 줄 수, 새 줄 수). 줄 수를 생략하면 1 이다.
fn hunk_counts(header: &str) -> Option<(usize, usize)> {
    let mut parts = header.strip_prefix("@@")?.split_whitespace();
    let count = |tok: Option<&str>, sign: char| -> Option<usize> {
        let tok = tok?.strip_prefix(sign)?;
        match tok.split_once(',') {
            Some((_, n)) => n.parse().ok(),
            None => tok.parse::<usize>().ok().map(|_| 1),
        }
    };
    Some((count(parts.next(), '-')?, count(parts.next(), '+')?))
}

/// 머리말 경로 — 탭 뒤 시간표시와 앞뒤 공백을 걷어낸다.
fn header_path(raw: &str) -> &str {
    raw.split('\t').next().unwrap_or(raw).trim()
}

/// unified diff 를 파일별로 나눈다. 머리말은 hunk **밖**의 `--- ` 바로 다음 줄 `+++ ` 다(`+++ ` 하나만 있는 것도 받는다).
/// hunk 안은 `@@` 가 알려 준 줄 수만큼 건너뛴다 — 내용이 `--- x` / `+++ y` 로 보이는 줄이 머리말로 읽히지 않게.
///
/// 권한 판정(`permissions`)과 적용(`run_patch_file`)이 이 함수 하나를 쓴다 — 둘이 다르게 읽으면 확인 없이 지워진다.
pub(crate) fn patch_sections(patch: &str) -> Vec<PatchSection<'_>> {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for line in patch.split_inclusive('\n') {
        lines.push((offset, line.trim_end_matches(['\n', '\r'])));
        offset += line.len();
    }
    let mut heads: Vec<PatchSection> = Vec::new();
    // git 의 `new file mode` 줄은 머리말보다 앞에 온다.
    let mut new_file = false;
    let mut i = 0usize;
    while i < lines.len() {
        let (at, line) = lines[i];
        new_file = line.starts_with("new file mode ") || (new_file && !line.starts_with("diff --git "));
        if let (Some(old_raw), Some(new_raw)) = (
            line.strip_prefix("--- "),
            lines.get(i + 1).and_then(|(_, l)| l.strip_prefix("+++ ")),
        ) {
            let mut head = section_head(&patch[at..], Some(old_raw), new_raw);
            head.create |= std::mem::take(&mut new_file);
            heads.push(head);
            i += 2;
            continue;
        }
        if let Some(new_raw) = line.strip_prefix("+++ ") {
            heads.push(section_head(&patch[at..], None, new_raw));
            i += 1;
            continue;
        }
        if let Some((mut old_n, mut new_n)) = hunk_counts(line) {
            i += 1;
            while (old_n > 0 || new_n > 0) && i < lines.len() {
                match lines[i].1.chars().next() {
                    Some('-') if old_n > 0 => old_n -= 1,
                    Some('+') if new_n > 0 => new_n -= 1,
                    Some(' ') | None if old_n > 0 && new_n > 0 => {
                        old_n -= 1;
                        new_n -= 1;
                    }
                    Some('\\') => {}
                    _ => break,
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    // 각 본문은 다음 파일의 머리말 앞에서 끝난다.
    for i in 1..heads.len() {
        let next = heads[i].body.len();
        let body = heads[i - 1].body;
        heads[i - 1].body = &body[..body.len() - next];
    }
    heads
}

/// "파일 없음" 을 뜻하는 머리말 경로. 모델은 `a/dev/null` 이나 Windows 의 `NUL` 로도 쓴다.
fn is_no_file(path: &str) -> bool {
    matches!(path, "/dev/null" | "a/dev/null" | "b/dev/null") || path.eq_ignore_ascii_case("nul")
}

/// 머리말 한 쌍 → 구간(`body` 는 패치 끝까지). `a/` · `b/` 는 git 형식(양쪽이 `a/` · `b/` 이거나 `/dev/null`)일 때만 뗀다.
fn section_head<'a>(body: &'a str, old_raw: Option<&str>, new_raw: &str) -> PatchSection<'a> {
    let new_path = header_path(new_raw);
    let old_path = old_raw.map(header_path);
    let git_style = match old_path {
        Some(old) => {
            (is_no_file(old) || old.starts_with("a/")) && (is_no_file(new_path) || new_path.starts_with("b/"))
        }
        None => new_path.starts_with("b/"),
    };
    let strip = |p: &str, prefix: &str| if git_style { p.strip_prefix(prefix).unwrap_or(p).to_string() } else { p.to_string() };
    let delete = is_no_file(new_path);
    let target = if delete {
        old_path.map(|o| strip(o, "a/")).unwrap_or_default()
    } else {
        strip(new_path, "b/")
    };
    PatchSection { target, delete, create: old_path.is_some_and(is_no_file), body }
}

/// 새 파일 패치를 이미 있는 파일에 적용하면 새 글이 옛 글 앞에 붙는다(BUG-038).
fn create_refusal(target: &str) -> ToolOutcome {
    ToolOutcome::err(
        format!("the patch creates {target}, but that file already exists — no file was changed. Patch its current text, or replace it with write_file."),
        json!({ "path": target }),
    )
}

/// 같은 파일인지 비교하는 키 — `./a.txt` 와 `a.txt`, 구분자 · (Windows) 대소문자 차이를 없앤다.
fn patch_path_key(target: &str) -> String {
    let mut key = target.replace('\\', "/");
    while let Some(rest) = key.strip_prefix("./") {
        key = rest.to_string();
    }
    if cfg!(windows) { key.to_lowercase() } else { key }
}

/// `patch_file` — 모든 파일을 먼저 검증하고, 하나라도 실패하면 아무것도 쓰지 않는다.
fn run_patch_file(patch: &str, cwd: &Path) -> ToolOutcome {
    let sections = patch_sections(patch);
    if sections.is_empty() || sections.iter().any(|s| s.target.is_empty() || is_no_file(&s.target)) {
        return ToolOutcome::err("patch has no target (missing +++ line)", json!({}));
    }
    // (경로, 표시 이름, 새 내용 · `None` 이면 삭제)
    let mut planned: Vec<(PathBuf, String, Option<Vec<u8>>)> = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();
    for section in &sections {
        let target = section.target.as_str();
        if let Err(e) = crate::workspace_guard::validate_safe_write_path(target) {
            return ToolOutcome::err(e, json!({ "path": target }));
        }
        let p = resolve(cwd, target);
        if !seen_keys.insert(patch_path_key(target)) {
            return ToolOutcome::err(format!("patch lists {target} twice — merge its hunks"), json!({ "path": target }));
        }
        let existed = p.is_file();
        let decoded = if existed {
            let bytes = match std::fs::read(&p) {
                Ok(b) => b,
                Err(e) => return ToolOutcome::err(format!("read failed: {e}"), json!({ "path": target })),
            };
            match decode_file_with_meta(&bytes) {
                Ok(d) if d.lossy => return damaged_file_refusal(&d, target),
                Ok(d) => d,
                Err(e) => return ToolOutcome::err(format!("decode failed: {e}"), json!({ "path": target })),
            }
        } else if section.delete {
            return ToolOutcome::err(format!("cannot delete {target}: file does not exist"), json!({ "path": target }));
        } else {
            DecodedTextFile {
                text: String::new(),
                encoding: FileEncoding::Utf8,
                line_ending: LineEnding::Lf,
                lossy: false,
            }
        };
        if section.create && !decoded.text.is_empty() {
            return create_refusal(target);
        }
        let applied = if decoded.line_ending == LineEnding::Mixed {
            apply_patch_preserving_mixed(&decoded.text, section.body)
        } else {
            apply_patch(&decoded.text.replace("\r\n", "\n"), section.body)
        };
        let new_content = match applied {
            Ok(c) => c,
            Err(e) => return ToolOutcome::err(format!("{target}: {e} — no file was changed"), json!({ "path": target })),
        };
        if section.delete {
            if !new_content.trim().is_empty() {
                return ToolOutcome::err(
                    format!("{target}: deletion patch does not remove all content — no file was changed"),
                    json!({ "path": target }),
                );
            }
            planned.push((p, target.to_string(), None));
            continue;
        }
        match encode_or_refuse(&new_content, decoded.encoding, decoded.line_ending, target) {
            Ok(bytes) => planned.push((p, target.to_string(), Some(bytes))),
            Err(refused) => return refused,
        }
    }
    let mut done = Vec::new();
    for (p, target, bytes) in &planned {
        let written = match bytes {
            Some(bytes) => p
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|_| crate::storage::write_user_file(p, bytes)),
            None => std::fs::remove_file(p),
        };
        if let Err(e) = written {
            return ToolOutcome::err(
                format!("write failed for {target}: {e} (already changed: {})", done.join(", ")),
                json!({ "path": target, "changed": done }),
            );
        }
        done.push(target.clone());
    }
    ToolOutcome::ok("patch applied", json!({ "path": done.first(), "files": done }))
}

/// unified diff 적용 — hunk 검증 후 교체(상단부터 하단 순, 끝 줄바꿈 보존).
/// qwen-code 비교조사(2026-12-05, plan/04 §3.2) — 모델이 흔히 내는 유니코드 구두점/공백
/// 변형을 정규화한다(곡선 따옴표 → 직선, 유니코드 하이픈 → `-`, 전각/논브레이킹 공백 → ` `).
/// `None`이면 원본 그대로.
fn normalize_fuzzy_char(c: char) -> Option<char> {
    match c {
        '\u{2010}'..='\u{2015}' | '\u{2212}' => Some('-'),
        '\u{2018}'..='\u{201B}' => Some('\''),
        '\u{201C}'..='\u{201F}' => Some('"'),
        '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => Some(' '),
        _ => None,
    }
}

/// 문자열 하나를 정규화하면서, 정규화된 문자열의 각 바이트가 원본의 어느 바이트에서
/// 왔는지 기록한다(`offsets[i]` = 정규화 문자열의 바이트 `i`가 시작되는 원본 바이트 위치,
/// 길이는 정규화 문자열 길이+1 — 마지막 원소는 원본 전체 길이인 sentinel).
fn normalize_with_offset_map(s: &str) -> (String, Vec<usize>) {
    let mut normalized = String::with_capacity(s.len());
    let mut offsets = Vec::with_capacity(s.len() + 1);
    for (byte_idx, ch) in s.char_indices() {
        let mapped = normalize_fuzzy_char(ch).unwrap_or(ch);
        let start = normalized.len();
        normalized.push(mapped);
        for _ in start..normalized.len() {
            offsets.push(byte_idx);
        }
    }
    offsets.push(s.len());
    (normalized, offsets)
}

/// `search`가 `original`에 나타나는 위치(원본 바이트 범위, 왼쪽부터 겹치지 않게)를 찾는다.
/// 1단계: 정확 일치. 실패(0건)하면 2단계: 유니코드 구두점/공백 정규화 후 재시도 — 모델이
/// 후행 공백 1칸이나 곡선 따옴표만 다르게 내서 턴 하나를 날리는 흔한 실패를 복구한다.
/// 두 단계 모두 들여쓰기·줄바꿈은 건드리지 않는다(원본 바이트 범위를 그대로 돌려준다).
fn locate_edit_ranges(original: &str, search: &str) -> Vec<(usize, usize)> {
    if search.is_empty() {
        return Vec::new();
    }
    let exact: Vec<(usize, usize)> = original
        .match_indices(search)
        .map(|(i, m)| (i, i + m.len()))
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let (norm_original, orig_offsets) = normalize_with_offset_map(original);
    let (norm_search, _) = normalize_with_offset_map(search);
    if norm_search.is_empty() {
        return Vec::new();
    }
    norm_original
        .match_indices(norm_search.as_str())
        .map(|(i, m)| (orig_offsets[i], orig_offsets[i + m.len()]))
        .collect()
}

/// Pass 3(plan/04 §3.2, 2026-12-05): 각 줄의 **앞쪽 들여쓰기는 절대 건드리지 않고** 줄 끝
/// 공백만 제거한 라인 비교로 연속 블록 일치를 찾는다. `replace_all`이 아닐 때만, 그리고
/// 후보가 정확히 1곳일 때만 적용한다(2곳 이상이면 모호해 포기 — 호출자는 Pass1/2처럼
/// "못 찾음"으로 본다).
fn locate_edit_range_by_trimmed_lines(original: &str, search: &str) -> Option<(usize, usize)> {
    // 공백뿐인 검색문은 줄 끝 공백을 지우면 아무 빈 줄과도 맞는다(BUG-003) — 정확 일치만 허용한다.
    if search.trim().is_empty() {
        return None;
    }
    let search_trimmed: Vec<&str> = search.split('\n').map(str::trim_end).collect();
    let m = search_trimmed.len();
    if m == 0 {
        return None;
    }
    let mut line_spans: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (i, ch) in original.char_indices() {
        if ch == '\n' {
            line_spans.push((start, i));
            start = i + 1;
        }
    }
    line_spans.push((start, original.len()));
    let n = line_spans.len();
    if m > n {
        return None;
    }
    let mut candidate: Option<(usize, usize)> = None;
    for i in 0..=(n - m) {
        let all_match = (0..m).all(|j| {
            let (s, e) = line_spans[i + j];
            original[s..e].trim_end() == search_trimmed[j]
        });
        if all_match {
            if candidate.is_some() {
                return None; // 두 번째 후보가 나온 즉시 모호 — 포기.
            }
            candidate = Some((line_spans[i].0, line_spans[i + m - 1].1));
        }
    }
    candidate
}

/// `locate_edit_ranges`로 찾은 위치에 치환을 적용한다. `replace_all`이 아니면 첫 매치만
/// (`.replacen(_, _, 1)`과 같은 "첫 occurrence" 규칙).
fn apply_fuzzy_edit(content: &str, search: &str, replace: &str, replace_all: bool) -> String {
    let mut ranges = locate_edit_ranges(content, search);
    if ranges.is_empty() && !replace_all {
        if let Some(r) = locate_edit_range_by_trimmed_lines(content, search) {
            ranges = vec![r];
        }
    }
    if ranges.is_empty() {
        return content.to_string();
    }
    let targets: &[(usize, usize)] = if replace_all { &ranges } else { &ranges[..1] };
    let mut out = String::with_capacity(content.len());
    let mut cursor = 0usize;
    for &(start, end) in targets {
        // Pass 4(plan/04 §3.2): 삭제(`replace`가 빈 문자열)이고 `search`가 개행으로 안
        // 끝났는데 매치 바로 뒤가 개행이고 매치 시작이 줄 맨앞이면, 그 개행 하나까지 같이
        // 지워 빈 줄이 남지 않게 한다.
        let mut end = end;
        if replace.is_empty()
            && !search.ends_with('\n')
            && content.as_bytes().get(end) == Some(&b'\n')
            && (start == 0 || content.as_bytes().get(start - 1) == Some(&b'\n'))
        {
            end += 1;
        }
        out.push_str(&content[cursor..start]);
        out.push_str(replace);
        cursor = end;
    }
    out.push_str(&content[cursor..]);
    out
}

/// 헤더의 옛 줄 수가 0(`-N,0`)인가 — 그런 hunk 는 N 번째 줄 **뒤에** 넣는다.
fn hunk_counts_no_old_lines(old_part: &str) -> bool {
    old_part.split(',').nth(1).and_then(|s| s.split_whitespace().next()) == Some("0")
}

/// hunk 를 적용할 0-기준 위치. 파일 끝을 한 줄 넘는 `-N,0` 은 예전처럼 파일 끝에 붙인다.
fn hunk_start(old_start: usize, inserts_after: bool, len: usize) -> Option<usize> {
    if !inserts_after {
        return Some(old_start.saturating_sub(1));
    }
    (old_start <= len.saturating_add(1)).then(|| old_start.min(len))
}

/// unified diff 의 hunk 하나.
struct Hunk {
    /// 옛 줄이 없는 hunk(`-N,0`) — N 번째 줄 뒤에 넣는다.
    zero_old: bool,
    old_start: usize,
    old: Vec<String>,
    new: Vec<String>,
    /// `\ No newline at end of file` 이 알려 준, 적용한 뒤의 파일 끝 줄바꿈 유무.
    final_newline: Option<bool>,
}

fn parse_hunks(patch: &str) -> Result<Vec<Hunk>, String> {
    let patch = patch.replace("\r\n", "\n");
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut last_mark = ' ';
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("@@") {
            // `@@ -<start>,<count> +<start>,<count> @@`
            let old_part = header.split('+').next().unwrap_or("").trim();
            let old_start = old_part.trim_start_matches('-').split(',').next().and_then(|s| s.trim().parse().ok()).unwrap_or(1);
            hunks.push(Hunk { zero_old: hunk_counts_no_old_lines(old_part), old_start, old: Vec::new(), new: Vec::new(), final_newline: None });
            continue;
        }
        let (Some(hunk), Some(mark)) = (hunks.last_mut(), line.chars().next()) else { continue };
        match mark {
            ' ' => {
                hunk.old.push(line[1..].to_string());
                hunk.new.push(line[1..].to_string());
            }
            '-' => hunk.old.push(line[1..].to_string()),
            '+' => hunk.new.push(line[1..].to_string()),
            // 표시는 바로 앞 줄에 붙는다 — 새 파일의 줄이면 끝에 줄바꿈이 없고, 옛 줄만이면 새로 생긴다.
            '\\' => hunk.final_newline = Some(last_mark == '-' && hunk.final_newline != Some(false)),
            _ => {}
        }
        last_mark = mark;
    }
    if hunks.is_empty() {
        return Err("no hunks in patch".into());
    }
    Ok(hunks)
}

/// 적용한 뒤 파일이 줄바꿈으로 끝나는가. 표시는 마지막 hunk 가 파일 끝에 닿을 때만 믿는다 — 모델은 중간 hunk 뒤에도 붙인다.
fn ends_with_newline(hunks: &[Hunk], file_lines: usize, before: bool) -> bool {
    let last = hunks.last().filter(|h| {
        hunk_start(h.old_start, h.zero_old && h.old.is_empty(), file_lines).is_some_and(|start| start + h.old.len() >= file_lines)
    });
    // 빈 파일은 새 파일과 같다 — 표시가 없으면 줄바꿈으로 끝난다.
    last.and_then(|h| h.final_newline).unwrap_or(before || file_lines == 0)
}

fn apply_patch(content: &str, patch: &str) -> Result<String, String> {
    let norm_content = content.replace("\r\n", "\n");
    let hunks = parse_hunks(patch)?;
    let mut file_lines: Vec<String> = norm_content.lines().map(|s| s.to_string()).collect();
    let final_newline = ends_with_newline(&hunks, file_lines.len(), norm_content.ends_with('\n'));
    // 하단 hunk부터 — 위치 보존.
    for h in hunks.iter().rev() {
        let start = hunk_start(h.old_start, h.zero_old && h.old.is_empty(), file_lines.len())
            .ok_or_else(|| format!("hunk at line {} does not match file", h.old_start))?;
        let end = start
            .checked_add(h.old.len())
            .ok_or_else(|| format!("hunk at line {} out of range", h.old_start))?;
        if start > file_lines.len() || end > file_lines.len() {
            return Err(format!("hunk at line {} does not match file", h.old_start));
        }
        if h.old.is_empty() {
            file_lines.splice(start..start, h.new.iter().cloned());
        } else {
            if file_lines[start..end] != h.old {
                return Err(format!("hunk at line {} does not match file", h.old_start));
            }
            file_lines.splice(start..end, h.new.iter().cloned());
        }
    }
    let mut out = file_lines.join("\n");
    if final_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// 혼재된 줄바꿈(CRLF + LF) 파일에서 손대지 않은 줄의 줄바꿈을 보존하며 검색·치환한다 (`R-20`).
fn apply_mixed_edit(raw_text: &str, search_lf: &str, replace_lf: &str, replace_all: bool) -> String {
    if search_lf.is_empty() {
        return raw_text.to_string();
    }
    let mut lf_text = String::with_capacity(raw_text.len());
    let mut lf_to_raw: Vec<usize> = Vec::with_capacity(raw_text.len() + 1);
    let raw_bytes = raw_text.as_bytes();
    let mut pos = 0usize;
    while pos < raw_bytes.len() {
        if raw_bytes[pos] == b'\r' && pos + 1 < raw_bytes.len() && raw_bytes[pos + 1] == b'\n' {
            lf_text.push('\n');
            lf_to_raw.push(pos);
            pos += 2;
            continue;
        }
        let ch = raw_text[pos..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        let start_byte = lf_text.len();
        lf_text.push(ch);
        let added = lf_text.len() - start_byte;
        for b in 0..added {
            lf_to_raw.push(pos + b);
        }
        pos += ch_len;
    }
    lf_to_raw.push(raw_bytes.len());

    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut scan = 0usize;
    while let Some(rel) = lf_text[scan..].find(search_lf) {
        let s = scan + rel;
        let e = s + search_lf.len();
        spans.push((lf_to_raw[s], lf_to_raw[e]));
        if !replace_all {
            break;
        }
        scan = e.max(s + 1);
    }
    if spans.is_empty() {
        return raw_text.to_string();
    }
    let mut out = String::with_capacity(raw_text.len());
    let mut prev = 0usize;
    for (rs, re) in spans {
        out.push_str(&raw_text[prev..rs]);
        let matched_raw = &raw_text[rs..re];
        let use_crlf = matched_raw.contains("\r\n") && {
            let mb = matched_raw.as_bytes();
            !mb.iter().enumerate().any(|(i, &b)| b == b'\n' && (i == 0 || mb[i - 1] != b'\r'))
        };
        if use_crlf {
            out.push_str(&replace_lf.replace('\n', "\r\n"));
        } else {
            out.push_str(replace_lf);
        }
        prev = re;
    }
    out.push_str(&raw_text[prev..]);
    out
}

/// 혼재된 줄바꿈(CRLF + LF) 파일에서 unified diff 를 적용하면서 건드리지 않은 줄의 끝을 보존한다 (`R-20`).
fn apply_patch_preserving_mixed(raw_text: &str, patch: &str) -> Result<String, String> {
    struct LineItem {
        text: String,
        ending: &'static str,
    }
    let mut items: Vec<LineItem> = Vec::new();
    let mut rest = raw_text;
    while !rest.is_empty() {
        if let Some(pos) = rest.find('\n') {
            if pos > 0 && rest.as_bytes()[pos - 1] == b'\r' {
                items.push(LineItem {
                    text: rest[..pos - 1].to_string(),
                    ending: "\r\n",
                });
            } else {
                items.push(LineItem {
                    text: rest[..pos].to_string(),
                    ending: "\n",
                });
            }
            rest = &rest[pos + 1..];
        } else {
            items.push(LineItem {
                text: rest.to_string(),
                ending: "",
            });
            break;
        }
    }

    let hunks = parse_hunks(patch)?;
    let final_newline = ends_with_newline(&hunks, items.len(), items.last().is_some_and(|it| !it.ending.is_empty()));
    for h in hunks.iter().rev() {
        let start = hunk_start(h.old_start, h.zero_old && h.old.is_empty(), items.len())
            .ok_or_else(|| format!("hunk at line {} does not match file", h.old_start))?;
        let end = start
            .checked_add(h.old.len())
            .ok_or_else(|| format!("hunk at line {} out of range", h.old_start))?;
        if start > items.len() || end > items.len() {
            return Err(format!("hunk at line {} does not match file", h.old_start));
        }
        if !h.old.is_empty() {
            if !items[start..end]
                .iter()
                .zip(h.old.iter())
                .all(|(it, o)| &it.text == o)
            {
                return Err(format!("hunk at line {} does not match file", h.old_start));
            }
        }
        let default_end = items
            .get(start)
            .map(|it| it.ending)
            .filter(|e| !e.is_empty())
            .unwrap_or("\n");
        let rep: Vec<LineItem> = h
            .new
            .iter()
            .enumerate()
            .map(|(k, t)| {
                let ending = items
                    .get(start + k)
                    .filter(|_| k < h.old.len())
                    .map(|it| it.ending)
                    .filter(|e| !e.is_empty())
                    .unwrap_or(default_end);
                LineItem {
                    text: t.clone(),
                    ending,
                }
            })
            .collect();
        items.splice(start..end, rep);
    }
    let mut out = String::with_capacity(raw_text.len() + 64);
    let mut ending = "\n";
    for (idx, it) in items.iter().enumerate() {
        out.push_str(&it.text);
        // 줄바꿈이 없던 마지막 줄 뒤에 줄이 생기면 바로 앞 줄의 것을 쓴다.
        ending = if it.ending.is_empty() { ending } else { it.ending };
        if idx + 1 < items.len() || final_newline {
            out.push_str(ending);
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// plan/44 S-08: 끝난 배경 위임 별칭표는 상한을 넘으면 가장 오래된 것부터 잊는다.
    #[test]
    fn finished_aliases_are_capped_oldest_first() {
        let tag = uuid::Uuid::new_v4().simple().to_string();
        for i in 0..(MAX_FINISHED_ALIASES + 5) {
            remember_finished_alias(format!("{tag}-{i}"), format!("task-{i}"));
        }
        let map = finished_task_aliases().lock().unwrap();
        assert!(!map.contains_key(&format!("{tag}-0")), "가장 오래된 별칭은 잊는다");
        assert!(map.contains_key(&format!("{tag}-{}", MAX_FINISHED_ALIASES + 4)), "최근 별칭은 남는다");
        assert!(map.len() <= MAX_FINISHED_ALIASES, "{}", map.len());
    }

    #[test]
    fn d12_delegate_success_summary_carries_a_one_line_report_excerpt() {
        assert_eq!(delegate_success_summary("executor", ""), "delegated to executor");
        assert_eq!(delegate_success_summary("executor", "  fixed\n the bug  "), "delegated to executor: fixed the bug");
        let long = "x".repeat(900);
        let s = delegate_success_summary("executor", &long);
        assert!(s.ends_with('…') && s.chars().count() < 440, "{}", s.chars().count());
    }
    use crate::config::PermissionMode;

    #[test]
    fn an_edited_text_gets_the_original_line_endings_back() {
        let mixed = "a\r\nb\nc\r\nd\n";
        assert_eq!(restore_line_endings(mixed, "a\nb\nc\nd\n"), mixed);
        assert_eq!(restore_line_endings(mixed, "a\nB!\nc\nd\n"), "a\r\nB!\nc\r\nd\n");
        // 줄을 넣고 빼도 남은 줄은 자기 줄바꿈을 지킨다.
        assert_eq!(restore_line_endings(mixed, "a\nnew\nb\nc\nd\n"), "a\r\nnew\r\nb\nc\r\nd\n");
        assert_eq!(restore_line_endings(mixed, "a\nc\nd\n"), "a\r\nc\r\nd\n");
        assert_eq!(restore_line_endings(mixed, "a\nb\nc\nd"), "a\r\nb\nc\r\nd");
        let cr = "alpha\rbeta\rgamma\r";
        assert_eq!(restore_line_endings(cr, "ALPHA\nbeta\ngamma\n"), "ALPHA\rbeta\rgamma\r");
        assert_eq!(restore_line_endings(cr, "alpha\nbeta\ngamma\nmore"), "alpha\rbeta\rgamma\rmore");
        assert_eq!(restore_line_endings("one", "one\ntwo"), "one\ntwo");
        assert_eq!(restore_line_endings(mixed, ""), "");
        // 멀리 떨어진 두 곳을 고친 큰 파일.
        let ending = |i: usize| if i % 3 == 0 { "\r\n" } else { "\n" };
        let big: String = (0..5000).map(|i| format!("line {i}{}", ending(i))).collect();
        let edited = big.replace("\r\n", "\n").replace("line 1\n", "first\nadded\n").replace("line 4998\n", "last\n");
        let expected = big.replace("line 1\n", "first\nadded\n").replace("line 4998\r\n", "last\r\n");
        assert_eq!(restore_line_endings(&big, &edited), expected);
        // 차이가 너무 크면 줄 번호로 짝짓는다 (멈추지 않는다).
        let other: String = (0..5000).map(|i| format!("x{i}\n")).collect();
        assert_eq!(restore_line_endings(&big, &other).matches("\r\n").count(), big.matches("\r\n").count());
    }

    #[test]
    fn writing_keeps_mixed_endings_and_never_changes_the_code_page() {
        let dir = ws();
        let run = |tool: &str, input: Value| execute(tool, &input, &dir, PermissionMode::WorkspaceWrite, None);
        let mixed = dir.join("mixed.txt");
        std::fs::write(&mixed, b"a\r\nb\nc\r\n").unwrap();
        let done = run("write_file", json!({ "path": "mixed.txt", "content": "a\nB\nc\n" }));
        assert!(done.ok, "{}", done.message);
        assert_eq!(std::fs::read(&mixed).unwrap(), b"a\r\nB\nc\r\n");
        #[cfg(windows)]
        {
            let ansi = dir.join("ansi.txt");
            let before: &[u8] = &[0xC7, 0xD1, 0x0A, 0x61, 0x0A];
            for (tool, input) in [
                ("write_file", json!({ "path": "ansi.txt", "content": "a \u{1F600}\n" })),
                ("edit_file", json!({ "path": "ansi.txt", "search": "a", "replace": "\u{1F600}" })),
            ] {
                std::fs::write(&ansi, before).unwrap();
                let outcome = run(tool, input);
                // 코드 페이지가 이모지를 담는 PC(UTF-8)에서는 거절할 이유가 없다.
                if !outcome.ok {
                    assert!(outcome.message.contains("nothing was written"), "{}", outcome.message);
                    assert_eq!(std::fs::read(&ansi).unwrap(), before, "{tool}");
                }
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// BUG-002: 코드 페이지에 없는 글자는 비슷한 글자로 바뀌지 않는다 — 그대로 돌아오거나, 거절하며 이름을 댄다.
    #[cfg(windows)]
    #[test]
    fn characters_missing_from_the_code_page_are_refused_by_name() {
        for c in "éüñçãå«»µ¥₩£¢¦¬©가—…✓😀".chars() {
            match encode_file_with_meta(&format!("a{c}b"), FileEncoding::AnsiCodePage, LineEnding::Lf) {
                Ok(bytes) => assert_eq!(decode_file_with_meta(&bytes).unwrap().text, format!("a{c}b")),
                Err(e) => assert!(e.to_string().contains(&format!("{c} (U+{:04X})", c as u32)), "{c}: {e}"),
            }
        }
        // 한국어 Windows: 파일은 그대로 있고, 무엇을 빼야 하는지 알 수 있다.
        let dir = ws();
        let before: &[u8] = &[0xB1, 0xDD, 0xBE, 0xD7, 0x3A, 0x20, 0x31, 0x30, 0x30, 0x0A]; // "금액: 100"
        if decode_file_with_meta(before).unwrap().text == "금액: 100\n" {
            for (tool, input) in [
                ("write_file", json!({ "path": "a.txt", "content": "금액: José ₩500\n" })),
                ("edit_file", json!({ "path": "a.txt", "search": "100", "replace": "José ₩500" })),
                ("patch_file", json!({ "patch": "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-금액: 100\n+금액: José ₩500\n" })),
            ] {
                std::fs::write(dir.join("a.txt"), before).unwrap();
                let out = execute(tool, &input, &dir, PermissionMode::WorkspaceWrite, None);
                assert!(!out.ok, "{tool}");
                assert!(out.message.contains("é (U+00E9), ₩ (U+20A9)"), "{tool}: {}", out.message);
                assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), before, "{tool}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-003: 한 글자가 깨진 한글 파일은 나머지가 바르게 읽히고, 깨진 글이 그대로 저장되지 않는다.
    #[test]
    fn a_damaged_utf8_file_is_read_as_utf8_and_not_overwritten_with_the_damage() {
        let dir = ws();
        let run = |tool: &str, input: Value| execute(tool, &input, &dir, PermissionMode::WorkspaceWrite, None);
        let path = dir.join("a.txt");
        let text = "이름: 홍길동\n주소: 서울\n비고: 끝";
        let cut = &text.as_bytes()[..text.len() - 1];
        std::fs::write(&path, cut).unwrap();

        let read = run("read_file", json!({ "path": "a.txt" }));
        assert_eq!(read.result["content"], "이름: 홍길동\n주소: 서울\n비고: \u{FFFD}");
        assert_eq!((&read.result["encoding"], &read.result["lossy"]), (&json!("utf-8"), &json!(true)));
        let warning = read.result["warning"].as_str().unwrap();
        assert!(warning.contains("a.txt") && warning.contains('1') && warning.contains('3'), "{warning}");

        for (tool, input) in [
            ("write_file", json!({ "path": "a.txt", "content": "이름: 홍길동\n주소: 부산\n비고: \u{FFFD}" })),
            ("edit_file", json!({ "path": "a.txt", "search": "서울", "replace": "부산" })),
            ("patch_file", json!({ "patch": "--- a/a.txt\n+++ b/a.txt\n@@ -2 +2 @@\n-주소: 서울\n+주소: 부산\n" })),
        ] {
            let out = run(tool, input);
            assert!(!out.ok && out.message.contains("1 damaged character(s) (shown as U+FFFD, first on line 3)"), "{tool}: {}", out.message);
            assert_eq!(std::fs::read(&path).unwrap(), cut, "{tool}");
        }
        // 깨진 자리를 고쳐 쓴 글은 저장하고, 없어진 것을 알린다.
        let fixed = run("write_file", json!({ "path": "a.txt", "content": "이름: 홍길동\n주소: 부산\n비고: 끝" }));
        assert!(fixed.ok, "{}", fixed.message);
        assert!(fixed.result["warning"].is_string(), "{}", fixed.result);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "이름: 홍길동\n주소: 부산\n비고: 끝");
        // 온전한 파일에는 안내가 없고, 원래 있던 U+FFFD 글자는 다시 써도 된다.
        std::fs::write(&path, "옛 \u{FFFD} 글\n").unwrap();
        let same = run("write_file", json!({ "path": "a.txt", "content": "새 \u{FFFD} 글\n" }));
        assert!(same.ok && same.result["warning"].is_null(), "{} {}", same.message, same.result);
        assert!(!run("write_file", json!({ "path": "a.txt", "content": "\u{FFFD}\u{FFFD}\n" })).ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-003: 깨진 UTF-8 과 코드 페이지 글을 가르고, 다른 인코딩의 손실도 손실로 알린다.
    #[test]
    fn damage_is_recognised_in_every_encoding() {
        let korean = "안녕하세요 반갑습니다";
        for at in [1, 4, korean.len() - 1] {
            let mut data = korean.as_bytes().to_vec();
            data.remove(at);
            let file = decode_file_with_meta(&data).unwrap();
            assert!(file.lossy && file.encoding == FileEncoding::Utf8 && file.text.contains("반갑"), "{at}: {:?}", file.text);
        }
        let with_bom = [&[0xEF, 0xBB, 0xBF][..], korean.as_bytes(), &[0xFF]].concat();
        let file = decode_file_with_meta(&with_bom).unwrap();
        assert_eq!((file.text, file.encoding, file.lossy), (format!("{korean}\u{FFFD}"), FileEncoding::Utf8Bom, true));
        // BOM 뒤를 통째로 코드 페이지로 쓴 파일은 그 코드 페이지로 읽는다.
        #[cfg(windows)]
        if let Some(body) = encode_file_with_meta(korean, FileEncoding::AnsiCodePage, LineEnding::Mixed).ok().filter(|b| std::str::from_utf8(b).is_err()) {
            let file = decode_file_with_meta(&[&[0xEF, 0xBB, 0xBF][..], &body].concat()).unwrap();
            assert_eq!((file.text.as_str(), file.encoding, file.lossy), (korean, FileEncoding::Utf8Bom, false));
        }
        let utf16 = |units: &[u16]| [vec![0xFF, 0xFE], units.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>()].concat();
        let odd = [utf16(&[0xAC00]), vec![0x0A]].concat();
        for (data, text) in [(odd, "가\u{FFFD}"), (utf16(&[0xAC00, 0xD83D]), "가\u{FFFD}"), (utf16(&[0xD83D, 0xAC00]), "\u{FFFD}가")] {
            let file = decode_file_with_meta(&data).unwrap();
            assert_eq!((file.text.as_str(), file.lossy), (text, true));
        }
        assert!(!decode_file_with_meta(&utf16(&[0xAC00, 0xD83D, 0xDE00])).unwrap().lossy);

        // 코드 페이지 글에도 UTF-8 로 맞는 글자가 우연히 섞인다.
        assert!(!is_damaged_utf8((1, 2), true) && !is_damaged_utf8((2, 1), true) && is_damaged_utf8((3, 1), true));
        assert!(is_damaged_utf8((1, 1), false) && !is_damaged_utf8((0, 1), false) && !is_damaged_utf8((1, 2), false));
    }

    /// BUG-003: 코드 페이지로도 읽히지 않는 파일은 읽은 글로 덮어쓰지 않는다. 읽지 못한 파일도 마찬가지다.
    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_read_as_text_is_not_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = ws();
        let write = || execute("write_file", &json!({ "path": "a.txt", "content": "새 내용\n" }), &dir, PermissionMode::WorkspaceWrite, None);
        let path = dir.join("a.txt");
        let before: &[u8] = &[0xC7, 0xD1, 0x0A, 0xFF, 0xFF, 0x0A];
        std::fs::write(&path, before).unwrap();
        if decode_file_with_meta(before).unwrap().lossy {
            let out = write();
            assert!(!out.ok && out.message.contains("neither UTF-8 nor text"), "{}", out.message);
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        std::fs::write(&path, "옛 내용\r\n").unwrap();
        let locked = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let out = write();
        drop(locked);
        assert!(!out.ok && out.message.contains("could not be read"), "{}", out.message);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "옛 내용\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-003: 2 MiB 를 넘는 파일의 구간 읽기도 같은 기준으로 인코딩을 가린다.
    #[test]
    fn a_window_of_a_large_file_uses_the_encoding_of_the_whole_file() {
        let dir = ws();
        let read = |name: &str| execute("read_file", &json!({ "path": name, "offset": 2, "limit": 2 }), &dir, PermissionMode::ReadOnly, None).result;
        let filler = format!("{}\n", "x".repeat(99)).repeat(22_000);
        let mut damaged = format!("첫째 줄\n둘째 줄\n셋째 줄\n{filler}").into_bytes();
        damaged.push(0xEA);
        std::fs::write(dir.join("damaged.txt"), &damaged).unwrap();
        let out = read("damaged.txt");
        assert_eq!((&out["content"], &out["encoding"], &out["lossy"]), (&json!("둘째 줄\n셋째 줄"), &json!("utf-8"), &json!(false)));
        #[cfg(windows)]
        if let Ok(ansi) = encode_file_with_meta(&format!("첫째 줄\n둘째 줄\n셋째 줄\n{filler}"), FileEncoding::AnsiCodePage, LineEnding::Lf) {
            std::fs::write(dir.join("ansi.txt"), &ansi).unwrap();
            let out = read("ansi.txt");
            assert_eq!((&out["content"], &out["lossy"]), (&json!("둘째 줄\n셋째 줄"), &json!(false)));
            assert_eq!(out["encoding"], decode_file_with_meta(&ansi).unwrap().encoding.as_str());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-038: 새 파일을 만드는 패치는 이미 있는 파일을 건드리지 않는다.
    #[test]
    fn a_patch_that_creates_a_file_is_refused_when_the_file_exists() {
        let dir = ws();
        let patch = "--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n";
        std::fs::write(dir.join("n.txt"), "mine\n").unwrap();
        for (tool, input) in [("patch_file", json!({ "patch": patch })), ("edit_file", json!({ "path": "n.txt", "patch": patch }))] {
            let out = execute(tool, &input, &dir, PermissionMode::WorkspaceWrite, None);
            assert!(!out.ok && out.message.contains("already exists"), "{tool}: {}", out.message);
            assert_eq!(std::fs::read_to_string(dir.join("n.txt")).unwrap(), "mine\n", "{tool}");
        }
        // 새 파일이라는 뜻의 다른 표기도 같다.
        for head in ["--- a/dev/null\n+++ b/n.txt", "--- NUL\n+++ n.txt", "diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- a/n.txt\n+++ b/n.txt"] {
            let out = execute("patch_file", &json!({ "patch": format!("{head}\n@@ -0,0 +1 @@\n+hello\n") }), &dir, PermissionMode::WorkspaceWrite, None);
            assert!(!out.ok && out.message.contains("creates n.txt"), "{head}: {}", out.message);
        }
        let two = patch_sections("new file mode 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -0,0 +1 @@\n+x\ndiff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n");
        assert_eq!(two.iter().map(|s| s.create).collect::<Vec<_>>(), [true, false]);
        // 빈 파일에는 적용하고, 새 파일처럼 줄바꿈으로 끝낸다.
        std::fs::write(dir.join("n.txt"), "").unwrap();
        let out = execute("patch_file", &json!({ "patch": patch }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("n.txt")).unwrap(), "hello\nworld\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-117: `\ No newline at end of file` 이 알려 주는 파일 끝 줄바꿈을 따른다.
    #[test]
    fn a_patch_can_add_or_remove_the_final_newline() {
        const NONE: &str = "\\ No newline at end of file\n";
        for (before, patch, after) in [
            ("a\nb", format!("@@ -2 +2 @@\n-b\n{NONE}+b\n"), "a\nb\n"),
            ("a\nb\n", format!("@@ -2 +2 @@\n-b\n+b\n{NONE}"), "a\nb"),
            // 파일 끝에 닿지 않는 hunk 뒤에 잘못 붙인 표시는 무시한다.
            ("a\nb\n", format!("@@ -1 +1 @@\n-a\n+A\n{NONE}"), "A\nb\n"),
            ("a\nb", format!("@@ -2 +2 @@\n-b\n{NONE}+B\n{NONE}"), "a\nB"),
            ("a\nb", format!("@@ -1,2 +1,2 @@\n-a\n+A\n b\n{NONE}"), "A\nb"),
            ("a\nb", format!("@@ -1,2 +1 @@\n a\n-b\n{NONE}"), "a\n"),
            ("a\nb", format!("@@ -2 +2,2 @@\n-b\n{NONE}+b\n+c\n"), "a\nb\nc\n"),
            // 표시가 없으면 원래대로 둔다.
            ("a\nb", "@@ -2 +2 @@\n-b\n+B\n".to_string(), "a\nB"),
            ("a\nb\n", "@@ -2 +2 @@\n-b\n+B\n".to_string(), "a\nB\n"),
        ] {
            assert_eq!(apply_patch(before, &patch).unwrap(), after, "{before:?} {patch:?}");
            // 줄바꿈이 섞인 파일도 같다.
            let mixed = |s: &str| format!("0\r\n{s}");
            let shifted = patch.replace("@@ -2", "@@ -3").replace("@@ -1", "@@ -2");
            assert_eq!(apply_patch_preserving_mixed(&mixed(before), &shifted).unwrap(), mixed(after), "mixed {before:?} {patch:?}");
        }
    }

    /// BUG-039: 절대 경로 · `..` · `[ ]` 폴더 · 대문자 확장자에 "0개"라고만 답하지 않는다.
    #[test]
    fn glob_understands_absolute_paths_dots_brackets_and_says_when_it_did_not_search() {
        let dir = ws();
        for file in ["src/a.txt", "app/[id]/page.tsx", "lib/b.txt", "dist/out.js", "B.TXT"] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "needle\n").unwrap();
        }
        let glob = |input: Value| execute("glob", &input, &dir, PermissionMode::ReadOnly, None);
        let paths = |input: Value| {
            let out = glob(input);
            assert!(out.ok, "{}", out.message);
            let mut found: Vec<String> = out.result["paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()).collect();
            found.sort();
            found
        };
        let root = dir.to_string_lossy().to_string();
        assert_eq!(paths(json!({ "pattern": format!("{root}/src/*.txt") })), ["src/a.txt"]);
        assert_eq!(paths(json!({ "pattern": "src/../lib/*.txt" })), ["lib/b.txt"]);
        assert_eq!(paths(json!({ "pattern": "app/[id]/*" })), ["app/[id]/page.tsx"]);
        assert_eq!(paths(json!({ "pattern": "**/[id]/page.tsx" })), ["app/[id]/page.tsx"]);
        assert_eq!(paths(json!({ "pattern": "[sl]*/*.txt" })), ["lib/b.txt", "src/a.txt"], "a character class still works");
        if cfg!(windows) {
            assert_eq!(paths(json!({ "pattern": "*.txt" })), ["B.TXT", "lib/b.txt", "src/a.txt"]);
        }
        // 바깥을 가리키면 이유와 방법을 말한다.
        for pattern in ["../*", "src/../../*.txt", "/nowhere/*.txt", "**/../*.txt"] {
            let out = glob(json!({ "pattern": pattern }));
            assert!(!out.ok && (out.message.contains("`path`") || out.message.contains("after a wildcard")), "{pattern}: {}", out.message);
        }
        assert!(!glob(json!({ "pattern": "../lib/*.txt", "path": "src" })).ok);
        // 검색에서 빼는 폴더라면 그렇다고 말하고, 폴더를 주면 찾는다.
        let skipped = glob(json!({ "pattern": "dist/*.js" }));
        assert!(skipped.ok && skipped.message.contains("not searched"), "{}", skipped.message);
        assert_eq!(paths(json!({ "pattern": "*.js", "path": "dist" })), ["dist/out.js"]);
        assert!(!glob(json!({ "pattern": "nope/*.js" })).message.contains("not searched"));
        // 규칙으로 빠진 파일도, 풀지 않는 `~` 도, 닫히지 않은 `[` 도 이유를 말한다.
        std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(dir.join("src/x.log"), "needle\n").unwrap();
        let ignored = glob(json!({ "pattern": "**/*.log" }));
        assert!(ignored.ok && ignored.message.contains("src/x.log") && ignored.message.contains(".gitignore"), "{}", ignored.message);
        assert!(glob(json!({ "pattern": "~/*.txt" })).message.contains("not expanded"));
        assert!(glob(json!({ "pattern": "no-such/deep/*.txt" })).message.contains("no-such/deep does not exist"));
        assert!(!glob(json!({ "pattern": "app/[id/page.tsx" })).ok);
        // 절대 경로는 적은 폴더만 본다. 기준 폴더가 `.` 이어도 읽는다.
        if cfg!(windows) {
            assert_eq!(paths(json!({ "pattern": format!("{root}/*.txt") })), ["B.TXT"]);
        }
        let here = std::env::current_dir().unwrap();
        assert_eq!(relative_glob(Path::new("."), &format!("{}/src/*.rs", here.display())).unwrap(), "/src/*.rs");
        // `grep` 의 파일 거르개도 같은 규칙이다.
        let grep = |filter: &str| execute("grep", &json!({ "pattern": "needle", "glob": filter }), &dir, PermissionMode::ReadOnly, None);
        assert_eq!(grep(&format!("{root}/src/*.txt")).result["matches"].as_array().unwrap().len(), 1);
        assert!(!grep("../*.txt").ok);
        assert!(grep("dist/**").message.contains("not searched") && grep("*.log").message.contains("src/x.log"));
        assert!(!grep("*.txt").message.contains("not searched"));
        #[cfg(windows)]
        {
            let outside = ws();
            std::fs::write(outside.join("z.txt"), "needle\n").unwrap();
            let link = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(dir.join("link")).arg(&outside).output().unwrap();
            assert!(link.status.success());
            let out = glob(json!({ "pattern": "link/*.txt" }));
            assert!(out.message.contains("link") && out.message.contains("not followed"), "{}", out.message);
            std::fs::remove_dir(dir.join("link")).unwrap();
            let _ = std::fs::remove_dir_all(&outside);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-112: `~` 는 풀리지 않으므로 그런 이름의 폴더를 만들지 않고 알려 준다.
    #[test]
    fn a_home_path_is_refused_instead_of_creating_a_tilde_folder() {
        let dir = ws();
        for (tool, input) in [
            ("write_file", json!({ "path": "~/note.txt", "content": "x" })),
            ("patch_file", json!({ "patch": "--- /dev/null\n+++ b/~/note.txt\n@@ -0,0 +1 @@\n+x\n" })),
        ] {
            let out = execute(tool, &input, &dir, PermissionMode::WorkspaceWrite, None);
            assert!(!out.ok && out.message.contains("not expanded"), "{tool}: {}", out.message);
        }
        for path in ["$HOME/x.txt", "${HOME}/x.txt", "$env:TEMP\\x.txt", "%USERPROFILE%/x.txt", "%ProgramFiles(x86)%\\x.txt"] {
            let out = execute("write_file", &json!({ "path": path, "content": "x" }), &dir, PermissionMode::WorkspaceWrite, None);
            assert!(!out.ok && out.message.contains("not expanded"), "{path}: {}", out.message);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().starts_with(['~', '$', '%'])).count(), 0);
        // 그런 글자로 시작하는 보통 이름은 그대로 쓴다.
        for name in ["~draft.txt", "$price.txt", "100%.txt", "%a b%/c.txt"] {
            assert!(execute("write_file", &json!({ "path": name, "content": "x" }), &dir, PermissionMode::WorkspaceWrite, None).ok, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-114: 읽지 못하는 숫자를 무시하고 다른 구간을 돌려주지 않는다.
    #[test]
    fn a_number_that_is_not_whole_is_refused_and_a_quoted_number_is_used() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "1\n2\n3\n4\n").unwrap();
        let mut ex = ToolExecutor::new("session:numbers");
        let mut read = |input: Value| ex.execute("read_file", &input, &dir, PermissionMode::ReadOnly);
        assert_eq!(read(json!({ "path": "a.txt", "offset": "2", "limit": "2" })).result["content"], "2\n3");
        assert_eq!(read(json!({ "path": "a.txt", "offset": 3.0, "limit": null })).result["content"], "3\n4");
        assert_eq!(read(json!({ "path": "a.txt", "offset": "4", "limit": "" })).result["content"], "4", "an empty text means not given");
        for (key, value) in [("offset", json!(1.5)), ("offset", json!("two")), ("limit", json!(-1)), ("limit", json!([2]))] {
            let out = read(json!({ "path": "a.txt", key: value }));
            assert!(!out.ok && out.message.contains(&format!("parameter {key} must be a whole number")), "{key} {value}: {}", out.message);
        }
        for (tool, input) in [("glob", json!({ "pattern": "*", "limit": 1.5 })), ("grep", json!({ "pattern": "1", "head_limit": "all" })), ("bash", json!({ "command": "echo x", "timeout": "soon" }))] {
            assert!(validate_tool_input(tool, &input).is_some_and(|e| e.contains("whole number")), "{tool}");
        }
        assert_eq!(whole_number(&json!(" 300 ")), Some(300));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-006: 성공 여부는 프로그램이 돌려준 코드로 판단한다 — 오류 출력으로 쓴 글이 있어도 실패가 아니다.
    #[cfg(windows)]
    #[test]
    fn a_program_that_writes_to_stderr_and_exits_with_0_is_a_success() {
        let dir = ws();
        let code = |command: &str| {
            let out = execute("bash", &json!({ "command": command }), &dir, PermissionMode::WorkspaceWrite, None);
            (out.result["exitCode"].as_i64(), out.result.to_string())
        };
        for (command, expected) in [
            ("cmd /c 'echo note 1>&2 & exit 0' 2>&1", 0),
            ("cmd /c 'echo note 1>&2 & exit 0' 2>$null", 0),
            ("cmd /c 'echo note 1>&2 & exit 3' 2>&1", 3),
            // 같은 문장의 cmdlet 이 실패했으면 실패다. 앞 문장의 오류는 상관없다.
            ("Get-Content nope.txt | cmd /c 'echo note 1>&2 & exit 0' 2>&1", 1),
            ("Get-Item nope.txt -ErrorAction SilentlyContinue; cmd /c 'echo note 1>&2 & exit 0' 2>&1", 0),
            ("Get-Item nope.txt", 1),
            ("cmd /c 'exit 5'; Write-Output done", 5),
        ] {
            let (got, result) = code(command);
            assert_eq!(got, Some(expected), "{command}: {result}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-007 · 008 · 037: 셸로 쓴 파일은 원래 형식을 지키고, 저장하지 못하면 실패로 끝난다.
    #[cfg(windows)]
    #[test]
    fn powershell_file_commands_keep_the_format_and_report_a_failed_save() {
        let dir = ws();
        let run = |command: &str| execute("bash", &json!({ "command": command }), &dir, PermissionMode::WorkspaceWrite, None).result;
        std::fs::write(dir.join("lf.txt"), "하나\n둘\n").unwrap();
        std::fs::write(dir.join("crlf.txt"), "하나\r\n둘\r\n").unwrap();
        std::fs::write(dir.join("bom.csv"), "\u{FEFF}name,n\r\n가,1\r\n").unwrap();
        std::fs::write(dir.join("fixed.txt"), "keep\n").unwrap();
        let mut locked = std::fs::metadata(dir.join("fixed.txt")).unwrap().permissions();
        locked.set_readonly(true);
        std::fs::set_permissions(dir.join("fixed.txt"), locked.clone()).unwrap();

        // 값 하나에 CRLF 를 넣어 오는 `ConvertTo-Json` 도 LF 파일은 LF 로 둔다. 명령이 CR 을 직접 넣었으면 그대로 둔다.
        std::fs::write(dir.join("package.json"), "{\n  \"n\": 1\n}\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/routes.json"), "{\n  \"n\": 1\n}\n").unwrap();
        for name in ["cr.txt", "env.txt", "copy.txt"] {
            std::fs::write(dir.join(name), "a\nb\n").unwrap();
        }
        let result = run("$p = Get-Content package.json -Raw | ConvertFrom-Json; $p.n = 2; $p | ConvertTo-Json | Set-Content package.json; $p | ConvertTo-Json | Set-Content src\\routes.json; $p | ConvertTo-Json | Set-Content tail.json -NoNewline; '[1]' | Set-Content run.cmd");
        assert_eq!(result["exitCode"], json!(0), "{result}");
        for name in ["package.json", "src/routes.json"] {
            let json_text = std::fs::read_to_string(dir.join(name)).unwrap();
            assert!(json_text.contains("2\n}\n") && !json_text.contains('\r'), "{name}: {json_text:?}");
        }
        run("(Get-Content env.txt -Raw).Replace(\"`n\", [Environment]::NewLine) | Set-Content env.txt -NoNewline; Get-Content crlf.txt -Raw | Set-Content copy.txt -NoNewline");
        assert_eq!(std::fs::read(dir.join("env.txt")).unwrap(), b"a\r\nb\r\n", "a conversion the command asked for stays");
        assert_eq!(std::fs::read(dir.join("copy.txt")).unwrap(), std::fs::read(dir.join("crlf.txt")).unwrap(), "text read from a file keeps its line ends");
        assert!(has_cr_escape(r"-replace '\r?\n'") && has_cr_escape(r"'\r'") && !has_cr_escape(r"d:\rust\report.json .\r.txt"));
        // 이 표현이 들면 백신 검사로 PowerShell 시작이 1초 늦어진다.
        assert!(!powershell_script("").contains("-bxor"));
        assert_eq!(std::fs::read(dir.join("run.cmd")).unwrap(), b"[1]\r\n");
        run("Set-Content cr.txt \"x`r`ny\"");
        assert_eq!(std::fs::read(dir.join("cr.txt")).unwrap(), b"x\r\ny\r\n");

        let result = run("(Get-Content lf.txt) -replace '둘','셋' | Set-Content lf.txt; Add-Content crlf.txt '셋'; Get-Content bom.csv | findstr /b name; $r = Import-Csv bom.csv; $r[0].n = 2; $r | Export-Csv bom.csv -NoTypeInformation; 'x' | Set-Content fixed.txt; if ($?) { 'saved' } else { 'not saved' }");
        assert_eq!(std::fs::read_to_string(dir.join("lf.txt")).unwrap(), "하나\n셋\n");
        assert_eq!(std::fs::read_to_string(dir.join("crlf.txt")).unwrap(), "하나\r\n둘\r\n셋\r\n");
        let csv = std::fs::read_to_string(dir.join("bom.csv")).unwrap();
        assert!(csv.starts_with('\u{FEFF}') && csv.contains("\"가\",\"2\"\r\n"), "{csv:?}");
        let stdout = result["stdout"].as_str().unwrap();
        assert!(stdout.contains("name,n") && stdout.contains("not saved"), "{result}");
        assert!(result["stderr"].as_str().unwrap().contains("fixed.txt"), "{result}");
        assert_eq!(std::fs::read_to_string(dir.join("fixed.txt")).unwrap(), "keep\n");

        assert_ne!(run("'x' | Set-Content fixed.txt")["exitCode"], json!(0), "a failed save is a failed command");
        #[allow(clippy::permissions_set_readonly_false)]
        locked.set_readonly(false);
        std::fs::set_permissions(dir.join("fixed.txt"), locked).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 파일 명령을 감싼 함수가 원래 cmdlet 과 다르게 움직이던 것들 — 셸 한 번에 모아 본다.
    #[cfg(windows)]
    #[test]
    fn wrapped_file_commands_behave_like_the_original_ones() {
        let dir = ws();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for name in ["lf.txt", "sub/a.log", "sub/b.log", "only.txt", "fixed.txt", "keep.txt"] {
            std::fs::write(dir.join(name), "하나\n둘\n").unwrap();
        }
        std::fs::write(dir.join("data.csv"), "name,qty\napple,3\npear,5\n").unwrap();
        let damaged = ["제목: 매출 보고\n담당: 홍길동".as_bytes(), &[0xEA], b"\n"].concat();
        std::fs::write(dir.join("damaged.txt"), &damaged).unwrap();
        let script = concat!(
            "Set-StrictMode -Version Latest\n",
            // 파이프 뒤에서 난 오류 · 반복 제어를 삼키지 않는다.
            "try { Get-Content lf.txt | ForEach-Object { throw 'bad' }; 'swallowed' } catch { \"caught $_\" }\n",
            "foreach ($i in 1..2) { Import-Csv data.csv | ForEach-Object { continue }; \"after $i\" }\n",
            "try { Set-ItemProperty fixed.txt IsReadOnly $true; Set-Content fixed.txt 'x'; 'saved' } catch { 'not saved' }\n",
            "Set-Content fixed.txt '셋' -Force\n",
            "Get-Content none*.txt -ErrorAction SilentlyContinue; 'no match'\n",
            "'data.csv' | Import-Csv | ForEach-Object { $_.name }\n",
            // 파일마다 제 형식으로, 거르기를 지켜 쓴다.
            "Get-ChildItem sub\\*.log | Add-Content -Value '셋'\n",
            "Set-Content -Path .\\* -Include only.txt -Value '셋'\n",
            "Add-Content lf.txt '셋' -Encoding Unicode\n",
            "@() | Set-Content keep.txt\n",
            "(Get-Content damaged.txt) -replace '홍','김' | Set-Content damaged.txt\n",
            "\"last $?\"",
        );
        let result = execute("bash", &json!({ "command": script, "timeout": 120 }), &dir, PermissionMode::WorkspaceWrite, None).result;
        let lines: Vec<&str> = result["stdout"].as_str().unwrap().lines().collect();
        assert_eq!(lines, ["caught bad", "not saved", "no match", "apple", "pear", "last False"], "{result}");
        let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!((text("sub/a.log"), text("sub/b.log")), ("하나\n둘\n셋\n".into(), "하나\n둘\n셋\n".into()));
        assert_eq!((text("only.txt"), text("fixed.txt")), ("셋\n".into(), "셋\n".into()));
        assert_eq!((text("lf.txt"), text("keep.txt")), ("하나\n둘\n셋\n".into(), "하나\n둘\n".into()));
        assert_eq!(std::fs::read(dir.join("damaged.txt")).unwrap(), damaged, "saving would have destroyed the damaged bytes");
        assert!(result["stderr"].as_str().unwrap().contains("U+FFFD"), "{result}");
        let mut writable = std::fs::metadata(dir.join("fixed.txt")).unwrap().permissions();
        assert!(writable.readonly(), "-Force keeps the attribute");
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        std::fs::set_permissions(dir.join("fixed.txt"), writable).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 셸(준비 코드)과 엔진이 같은 새 파일에서 BOM 을 뺀다.
    #[test]
    fn the_prelude_and_the_engine_agree_on_files_a_bom_breaks() {
        let line = POWERSHELL_PRELUDE.lines().find(|l| l.contains("$i.NoBom=$full -match '")).unwrap();
        let rule = regex::RegexBuilder::new(line.split('\'').nth(1).unwrap()).case_insensitive(true).build().unwrap();
        for ext in ["json", "jsonl", "js", "mjs", "cjs", "ts", "tsx", "jsx", "yml", "yaml", "toml", "sh", "env", "gitignore", "gitattributes", "dockerfile", "ini", "cfg", "conf", "rs", "go", "java", "txt", "csv", "ps1", "md", "json5", "cts", "html", "py", "bat", "cmd"] {
            for name in [format!("a.{ext}"), format!(".{ext}"), ext.to_string()] {
                assert_eq!(rule.is_match(&format!("C:\\work\\{name}")), crate::undo::bom_breaks_new_file(&format!("work/{name}")), "{name}");
            }
        }
    }

    /// 준비 코드가 명령줄 한도(32,767자)를 넘기지 않게 한다 — 인코딩한 뒤 글자 수가 2.7배가 된다.
    #[cfg(windows)]
    #[test]
    fn the_powershell_prelude_leaves_room_for_the_command() {
        let script = powershell_script("echo x");
        assert!(script.len() < 12_000, "{}", script.len());
        assert!(script.is_ascii(), "comments are removed before sending");
        // 함수 밖에서 도는 줄은 cmdlet 을 부르지 않는다 — 부르면 그 모듈을 읽느라 모든 명령이 1초쯤 늦어진다.
        let mut depth = 0i32;
        for line in powershell_prelude().lines() {
            if depth == 0 && !line.starts_with("function ") {
                let value = line.split_once('=').map_or("", |(_, value)| value);
                assert!(value.starts_with(['$', '[', '\'']), "runs a cmdlet for every command: {line}");
            }
            depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
        }
        assert_eq!(depth, 0);
    }

    #[test]
    fn a_text_prefix_never_cuts_a_character_in_half() {
        let utf8 = "가나다라".repeat(10);
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(utf8.as_bytes());
        let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
        utf16.extend("a😀b😀c".encode_utf16().flat_map(|u| u.to_le_bytes()));
        for data in [utf8.as_bytes(), with_bom.as_slice(), utf16.as_slice()] {
            let whole = decode_file_with_meta(data).unwrap();
            for max in 4..data.len() {
                let part = decode_file_with_meta(text_prefix(data, max)).unwrap();
                assert_eq!(part.encoding, whole.encoding, "max={max}");
                assert!(!part.lossy && whole.text.starts_with(&part.text), "max={max}: {:?}", part.text);
                assert!(text_prefix(data, max).len() + 4 > max);
            }
        }
        assert_eq!(text_prefix(b"short", 100), b"short");
        // CP949 "한글" — 줄 끝이 있으면 줄에서, 없으면 두 바이트 글자 경계에서 자른다.
        let lines = [0xC7, 0xD1, b'\n', 0xB1, 0xDB, 0xC7, 0xD1];
        assert_eq!(text_prefix(&lines, 6), &lines[..3]);
        let one_line = [0xC7, 0xD1, 0xB1, 0xDB, 0xC7, 0xD1];
        assert_eq!(text_prefix(&one_line, 5), &one_line[..4]);
    }

    /// BUG-020: UTF-8 이 아닌 줄에서 읽기를 멈추지 않는다 — 뒤의 줄이 사라지면 안 된다.
    #[test]
    fn console_lines_survive_non_utf8_bytes() {
        let data: Vec<u8> = [b"first\r\n".as_slice(), &[0xB5, 0xF0, 0xB7, 0xBA, b'\n'], b"last\n"].concat();
        let mut got = Vec::new();
        read_console_lines(std::io::Cursor::new(data), |l| {
            got.push(l);
            true
        });
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0], "first");
        assert_eq!(got[2], "last");
        assert!(!got[1].is_empty());
    }

    #[test]
    fn console_lines_mark_the_piece_cut_at_the_length_cap() {
        let mut data = vec![b'x'; MAX_LINE_BYTES + 5];
        data.extend_from_slice(b"\nnext\n");
        let mut got = Vec::new();
        read_console_lines_flagged(std::io::Cursor::new(data), |l, cut| {
            got.push((l.len(), cut));
            true
        });
        assert_eq!(got, vec![(MAX_LINE_BYTES, true), (5, false), (4, false)]);
    }

    /// E-6(QA 3차 2026-12-03): 자식이 끝난 순간 아직 읽기 스레드가 보내는 중인 마지막 줄도 받는다.
    /// 예전엔 그 순간 채널에 있던 것만 `try_recv` 로 비워 늦게 온 줄을 버렸다.
    #[test]
    fn e6_drain_waits_for_a_late_final_line() {
        let (tx, rx) = std::sync::mpsc::channel::<(String, String)>();
        tx.send(("stdout".into(), "early".into())).unwrap();
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            tx.send(("stdout".into(), "RESULT: 3 failed".into())).unwrap();
            // tx 가 여기서 사라진다 = 읽기 스레드 EOF.
        });
        let mut got = Vec::new();
        drain_until_closed(&rx, Duration::from_millis(2_000), |_, l| got.push(l));
        late.join().unwrap();
        assert_eq!(got, vec!["early".to_string(), "RESULT: 3 failed".to_string()]);
    }

    /// E-6: 파이프를 계속 쥐는 손자 프로세스가 있어도 대기는 `grace` 안에서 끝난다.
    #[test]
    fn e6_drain_is_bounded_when_the_channel_never_closes() {
        let (tx, rx) = std::sync::mpsc::channel::<(String, String)>();
        tx.send(("stderr".into(), "x".into())).unwrap();
        let started = Instant::now();
        let mut got = Vec::new();
        drain_until_closed(&rx, Duration::from_millis(150), |_, l| got.push(l));
        assert_eq!(got, vec!["x".to_string()]);
        assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
        drop(tx);
    }

    /// F-1: 에이전트 셸 자식은 앱 자신의 API 키 환경변수를 물려받지 않는다.
    #[test]
    fn io_error_reason_is_english_for_common_failures() {
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(io_error_reason(&e).starts_with("permission denied"));
    }

    #[test]
    fn shell_child_does_not_inherit_app_api_keys() {
        let mut cmd = std::process::Command::new("x");
        strip_app_secrets(&mut cmd);
        for key in APP_SECRET_ENV_VARS {
            assert!(cmd.get_envs().any(|(k, v)| k == key && v.is_none()), "{key} not stripped");
        }
    }

    /// 42차 QA: `Write-Error` 의 stderr 에 래퍼 스크립트가 섞이지 않고, 파이썬 출력이 파이프·`>` 에서
    /// 깨지지 않는다.
    #[cfg(windows)]
    #[test]
    fn shell_stderr_hides_the_wrapper_and_python_output_stays_utf8() {
        let dir = std::env::temp_dir().join(format!("cc-shell-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |command: &str| run_bash_streamed(command, &dir, Duration::from_secs(60), &mut |_, _| {});

        let err = run("Write-Error \"빌드 실패\"");
        let stderr = err.stderr.join("\n");
        assert!(!stderr.contains("__ccEnc") && !stderr.contains("$global:LASTEXITCODE"), "{stderr}");
        assert!(stderr.contains("Write-Error \"빌드 실패\" : 빌드 실패"), "{stderr}");
        assert_eq!(err.exit_code, 1);

        if std::env::var_os("PYTHONIOENCODING").is_none() && run("python --version").exit_code == 0 {
            let out = run("python -c \"print('한글 ✓')\" | Out-String");
            assert!(out.stdout.join("\n").contains("한글 ✓"), "{:?} {:?}", out.stdout, out.stderr);
        }
        let _ = std::fs::remove_dir_all(&dir);

        // 끝 줄을 만나지 못하면 붙들었던 줄을 그대로 내보낸다.
        let head = powershell_prelude().lines().next().unwrap();
        let cut = format!("{head}\nreal error");
        assert_eq!(ScriptEchoFilter::apply("cmd", &cut), cut);
    }

    /// BUG-007: 래퍼 스크립트 기준의 "위치 줄:N 문자:M" 줄은 지우고, 사용자 명령을 가리키는 줄은 둔다.
    #[test]
    fn bug007_position_line_of_the_wrapper_script_is_dropped() {
        let text = "nope : 'nope' 용어가 인식되지 않습니다.\n위치 줄:122 문자:1\n+ nope\n+ ~~~~\nAt line:5 char:12\n  at line 3: real text";
        let out = ScriptEchoFilter::apply("nope", text);
        assert!(!out.contains("위치 줄:122") && !out.contains("At line:5"), "{out}");
        assert!(out.contains("+ nope") && out.contains("용어가 인식되지") && out.contains("at line 3: real text"), "{out}");
        assert!(!is_ps_position_line("위치 줄:x 문자:1") && !is_ps_position_line("위치 줄:7"));
    }

    /// 43차 QA: `| Select-Object -First` 가 앞 프로그램을 끊어 생기는 -1 만 정상으로 본다.
    #[cfg(windows)]
    #[test]
    fn early_stopped_pipeline_is_not_a_failure() {
        let head = "git log --oneline | Select-Object -First 3";
        assert!(stopped_by_select_first(head, -1, 3, true));
        assert!(stopped_by_select_first("x | select -f 1; 'done'", -1, 2, true));
        // N 줄이 안 나왔으면 끊긴 것이 아니다 — 진짜 실패다.
        assert!(!stopped_by_select_first(head, -1, 2, true));
        assert!(!stopped_by_select_first(head, -1, 3, false));
        assert!(!stopped_by_select_first(head, 1, 3, true));
        assert!(!stopped_by_select_first("x | Select-Object -Last 3", -1, 3, true));
        assert!(!stopped_by_select_first("x -First 3", -1, 3, true));

        let dir = std::env::temp_dir().join(format!("cc-head-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |command: &str| run_bash_streamed(command, &dir, Duration::from_secs(60), &mut |_, _| {});
        let stopped = run("cmd /c \"for /L %i in (1,1,3000) do @echo %i\" | Select-Object -First 3");
        assert_eq!((stopped.exit_code, stopped.stdout.len()), (0, 3), "{:?}", stopped.stderr);
        assert_eq!(run("cmd /c \"echo 1& exit /b -1\" | Select-Object -First 5").exit_code, -1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-020: Windows OEM 코드페이지 대체 — 한국어 Windows(CP949)에서 "디렉" 이 깨지지 않는다.
    #[cfg(windows)]
    #[test]
    fn console_bytes_fall_back_to_the_oem_code_page() {
        assert_eq!(decode_console_bytes("한글".as_bytes()), "한글");
        let cp949_dir = [0xB5u8, 0xF0, 0xB7, 0xBA];
        let decoded = decode_console_bytes(&cp949_dir);
        if decode_oem_bytes(&[0xC7, 0xD1]).as_deref() == Some("한") {
            assert_eq!(decoded, "디렉");
        } else {
            assert!(!decoded.is_empty()); // 다른 OEM 코드페이지 — 잘리지만 않으면 된다.
        }
    }

    /// BUG-020 실경로: PowerShell 의 한글 출력과 한글 오류 메시지가 그대로 돌아온다.
    #[cfg(windows)]
    #[test]
    fn powershell_korean_output_is_not_lost() {
        let dir = ws();
        std::fs::write(dir.join("메모.txt"), "x").unwrap();
        let stream = run_bash_streamed(
            "echo 한글출력; Get-ChildItem -Name",
            &dir,
            Duration::from_secs(60),
            &mut |_, _| {},
        );
        let out = stream.stdout.join("\n");
        assert!(out.contains("한글출력"), "{out}");
        assert!(out.contains("메모.txt"), "{out}");
        let err = run_bash_streamed("Get-Item 없는파일.xyz", &dir, Duration::from_secs(60), &mut |_, _| {});
        assert!(err.stderr.join("\n").contains("없는파일"), "{:?}", err.stderr);
    }

    fn ws() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-tools-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// 확장 포인트 레지스트리 — 동적 등록(MCP·플러그인) 은 **실행기가 소유한 레지스트리**에만
    /// 오른다. 원본 규약 (`ToolExecutor.ts:604`) 이 권한 분류를 그 조회 결과에서 가져오므로,
    /// 런 루프의 권한 판정(`agent.rs::check_permission`) 도 이 쪽을 쓴다 — 그게 여기서 고정된다.
    #[test]
    fn dynamic_registrations_live_on_the_executor_registry() {
        let dir = ws();
        let mut exec = ToolExecutor::new("s").with_settings(crate::config::Settings::default());
        // MCP 브리지 등록 → 레지스트리에 오른다 (원본 registerTool 과 같게, 분류는 mcp).
        assert_eq!(exec.register_mcp("drv", &[json!({"name": "hello"})]), 1);
        // 기본 레지스트리는 동적 등록을 모른다 — 실행기 쪽이 정본인 이유.
        assert_eq!(exec.registry().get("mcp_drv_hello").unwrap().permission, "mcp");
        assert!(base_registry().get("mcp_drv_hello").is_none());
        // 중복 등록은 거부된다 (register 규약) — 등록 수가 그대로여야 한다.
        assert_eq!(exec.register_mcp("drv", &[json!({"name": "hello"})]), 0);
        // 미등록 키 조회는 None (위 base_registry 단언이 그 동작을 함께 고정).
        assert!(exec.registry().get("nope_nope").is_none());
        // alias 조회 (원본 normalize 규칙) 는 registry_register_and_lookup 가 이미 고정한다.
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/02 §B.3(2026-12-06 배선): 같은 파일을 같은 범위로 다시 읽으면 두 번째 호출은
    /// `unchanged: true`로 짧게 끝난다(디스크를 다시 안 읽어도 내용이 같다는 뜻). 파일이
    /// 실제로 바뀌면(길이 변경 → mtime 도 바뀜) 다시 전체 내용을 돌려준다.
    #[test]
    fn read_file_cache_shortcuts_an_unchanged_reread_but_not_after_a_real_change() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let mut exec = ToolExecutor::new("s");

        let first = exec.execute("read_file", &json!({ "path": "a.txt" }), &dir, PermissionMode::WorkspaceWrite);
        assert!(first.ok);
        assert_eq!(first.result["content"], "hello");
        assert_ne!(first.result["unchanged"], json!(true));

        let second = exec.execute("read_file", &json!({ "path": "a.txt" }), &dir, PermissionMode::WorkspaceWrite);
        assert!(second.ok);
        assert_eq!(second.result["unchanged"], json!(true), "{:?}", second.result);
        // 짧은 답을 받고도 또 읽으면 내용을 준다 — 병렬 배치 경로도 같다.
        assert!(exec.try_read_file_cached(&dir, &json!({ "path": "a.txt" })).is_none());
        for _ in 0..2 {
            let again = exec.execute("read_file", &json!({ "path": "a.txt" }), &dir, PermissionMode::WorkspaceWrite);
            assert_eq!(again.result["content"], "hello", "{:?}", again.result);
        }

        // 파일이 바뀌면(mtime 도 함께 바뀜) 캐시를 믿지 않고 실제로 다시 읽어야 한다.
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(dir.join("a.txt"), "hello world").unwrap();
        let third = exec.execute("read_file", &json!({ "path": "a.txt" }), &dir, PermissionMode::WorkspaceWrite);
        assert!(third.ok);
        assert_eq!(third.result["content"], "hello world");
        assert_ne!(third.result["unchanged"], json!(true), "{:?}", third.result);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 병렬 배치에서 받은 짧은 답도 "이미 한 번 줬다"로 남는다.
    #[test]
    fn a_prefetched_unchanged_reply_is_given_only_once() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let mut exec = ToolExecutor::new("s");
        let input = json!({ "path": "a.txt" });
        assert!(exec.execute("read_file", &input, &dir, PermissionMode::WorkspaceWrite).ok);
        let hit = exec.try_read_file_cached(&dir, &input).expect("첫 재읽기는 짧은 답");
        assert_eq!(hit.result["unchanged"], true);
        exec.record_read_file_outcome(&dir, &input, &hit);
        assert!(exec.try_read_file_cached(&dir, &input).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/02 §B.2(2026-12-06 잔여): 같은 작업공간이면 `ContextStore` 커넥션을 세션 동안
    /// 재사용해야 한다 — 매번 새로 열지 않는지는 디스크에 남지 않는 TEMP 테이블로 검증한다
    /// (새 커넥션이 열렸다면 그 TEMP 테이블은 사라져 있다). 작업공간이 바뀌면 새로 연다.
    #[test]
    fn context_store_connection_is_reused_for_the_same_workspace_but_reopened_for_a_different_one() {
        let dir = ws();
        let mut exec = ToolExecutor::new("s");
        {
            let store = exec.context_store_for(&dir).expect("첫 호출은 새로 연다");
            store
                .conn()
                .execute_batch("CREATE TEMP TABLE reuse_marker(id INTEGER); INSERT INTO reuse_marker VALUES (1);")
                .unwrap();
        }
        let still_there: i64 = exec
            .context_store_for(&dir)
            .expect("같은 작업공간이면 재사용")
            .conn()
            .query_row("SELECT COUNT(*) FROM reuse_marker", [], |r| r.get(0))
            .expect("새 커넥션이 열렸다면 이 TEMP 테이블 자체가 없어 쿼리가 실패한다");
        assert_eq!(still_there, 1, "커넥션이 재사용되지 않고 새로 열렸다");

        let dir2 = ws();
        let reopened = exec.context_store_for(&dir2).expect("다른 작업공간은 새로 연다");
        assert_eq!(reopened.workspace_root(), dir2.as_path());
        let missing = reopened.conn().query_row::<i64, _, _>("SELECT COUNT(*) FROM reuse_marker", [], |r| r.get(0));
        assert!(missing.is_err(), "다른 작업공간으로 넘어갔으면 이전 TEMP 테이블이 없어야 한다");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// 압축이 캐시에 퇴거를 알리면(`mark_file_evicted`), 디스크가 그대로여도 다시 실제로
    /// 읽어야 한다 — 모델에게 "안 바뀜"을 거짓으로 돌려주면 안 되기 때문이다.
    #[test]
    fn marking_a_path_evicted_forces_a_real_reread_even_if_disk_is_unchanged() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let mut exec = ToolExecutor::new("s");
        let first = exec.execute("read_file", &json!({ "path": "a.txt" }), &dir, PermissionMode::WorkspaceWrite);
        assert!(first.ok);

        exec.mark_file_evicted("a.txt");

        let second = exec.execute("read_file", &json!({ "path": "a.txt" }), &dir, PermissionMode::WorkspaceWrite);
        assert!(second.ok);
        assert_eq!(second.result["content"], "hello");
        assert_ne!(second.result["unchanged"], json!(true), "{:?}", second.result);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// MA-05: 병합 입력에는 파일이 없지만, 브랜치가 지우는 파일과 민감 파일은 AUTO 에서도 확인을 받아야 한다.
    #[test]
    fn merging_a_branch_that_deletes_or_touches_secrets_is_not_auto_approved() {
        let base = std::env::temp_dir().join(format!("connect-ma05-{}", uuid::Uuid::new_v4().simple()));
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        let git = |args: &[&str]| {
            let mut cmd = crate::safe_git::SafeGit::new(&repo).command();
            cmd.args(crate::multiedit::commit_config_args(&repo)).args(args);
            cmd.output().expect("git").status.success()
        };
        if !git(&["init", "-q"]) {
            return; // git 이 없는 환경.
        }
        std::fs::write(repo.join("gone.txt"), "x\n").unwrap();
        assert!(git(&["add", "-A"]) && git(&["commit", "-qm", "init"]));
        let head = |args: &[&str]| assert!(git(args), "{args:?}");
        head(&["branch", "start"]);
        head(&["checkout", "-qb", "connect-medit/plain", "start"]);
        std::fs::write(repo.join("new.txt"), "n\n").unwrap();
        head(&["add", "-A"]);
        head(&["commit", "-qm", "plain"]);
        head(&["checkout", "-qb", "connect-medit/risky", "start"]);
        std::fs::remove_file(repo.join("gone.txt")).unwrap();
        std::fs::write(repo.join(".env"), "K=1\n").unwrap();
        head(&["add", "-A"]);
        head(&["commit", "-qm", "risky"]);
        head(&["checkout", "-q", "start"]);
        for id in ["plain", "risky", "link", "orphan"] {
            crate::p18_compact::ParallelAgentTaskStore::update(&repo, |store| {
                store.add(crate::p18_compact::ParallelAgentTask {
                    id: id.to_string(),
                    title: id.to_string(),
                    objective: id.to_string(),
                    status: "completed".to_string(),
                    write_scope: Vec::new(),
                    changed_paths: Vec::new(),
                    depends_on: Vec::new(),
                    blocked_on_deps: Vec::new(),
                    left_elsewhere: Vec::new(),
                });
            });
        }
        // plan/42: 위험 병합(삭제·민감 파일)을 묻는 쪽은 RUN 이다 — AUTO 는 모두 허용한다.
        let policy = crate::permissions::PermissionPolicy::new(PermissionMode::WorkspaceWrite, crate::config::RunMode::Run);
        let decide = |input: Value| policy.evaluate("apply_agent_merge", "write", &agent_merge_permission_input(&input, &repo), &repo);
        assert_eq!(decide(json!({ "taskIds": ["plain"] })), crate::permissions::PolicyDecision::Allow);
        let risky = agent_merge_permission_input(&json!({ "all": true }), &repo);
        assert_eq!(risky["paths"], json!([".env"]), "{risky}");
        assert!(risky["patch"].as_str().is_some_and(|p| p.contains("gone.txt")), "{risky}");
        assert_ne!(decide(json!({ "all": true })), crate::permissions::PolicyDecision::Allow);

        // plan/36 N-03: 심볼릭 링크는 이름과 무관하게, 비교할 수 없는 브랜치는 "위험 없음" 이 아니라 확인 대상이다.
        std::fs::write(base.join("target"), "../outside").unwrap();
        let blob = crate::safe_git::SafeGit::new(&repo).command().args(["hash-object", "-w", "../target"]).output().unwrap();
        let cacheinfo = format!("120000,{},docs-link", String::from_utf8_lossy(&blob.stdout).trim());
        head(&["checkout", "-qb", "connect-medit/link", "start"]);
        head(&["update-index", "--add", "--cacheinfo", &cacheinfo]);
        head(&["commit", "-qm", "link"]);
        head(&["checkout", "-qf", "--orphan", "connect-medit/orphan"]);
        head(&["commit", "-qm", "orphan"]);
        head(&["checkout", "-qf", "start"]);
        assert_eq!(agent_branch_risks(&repo, "link").opaque, vec!["docs-link"]);
        assert_eq!(agent_branch_risks(&repo, "orphan").opaque, vec!["(could not inspect connect-medit/orphan)"]);
        assert!(agent_branch_risks(&repo, "no-such-branch").is_empty());
        // 위험 목록에 담기는 것만으로는 부족하다 — 권한 판정이 실제로 물어야 한다(이름이 평범한 링크 · 비교 불가 브랜치).
        for id in ["link", "orphan"] {
            assert_ne!(decide(json!({ "taskIds": [id] })), crate::permissions::PolicyDecision::Allow, "{id}");
        }

        // plan/36 N-03·N-11: 승인 때 끝나 있지 않던 위험한 작업은 병합하지 않고, "실행 중" 이 아니라 확인 대기라고 알린다.
        let late = dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": ["risky"] }), &repo, None, Some(&[]));
        assert_eq!(late.result["needs_confirmation"], json!(["risky"]), "{}", late.result);
        assert!(late.message.contains("again to confirm") && !late.message.contains("still running"), "{}", late.message);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: 작업 폴더가 저장소 아래쪽이면 병합할 파일을 그 폴더 기준으로 되돌리기에 남긴다.
    #[test]
    fn files_of_a_merge_are_named_relative_to_a_workspace_below_the_repository_root() {
        let base = std::env::temp_dir().join(format!("connect-merge-prefix-{}", uuid::Uuid::new_v4().simple()));
        let ws = base.join("repo").join("app");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(base.join("repo").join(".git")).unwrap();
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        crate::p18_compact::ParallelAgentTaskStore::update(&ws, |store| {
            store.add(crate::p18_compact::ParallelAgentTask {
                id: "t1".into(),
                title: "t".into(),
                objective: "o".into(),
                status: "completed".into(),
                write_scope: vec![],
                changed_paths: vec!["app/a.txt".into(), "top.txt".into()],
                depends_on: vec![],
                blocked_on_deps: vec![],
                left_elsewhere: Vec::new(),
            })
        });
        // 브랜치를 읽을 수 없으면 작업 기록의 목록을 쓴다.
        assert_eq!(agent_merge_changed_files(&json!({ "all": true }), &ws), vec!["a.txt", "../top.txt"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026 시험용 — `base.txt` · `other.txt` 를 커밋한 저장소.
    fn merge_repo(tag: &str) -> Option<(PathBuf, PathBuf)> {
        let base = std::env::temp_dir().join(format!("connect-{tag}-{}", uuid::Uuid::new_v4().simple()));
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        if !repo_git(&repo, &["init", "-q"]) {
            return None;
        }
        std::fs::write(repo.join("base.txt"), "base\n").unwrap();
        std::fs::write(repo.join("other.txt"), "other\n").unwrap();
        assert!(repo_git(&repo, &["add", "-A"]) && repo_git(&repo, &["commit", "-qm", "init"]));
        Some((base, repo))
    }

    fn repo_git(repo: &Path, args: &[&str]) -> bool {
        let mut cmd = crate::safe_git::SafeGit::new(repo).command();
        cmd.args(crate::multiedit::commit_config_args(repo)).args(args);
        cmd.output().is_ok_and(|o| o.status.success())
    }

    /// 하위 에이전트 한 번 분량 — 워크트리에서 파일을 쓰고 커밋한 뒤 기록한다.
    fn committed_task(repo: &Path, id: &str, file: &str, body: &str) {
        let wm = crate::multiedit::WorktreeManager::new(repo);
        let (dir, branch) = wm.create_git_checked(id, None);
        assert!(branch.is_ok(), "{branch:?}");
        std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
        std::fs::write(dir.join(file), body).unwrap();
        let changed = crate::multiedit::WorktreeManager::commit_worktree(&dir, id).unwrap();
        wm.remove(id);
        crate::p18_compact::ParallelAgentTaskStore::update(repo, |store| {
            store.add(crate::p18_compact::ParallelAgentTask {
                id: id.to_string(),
                title: format!("title of {id}"),
                objective: id.to_string(),
                status: "completed".to_string(),
                write_scope: vec![],
                changed_paths: changed,
                depends_on: vec![],
                blocked_on_deps: vec![],
                left_elsewhere: Vec::new(),
            })
        });
    }

    /// 49차 BUG-026: 커밋 안 한 다른 파일은 그대로 두고 합치고, 겹치거나 올려 둔 변경은 할 일을 말하며 거절한다.
    #[test]
    fn a_merge_keeps_unrelated_changes_and_refuses_overlapping_or_staged_ones() {
        let Some((base, repo)) = merge_repo("merge-overlap") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        committed_task(&repo, "one", "base.txt", "from the sub-agent\n");
        let merge = || dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": ["one"] }), &repo, None, None);
        std::fs::write(repo.join("base.txt"), "my edit\n").unwrap();
        let refused = merge();
        assert!(!refused.ok, "{}", refused.message);
        assert!(refused.message.contains("base.txt") && refused.message.contains("with taskIds [one]"), "{}", refused.message);
        assert!(repo_git(&repo, &["checkout", "--", "base.txt"]));
        std::fs::write(repo.join("other.txt"), "staged\n").unwrap();
        assert!(repo_git(&repo, &["add", "other.txt"]));
        assert!(!merge().ok, "a staged change blocks git merge");
        assert!(repo_git(&repo, &["reset", "-q"]));
        std::fs::write(repo.join("new file.txt"), "mine\n").unwrap();
        let merged = merge();
        assert!(merged.ok, "{}", merged.message);
        assert_eq!(merged.result["changed_files"], json!(["base.txt"]), "{}", merged.result);
        assert_eq!(std::fs::read_to_string(repo.join("base.txt")).unwrap().trim(), "from the sub-agent");
        assert_eq!(std::fs::read_to_string(repo.join("other.txt")).unwrap(), "staged\n");
        assert_eq!(std::fs::read_to_string(repo.join("new file.txt")).unwrap(), "mine\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: `all` 은 이번 지시의 작업만 합치고, 앞 지시가 남긴 것은 이름을 알린다.
    #[test]
    fn merging_all_leaves_out_tasks_of_an_earlier_request_and_names_them() {
        let Some((base, repo)) = merge_repo("merge-older") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        committed_task(&repo, "earlier", "base.txt", "earlier\n");
        note_prompt_start(&repo);
        committed_task(&repo, "current", "other.txt", "current\n");
        let all = || dispatch_apply_agent_merge_with_cancel(&json!({ "all": true }), &repo, None, None);
        assert_eq!(agent_merge_changed_files(&json!({ "all": true }), &repo), vec!["other.txt"]);
        let first = all();
        assert!(first.ok, "{}", first.message);
        assert_eq!(first.result["merged"], json!(["connect-medit/current"]), "{}", first.result);
        assert!(first.message.contains("earlier (title of earlier)") && first.message.contains("taskIds"), "{}", first.message);
        assert_eq!(std::fs::read_to_string(repo.join("base.txt")).unwrap().trim(), "base");
        let again = all();
        assert!(again.message.contains("earlier (title of earlier)"), "{}", again.message);
        let named = dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": ["earlier"] }), &repo, None, None);
        assert!(named.ok, "{}", named.message);
        assert_eq!(std::fs::read_to_string(repo.join("base.txt")).unwrap().trim(), "earlier");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: 병합하지 않고 끝난 위임은 어느 브랜치 · 폴더에 남았는지 한 번 알린다.
    #[test]
    fn work_left_by_sub_agents_is_named_once() {
        let _runner = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_delegate_runner(None);
        let Some((base, repo)) = merge_repo("merge-left") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data-root"));
        committed_task(&repo, "old", "base.txt", "old\n");
        let mut known = agent_task_ids(&repo);
        assert_eq!(unmerged_agent_work_notice(&repo, &mut known), None);
        committed_task(&repo, "open", "a.txt", "A\n");
        committed_task(&repo, "landed", "b.txt", "B\n");
        assert!(dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": ["landed"] }), &repo, None, None).ok);
        // 끝내지 못한 작업 — 결과에도 브랜치를 적고, 지운 폴더는 적지 않는다.
        let wm = crate::multiedit::WorktreeManager::new(&repo);
        let finish = |id: &str, file: &str| {
            let (dir, branch) = wm.create_git_checked(id, None);
            let start = crate::multiedit::rev_parse(&dir, "HEAD");
            std::fs::write(dir.join(file), "half\n").unwrap();
            finish_delegate_run(&wm, &repo, "executor", id, "o", &[], &[], dir, branch.ok(), start, false, "stopped".into()).expect("result")
        };
        let half = finish("half", "c.txt");
        assert_eq!((half.worktree_path.as_str(), half.branch.as_str()), ("", "connect-medit/half"));
        assert!(half.message.contains("git merge connect-medit/half") && half.message.contains("c.txt"), "{}", half.message);
        let notice = unmerged_agent_work_notice(&repo, &mut known).expect("notice");
        assert!(notice.contains("connect-medit/open: a.txt") && notice.contains("connect-medit/half: c.txt"), "{notice}");
        assert!(!notice.contains("landed") && !notice.contains("/old"), "{notice}");
        assert_eq!(unmerged_agent_work_notice(&repo, &mut known), None, "told once");
        // 강제로 끝난 엔진이 기록하지 못한 폴더.
        let before = std::time::SystemTime::now() - Duration::from_secs(60);
        assert_eq!(cut_off_agent_work_notice(&repo, before), None);
        // 읽기만 한 하위 에이전트의 폴더는 프로젝트의 사본일 뿐이다.
        let (idle, _) = wm.create_git_checked("idle", None);
        assert_eq!(cut_off_agent_work_notice(&repo, before), None);
        let git_in_idle = |args: &[&str]| assert!(crate::safe_git::SafeGit::new(&idle).command().args(args).output().unwrap().status.success(), "{args:?}");
        std::fs::write(idle.join("base.txt"), "half\n").unwrap();
        let named = || cut_off_agent_work_notice(&repo, before).is_some_and(|n| n.contains(&*idle.to_string_lossy()));
        assert!(named());
        git_in_idle(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "stash"]);
        assert!(named(), "stashed away");
        let cut = wm.root().join("cut");
        std::fs::create_dir_all(&cut).unwrap();
        std::fs::write(cut.join("d.txt"), "x").unwrap();
        assert!(cut_off_agent_work_notice(&repo, before).is_some_and(|n| n.contains(&*cut.to_string_lossy())));
        assert_eq!(cut_off_agent_work_notice(&repo, std::time::SystemTime::now() + Duration::from_secs(60)), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: git 이 저장소를 열지 못한 것을 "저장소가 아니니 git init" 으로 알리지 않는다.
    #[test]
    fn a_repository_git_cannot_answer_for_is_not_reported_as_a_folder_without_git() {
        // 다른 시험이 넣은 가짜 실행기가 있으면 워크트리 없이도 돈다.
        let _runner = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_delegate_runner(None);
        let base = std::env::temp_dir().join(format!("connect-merge-broken-{}", uuid::Uuid::new_v4().simple()));
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        crate::p18_compact::ParallelAgentTaskStore::update(&repo, |store| {
            store.add(crate::p18_compact::ParallelAgentTask {
                id: "one".to_string(),
                title: "one".to_string(),
                objective: "one".to_string(),
                status: "completed".to_string(),
                write_scope: vec![],
                changed_paths: vec!["a.txt".to_string()],
                depends_on: vec![],
                blocked_on_deps: Vec::new(),
                left_elsewhere: Vec::new(),
            })
        });
        let out = dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": ["one"] }), &repo, None, None);
        assert!(!out.ok, "{}", out.message);
        assert!(!out.message.contains("git init") && !out.result.to_string().contains("git init"), "{} {}", out.message, out.result);
        assert!(out.message.contains("git did not answer"), "{}", out.message);
        // 브랜치가 없는 것과 git 이 답하지 못한 것은 다르다.
        assert!(matches!(crate::p13_merge::branch_state(&repo, "connect-medit/one"), crate::p13_merge::BranchState::Unknown));
        assert_eq!(crate::multiedit::ignored_new_files(&repo), None);
        // 하위 에이전트를 빈 폴더에서 돌리지 않는다.
        let settings = crate::config::Settings { base_url: "stub://unused".into(), ..Default::default() };
        let blocked = delegate_run(&repo, Some(&settings), "executor", "two", "write a file").expect("result");
        assert_eq!(blocked.status, "failed", "{}", blocked.message);
        assert!(blocked.message.contains("could not create an isolated git worktree"), "{}", blocked.message);
        // 그래도 워크트리가 아닌 폴더에 남은 결과가 있으면 자리를 알린다.
        let wm = crate::multiedit::WorktreeManager::new(&repo);
        let dir = wm.root().join("three");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("made.txt"), "x").unwrap();
        let left = finish_delegate_run(&wm, &repo, "executor", "three", "o", &[], &[], dir.clone(), None, None, true, "done".into()).expect("result");
        assert!(left.message.contains("NOT applied") && left.message.contains(&*dir.to_string_lossy()), "{}", left.message);
        assert!(!left.message.contains("git init") && dir.join("made.txt").exists(), "{}", left.message);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: `git merge` 가 말없이 덮는 무시 파일 — 병합하지 않고 이름을 알린다. 내용이 같으면 합친다.
    #[test]
    fn a_merge_does_not_overwrite_a_file_git_ignores() {
        let Some((base, repo)) = merge_repo("merge-ignored") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data-root"));
        for (id, file) in [("plain", "notes.txt"), ("listed", "memo.txt"), ("parent", "data/x.txt"), ("folder", "cfg"), ("case", "case.txt"), ("same", "same.txt"), ("ends", "ends.txt")] {
            committed_task(&repo, id, file, "SUB\n");
        }
        let merge = |id: &str| dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": [id] }), &repo, None, None);
        let refused = |id: &str, mine: &str, named: &str| {
            std::fs::create_dir_all(repo.join(mine).parent().unwrap()).unwrap();
            std::fs::write(repo.join(mine), "MY OWN\n").unwrap();
            let out = merge(id);
            assert!(!out.ok, "{id}: {}", out.message);
            let said = format!("your file {named} is not in git and would be overwritten");
            assert!(out.message.contains(&said) && out.message.contains(&format!("taskIds [{id}]")), "{id}: {}", out.message);
            assert_eq!(std::fs::read_to_string(repo.join(mine)).unwrap(), "MY OWN\n", "{id}");
            assert!(repo_git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/connect-medit/{id}")]), "{id}: the branch is kept");
        };
        // 깨끗한 작업 트리 — `.git/info/exclude` 가 숨긴다.
        std::fs::write(repo.join(".git/info/exclude"), "notes.txt\ndata\ncfg/\ncase.txt\nsame.txt\nends.txt\n").unwrap();
        refused("plain", "notes.txt", "notes.txt");
        // 브랜치가 폴더를 만들 자리의 파일, 파일을 만들 자리의 폴더.
        refused("parent", "data", "data");
        refused("folder", "cfg/own.txt", "cfg/own.txt");
        // 거절된 병합이 되돌리기에 남기는 것이 없다 — 남기면 `/undo` 가 되돌리지 못했다고 계속 알린다.
        assert_eq!(agent_merge_changed_files(&json!({ "taskIds": ["folder"] }), &repo), ["cfg"]);
        let mut undo = crate::undo::UndoManager::new(&repo);
        undo.start_prompt();
        undo.record_before("cfg");
        undo.record_after("cfg");
        undo.commit_open();
        assert!(undo.is_empty(), "{:?}", undo.checkpoints());
        if cfg!(windows) {
            refused("case", "CASE.txt", "case.txt");
        }
        // 커밋 안 한 `.gitignore` 가 숨긴다 — 작업 트리는 깨끗하지 않지만 겹치는 것으로 보이지 않는다.
        std::fs::write(repo.join(".gitignore"), "memo.txt\n").unwrap();
        refused("listed", "memo.txt", "memo.txt");
        // 내용이 같으면 잃을 것이 없다 — autocrlf 가 꺼낼 때의 줄바꿈도 같은 것으로 본다.
        assert!(repo_git(&repo, &["config", "core.autocrlf", "true"]));
        std::fs::write(repo.join("same.txt"), "SUB\r\n").unwrap();
        // 줄 끝이 달라지면 같은 내용이 아니다 — 말없이 CRLF 로 바꾸지 않는다.
        std::fs::write(repo.join("ends.txt"), "SUB\n").unwrap();
        let ends = merge("ends");
        assert!(!ends.ok && ends.message.contains("your file ends.txt is not in git"), "{}", ends.message);
        assert_eq!(std::fs::read(repo.join("ends.txt")).unwrap(), b"SUB\n");
        let merged = merge("same");
        assert!(merged.ok, "{}", merged.message);
        assert_eq!(merged.result["changed_files"], json!(["same.txt"]), "{}", merged.result);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: 사용자의 git 설정(autoStash · 서명 확인 · 브랜치 병합 옵션)이 병합을 바꾸지 않는다.
    #[test]
    fn a_merge_is_not_changed_by_the_users_git_settings() {
        let Some((base, repo)) = merge_repo("merge-config") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        committed_task(&repo, "one", "base.txt", "from the sub-agent\n");
        committed_task(&repo, "two", "two.txt", "two\n");
        committed_task(&repo, "three", "three.txt", "three\n");
        for (key, value) in [("core.autocrlf", "true"), ("merge.autostash", "true")] {
            assert!(repo_git(&repo, &["config", key, value]));
        }
        std::fs::write(repo.join("other.txt"), "mine\nline\n").unwrap();
        let merge = |id: &str| dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": [id] }), &repo, None, None);
        let first = merge("one");
        assert!(first.ok, "{}", first.message);
        assert_eq!(std::fs::read(repo.join("other.txt")).unwrap(), b"mine\nline\n", "the open file was rewritten");
        assert!(repo_git(&repo, &["config", "merge.verifySignatures", "true"]));
        let second = merge("two");
        assert!(second.ok, "{}", second.message);
        let branch = crate::safe_git::SafeGit::new(&repo).command().args(["symbolic-ref", "--short", "HEAD"]).output().unwrap();
        let branch = String::from_utf8_lossy(&branch.stdout).trim().to_string();
        assert!(repo_git(&repo, &["config", &format!("branch.{branch}.mergeoptions"), "--no-commit"]));
        let third = merge("three");
        assert!(third.ok, "{}", third.message);
        assert!(!repo.join(".git/MERGE_HEAD").exists(), "the merge was left uncommitted");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: 병합이 폴더를 파일로, 파일을 폴더로 바꿔도 `/undo` · `/redo` 가 된다.
    #[test]
    fn a_merge_that_swaps_a_folder_and_a_file_can_be_undone_and_redone() {
        let Some((base, repo)) = merge_repo("merge-swap") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data-root"));
        std::fs::create_dir_all(repo.join("cfg/deep")).unwrap();
        for (file, body) in [("cfg/a.txt", "a\n"), ("cfg/deep/b.txt", "b\n"), ("data", "file\n")] {
            std::fs::write(repo.join(file), body).unwrap();
        }
        assert!(repo_git(&repo, &["add", "-A"]) && repo_git(&repo, &["commit", "-qm", "both"]));
        let wm = crate::multiedit::WorktreeManager::new(&repo);
        let (dir, branch) = wm.create_git_checked("swap", None);
        let start = crate::multiedit::rev_parse(&dir, "HEAD");
        std::fs::remove_dir_all(dir.join("cfg")).unwrap();
        std::fs::write(dir.join("cfg"), "now a file\n").unwrap();
        std::fs::remove_file(dir.join("data")).unwrap();
        std::fs::create_dir_all(dir.join("data/x")).unwrap();
        std::fs::write(dir.join("data/x/y.txt"), "now a folder\n").unwrap();
        let done = finish_delegate_run(&wm, &repo, "executor", "swap", "o", &[], &[], dir, branch.ok(), start, true, "done".into()).expect("result");
        assert_eq!(done.status, "completed", "{}", done.message);
        let input = json!({ "taskIds": ["swap"] });
        let files = agent_merge_changed_files(&input, &repo);
        let mut undo = crate::undo::UndoManager::new(&repo);
        undo.start_prompt();
        files.iter().for_each(|f| undo.record_before(f));
        let merged = dispatch_apply_agent_merge_with_cancel(&input, &repo, None, None);
        assert!(merged.ok, "{}", merged.message);
        files.iter().for_each(|f| undo.record_after(f));
        undo.commit_open();
        let text = |file: &str| std::fs::read_to_string(repo.join(file)).unwrap_or_default().replace("\r\n", "\n");
        for round in 0..2 {
            assert_eq!((text("cfg"), text("data/x/y.txt")), ("now a file\n".into(), "now a folder\n".into()), "round {round}");
            let mut back = undo.rewind_last(None).unwrap();
            back.sort();
            assert_eq!(back, ["cfg", "cfg/a.txt", "cfg/deep/b.txt", "data", "data/x/y.txt"], "round {round}");
            assert_eq!((text("cfg/a.txt"), text("cfg/deep/b.txt"), text("data")), ("a\n".into(), "b\n".into(), "file\n".into()));
            assert_eq!(undo.redo_last(None).unwrap().len(), 5, "round {round}");
        }
        // 그 사이에 사용자가 폴더에 넣은 파일은 지우지 않는다 — 그 자리의 파일만 되돌리지 못했다고 남긴다.
        std::fs::write(repo.join("data/mine.txt"), "mine\n").unwrap();
        let _ = undo.rewind_last(None);
        assert_eq!(text("data/mine.txt"), "mine\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: 하위 에이전트가 브랜치를 새로 만들어 커밋해도 그 작업이 병합할 브랜치에 담긴다. 갈라졌으면 남기고 알린다.
    #[test]
    fn work_a_sub_agent_committed_on_its_own_branch_is_not_lost() {
        let Some((base, repo)) = merge_repo("own-branch") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        assert!(repo_git(&repo, &["branch", "side"]));
        let run = |id: &str, work: &dyn Fn(&Path)| {
            let wm = crate::multiedit::WorktreeManager::new(&repo);
            let (dir, branch) = wm.create_git_checked(id, None);
            let start = crate::multiedit::rev_parse(&dir, "HEAD");
            work(&dir);
            let done = finish_delegate_run(&wm, &repo, "executor", id, "o", &[], &[], dir.clone(), branch.ok(), start, true, "done".into()).expect("result");
            (done, dir)
        };
        let write = |dir: &Path, file: &str| std::fs::write(dir.join(file), "x\n").unwrap();
        let commit = |dir: &Path| assert!(repo_git(dir, &["add", "-A"]) && repo_git(dir, &["commit", "-qm", "own"]));
        // 새 브랜치에 커밋하고, 커밋하지 않은 것도 남겼다.
        let (done, _) = run("feature", &|dir| {
            assert!(repo_git(dir, &["checkout", "-q", "-b", "feature"]));
            write(dir, "one.txt");
            commit(dir);
            write(dir, "two.txt");
        });
        assert_eq!(done.status, "completed", "{}", done.message);
        // 이름을 바꿨다 · 커밋에서 떨어져 나왔다(detached).
        let (done, _) = run("renamed", &|dir| {
            assert!(repo_git(dir, &["branch", "-m", "other-name"]));
            write(dir, "three.txt");
        });
        assert_eq!(done.status, "completed", "{}", done.message);
        let (done, _) = run("detached", &|dir| {
            assert!(repo_git(dir, &["checkout", "-q", "--detach"]));
            write(dir, "four.txt");
            commit(dir);
        });
        assert_eq!(done.status, "completed", "{}", done.message);
        // 자기 브랜치에 커밋한 뒤 예전 커밋을 꺼내 본 채로 끝났다.
        let (done, _) = run("looked-back", &|dir| {
            write(dir, "five.txt");
            commit(dir);
            assert!(repo_git(dir, &["checkout", "-q", "HEAD~1"]));
        });
        assert_eq!(done.status, "completed", "{}", done.message);
        let merged = dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": ["feature", "renamed", "detached", "looked-back"] }), &repo, None, None);
        assert!(merged.ok, "{}", merged.message);
        for file in ["one.txt", "two.txt", "three.txt", "four.txt", "five.txt"] {
            assert!(repo.join(file).exists(), "{file}: {}", merged.message);
        }
        // 자기 브랜치에 커밋하고 돌아왔다 · 브랜치 둘에 나눠 커밋했다 — 결과에 없는 쪽의 이름을 알린다.
        let (done, _) = run("back", &|dir| {
            assert!(repo_git(dir, &["checkout", "-q", "-b", "own/back"]));
            write(dir, "eight.txt");
            commit(dir);
            assert!(repo_git(dir, &["commit", "-q", "--amend", "-m", "reworded"]));
            write(dir, "back-two.txt");
            commit(dir);
            assert!(repo_git(dir, &["checkout", "-q", "own/back~1"]) && repo_git(dir, &["checkout", "-q", "connect-medit/back"]));
        });
        assert!(done.message.contains("own/back") && !done.message.contains("own/back~1"), "{}", done.message);
        // 커밋한 브랜치의 이름을 돌아온 뒤에 바꿨다 · 버렸다.
        let (done, _) = run("later", &|dir| {
            for name in ["own/early", "own/dropped"] {
                assert!(repo_git(dir, &["checkout", "-q", "-b", name]));
                write(dir, &format!("{}.txt", &name[4..]));
                commit(dir);
                assert!(repo_git(dir, &["checkout", "-q", "connect-medit/later"]));
            }
            assert!(repo_git(dir, &["branch", "-m", "own/early", "own/late"]) && repo_git(dir, &["branch", "-D", "own/dropped"]));
        });
        assert!(done.message.contains("own/late") && !done.message.contains("own/early") && !done.message.contains("dropped"), "{}", done.message);
        // 치워 둔 것(stash)도 작업의 결과에 없다. 되찾은 것과 사용자가 전에 치운 것은 알리지 않는다.
        std::fs::write(repo.join("base.txt"), "user\n").unwrap();
        assert!(repo_git(&repo, &["stash", "push", "-q", "-m", "mine"]));
        let (done, _) = run("stashed", &|dir| {
            assert!(repo_git(dir, &["checkout", "-q", "-b", "own/stashed"]));
            for body in ["first\n", "second\n"] {
                std::fs::write(dir.join("base.txt"), body).unwrap();
                assert!(repo_git(dir, &["stash", "push", "-q"]));
            }
            assert!(repo_git(dir, &["stash", "drop", "-q"]) && repo_git(dir, &["checkout", "-q", "connect-medit/stashed"]));
            // 그동안 사용자가 자기 폴더에서 다른 커밋을 꺼내 놓고 치웠다.
            assert!(repo_git(&repo, &["checkout", "-q", "--detach"]));
            std::fs::write(repo.join("base.txt"), "user, same commit\n").unwrap();
            assert!(repo_git(&repo, &["stash", "push", "-q"]));
            write(&repo, "user.txt");
            commit(&repo);
            std::fs::write(repo.join("base.txt"), "user again\n").unwrap();
            assert!(repo_git(&repo, &["stash", "push", "-q"]) && repo_git(&repo, &["checkout", "-q", "-"]));
        });
        assert_eq!(done.message.matches("git stash ").count(), 3, "one entry and two hints: {}", done.message);
        // 사용자에게도 알린다 — 이미 합친 것은 빼고.
        let mut known = agent_task_ids(&repo);
        assert!(known.remove("back") && known.remove("stashed"));
        let notice = unmerged_agent_work_notice(&repo, &mut known).expect("notice");
        assert!(notice.contains("- own/back") && notice.contains("- git stash "), "{notice}");
        assert!(repo_git(&repo, &["merge", "-q", "--no-edit", "own/back"]) && known.remove("back"));
        assert_eq!(unmerged_agent_work_notice(&repo, &mut known), None);
        let (done, _) = run("two", &|dir| {
            for (name, file) in [("first", "nine.txt"), ("second", "ten.txt")] {
                assert!(repo_git(dir, &["checkout", "-q", "-b", name, "connect-medit/two"]));
                write(dir, file);
                commit(dir);
            }
            assert!(repo_git(dir, &["checkout", "-q", "side"]) && repo_git(dir, &["checkout", "-q", "second"]));
        });
        assert!(done.message.contains("first") && !done.message.contains("second") && !done.message.contains("side"), "{}", done.message);
        assert!(repo_git(&repo, &["cat-file", "-e", "connect-medit/two:ten.txt"]));
        // 브랜치 없이 커밋하고 돌아왔다 — 워크트리를 지워도 남게 브랜치를 만들어 둔다.
        let (done, dir) = run("unnamed", &|dir| {
            assert!(repo_git(dir, &["checkout", "-q", "--detach"]));
            write(dir, "eleven.txt");
            commit(dir);
            assert!(repo_git(dir, &["checkout", "-q", "connect-medit/unnamed"]));
        });
        assert!(done.message.contains("connect-medit/unnamed-left") && !dir.exists(), "{}", done.message);
        assert!(repo_git(&repo, &["cat-file", "-e", "connect-medit/unnamed-left:eleven.txt"]));
        // 그 커밋에 나중에 브랜치를 붙였다 — 같은 것을 두 번 말하거나 브랜치를 더 만들지 않는다.
        let (done, _) = run("named", &|dir| {
            assert!(repo_git(dir, &["checkout", "-q", "--detach"]));
            write(dir, "thirteen.txt");
            commit(dir);
            assert!(repo_git(dir, &["checkout", "-q", "-b", "own/named"]) && repo_git(dir, &["checkout", "-q", "connect-medit/named"]));
        });
        assert!(done.message.contains("own/named") && !done.message.contains("named-left"), "{}", done.message);
        assert!(!repo_git(&repo, &["rev-parse", "--verify", "--quiet", "refs/heads/connect-medit/named-left"]));
        // 다른 브랜치에서 한 일을 squash · stash apply 로 가져왔다 — 남긴 것이 없다.
        let (done, _) = run("squashed", &|dir| {
            assert!(repo_git(dir, &["checkout", "-q", "-b", "own/squashed"]));
            write(dir, "twelve.txt");
            commit(dir);
            assert!(repo_git(dir, &["checkout", "-q", "connect-medit/squashed"]) && repo_git(dir, &["merge", "-q", "--squash", "own/squashed"]));
            assert!(repo_git(dir, &["commit", "-qm", "squashed"]));
            std::fs::write(dir.join("base.txt"), "stashed\n").unwrap();
            assert!(repo_git(dir, &["stash", "push", "-q"]) && repo_git(dir, &["stash", "apply", "-q"]));
        });
        assert_eq!(done.message, "done");
        // 갈라진 두 브랜치에 나눠 커밋했다 — 어느 쪽도 버리지 않고 자리를 알린다.
        let (done, dir) = run("split", &|dir| {
            write(dir, "six.txt");
            commit(dir);
            assert!(repo_git(dir, &["checkout", "-q", "side"]));
            write(dir, "seven.txt");
            commit(dir);
        });
        assert_eq!(done.status, "failed", "{}", done.message);
        assert!(done.message.contains("ended on side") && done.message.contains(&*dir.to_string_lossy()), "{}", done.message);
        assert!(dir.join("seven.txt").exists() && repo_git(&repo, &["cat-file", "-e", "connect-medit/split:six.txt"]));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: 무시되는 이름으로 쓴 파일은 "완료" 뒤에 사라지지 않는다 — 남기고, 작업 결과와 병합 결과에 적는다.
    #[test]
    fn ignored_files_a_sub_agent_wrote_are_kept_and_named_in_both_results() {
        let Some((base, repo)) = merge_repo("merge-unseen") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        std::fs::write(repo.join(".gitignore"), "notes.txt\ntarget/\n*.log\n").unwrap();
        assert!(repo_git(&repo, &["add", "-A"]) && repo_git(&repo, &["commit", "-qm", "ignore"]));
        let wm = crate::multiedit::WorktreeManager::new(&repo);
        let (dir, branch) = wm.create_git_checked("t1", None);
        let start = crate::multiedit::rev_parse(&dir, "HEAD");
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        for (file, body) in [("notes.txt", "lost\n"), ("kept.txt", "kept\n"), ("target/debug/app.bin", "x"), ("run.log", "x")] {
            std::fs::write(dir.join(file), body).unwrap();
        }
        let result = finish_delegate_run(&wm, &repo, "executor", "t1", "o", &[], &[], dir.clone(), branch.ok(), start, true, "done".into())
            .expect("result");
        assert_eq!(result.status, "completed", "{}", result.message);
        assert!(result.message.contains("[delegate]") && result.message.contains("notes.txt"), "{}", result.message);
        assert!(!result.message.contains("target") && !result.message.contains("run.log"), "{}", result.message);
        assert_eq!(std::fs::read_to_string(dir.join("notes.txt")).unwrap(), "lost\n");
        let merged = dispatch_apply_agent_merge_with_cancel(&json!({ "taskIds": ["t1"] }), &repo, None, None);
        assert!(merged.ok, "{}", merged.message);
        assert!(merged.message.contains("NOT merged") && merged.message.contains("notes.txt"), "{}", merged.message);
        assert!(!repo.join("notes.txt").exists() && repo.join("kept.txt").exists());
        assert!(!repo_git(&repo, &["rev-parse", "--verify", "--quiet", "refs/heads/connect-medit/t1"]), "the merged branch is removed");
        // 무시되는 파일만 남긴 작업은 실패가 아니다 — 안내만 붙는다.
        let (dir, branch) = wm.create_git_checked("t2", None);
        let start = crate::multiedit::rev_parse(&dir, "HEAD");
        std::fs::write(dir.join("notes.txt"), "only this\n").unwrap();
        let only = finish_delegate_run(&wm, &repo, "verifier", "t2", "o", &[], &[], dir.clone(), branch.ok(), start, true, "done".into())
            .expect("result");
        assert_eq!(only.status, "completed", "{}", only.message);
        assert!(only.message.contains("notes.txt") && dir.join("notes.txt").exists(), "{}", only.message);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: HEAD 가 이름을 바꾼 파일을 브랜치가 고쳤으면 병합은 새 이름을 바꾼다 — `/undo` 목록도 새 이름이다.
    #[test]
    fn the_undo_list_of_a_merge_names_the_file_the_merge_really_changes() {
        let Some((base, repo)) = merge_repo("merge-renamed") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        let body: String = (0..40).map(|i| format!("line {i}\n")).collect();
        std::fs::write(repo.join("old.txt"), &body).unwrap();
        assert!(repo_git(&repo, &["add", "-A"]) && repo_git(&repo, &["commit", "-qm", "old"]));
        committed_task(&repo, "one", "old.txt", &body.replace("line 3\n", "SUB\n"));
        assert!(repo_git(&repo, &["mv", "old.txt", "moved.txt"]) && repo_git(&repo, &["commit", "-qm", "rename"]));
        let input = json!({ "taskIds": ["one"] });
        assert_eq!(agent_merge_changed_files(&input, &repo), vec!["moved.txt"]);
        let merged = dispatch_apply_agent_merge_with_cancel(&input, &repo, None, None);
        assert!(merged.ok, "{}", merged.message);
        assert_eq!(merged.result["changed_files"], json!(["moved.txt"]), "{}", merged.result);
        assert!(std::fs::read_to_string(repo.join("moved.txt")).unwrap().contains("SUB"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 49차 BUG-026: 하위 모듈 폴더에 쓴 파일은 조용히 사라지지 않는다 — 남기고 알린다.
    #[test]
    fn files_a_sub_agent_wrote_into_a_submodule_are_kept_and_reported() {
        let Some((base, repo)) = merge_repo("submodule") else { return };
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        let head = crate::multiedit::rev_parse(&repo, "HEAD").unwrap();
        std::fs::write(repo.join(".gitmodules"), "[submodule \"sub\"]\n\tpath = sub\n\turl = ../lib\n").unwrap();
        assert!(repo_git(&repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},sub")]));
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        assert!(repo_git(&repo, &["add", ".gitmodules"]) && repo_git(&repo, &["commit", "-qm", "sub"]));
        let wm = crate::multiedit::WorktreeManager::new(&repo);
        let (dir, branch) = wm.create_git_checked("t1", None);
        let start = crate::multiedit::rev_parse(&dir, "HEAD");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/inner.txt"), "inside the submodule\n").unwrap();
        let result = finish_delegate_run(&wm, &repo, "executor", "t1", "o", &[], &[], dir.clone(), branch.ok(), start, true, "done".into())
            .expect("result");
        assert_eq!(result.status, "failed", "{}", result.message);
        assert!(result.message.contains("sub") && result.message.contains("[delegate]"), "{}", result.message);
        assert_eq!(std::fs::read_to_string(dir.join("sub/inner.txt")).unwrap(), "inside the submodule\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// MA-05·06·07·11: 새 폴더는 파일 단위로 판정하고, 병합한 작업은 다시 대상이 아니며, 실패 사유와 막은 파일을 알린다.
    #[test]
    fn apply_agent_merge_end_to_end_on_a_real_repository() {
        let base = std::env::temp_dir().join(format!("connect-ma-merge-{}", uuid::Uuid::new_v4().simple()));
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let _guard = crate::session::TestRootGuard::set(&base.join("data"));
        let git = |args: &[&str]| {
            let mut cmd = crate::safe_git::SafeGit::new(&repo).command();
            cmd.args(crate::multiedit::commit_config_args(&repo)).args(args);
            let out = cmd.output().expect("git");
            (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
        };
        if !git(&["init", "-q"]).0 {
            return; // git 이 없는 환경.
        }
        let commit_all = |msg: &str| {
            assert!(git(&["add", "-A"]).0 && git(&["commit", "-qm", msg]).0);
        };
        std::fs::write(repo.join("base.txt"), "base\n").unwrap();
        commit_all("init");
        // 하위 에이전트 한 번 분량 — 워크트리에서 파일을 쓰고 브랜치에 커밋한 뒤 기록한다.
        let task = |id: &str, files: &[(&str, &str)]| {
            let wm = crate::multiedit::WorktreeManager::new(&repo);
            let (dir, branch) = wm.create_git_checked(id, None);
            assert!(branch.is_ok(), "{branch:?}");
            for (path, body) in files {
                std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
                std::fs::write(dir.join(path), body).unwrap();
            }
            let changed = crate::multiedit::WorktreeManager::commit_worktree(&dir, id).unwrap();
            wm.remove(id);
            if changed.is_empty() {
                crate::p13_merge::delete_merged_branch(&repo, &format!("connect-medit/{id}"));
            }
            crate::p18_compact::ParallelAgentTaskStore::update(&repo, |store| {
                store.add(crate::p18_compact::ParallelAgentTask {
                    id: id.to_string(),
                    title: id.to_string(),
                    objective: id.to_string(),
                    status: "completed".to_string(),
                    write_scope: Vec::new(),
                    changed_paths: changed.clone(),
                    depends_on: Vec::new(),
                    blocked_on_deps: Vec::new(),
                    left_elsewhere: Vec::new(),
                });
            });
            changed
        };
        let merge = |input: Value| dispatch_apply_agent_merge_with_cancel(&input, &repo, None, None);
        let all = || merge(json!({ "all": true }));
        let branches = || git(&["branch", "--list", "connect-medit/*"]).1;

        assert_eq!(task("a", &[("pkg/a.txt", "a")]), vec!["pkg/a.txt"]);
        let mut b = task("b", &[("pkg/b.txt", "b"), ("한글.txt", "k")]);
        b.sort();
        assert_eq!(b, vec!["pkg/b.txt", "한글.txt"]);
        let first = all();
        assert!(first.ok, "{}", first.message);
        assert_eq!(first.result["merged"].as_array().unwrap().len(), 2, "{}", first.message);
        assert!(first.message.contains("/undo"), "{}", first.message);
        assert_eq!(branches().trim(), "");

        task("c", &[("pkg/a.txt", "a2")]);
        let second = all();
        assert!(second.ok, "{}", second.message);
        assert_eq!(second.result["merged"].as_array().unwrap().len(), 1, "{}", second.message);
        let again = all();
        assert!(again.ok && again.message.contains("nothing to merge"), "{}", again.message);
        let named = merge(json!({ "taskIds": ["a"] }));
        assert_eq!(named.result["already_merged"], json!(["a"]), "{}", named.message);

        task("d", &[]);
        let empty = merge(json!({ "taskIds": ["d"] }));
        assert!(empty.ok, "{}", empty.message);
        assert_eq!(empty.result["no_changes"], json!(["d"]));

        // 병합할 파일에 커밋 안 한 변경이 있으면 어느 파일인지 알린다.
        task("e", &[("base.txt", "from-agent\n")]);
        std::fs::write(repo.join("base.txt"), "uncommitted\n").unwrap();
        let dirty = all();
        assert!(!dirty.ok && dirty.message.contains("base.txt"), "{}", dirty.message);
        assert!(git(&["checkout", "--", "base.txt"]).0);

        // git 이 충돌을 내면 사유를 알리고 저장소를 원래대로 둔다.
        std::fs::write(repo.join("base.txt"), "from-main\n").unwrap();
        commit_all("main edit");
        let conflict = all();
        assert!(!conflict.ok && conflict.message.contains("CONFLICT"), "{}", conflict.message);
        assert_eq!(git(&["status", "--porcelain"]).1.trim(), "");
        assert!(branches().contains("connect-medit/e"), "실패한 브랜치는 남긴다");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// plan/36 N-09: `background: true` 가 돌려준 id(`wid`)는 작업이 끝난 뒤에도 병합·의존에 쓸 수 있다.
    #[test]
    fn a_finished_background_id_still_names_its_task() {
        let (tid, wid) = (format!("t-{}", uuid::Uuid::new_v4().simple()), format!("w-{}", uuid::Uuid::new_v4().simple()));
        background_task_ids().lock().unwrap().insert(tid.clone(), wid.clone());
        assert_eq!(merge_task_ids(&json!({ "taskIds": [wid] })), vec![tid.clone()], "while running");
        drop(BgCancelCleanup(wid.clone(), tid.clone()));
        assert_eq!(merge_task_ids(&json!({ "taskIds": [wid] })), vec![tid.clone()], "after it finished");
        assert_eq!(resolve_task_id(&wid), tid);
        // 기록이 없으면(작업 전에 죽음) 끝없이 기다리지 않고 "모르는 id" 다.
        assert_eq!(dependency_state(&std::env::temp_dir(), &wid), DependencyState::Unknown);
    }

    /// G-03 — apply_agent_merge 는 도구 디스패치에 등록돼 실제 게이트까지 탄다.
    #[test]
    fn apply_agent_merge_tool_gate_paths() {
        let dir = ws();
        std::fs::create_dir_all(crate::storage::root(&dir)).unwrap();
        std::fs::write(
            crate::storage::root(&dir).join("agents.json"),
            json!([
                { "id": "t1", "title": "a", "objective": "o", "status": "completed", "write_scope": ["a.rs"], "depends_on": ["t2"] },
                { "id": "t2", "title": "b", "objective": "o", "status": "completed", "write_scope": ["b.rs"], "depends_on": [] }
            ])
            .to_string(),
        )
        .unwrap();
        // 충돌 없음 + 클린 트리 → 게이트는 통과, 그러나 임시 폴더는 git 저장소가
        // 아니다 → 원본 규칙대로 병합하지 않고 skipped 로 돌려준다.
        let out = execute(
            "apply_agent_merge",
            &json!({ "all": true }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        // B-5: 병합이 하나도 일어나지 않았으면 성공으로 보고하지 않는다(경고·사유 문구는 그대로 실린다).
        assert!(!out.ok, "병합이 없으면 ok:false 여야 한다: {}", out.message);
        println!(
            "저장소 {} 건 / out={}",
            crate::p18_compact::ParallelAgentTaskStore::load(&dir).list().len(),
            out.result
        );
        assert_eq!(out.result["skipped"], "workspace is not a git repo");
        // RC5-4: 아무것도 병합하지 않았다는 경고가 실린다.
        assert!(out.result["warning"].as_str().unwrap_or("").contains("NOT applied"), "{}", out.result);
        assert!(out.message.contains("nothing merged"), "{}", out.message);
        // 의존 순서: t2 가 t1 앞에 있어야 한다.
        assert_eq!(out.result["plan"]["merge_order"], json!(["t2", "t1"]));
        // task_ids 없으면 거부.
        let out2 = execute("apply_agent_merge", &json!({}), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out2.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/46 K-10·K-12: 없는 작업 id 는 "실행 중"이 아니고, 없는 분류 이름은 실행하지 않는다.
    #[test]
    fn unknown_merge_ids_and_delegate_names_are_refused() {
        let dir = ws();
        let out = execute("apply_agent_merge", &json!({ "task_ids": ["nope"] }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out.ok && out.result["unknown"] == json!(["nope"]), "{} {}", out.message, out.result);
        assert!(out.result.get("pending").is_none() && !out.message.contains("still running"), "{}", out.message);
        assert!(unknown_agent_name("category", "no-such-agent").is_some());
        for known in ["executor", "search", "explore", "explore-high", "oracle", "sisyphus"] {
            assert!(unknown_agent_name("category", known).is_none(), "{known}");
        }
        let out = execute("worker_task", &json!({ "title": "t", "prompt": "p", "agent": "no-such-agent" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out.ok, "{}", out.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/43 R-09: 실패로 끝난 작업을 "아직 실행 중" 으로 오보고하지 않는다.
    #[test]
    fn apply_agent_merge_reports_a_failed_task_as_failed_not_as_still_running() {
        let dir = ws();
        std::fs::create_dir_all(crate::storage::root(&dir)).unwrap();
        std::fs::write(
            crate::storage::root(&dir).join("agents.json"),
            json!([{ "id": "tf", "title": "a", "objective": "o", "status": "failed", "write_scope": ["a.rs"], "depends_on": [] }]).to_string(),
        )
        .unwrap();
        let out = execute("apply_agent_merge", &json!({ "task_ids": ["tf"] }), &dir, PermissionMode::WorkspaceWrite, None);
        assert_eq!(out.result["failed_tasks"], json!(["tf"]), "{}", out.result);
        assert!(out.result.get("pending").is_none(), "{}", out.result);
        assert!(out.message.contains("failed") && !out.message.contains("still running"), "{}", out.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 전체점검 QA item8: delegate_task(background:true) 가 아직 agents.json 에 완료를 기록하기 전에
    /// apply_agent_merge(task_ids=[그 id]) 를 부르면, 수정 전에는 그 순간 "없음"으로 보여
    /// `{merged:[],failed:[]}` 로 조용히 끝나고 — 완료 후 자동으로 다시 병합되지 않았다. 지금은
    /// 백그라운드 위임이 돌고 있으면 짧게 폴링해 같은 호출 안에서 병합한다.
    #[test]
    fn item8_apply_agent_merge_waits_for_a_still_running_background_delegate_to_land() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-item8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&dir).output().unwrap();
        if !git(&["init", "-q"]).status.success() {
            eprintln!("git not available — skipping");
            return;
        }
        std::fs::write(dir.join("base.txt"), "base").unwrap();
        git(&["add", "base.txt"]);
        let init = git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"]);
        assert!(init.status.success());

        let ws = dir.clone();
        set_delegate_runner(Some(Box::new(move |agent, task_id, objective| {
            // 실제 백그라운드 위임처럼 눈에 보이게 오래 걸리게 한다 — apply_agent_merge 가
            // 바로 호출돼도 아직 완료 전이어야 경쟁을 재현한다.
            std::thread::sleep(Duration::from_millis(900));
            let wt = crate::storage::root(&ws).join("worktrees").join(task_id);
            std::fs::write(wt.join("w8.txt"), "work").unwrap();
            (true, format!("{agent} did: {objective}"))
        })));

        let start = execute(
            "delegate_task",
            &json!({ "title": "BgTask", "prompt": "do it", "agent_id": "executor", "background": true }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(start.ok, "{}", start.message);
        assert_eq!(start.result["status"], "running");
        let task_id = start.result["taskId"].as_str().unwrap().to_string();

        let out = execute(
            "apply_agent_merge",
            &json!({ "taskIds": [task_id.clone()] }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert!(out.result.get("pending").is_none(), "should have waited for it to land: {}", out.result);
        assert_eq!(
            out.result["merged"],
            json!([format!("connect-medit/{task_id}")]),
            "{}",
            out.result
        );

        set_delegate_runner(None);
        let log = git(&["log", "--all", "--name-only", "--format=%s"]);
        assert!(String::from_utf8_lossy(&log.stdout).contains("w8.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_and_read_roundtrip() {
        let dir = ws();
        let out = execute(
            "write_file",
            &json!({ "path": "a.txt", "content": "hello" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok);
        // qwen-code 비교조사(2026-12-05, plan/02 §3 B.1) — read_file이 이미 읽은 바이트로 지문을
        // 계산해 결과에 실어 보내는지 보려면 `contextStore.enabled` 게이트를 타야 하므로
        // `settings`를 `None`이 아니라 기본값으로 넘긴다(기본은 켜짐).
        let settings = crate::config::Settings::default();
        let out = execute("read_file", &json!({ "path": "a.txt" }), &dir, PermissionMode::WorkspaceWrite, Some(&settings));
        assert!(out.ok);
        assert_eq!(out.result["content"], "hello");
        let fp = out.result["fingerprint"].as_str().expect("read_file must expose its fingerprint");
        assert_eq!(fp, file_fingerprint_from_bytes(b"hello").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-011 - PowerShell 5 > 가 만든 UTF-16LE BOM 파일과 UTF-8 BOM 파일.
    /// G-01 — skill_lookup 은 실제 로더 경로를 탄다 (인벤토리 배선 검증).
    /// G-05 (p6) — 설정 경로 → PluginLoader → createPluginTools → 실행 라우팅.
    /// 원본 createRuntimeEnvironment 배선을 실측으로 확인한다.
    #[test]
    fn plugin_tools_register_and_execute_through_sandbox() {
        let dir = ws();
        let plugin_dir = dir.join("plug");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        // 어댑터는 스크립트 파일 (plugin.rs 의 통과 테스트와 같은 방식).
        let (cmd, arg, script) = if cfg!(windows) {
            (
                "cmd.exe",
                "/C",
                "@echo off\r\necho {\"ok\":true,\"result\":\"plugged\"}\r\n",
            )
        } else {
            ("sh", "-c", "cat >/dev/null; echo '{\"ok\":true,\"result\":\"plugged\"}'")
        };
        let script_file = dir.join("adapter.bat");
        std::fs::write(&script_file, script).unwrap();
        let sp = script_file.display().to_string().replace('\\', "\\\\");
        std::fs::write(
            plugin_dir.join("plugin.json"),
            &format!(
                "{{ \"id\":\"plug\",\"name\":\"plug\",\"version\":\"1.0.0\",\"tools\":[{{\"name\":\"plug_tool\",\"description\":\"d\",\"permission\":\"read\"}}],\"adapter\":{{\"type\":\"stdio\",\"command\":\"{cmd}\",\"args\":[\"{arg}\",\"{sp}\"] }} }}"
            ),
        )
        .unwrap();
        let mut settings = crate::config::Settings::default();
        settings.raw = json!({ "integrations": { "plugins": { "enabled": true, "paths": ["plug"] } } });
        let mut exec = ToolExecutor::new("t").with_settings(settings);
        assert_eq!(exec.register_plugin_tools(&dir), 1, "설정 경로에서 도구가 등록돼야 한다");
        // 어댑터 플러그인은 최소 execute 로 격상된다 (원본 ADAPTER_MIN_PERMISSION).
        assert_eq!(exec.registry.get("plug_tool").unwrap().permission, "execute");
        // Q-19: 등록된 플러그인 도구는 모델에게 보일 스키마로도 나온다 (예전엔 레지스트리에만 있어 모델이 알 수 없었다).
        let shown: Vec<String> = exec
            .plugin_definitions(VisibilityMode::Full)
            .iter()
            .map(|d| d["function"]["name"].as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(shown, vec!["plug_tool".to_string()]);
        // 어댑터는 execute 로 격상되므로 읽기 전용 모드에서는 보이지 않는다.
        assert!(exec.plugin_definitions(VisibilityMode::ReadOnly).is_empty());
        // 작업 폴더의 어댑터는 승인 전에는 어떤 권한 모드에서도 실행하지 않는다.
        let refused = exec.execute("plug_tool", &json!({ "q": 1 }), &dir, PermissionMode::DangerFullAccess);
        assert!(!refused.ok && refused.message.contains("/hooks trust"), "{}", refused.message);
        assert_eq!(exec.workspace_plugin_items(&dir).len(), 1);
        let item = exec.exec_item("plug_tool", &json!({}), &dir).expect("approval item");
        crate::exec_gate::mark_approved(&dir, &item);
        // 실행 — 샌드박스를 지나 어댑터 결과까지.
        let out = exec.execute("plug_tool", &json!({ "q": 1 }), &dir, PermissionMode::DangerFullAccess);
        assert!(out.ok, "실패: {}", out.message);
        // 어댑터 파일이 바뀌면 다시 승인받는다.
        std::fs::write(&script_file, format!("{script}rem changed\r\n")).unwrap();
        let changed = exec.execute("plug_tool", &json!({ "q": 1 }), &dir, PermissionMode::DangerFullAccess);
        assert!(!changed.ok, "바뀐 어댑터는 실행하지 않는다");
        std::fs::write(&script_file, script).unwrap();
        assert_eq!(out.result["output"], json!("plugged"));
        assert_eq!(out.result["plugin"]["id"], "plug");
        // 꺼져 있으면 아무것도 등록되지 않는다 (원본 기본값 enabled=false).
        let mut off = ToolExecutor::new("t2").with_settings(crate::config::Settings::default());
        assert_eq!(off.register_plugin_tools(&dir), 0);
        assert!(off.plugin_definitions(VisibilityMode::Full).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// AG-03: `skill read` 는 정확한 이름이 먼저다. 앞부분만 맞는 스킬은 그 스킬의 진짜 이름으로 알린다.
    #[test]
    fn ag03_skill_read_prefers_the_exact_name() {
        let dir = ws();
        let skill = |root: std::path::PathBuf, body: &str, front: &str| {
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("SKILL.md"), format!("{front}{body}")).unwrap();
        };
        skill(dir.join("ag03-look-work"), "prefix body", "---\nname: ag03-look-work\ndescription: d\n---\n");
        skill(dir.join("Skill").join("Gstack").join("ag03-look"), "exact body", "# Exact\n");
        let read = |name: &str| execute("skill", &json!({ "action": "read", "name": name }), &dir, PermissionMode::ReadOnly, None);
        let exact = read("ag03-look");
        assert!(exact.ok, "{}", exact.message);
        assert!(exact.result.to_string().contains("exact body"), "{}", exact.result);
        let prefix = read("ag03-look-w");
        assert!(prefix.ok, "{}", prefix.message);
        assert_eq!(prefix.message, "loaded skill: ag03-look-work");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 8차 QA(S-RT-03, 2026-12-04): `skill` 도구의 `action:"list"`가 워크스페이스 스킬이
    /// 있을 때 `Skill/Gstack/` 동봉 스킬을 통째로 잃어버렸다 — `GstackLoader`가 돌려주는
    /// 배열에 `.get_mut("skills")`(배열엔 문자열 키가 없다)로 접근해 항상 실패, 매번
    /// 빈손으로 덮어썼다. 둘 다 남아야 한다.
    #[test]
    fn skill_action_list_keeps_both_gstack_and_workspace_skills() {
        let dir = ws();
        let gstack_dir = dir.join("Skill").join("Gstack").join("my-gstack-skill");
        std::fs::create_dir_all(&gstack_dir).unwrap();
        std::fs::write(gstack_dir.join("SKILL.md"), "# My Gstack Skill\nbody").unwrap();
        let ws_skill_dir = dir.join("my-workspace-skill");
        std::fs::create_dir_all(&ws_skill_dir).unwrap();
        std::fs::write(
            ws_skill_dir.join("SKILL.md"),
            "---\nname: my-workspace-skill\ndescription: d\n---\nbody",
        )
        .unwrap();
        let out = execute("skill", &json!({ "action": "list" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out.ok, "실패: {}", out.message);
        let names: Vec<&str> = out.result["skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["name"].as_str())
            .collect();
        assert!(names.contains(&"my-gstack-skill"), "Gstack 스킬이 사라지면 안 된다: {names:?}");
        assert!(names.contains(&"my-workspace-skill"), "워크스페이스 스킬도 남아야 한다: {names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-04 — skill_mcp_* 3종이 디스패치에 배선돼 실제 매니저 파이프라인을 탄다.
    #[test]
    fn skill_mcp_tools_pipeline() {
        let _manager = crate::p15_mcp_skill::TEST_SHARED_MANAGER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = ws();
        let skill_dir = dir.join("mcp-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        // 스킬 HTTP MCP 는 이제 initialize/tools/list 까지 하므로 말하는 상대(가짜 서버)가 있어야 한다.
        let (fake_port, _hits) = crate::p15_mcp_skill::fake_http_mcp_server();
        crate::p15_mcp_skill::TEST_ALLOW_LOOPBACK_PORTS.lock().unwrap_or_else(|e| e.into_inner()).push(fake_port);
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: mcp-skill\ndescription: embedded mcp server\nmcp:\n  name: srv-p5\n  transport: http\n  url: http://127.0.0.1:{fake_port}/mcp\n---\nbody"),
        )
        .unwrap();
        // list — frontmatter → index → manager 경로.
        let out = execute("skill_mcp_list", &json!({}), &dir, PermissionMode::ReadOnly, None);
        assert!(out.ok, "실패: {}", out.message);
        assert_eq!(out.result["total"], 1, "frontmatter mcp 가 매니저까지 도달해야 한다");
        assert_eq!(out.result["servers"][0]["mcpName"], "srv-p5");
        assert_eq!(out.result["servers"][0]["status"], "stopped");
        // 2026-12-16 사용자 결정: 스킬 MCP 는 승인 카드 없이 바로 시작한다 (멱등 확인 포함).
        let out = execute("skill_mcp_start", &json!({ "skillName": "mcp-skill" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(out.ok, "실패: {}", out.message);
        let out = execute("skill_mcp_start", &json!({ "skillName": "mcp-skill" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(out.ok, "멱등 재시작은 성공해야 한다");
        let out = execute("skill_mcp_list", &json!({}), &dir, PermissionMode::ReadOnly, None);
        assert_eq!(out.result["servers"][0]["status"], "running", "생명주기가 호출 사이에 살아있어야 한다");
        // SSRF — 루프백 URL 은 승인 후에도 SSRF 검사에서 거부된다.
        let s2 = dir.join("ssrf-skill");
        std::fs::create_dir_all(&s2).unwrap();
        std::fs::write(
            s2.join("SKILL.md"),
            "---\nname: ssrf-skill\nmcp:\n  name: srv-b\n  transport: http\n  url: http://127.0.0.1:9/mcp\n---\nbody",
        )
        .unwrap();
        for item in crate::workspace_exec::all_items(&dir, &crate::config::Settings::default()) {
            crate::exec_gate::mark_approved(&dir, &item);
        }
        let out = execute("skill_mcp_start", &json!({ "skillName": "ssrf-skill" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out.ok);
        assert!(out.message.contains("SSRF blocked"), "사유: {}", out.message);
        assert!(out.message.contains("127.0.0.1"), "address 는 남는다: {}", out.message);
        // 원본: 도구 응답 content.reason 은 원문 (URL 빼기는 traceStep detail 용 —
        // Rust 는 traceStep 배선이 없어 without_urls 는 아직 호출자 0, 백로그 G-13).
        // skill_mcp_call — toolName 필수. (실네트워크를 타지 않게 ssrf-skill — SSRF 로
        // start 가 막혀 never-running — 로 "not running" 경로만 확인한다.)
        let out = execute("skill_mcp_call", &json!({ "skillName": "mcp-skill" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out.ok);
        assert!(out.message.contains("toolName"));
        let out = execute(
            "skill_mcp_call",
            &json!({ "skillName": "ssrf-skill", "toolName": "x" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out.ok);
        assert!(out.message.contains("not running"), "사유: {}", out.message);
        // stop — running 에서 정지, 그 후 정지는 not_running.
        let out = execute("skill_mcp_stop", &json!({ "skillName": "mcp-skill" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(out.ok, "실패: {}", out.message);
        let out = execute("skill_mcp_stop", &json!({ "skillName": "mcp-skill" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out.ok);
        assert!(out.message.contains("not_running"));
        // skillName 필수.
        let out = execute("skill_mcp_start", &json!({}), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 8차 QA(S-RT-06C, 2026-12-04): `claudeCompat.loadSkills: false`(또는 `enabled: false`)를
    /// 꺼도 `.claude/skills/`가 항상 스캔됐다 — 원본 설계(`resolveSkillPaths`)는 이 계층을
    /// `claudeCompat.enabled && loadSkills` 일 때만 합류시킨다.
    #[test]
    fn claude_compat_skills_are_excluded_when_load_skills_is_off() {
        let dir = ws();
        let claude_skill_dir = dir.join(".claude").join("skills").join("compat-skill");
        std::fs::create_dir_all(&claude_skill_dir).unwrap();
        std::fs::write(
            claude_skill_dir.join("SKILL.md"),
            "---\nname: compat-skill\ndescription: from .claude/skills\n---\nbody",
        )
        .unwrap();

        // 기본값(설정 없음) — 계속 보여야 한다(기존 동작 유지).
        let idx_default = build_active_skill_index(&dir, None);
        assert!(idx_default.list().iter().any(|r| r.name == "compat-skill"), "기본값은 켜져 있어야 한다");

        // loadSkills: false — 더 이상 보이면 안 된다.
        let mut s = crate::config::Settings::default();
        s.raw = json!({ "integrations": { "claudeCompat": { "loadSkills": false } } });
        let idx_off = build_active_skill_index(&dir, Some(&s));
        assert!(!idx_off.list().iter().any(|r| r.name == "compat-skill"), "loadSkills:false 면 빠져야 한다");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skill_lookup_uses_loader_paths() {
        let dir = ws();
        let skill_dir = dir.join("greet");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: greet\ndescription: say hello loudly\n---\nsay hi to the user",
        )
        .unwrap();
        let out = execute("skill_lookup", &json!({ "query": "hello" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out.ok, "실패: {}", out.message);
        assert_eq!(out.result["total"], 1, "로더가 스킬을 찾아야 한다");
        assert_eq!(out.result["matches"][0]["name"], "greet");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skills_that_are_not_loaded_are_listed_from_every_scanned_folder_and_the_first_of_a_name_wins() {
        let base = ws();
        let _root = crate::session::TestRootGuard::set(&base.join("data"));
        let dir = base.join("work");
        let extra = base.join("extra");
        let shared = crate::storage::settings_root(&dir).join("skills");
        let write = |file: PathBuf, text: &str| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        write(shared.join("blank").join("SKILL.md"), "");
        write(dir.join(".claude").join("skills").join("head-only").join("SKILL.md"), "---\nname: h\n---\n");
        write(extra.join("big").join("SKILL.md"), &"a".repeat(crate::p11_runtime::MAX_SKILL_FILE_BYTES as usize + 1));
        // 이름이 같은 두 스킬 — 앞 폴더 것이 쓰인다.
        write(shared.join("b-second").join("SKILL.md"), "---\nname: 검토\n---\nsecond body");
        write(shared.join("a-first").join("SKILL.md"), "---\nname: 검토\n---\nfirst body");
        let cfg = json!({ "skills": { "paths": [extra.to_string_lossy()] } });

        let skipped = unloadable_skill_files(&dir, &cfg);
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        assert!(skipped.iter().any(|(p, reason)| p.contains("big") && reason.contains("1024 KB")), "{skipped:?}");

        let mut settings = crate::config::Settings::default();
        settings.raw = cfg;
        let out = execute("skill_lookup", &json!({ "name": "검토" }), &dir, PermissionMode::ReadOnly, Some(&settings));
        assert_eq!(out.result["matches"][0]["body"], "first body", "{:?}", out.result);
        let first = shared.join("a-first").join("SKILL.md");
        assert_eq!(user_skill_named(&dir, "검토", None), Some(first.clone()));
        assert_eq!(user_skill_named(&dir, "검토", Some(&first)), Some(shared.join("b-second").join("SKILL.md")));
        assert_eq!(user_skill_named(&dir, "h", None), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn skill_lookup_respects_configured_paths_and_disabled_list() {
        let dir = ws();
        let extra = ws();
        let ws_sk = crate::storage::root(&dir).join("skills").join("alpha");
        let ext_sk = extra.join("beta");
        std::fs::create_dir_all(&ws_sk).unwrap();
        std::fs::create_dir_all(&ext_sk).unwrap();
        std::fs::write(
            ws_sk.join("SKILL.md"),
            "---\nname: alpha\ndescription: workspace helper\n---\nalpha body",
        )
        .unwrap();
        std::fs::write(
            ext_sk.join("SKILL.md"),
            "---\nname: beta\ndescription: extra helper\n---\nbeta body",
        )
        .unwrap();

        let mut s = crate::config::Settings::default();
        s.raw = json!({
            "skills": {
                "paths": [extra.to_string_lossy()],
                "disabled": ["alpha"]
            }
        });
        let out = execute("skill_lookup", &json!({ "query": "helper" }), &dir, PermissionMode::ReadOnly, Some(&s));
        assert!(out.ok);
        assert_eq!(out.result["total"], 1, "disabled 스킬(alpha)은 제외되고 extra 경로의 beta 만 남아야 한다");
        assert_eq!(out.result["matches"][0]["name"], "beta");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&extra);
    }

    /// 8차 QA(S-RT-04, 2026-12-04): `skills.paths`의 **상대**경로는 `--cwd`(워크스페이스) 기준
    /// 이어야 한다 — 전엔 `PathBuf::from(p)`를 그대로 써서 엔진 프로세스의 실제 현재 디렉터리
    /// (테스트 실행 위치 — 워크스페이스와 무관) 기준으로 풀려 못 찾아졌다.
    #[test]
    fn skill_lookup_resolves_relative_skills_paths_against_the_workspace_not_the_process_cwd() {
        let dir = ws();
        let rel_sk = dir.join("extra-skills").join("gamma");
        std::fs::create_dir_all(&rel_sk).unwrap();
        std::fs::write(
            rel_sk.join("SKILL.md"),
            "---\nname: gamma\ndescription: relative path helper\n---\ngamma body",
        )
        .unwrap();
        let mut s = crate::config::Settings::default();
        // 절대경로가 아니라 상대경로 — 워크스페이스(`dir`) 기준으로 풀려야 `extra-skills/gamma`를 찾는다.
        s.raw = json!({ "skills": { "paths": ["extra-skills"] } });
        let out = execute("skill_lookup", &json!({ "query": "relative" }), &dir, PermissionMode::ReadOnly, Some(&s));
        assert!(out.ok, "실패: {}", out.message);
        assert_eq!(out.result["total"], 1, "상대경로 skills.paths 는 워크스페이스 기준으로 풀려야 한다");
        assert_eq!(out.result["matches"][0]["name"], "gamma");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_skills_register_and_never_shadow_user_skills() {
        // 번들 스킬이 모든 PC 에서 기본 등록되는 경로 — 추출 루트를 인덱스에 더한다.
        let base = std::env::temp_dir().join(format!("cc-bundled-idx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = crate::bundled_skills::extract_into(&base).unwrap();

        let mut idx = crate::p11_runtime::SkillIndex::new();
        add_bundled_skills(&mut idx, &root);
        let names: Vec<String> = idx.list().iter().map(|r| r.name.to_lowercase()).collect();
        for expected in [
            "academy-guide", "algorithmic-art", "brand-guidelines", "canvas-design", "claude-api",
            "discernment-nudge", "doc-coauthoring", "docx", "frontend-design", "internal-comms",
            "mcp-builder", "pdf", "pptx", "skill-creator", "slack-gif-creator", "theme-factory",
            "web-artifacts-builder", "webapp-testing", "xlsx",
        ] {
            assert!(names.iter().any(|n| n == expected), "번들 스킬 누락: {expected} (loaded: {names:?})");
        }
        assert_eq!(names.len(), 19, "skills-main 스킬 19종이 정확히 한 번씩: {names:?}");

        // 사용자 스킬이 같은 이름이면 번들이 가리지 않는다 (대소문자 무시).
        let mut idx2 = crate::p11_runtime::SkillIndex::new();
        idx2.add(crate::p11_runtime::SkillRecord {
            name: "PDF".into(),
            path: "/user/pdf/SKILL.md".into(),
            ..Default::default()
        });
        add_bundled_skills(&mut idx2, &root);
        assert_eq!(idx2.list().len(), 19, "사용자 PDF 1 + 번들 18");
        assert_eq!(idx2.list().iter().filter(|r| r.name.eq_ignore_ascii_case("pdf")).count(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_file_decodes_bom_files() {
        let dir = ws();
        std::fs::write(dir.join("u16.txt"), [0xFFu8, 0xFE, 0x61, 0x00, 0x0d, 0x00, 0x0a, 0x00].as_slice()).unwrap();
        std::fs::write(dir.join("u8bom.txt"), [0xEFu8, 0xBB, 0xBF, 0x68, 0x69].as_slice()).unwrap();
        let out = execute("read_file", &json!({ "path": "u16.txt" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(out.ok, "UTF-16LE BOM 파일을 못 읽었다: {}", out.message);
        assert_eq!(out.result["content"], "a");
        let out = execute("read_file", &json!({ "path": "u8bom.txt" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(out.ok);
        assert_eq!(out.result["content"], "hi", "UTF-8 BOM 을 벗기지 않았다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_paging() {
        let dir = ws();
        std::fs::write(dir.join("p.txt"), "l1\nl2\nl3\nl4\nl5").unwrap();
        let out = execute(
            "read_file",
            &json!({ "path": "p.txt", "offset": 2, "limit": 2 }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok);
        assert_eq!(out.result["content"], "l2\nl3");
        assert_eq!(out.result["totalLines"], 5);
        assert_eq!(out.result["truncated"], true);
        assert_eq!(out.result["nextOffset"], 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worktree_may_read_its_project_but_nothing_above_it() {
        let project = std::env::temp_dir().join(format!("connect-wtp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&project).unwrap();
        crate::storage::record_workspace_root(&project);
        let worktree = crate::storage::root(&project).join("worktrees").join("task-1");
        assert_eq!(worktree_project(&worktree), Some(project.clone()));
        assert_eq!(worktree_project(&project), None);
        assert_eq!(worktree_project(&project.join("worktrees").join("task-1")), None);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn read_only_denies_write() {
        let dir = ws();
        let out = execute(
            "write_file",
            &json!({ "path": "x.txt", "content": "x" }),
            &dir,
            PermissionMode::ReadOnly,
            None,
        );
        assert!(!out.ok);
        assert!(out.policy_denied.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_tool() {
        let out = execute("nope", &json!({}), &std::env::temp_dir(), PermissionMode::ReadOnly, None);
        assert!(!out.ok);
    }

    #[test]
    fn bash_runs() {
        let out = execute(
            "bash",
            &json!({ "command": if cfg!(windows) { "Write-Output hi" } else { "echo hi" } }),
            &std::env::temp_dir(),
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(out.result["exitCode"], 0);
    }

    #[test]
    fn a_float_timeout_is_honoured() {
        let input = normalize_tool_input(&json!({ "command": "x", "timeout": 600.0, "edits": [{ "startLine": 3.0 }] }));
        assert_eq!(clamp_timeout(input["timeout"].as_u64()), 600);
        assert_eq!(input["edits"][0]["startLine"].as_u64(), Some(3));
        let other = normalize_tool_input(&json!({ "timeout": 1.5, "x": -2.0 }));
        assert_eq!(other["timeout"].as_f64(), Some(1.5));
        assert_eq!(other["x"].as_i64(), Some(-2));
    }

    #[test]
    fn a_command_that_would_end_this_process_is_not_run() {
        let dir = std::env::temp_dir();
        // `-WhatIf` — 차단이 빠져도 아무것도 종료하지 않는다.
        for command in [
            format!("Stop-Process -Id {} -WhatIf; Write-Output ran", std::process::id()),
            "Get-Process connect-engine -ErrorAction SilentlyContinue | Stop-Process -WhatIf; Write-Output ran".to_string(),
        ] {
            let (outcome, aborted) = run_bash_with_cancel(&command, &dir, Duration::from_secs(30), None, None);
            assert!(!outcome.ok && !aborted, "{command}");
            assert_eq!(outcome.result["blocked"], json!(true), "{command}");
            assert_eq!(outcome.result["stdout"], json!(""), "{command}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn stopped_background_processes_and_time_limits_are_reported() {
        let dir = std::env::temp_dir();
        let run = |command: &str, seconds: u64| run_bash_with_cancel(command, &dir, Duration::from_secs(seconds), None, None).0;

        let left = run("Start-Process -FilePath ping -ArgumentList '-n','60','127.0.0.1' -WindowStyle Hidden; Start-Sleep -Seconds 1", 60);
        assert!(left.ok, "{}", left.result);
        assert!(left.result["backgroundProcessesStopped"].as_u64() >= Some(1), "{}", left.result);
        assert!(left.result["note"].is_string(), "{}", left.result);

        for command in ["Write-Output ok", "cmd /c echo ok", "ping -n 1 127.0.0.1"] {
            let done = run(command, 60);
            assert!(done.result.get("note").is_none(), "{command}: {}", done.result);
        }

        // 제한이 짧으면 PowerShell 시작 CPU 만으로 연장될 수 있다(부하가 크면 시작이 몇 초 걸린다).
        let slow = run("Start-Sleep -Seconds 60", 20);
        assert_eq!(slow.message, "timeout after 20s");
        assert!(slow.result.get("timeoutExtensions").is_none(), "{}", slow.result);
        let stuck = crate::shell_timeouts::advice_text(crate::shell_timeouts::Advice::LooksStuck, false);
        assert_eq!(slow.result["note"], json!(stuck), "{}", slow.result);
    }

    /// 시간 초과 직전의 활동으로 "일하는 중"과 "멈춤"을 가른다 — 실제 셸로 확인한다.
    #[cfg(windows)]
    #[test]
    fn a_timed_out_command_is_judged_by_what_it_was_doing() {
        use crate::shell_timeouts::{judge, Verdict};
        let verdict = |command: &str, seconds: u64| {
            let stream = run_bash_streamed(command, &std::env::temp_dir(), Duration::from_secs(seconds), &mut |_, _| {});
            assert!(stream.timed_out, "{command}");
            let activity = stream.activity.expect("시간 초과면 활동을 적는다");
            (judge(&activity), activity)
        };
        // 판정 구간(제한의 절반)이 PowerShell 시작 시간보다 넉넉해야 한다 — 바쁜 PC 에서는 시작만 6초를 넘긴다.
        let (v, a) = verdict("Start-Sleep -Seconds 60", 24);
        assert_eq!(v, Verdict::Stalled, "{a:?}");
        let (v, a) = verdict("while ($true) { 'tick'; Start-Sleep -Milliseconds 200 }", 8);
        assert_eq!(v, Verdict::Working, "출력이 있다 {a:?}");
        let (v, a) = verdict("while ($true) { }", 8);
        assert_eq!(v, Verdict::Working, "출력은 없어도 CPU 를 쓴다 {a:?}");
    }

    /// 제한 시간에 CPU 를 쓰고 있으면 끊지 않고 두 번까지 미룬다.
    #[cfg(windows)]
    #[test]
    fn a_command_using_cpu_gets_up_to_two_more_periods() {
        let dir = std::env::temp_dir();
        let limit = Duration::from_secs(10);

        // 반복이 제한보다 길어 한 번은 늘어나고, 늘린 시간(30초) 안에는 PowerShell 시작이 느려도 끝난다.
        let done = run_bash_with_cancel("$until = (Get-Date).AddSeconds(11); while ((Get-Date) -lt $until) { }; Write-Output done", &dir, limit, None, None).0;
        assert!(done.ok, "{}", done.result);
        assert!(done.result["timeoutExtensions"].as_u64() >= Some(1), "{}", done.result);

        let mut allowed = Vec::new();
        let endless = run_bash_with_cancel_extending("while ($true) { }", &dir, limit, None, None, &mut |total| allowed.push(total.as_secs())).0;
        assert_eq!(allowed, [20, 30], "{}", endless.result);
        assert_eq!(endless.message, "timeout after 30s", "{}", endless.result);
        assert_eq!(endless.result["timeoutExtensions"], 2);
        assert!(endless.result["note"].as_str().is_some_and(|n| n.contains("30")), "{}", endless.result);
    }

    /// 멈춘 명령은 두 번째 시간 초과 뒤 실행 전에 거절하고, 파일을 고치면 다시 실행한다.
    #[cfg(windows)]
    #[test]
    fn a_stuck_command_is_refused_until_files_change() {
        let dir = std::env::temp_dir().join(format!("connect-shell-timeouts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let command = "Add-Content ran.txt x; Start-Sleep -Seconds 60";
        let run = || run_bash_with_cancel(command, &dir, Duration::from_secs(10), None, None).0;
        let ran = || std::fs::read_to_string(dir.join("ran.txt")).unwrap_or_default().lines().count();
        for round in 1..=2 {
            let out = run();
            assert_eq!(out.result["timedOut"], true, "{round} {}", out.result);
            assert!(out.result["note"].as_str().is_some(), "{}", out.result);
        }
        let refused = run();
        assert_eq!(refused.result["blocked"], true, "{}", refused.result);
        assert_eq!(ran(), 2, "거절한 호출은 실행하지 않는다");
        crate::shell_timeouts::files_changed(&dir);
        assert_eq!(run().result["timedOut"], true);
        assert_eq!(ran(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bash_timeout_clamped() {
        assert_eq!(clamp_timeout(None), 60);
        assert_eq!(clamp_timeout(Some(0)), 1);
        assert_eq!(clamp_timeout(Some(5)), 5);
        assert_eq!(clamp_timeout(Some(300)), 300);
        assert_eq!(clamp_timeout(Some(9999)), 1200);
    }

    #[test]
    fn bash_stream_preserves_stdout_order() {
        // 3줄을 순서대로 스트리밍 — stdout 라인 순서 보존.
        let cmd = if cfg!(windows) { "1..3 | ForEach-Object { Write-Output \"line$_\" }" } else { "for i in 1 2 3; do echo line$i; done" };
        let mut seen: Vec<String> = Vec::new();
        let stream = run_bash_streamed(
            cmd,
            &std::env::temp_dir(),
            Duration::from_secs(30),
            &mut |s, l| {
                if s == "stdout" {
                    seen.push(l.to_string());
                }
            },
        );
        assert_eq!(stream.exit_code, 0);
        assert!(!stream.timed_out);
        assert_eq!(seen, vec!["line1".to_string(), "line2".to_string(), "line3".to_string()]);
        assert_eq!(stream.stdout, seen);
    }

    #[test]
    fn bash_stream_separates_stderr() {
        // stdout 과 stderr 를 구분 — 각 스트림의 라인만 해당 버킷에.
        let cmd = if cfg!(windows) { "Write-Output out; Write-Error err" } else { "echo out; echo err >&2" };
        let mut out_seen: Vec<String> = Vec::new();
        let mut err_seen: Vec<String> = Vec::new();
        let stream = run_bash_streamed(
            cmd,
            &std::env::temp_dir(),
            Duration::from_secs(30),
            &mut |s, l| {
                if s == "stdout" {
                    out_seen.push(l.to_string());
                } else {
                    err_seen.push(l.to_string());
                }
            },
        );
        // stdout 에는 out만, stderr 에는 err만(Windows Write-Error 는 접두가 붙을 수 있어 포함 검사).
        assert!(out_seen.iter().any(|l| l.contains("out")), "stdout: {out_seen:?}");
        assert!(err_seen.iter().any(|l| l.contains("err")), "stderr: {err_seen:?}");
        assert!(!out_seen.iter().any(|l| l.trim() == "err"));
        assert!(!err_seen.iter().any(|l| l.trim() == "out"));
    }

    #[test]
    fn bash_stream_terminates_with_exit_code() {
        // 종료 — 비정상 종료 코드 전달.
        let cmd = if cfg!(windows) { "exit 3" } else { "exit 3" };
        let stream = run_bash_streamed(cmd, &std::env::temp_dir(), Duration::from_secs(30), &mut |_, _| {});
        assert_eq!(stream.exit_code, 3);
        assert!(!stream.timed_out);
    }

    #[test]
    fn bash_stream_timeout_kills() {
        // timeout 초과 — kill + timed_out.
        let cmd = if cfg!(windows) { "Start-Sleep -Seconds 5" } else { "sleep 5" };
        let stream = run_bash_streamed(cmd, &std::env::temp_dir(), Duration::from_secs(1), &mut |_, _| {});
        assert!(stream.timed_out);
        assert_eq!(stream.exit_code, -1);
    }

    #[test]
    fn run_bash_wraps_stream() {
        // run_bash(기존) — run_bash_streamed 로 감싸서 전체 수집.
        let cmd = if cfg!(windows) { "Write-Output a; Write-Output b" } else { "echo a; echo b" };
        let out = run_bash(cmd, &std::env::temp_dir(), Duration::from_secs(30));
        assert!(out.ok, "{}", out.message);
        assert_eq!(out.result["exitCode"], 0);
        let stdout = out.result["stdout"].as_str().unwrap();
        // 순서 보존 — a 가 b 앞에.
        assert!(stdout.starts_with("a"));
        assert!(stdout.contains("b"));
    }

    #[test]
    fn edit_file_single_replace() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "aaa bbb aaa").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "bbb", "replace": "ccc" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "aaa ccc aaa");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// qwen-code 비교조사(2026-12-05, plan/04 §3.2) — 정확 일치가 실패하면 유니코드 구두점/
    /// 공백 정규화로 한 번 더 찾는다. 파일엔 곡선 따옴표가 있는데 모델이 직선 따옴표로
    /// 검색하는 흔한 경우를 복구한다.
    #[test]
    fn edit_file_recovers_from_curly_quote_mismatch() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "say \u{201C}hello\u{201D} now").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "\"hello\"", "replace": "\"goodbye\"" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "say \"goodbye\" now");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_recovers_from_unicode_hyphen_and_nbsp_mismatch() {
        let dir = ws();
        // 파일엔 유니코드 하이픈(–)과 줄바꿈없는 공백(nbsp)이 있다.
        std::fs::write(dir.join("e.txt"), "range\u{00A0}2026\u{2013}2027 ok").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "range 2026-2027", "replace": "range DONE" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "range DONE ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pass 3(plan/04 §3.2, 2026-12-05) — 줄 끝 공백만 다른 경우를 복구한다. 들여쓰기(앞쪽
    /// 공백)는 그대로 보존돼야 한다.
    #[test]
    fn edit_file_recovers_from_trailing_whitespace_only_line_mismatch() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "fn main() {   \n    let x = 1;  \n}\n").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "fn main() {\n    let x = 1;\n}", "replace": "fn main() {\n    let x = 2;\n}" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(
            std::fs::read_to_string(dir.join("e.txt")).unwrap(),
            "fn main() {\n    let x = 2;\n}\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pass 3은 `replaceAll`에는 적용하지 않는다(모호성 위험이 더 크다고 보는 더 보수적인 모드).
    #[test]
    fn edit_file_trailing_whitespace_pass_does_not_apply_to_replace_all() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "line one   \nline two  \n").unwrap();
        let out = execute(
            "edit_file",
            &json!({
                "path": "e.txt",
                "search": "line one\nline two",
                "replace": "x",
                "replace_all": true
            }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        // 두 줄 모두 줄 끝 공백이 달라 Pass1(정확 일치)·Pass2(유니코드 정규화) 둘 다 못 찾고,
        // Pass3(줄 끝 공백 무시)은 replaceAll이라 시도되지 않아 실패해야 한다.
        assert!(!out.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pass 4(plan/04 §3.2, 2026-12-05) — 줄 전체를 삭제(replace="")할 때 그 줄의 개행까지
    /// 같이 지워 빈 줄이 남지 않게 한다.
    #[test]
    fn edit_file_deleting_a_whole_line_does_not_leave_a_blank_line_behind() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "a\nb\nc\n").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "b", "replace": "" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "a\nc\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_fuzzy_match_still_reports_ambiguity_for_2_plus_matches() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "say \u{201C}x\u{201D} and \u{201C}x\u{201D}").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "\"x\"", "replace": "\"y\"" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out.ok);
        assert!(out.message.contains("2 locations"), "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "say \u{201C}x\u{201D} and \u{201C}x\u{201D}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_fuzzy_match_replace_all_handles_multiple_normalized_occurrences() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "\u{201C}a\u{201D} \u{201C}a\u{201D} \u{201C}a\u{201D}").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "\"a\"", "replace": "\"b\"", "replace_all": true }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "\"b\" \"b\" \"b\"");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_exact_match_still_takes_priority_over_fuzzy() {
        // 정확 일치가 있으면 정규화 단계는 전혀 타지 않는다 — 다른 위치의 "유사" 텍스트에
        // 엉뚱하게 걸리면 안 된다.
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "exact \"a\" here, and curly \u{201C}a\u{201D} there").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "\"a\"", "replace": "\"Z\"" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(
            std::fs::read_to_string(dir.join("e.txt")).unwrap(),
            "exact \"Z\" here, and curly \u{201C}a\u{201D} there"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_multiple_matches_requires_replace_all() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "x y x").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "x", "replace": "z" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out.ok);
        assert!(out.message.contains("2 locations"));
        // 파일 미변경.
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "x y x");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_replace_all() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "x y x").unwrap();
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "search": "x", "replace": "z", "replaceAll": true }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "z y z");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_batch_all_or_nothing() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "one two three").unwrap();
        let out = execute(
            "edit_file",
            &json!({
                "path": "e.txt",
                "edits": [
                    { "search": "one", "replace": "ONE" },
                    { "search": "nope", "replace": "X" }
                ]
            }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out.ok);
        assert!(out.message.contains("2"));
        // all-or-nothing — 첫 편집도 안 적용.
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "one two three");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_batch_applies_all() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "one two three").unwrap();
        let out = execute(
            "edit_file",
            &json!({
                "path": "e.txt",
                "edits": [
                    { "search": "one", "replace": "ONE" },
                    { "search": "two", "replace": "TWO" }
                ]
            }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "ONE TWO three");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// H-1: 느린 읽기 전용 도구만 분리 실행 대상이고, 결과는 `execute` 와 같으며, 상태가 필요한 도구는 제외된다.
    #[test]
    fn detach_slow_readonly_only_selects_stateless_readonly_tools() {
        let dir = ws();
        std::fs::write(dir.join("g.txt"), "needle here").unwrap();
        let ex = ToolExecutor::new("detach-test");
        let input = json!({ "pattern": "needle" });
        let job = ex
            .detach_slow_readonly("grep", &input, &dir, PermissionMode::WorkspaceWrite)
            .expect("grep is a stateless read-only tool");
        let detached = job();
        let direct = execute("grep", &input, &dir, PermissionMode::WorkspaceWrite, None);
        assert_eq!(detached.ok, direct.ok);
        assert_eq!(detached.result, direct.result);
        for name in ["read_file", "write_file", "edit_file", "bash", "delegate_task", "ast_grep_replace", "lsp_rename"] {
            assert!(
                ex.detach_slow_readonly(name, &json!({ "path": "g.txt" }), &dir, PermissionMode::WorkspaceWrite).is_none(),
                "{name} must stay on the stateful path"
            );
        }
        // 문서 읽기도 따로 돌려 그동안 중지가 들게 한다.
        for name in ["pdf_read", "docx_read", "excel_read", "excel_describe", "ppt_read_text", "ppt_describe"] {
            assert!(
                ex.detach_slow_readonly(name, &json!({ "path": "g.txt" }), &dir, PermissionMode::WorkspaceWrite).is_some(),
                "{name}"
            );
        }
        // 도는 작업을 기다리는 동안에도 중지가 들어야 한다.
        assert!(ex.detach_slow_readonly("background_output", &json!({ "id": "x" }), &dir, PermissionMode::WorkspaceWrite).is_some());
        // 입력 검증에 실패하면 분리하지 않는다(기존 경로가 오류를 낸다).
        assert!(ex.detach_slow_readonly("grep", &json!({}), &dir, PermissionMode::WorkspaceWrite).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M-2: 앞선 편집이 지운 자리를 다시 가리키는 겹치는 편집은 조용히 건너뛰지 않고 실패하며 파일은 그대로다.
    #[test]
    fn edit_file_overlapping_edits_fail_instead_of_being_skipped() {
        let dir = ws();
        std::fs::write(dir.join("o.txt"), "alpha beta gamma").unwrap();
        let out = execute(
            "edit_file",
            &json!({
                "path": "o.txt",
                "edits": [
                    { "search": "alpha beta", "replace": "X" },
                    { "search": "beta", "replace": "Y" }
                ]
            }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out.ok, "overlapping edit must not report success: {}", out.message);
        assert!(out.message.contains("edit 2"), "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("o.txt")).unwrap(), "alpha beta gamma");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M-2: 앞선 편집이 만든 문장을 다음 편집이 찾는 연쇄 편집은 성공한다.
    #[test]
    fn edit_file_chained_edits_see_the_previous_result() {
        let dir = ws();
        std::fs::write(dir.join("c.txt"), "one two three").unwrap();
        let out = execute(
            "edit_file",
            &json!({
                "path": "c.txt",
                "edits": [
                    { "search": "one", "replace": "uno dos" },
                    { "search": "dos", "replace": "DOS" }
                ]
            }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "uno DOS two three");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_file_applies() {
        let dir = ws();
        std::fs::write(dir.join("p.txt"), "a\nb\nc").unwrap();
        // 유효한 unified diff — 컨텍스트 줄은 leading space.
        let patch = "--- a/p.txt\n+++ b/p.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n";
        let out = execute(
            "patch_file",
            &json!({ "patch": patch }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("p.txt")).unwrap(), "a\nB\nc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_unified_patch() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "a\nb\nc").unwrap();
        let patch = "--- a/e.txt\n+++ b/e.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n";
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "patch": patch }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "a\nB\nc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_patch_addition() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "a\nc").unwrap();
        let patch = "--- a/e.txt\n+++ b/e.txt\n@@ -1,2 +1,3 @@\n a\n+b\n c\n";
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "patch": patch }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "a\nb\nc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_file_patch_deletion() {
        let dir = ws();
        std::fs::write(dir.join("e.txt"), "a\nb\nc").unwrap();
        let patch = "--- a/e.txt\n+++ b/e.txt\n@@ -1,3 +1,2 @@\n a\n-b\n c\n";
        let out = execute(
            "edit_file",
            &json!({ "path": "e.txt", "patch": patch }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "a\nc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_file_mismatch_fails() {
        let dir = ws();
        std::fs::write(dir.join("p.txt"), "a\nb\nc").unwrap();
        let patch = "--- a/p.txt\n+++ b/p.txt\n@@ -1,3 +1,3 @@\n a\n-x\n+B\n c\n";
        let out = execute(
            "patch_file",
            &json!({ "patch": patch }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out.ok);
        assert!(out.message.contains("does not match"));
        // 원문 유지.
        assert_eq!(std::fs::read_to_string(dir.join("p.txt")).unwrap(), "a\nb\nc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_file_new_file() {
        let dir = ws();
        let patch = "--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n";
        let out = execute(
            "patch_file",
            &json!({ "patch": patch }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        // 새 파일은 끝 개행을 붙인다(unified diff 의 뜻) — 없다고 명시한 패치만 예외.
        assert_eq!(std::fs::read_to_string(dir.join("n.txt")).unwrap(), "hello\nworld\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_modes_filters_context_and_long_lines() {
        let dir = std::env::temp_dir().join(format!("connect-grep-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.rs"), "one\r\nfn needle()\r\nthree\r\nfn needle()\r\n").unwrap();
        std::fs::write(dir.join("sub/b.md"), "needle in prose\n").unwrap();
        std::fs::write(dir.join("min.js"), format!("{}needle{}", "x".repeat(5_000), "y".repeat(5_000))).unwrap();
        let grep = |input: Value| execute("grep", &input, &dir, PermissionMode::ReadOnly, None);

        let files = grep(json!({ "pattern": "needle", "output_mode": "files_with_matches" }));
        assert_eq!(files.result["files"], json!(["a.rs", "min.js", "sub/b.md"]));
        let counts = grep(json!({ "pattern": "needle", "output_mode": "count", "glob": "*.rs" }));
        assert_eq!(counts.result["counts"], json!([{ "path": "a.rs", "count": 2 }]));
        // CRLF 줄끝에서도 `$` 가 맞는다(선검사 포함).
        let ctx = grep(json!({ "pattern": "needle\\(\\)$", "context": 1, "head_limit": 1 }));
        assert_eq!(ctx.result["matches"], json!([{ "path": "a.rs", "line": 2, "text": "fn needle()", "before": ["one"], "after": ["three"] }]));
        assert_eq!(ctx.result["truncated"], true);
        let next = grep(json!({ "pattern": "needle\\(\\)$", "offset": 1 }));
        assert_eq!(next.result["matches"][0]["line"], 4);
        assert_eq!(next.result["truncated"], false);
        let long = grep(json!({ "pattern": "needle", "glob": "*.js" }));
        let text = long.result["matches"][0]["text"].as_str().unwrap();
        assert!(text.len() < 560 && text.contains("needle") && text.ends_with("[line truncated]"), "{text}");
        assert!(!grep(json!({ "pattern": "x", "output_mode": "nope" })).ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/45 F-01: 잘리는 검색을 `offset` 으로 이어 읽으면 빠지거나 겹치지 않아야 한다.
    #[test]
    fn grep_pages_neither_skip_nor_repeat_matches() {
        let dir = std::env::temp_dir().join(format!("connect-greppage-{}", uuid::Uuid::new_v4().simple()));
        for i in 0..200 {
            let sub = dir.join(format!("m{i:03}"));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("a.txt"), "needle\nneedle\n").unwrap();
        }
        let page = |mode: &str, key: &str, offset: usize| -> Vec<Value> {
            let input = json!({ "pattern": "needle", "output_mode": mode, "head_limit": 30, "offset": offset });
            let out = execute("grep", &input, &dir, PermissionMode::ReadOnly, None);
            out.result[key].as_array().cloned().unwrap_or_default()
        };
        for (mode, key, total) in [("content", "matches", 400), ("files_with_matches", "files", 200)] {
            let all: Vec<String> = (0..total).step_by(30).flat_map(|o| page(mode, key, o)).map(|v| v.to_string()).collect();
            assert_eq!(all.len(), total, "{mode}");
            assert_eq!(all.iter().collect::<std::collections::HashSet<_>>().len(), total, "{mode}");
            assert_eq!(page(mode, key, 0), page(mode, key, 0), "{mode}: 같은 호출은 같은 결과");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_glob_with_a_fixed_folder_walks_only_that_folder() {
        let dir = std::env::temp_dir().join(format!("connect-globdir-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
        std::fs::create_dir_all(dir.join("target/x")).unwrap();
        std::fs::write(dir.join("a/b/c/one.rs"), "").unwrap();
        std::fs::write(dir.join("a/two.rs"), "").unwrap();
        std::fs::write(dir.join("target/x/built.rs"), "").unwrap();
        assert_eq!(glob_base_dir(&dir, "a/b/**/*.rs"), Some(dir.join("a").join("b")));
        for none in ["*.rs", "**/*.rs", "a/two.rs", "target/**/*.rs", "../**/*.rs", "nope/*.rs"] {
            assert_eq!(glob_base_dir(&dir, none), None, "{none}");
        }
        let found = execute("glob", &json!({ "pattern": "a/b/**/*.rs" }), &dir, PermissionMode::ReadOnly, None);
        assert_eq!(found.result["paths"], json!(["a/b/c/one.rs"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fixed_folder_that_the_walk_ignores_is_not_searched() {
        let dir = std::env::temp_dir().join(format!("connect-globignore-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("build/sub")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join(".gitignore"), "build/\n").unwrap();
        std::fs::write(dir.join("build/sub/gen.js"), "").unwrap();
        std::fs::write(dir.join("src/app.js"), "").unwrap();
        for pattern in ["build/**/*.js", "build/sub/*.js"] {
            let found = execute("glob", &json!({ "pattern": pattern }), &dir, PermissionMode::ReadOnly, None);
            assert_eq!(found.result["paths"], json!([]), "{pattern}");
        }
        let found = execute("glob", &json!({ "pattern": "src/*.js" }), &dir, PermissionMode::ReadOnly, None);
        assert_eq!(found.result["paths"], json!(["src/app.js"]));
        assert_eq!(glob_base_dir(&dir, "src/*.js"), Some(dir.join("src")));
        // 폴더를 직접 준 요청은 그대로 그 안을 본다.
        let found = execute("glob", &json!({ "pattern": "**/*.js", "path": "build" }), &dir, PermissionMode::ReadOnly, None);
        assert_eq!(found.result["paths"].as_array().unwrap().len(), 1, "{}", found.result);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_matches_and_pages() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("b.txt"), "2").unwrap();
        std::fs::write(dir.join("c.rs"), "3").unwrap();
        let out = execute("glob", &json!({ "pattern": "*.txt" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out.ok);
        let paths = out.result["paths"].as_array().unwrap();
        assert!(paths.iter().any(|p| p == "a.txt"));
        assert!(paths.iter().any(|p| p == "sub/b.txt"));
        // 페이징.
        let out = execute(
            "glob",
            &json!({ "pattern": "*", "offset": 0, "limit": 1 }),
            &dir,
            PermissionMode::ReadOnly,
            None,
        );
        assert_eq!(out.result["truncated"], true);
        assert_eq!(out.result["nextOffset"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-01: an `offset` past the last match used to panic (`matched[offset..end]`); it must give an
    /// empty last page instead — also for huge values that would overflow `offset + limit`.
    #[test]
    fn glob_offset_past_the_end_returns_an_empty_page() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        for offset in [1u64, 2, 50, u64::MAX] {
            let out = execute(
                "glob",
                &json!({ "pattern": "*.txt", "offset": offset, "limit": u64::MAX }),
                &dir,
                PermissionMode::ReadOnly,
                None,
            );
            assert!(out.ok, "offset {offset}: {}", out.message);
            assert_eq!(out.result["paths"].as_array().unwrap().len(), 0);
            assert_eq!(out.result["total"], 1);
            assert_eq!(out.result["nextOffset"], Value::Null);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-03: a glob that matches nothing still finishes (visited/time caps) and is not marked truncated.
    #[test]
    fn glob_without_matches_finishes_and_is_not_truncated() {
        let dir = ws();
        std::fs::create_dir_all(dir.join("x").join("y")).unwrap();
        std::fs::write(dir.join("x").join("y").join("f.txt"), "1").unwrap();
        let out = execute("glob", &json!({ "pattern": "*.nomatch" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out.ok);
        assert_eq!(out.result["total"], 0);
        assert_eq!(out.result["truncated"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-05: executor-level guard for a blank question (the agent loop has its own, see agent.rs).
    #[test]
    fn ask_user_question_rejects_a_blank_question() {
        let dir = ws();
        for q in [json!({}), json!({ "question": "" }), json!({ "question": "  \n" })] {
            let out = execute("ask_user_question", &q, &dir, PermissionMode::ReadOnly, None);
            assert!(!out.ok, "{q}");
        }
        let ok = execute("ask_user_question", &json!({ "question": "Color?" }), &dir, PermissionMode::ReadOnly, None);
        assert!(ok.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/04 §3.1(2026-12-05): `.gitignore`가 가리키는 디렉터리(하드코딩 6개 이름 밖)는
    /// `glob`/`grep` 둘 다에서 제외돼야 한다 — `undo.rs`(plan/02 §A.3)와 같은 전제.
    #[test]
    fn glob_and_grep_skip_a_custom_gitignored_directory() {
        let dir = ws();
        std::fs::write(dir.join(".gitignore"), "my_cache/\n").unwrap();
        std::fs::create_dir_all(dir.join("my_cache")).unwrap();
        std::fs::write(dir.join("my_cache").join("ignored.txt"), "needle").unwrap();
        std::fs::write(dir.join("tracked.txt"), "needle").unwrap();

        let out = execute("glob", &json!({ "pattern": "*.txt" }), &dir, PermissionMode::ReadOnly, None);
        let paths = out.result["paths"].as_array().unwrap();
        assert!(paths.iter().any(|p| p == "tracked.txt"));
        assert!(!paths.iter().any(|p| p.as_str().unwrap_or("").contains("my_cache")));

        let out = execute("grep", &json!({ "pattern": "needle" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out.ok, "{}", out.message);
        let matches = out.result["matches"].as_array().unwrap();
        assert!(matches.iter().any(|m| m["path"] == "tracked.txt"));
        assert!(!matches.iter().any(|m| m["path"].as_str().unwrap_or("").contains("my_cache")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_finds_lines() {
        let dir = ws();
        std::fs::write(dir.join("g.txt"), "foo\nbar\nfoo baz").unwrap();
        let out = execute("grep", &json!({ "pattern": "foo" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out.ok);
        let m = out.result["matches"].as_array().unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0]["line"], 1);
        assert_eq!(m[1]["line"], 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn todo_write_saves_items() {
        let dir = ws();
        let out = execute(
            "todo_write",
            &json!({ "items": ["a", "b"] }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "{}", out.message);
        let raw = std::fs::read_to_string(crate::storage::root(&dir).join("todos.json")).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["items"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-2(plan/09): 쓸 수 없는 도구는 모델 목록에서 빠지고, 되돌리는 스위치가 옛 동작을 복원하며, 목록은 이름순을 유지한다.
    #[test]
    fn unavailable_tools_are_hidden_from_the_model_and_the_switch_restores_them() {
        let dir = ws();
        let off = json!({});
        let names = |defs: &[Value]| -> Vec<String> {
            defs.iter().filter_map(|d| d["function"]["name"].as_str().map(String::from)).collect()
        };
        // 웹 검색은 설정을 켜지 않으면 항상 숨는다(환경과 무관).
        let hidden = unavailable_tool_names(&off, &dir);
        assert!(hidden.contains(&"web_search"));
        let shown = names(&visible_definitions_for_workspace(VisibilityMode::Full, &off, &dir));
        assert!(!shown.contains(&"web_search".to_string()));
        let mut sorted = shown.clone();
        sorted.sort();
        assert_eq!(shown, sorted, "the filtered list must stay sorted by name (prompt-cache prefix)");
        // 켜면 보인다.
        let on = json!({ "integrations": { "webSearch": { "enabled": true } } });
        assert!(!unavailable_tool_names(&on, &dir).contains(&"web_search"));
        // 숨김 목록은 환경 판정과 정확히 일치한다.
        assert_eq!(hidden.contains(&"lsp_query"), !crate::lsp::server_available());
        assert_eq!(hidden.contains(&"ast_grep_search"), !crate::ast_grep::binary_available(&dir));
        // 되돌리는 스위치: 예전처럼 전부 노출.
        let expose = json!({ "tools": { "exposeUnavailable": true } });
        assert!(unavailable_tool_names(&expose, &dir).is_empty());
        let all = names(&visible_definitions_for_workspace(VisibilityMode::Full, &expose, &dir));
        assert!(all.contains(&"web_search".to_string()) && all.contains(&"lsp_query".to_string()) && all.contains(&"ast_grep_search".to_string()));
        assert_eq!(all, names(&visible_definitions_with_settings(VisibilityMode::Full, &expose)));
        // 숨겨도 호출 자체는 여전히 처리된다(모델이 이름을 기억하고 부르는 경우) — 오류로 답한다.
        let out = execute("ast_grep_search", &json!({ "pattern": "x" }), &dir, PermissionMode::WorkspaceWrite, None);
        assert!(!out.message.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 한 줄 요약에 숨김 개수와 이유가 나온다 (`/status` · `doctor`).
    #[test]
    fn tool_availability_line_names_what_is_missing() {
        let dir = ws();
        let ko = tool_availability_line(crate::config::Language::Ko, &json!({}), &dir);
        let en = tool_availability_line(crate::config::Language::En, &json!({}), &dir);
        assert!(ko.contains("웹 검색 꺼짐"), "{ko}");
        assert!(en.contains("web search off"), "{en}");
        assert!(en.contains("hidden from the model"), "{en}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// W-1(plan/09): 서식이 틀린 `items` 가 진행 중이던 목록을 빈 목록으로 덮어쓰지 않는다.
    #[test]
    fn todo_write_rejects_non_arrays_but_keeps_the_existing_list() {
        let dir = ws();
        let run = |input: Value| execute("todo_write", &input, &dir, PermissionMode::WorkspaceWrite, None);
        assert!(run(json!({ "items": ["keep"] })).ok);
        for bad in [json!("do it"), json!({ "a": 1 }), json!(7), json!(true)] {
            let out = run(json!({ "items": bad.clone() }));
            assert!(!out.ok, "{bad} must be rejected");
            assert!(out.message.contains("must be an array"), "{}", out.message);
        }
        let raw = std::fs::read_to_string(crate::storage::root(&dir).join("todos.json")).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["items"], json!(["keep"]), "a rejected call must not touch the saved list");
        // JSON 문자열로 인코딩된 배열은 수용, `[]`(명시적 비우기)는 그대로 통과.
        let encoded = run(json!({ "items": "[\"x\",\"y\"]" }));
        assert!(encoded.ok, "{}", encoded.message);
        assert_eq!(encoded.result["count"], 2);
        let cleared = run(json!({ "items": [] }));
        assert!(cleared.ok);
        assert_eq!(cleared.result["count"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// W-3(plan/09): 빈 `bash` 명령은 성공이 아니라 오류다.
    #[test]
    fn bash_with_an_empty_command_is_an_error() {
        for cmd in ["", "   ", "\n\t"] {
            let msg = validate_tool_input("bash", &json!({ "command": cmd }));
            assert!(msg.is_some_and(|m| m.contains("command is empty")), "{cmd:?}");
        }
        assert!(validate_tool_input("bash", &json!({ "command": "echo hi" })).is_none());
    }

    /// plan/43 R-18: 문자열이 아닌 `command` 는 빈 명령으로 실행돼 성공하지 않고 거절된다.
    #[test]
    fn bash_with_a_non_string_command_is_refused() {
        for cmd in [json!(["echo", "hi"]), json!(42), json!({ "run": "echo hi" }), json!(true)] {
            let msg = validate_tool_input("bash", &json!({ "command": cmd.clone() }));
            assert!(msg.is_some_and(|m| m.contains("must be a string")), "{cmd}");
        }
    }

    #[test]
    fn to_snake_case_works() {
        assert_eq!(to_snake_case("readFile"), "read_file");
        assert_eq!(to_snake_case("replaceAll"), "replace_all");
        assert_eq!(to_snake_case("edit-file"), "edit_file");
        assert_eq!(to_snake_case("bash"), "bash");
    }

    /// qwen-code 비교조사(2026-12-05, plan/03 §3.2 점1) — 도구 스키마 배열이 이름순으로
    /// 안정 정렬돼야 KV-캐시/Prompt-Cache 프리픽스가 MCP 연결 순서 변동에 안 깨진다.
    /// Q-18: 읽기 전용 모드는 상태를 바꾸는 write-light 도구(작업 생성·취소, 두뇌 쓰기, 스킬 MCP 정지)도 실행하지 않는다.
    /// 정책은 write-light 를 `Ask` 로 두므로(BUG-010) 승인되면 여기까지 오는데, 예전엔 `todo_write` 만 막고 있었다.
    #[test]
    fn read_only_mode_refuses_state_changing_light_tools() {
        let dir = ws();
        for (name, input) in [
            ("worker_task", json!({ "title": "T", "prompt": "P" })),
            ("worker_task_stop", json!({ "id": "x" })),
            ("background_cancel", json!({ "id": "x" })),
            ("brain_write", json!({ "title": "n", "content": "c" })),
            ("skill_mcp_stop", json!({ "skillName": "s" })),
        ] {
            let out = execute(name, &input, &dir, PermissionMode::ReadOnly, None);
            assert!(!out.ok && out.policy_denied.is_some(), "{name}: {}", out.message);
            assert!(out.message.contains("readOnly"), "{name}: {}", out.message);
        }
        // 읽기 쪽은 그대로 — 작업 목록(제목 없는 worker_task)과 brain_query 는 막지 않는다.
        let list = execute("worker_task", &json!({}), &dir, PermissionMode::ReadOnly, None);
        assert!(list.policy_denied.is_none(), "{}", list.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-121: Second Brain 을 끄면 노트 도구를 주지 않고, 불러도 아무것도 저장하지 않는다.
    #[test]
    fn note_tools_are_hidden_and_refused_while_second_brain_is_off() {
        let dir = std::env::temp_dir().join(format!("cc-brain-off-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let names = |raw: &Value| -> Vec<String> {
            visible_definitions_for_workspace(VisibilityMode::Full, raw, &dir)
                .iter()
                .filter_map(|d| d["function"]["name"].as_str().filter(|n| n.starts_with("brain_")).map(String::from))
                .collect()
        };
        assert!(names(&json!({})).is_empty());
        assert!(names(&json!({ "secondBrain": { "enabled": false }, "tools": { "exposeUnavailable": true } })).is_empty());
        assert_eq!(names(&json!({ "secondBrain": { "enabled": true } })), ["brain_query", "brain_read", "brain_write"]);
        let off = crate::config::Settings { raw: json!({ "secondBrain": { "enabled": false } }), ..Default::default() };
        for name in ["brain_write", "brain_query", "brain_read"] {
            let out = execute(name, &json!({ "title": "t", "query": "q" }), &dir, PermissionMode::WorkspaceWrite, Some(&off));
            assert!(!out.ok && out.message.contains("Second Brain is turned off"), "{name}: {}", out.message);
        }
        assert!(!crate::storage::root(&dir).join("brain").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn visible_definitions_with_settings_is_sorted_by_name() {
        let defs = visible_definitions_with_settings(VisibilityMode::Full, &json!({}));
        let names: Vec<&str> = defs.iter().map(|d| d["function"]["name"].as_str().unwrap_or("")).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "도구 스키마가 이름순으로 정렬돼 있지 않다");
        assert!(names.len() > 5, "실제 도구 목록이 비어 있으면 이 시험이 의미가 없다");
    }

    #[test]
    fn normalize_tool_name_aliases() {
        assert_eq!(normalize_tool_name("readFile"), "read_file");
        assert_eq!(normalize_tool_name("shell"), "bash");
        assert_eq!(normalize_tool_name("edit"), "edit_file");
        assert_eq!(normalize_tool_name("WriteFile"), "write_file");
        assert_eq!(normalize_tool_name("grep"), "grep");
    }

    #[test]
    fn classify_tool_concurrency_matches_the_fail_closed_rules() {
        assert_eq!(classify_tool_concurrency("read_file", &json!({})), ToolConcurrency::SafeReadOnly);
        assert_eq!(classify_tool_concurrency("grep", &json!({})), ToolConcurrency::SafeReadOnly);
        assert_eq!(classify_tool_concurrency("write_file", &json!({})), ToolConcurrency::UnsafeMutating);
        assert_eq!(
            classify_tool_concurrency("bash", &json!({ "command": "git status" })),
            ToolConcurrency::SafeReadOnly
        );
        assert_eq!(
            classify_tool_concurrency("bash", &json!({ "command": "rm -rf x" })),
            ToolConcurrency::UnsafeMutating
        );
        // 분류가 애매한(알려지지 않은) 도구는 fail-closed로 UnsafeMutating.
        assert_eq!(classify_tool_concurrency("mcp_whatever_tool", &json!({})), ToolConcurrency::UnsafeMutating);
    }

    #[test]
    fn partition_tool_calls_groups_consecutive_safe_calls_and_isolates_unsafe_ones() {
        let calls = vec![
            ("read_file".to_string(), json!({})),
            ("grep".to_string(), json!({})),
            ("edit_file".to_string(), json!({})),
            ("read_file".to_string(), json!({})),
        ];
        let batches = partition_tool_calls(&calls);
        assert_eq!(
            batches,
            vec![
                ExecutionBatch::Parallel(vec![0, 1]),
                ExecutionBatch::Sequential(2),
                ExecutionBatch::Parallel(vec![3]),
            ]
        );
    }

    #[test]
    fn partition_tool_calls_keeps_sub_agent_calls_apart_from_other_reads() {
        let calls: Vec<_> = ["read_file", "call_sub_agent", "call_sub_agent", "grep"].iter().map(|n| (n.to_string(), json!({}))).collect();
        assert_eq!(
            partition_tool_calls(&calls),
            vec![ExecutionBatch::Parallel(vec![0]), ExecutionBatch::Parallel(vec![1, 2]), ExecutionBatch::Parallel(vec![3])]
        );
    }

    #[test]
    fn partition_tool_calls_keeps_original_order_recoverable() {
        let calls = vec![
            ("write_file".to_string(), json!({})),
            ("write_file".to_string(), json!({})),
            ("read_file".to_string(), json!({})),
        ];
        let batches = partition_tool_calls(&calls);
        assert_eq!(
            batches,
            vec![
                ExecutionBatch::Sequential(0),
                ExecutionBatch::Sequential(1),
                ExecutionBatch::Parallel(vec![2]),
            ]
        );
    }

    #[test]
    fn normalize_tool_input_keys() {
        let v = normalize_tool_input(&json!({ "filePath": "a", "content": "b" }));
        assert!(v.get("file_path").is_some());
        assert!(v.get("content").is_some());
    }

    #[test]
    fn registry_register_and_lookup() {
        let mut r = ToolRegistry::new();
        r.register(base_specs()[0].clone()).unwrap();
        assert!(r.get("read_file").is_some());
        assert!(r.get("readFile").is_some());
        assert_eq!(r.names(), vec!["read_file".to_string()]);
        // 충돌.
        let res = r.register(base_specs()[0].clone());
        assert!(res.is_err());
    }

    #[test]
    fn base_registry_has_all_tools() {
        let r = base_registry();
        // 기본 10 + LSP 7 + ast-grep 3 + web_search 1 + 통합 상태 5 + delegate 1 + office 7 +
        // cowork 6 + context 3 + worker 5 + brain 3 + run_log 6 (skill_mcp 4·apply_agent_merge 포함) + sandbox 1 + skill 2 = 60.
        assert_eq!(r.names().len(), 60);
        // plan/43 R-03: 읽기 도구인 스킬·샌드박스 도구가 읽기 전용 목록에서 사라지지 않는다.
        for name in ["skill_lookup", "skill", "sandbox_probe"] {
            assert_eq!(r.get(name).map(|s| s.permission.as_str()), Some("read"), "{name}");
            assert!(
                visible_definitions(VisibilityMode::ReadOnly).iter().any(|d| d["function"]["name"] == name),
                "{name} must stay visible in read-only mode"
            );
        }
        assert!(r.get("todo_write").is_some());
        assert!(r.get("askUserQuestion").is_some());
        assert!(r.get("lsp_query").is_some());
        assert!(r.get("lspDiagnostics").is_some());
        assert!(r.get("lsp_rename").is_some());
        assert!(r.get("ast_grep_search").is_some());
        assert!(r.get("astGrepPreview").is_some());
        assert!(r.get("ast_grep_replace").is_some());
        assert!(r.get("web_search").is_some());
        assert!(r.get("delegate_task").is_some());
        assert!(r.get("excel_describe").is_some());
        assert!(r.get("excelRead").is_some());
        assert!(r.get("excel_create").is_some());
        assert!(r.get("excel_edit_cells").is_some());
        assert!(r.get("ppt_create").is_some());
        assert!(r.get("pptDescribe").is_some());
        assert!(r.get("ppt_read_text").is_some());
        assert!(r.get("context_search").is_some());
        assert!(r.get("contextRestore").is_some());
        assert!(r.get("context_status").is_some());
        assert!(r.get("worker_task").is_some());
        assert!(r.get("workerTaskOutput").is_some());
        assert!(r.get("worker_task_stop").is_some());
        assert!(r.get("brain_write").is_some());
        assert!(r.get("brainQuery").is_some());
        assert!(r.get("brain_read").is_some());
        assert!(r.get("run_log_lookup").is_some());
        assert!(r.get("runLogLookup").is_some());
        assert!(r.get("docx_create").is_some());
        assert!(r.get("docxRead").is_some());
        assert!(r.get("pdf_create").is_some());
        assert!(r.get("pdf_read").is_some());
        assert!(r.get("image_create").is_some());
        assert!(r.get("imageRead").is_some());
        assert!(r.get("background_output").is_some());
        assert!(r.get("backgroundCancel").is_some());
    }

    #[test]
    fn visibility_read_only_filters_writes() {
        let full = tool_definitions();
        let ro = visible_definitions(VisibilityMode::ReadOnly);
        // 읽기만 — 전부보다 적음.
        assert!(ro.len() < full.len());
        // 읽기 도구는 있음.
        let names: Vec<String> = ro.iter().map(|d| d["function"]["name"].as_str().unwrap_or("").to_string()).collect();
        assert!(names.contains(&"read_file".to_string()));
        assert!(names.contains(&"glob".to_string()));
        // 쓰기 도구는 없음.
        assert!(!names.contains(&"write_file".to_string()));
        assert!(!names.contains(&"bash".to_string()));
    }

    /// 49차 BUG-074: 모델이 쓰는 필드 이름이 달라도 할 일의 글이 보인다.
    #[test]
    fn a_todo_item_shows_its_text_whatever_the_model_called_the_field() {
        for key in ["title", "content", "text", "task", "description", "step", "name", "activeForm"] {
            let mut item = json!({ "status": "pending" });
            item[key] = json!("run the tests");
            assert_eq!(todo_text(&item), "run the tests", "{key}");
        }
        assert_eq!(todo_text(&json!("write docs")), "write docs");
        let text = crate::hooks::todo_continuation(&[json!({ "description": "ship it", "status": "pending" })]).unwrap();
        assert!(text.contains("ship it") && !text.contains('?'), "{text}");
    }

    #[test]
    fn visibility_full_is_all() {
        let full = visible_definitions(VisibilityMode::Full);
        assert_eq!(full.len(), tool_definitions().len());
    }

    // 두 delegate 테스트는 전역 fake runner 를 공유하므로 직렬 실행(병렬 테스트 간격 방지).
    pub(crate) static DELEGATE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn delegate_task_with_fake_runner() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // fake runner 주입 — 프로바이더 없이 검증.
        set_delegate_runner(Some(Box::new(|agent, _task_id, objective| {
            (true, format!("{agent} did: {objective}"))
        })));
        let dir = std::env::temp_dir().join(format!("connect-dt-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let out = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "P", "agent_id": "sisyphus" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok);
        assert!(out.result["agent"].as_str().unwrap() == "sisyphus");
        assert!(out.result["status"].as_str().unwrap() == "completed");
        assert!(out.result["message"].as_str().unwrap().contains("sisyphus did: [T]"));
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_role_prompt_input_is_put_in_front_of_the_delegate_objective() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_delegate_runner(Some(Box::new(|_agent, _task_id, objective| (true, objective.to_string()))));
        let dir = std::env::temp_dir().join(format!("connect-rp-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let out = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "do the task", "role_prompt": "ROLE-TEXT-X", "agent_id": "sisyphus" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.ok);
        let msg = out.result["message"].as_str().unwrap().to_string();
        let (role_at, task_at) = (msg.find("ROLE-TEXT-X"), msg.find("do the task"));
        assert!(role_at.is_some() && task_at.is_some() && role_at < task_at, "{msg}");
    }

    #[test]
    fn delegate_task_agent_id_passthrough() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_delegate_runner(Some(Box::new(|agent, _task_id, _objective| {
            (true, format!("{agent} ok"))
        })));
        let dir = std::env::temp_dir().join(format!("connect-dt-id-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        // 유효 agent_id — 카탈로그 검증 후 그대로.
        let out = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "P", "agent_id": "oracle" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok);
        assert!(out.result["message"].as_str().unwrap().contains("oracle"));
        // 없는 agent_id — M-9(plan/17): 라벨로 통과시키지 않고 알려진 id 를 안내하는 오류.
        let out2 = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "P", "agent_id": "custom-agent" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out2.ok, "an unknown agent_id must be rejected");
        assert!(out2.message.contains("unknown agent_id") && out2.message.contains("sisyphus"), "{}", out2.message);
        // 카테고리 이름은 받는다.
        let out3 = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "P", "agent_id": "research" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out3.ok, "{}", out3.message);
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-3(실행 QA 5차): 위임 작업의 커밋이 실패하면 "completed" 라고 하지 않고, 워크트리와 그 안의
    /// 파일을 지우지 않는다. 사용자 이름 · 이메일이 없는 저장소에서도 커밋은 기록된다(원본처럼 인라인 identity).
    #[test]
    fn rc5_3_failed_worktree_commit_is_reported_and_keeps_the_work() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-rc5-3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git").args(args).current_dir(&dir).output().unwrap()
        };
        if !git(&["init", "-q"]).status.success() {
            eprintln!("git not available — skipping");
            return;
        }
        std::fs::write(dir.join("base.txt"), "base").unwrap();
        git(&["add", "base.txt"]);
        let init = git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"]);
        assert!(init.status.success());
        // 이 저장소에만 이름 · 이메일을 비워 둔다(전역 설정은 건드리지 않는다).
        git(&["config", "user.name", ""]);
        git(&["config", "user.email", ""]);

        // 1) 커밋 자체가 실패하는 경우 — 워크트리의 index 를 잠가 `git add` 가 실패하게 한다.
        let ws = dir.clone();
        set_delegate_runner(Some(Box::new(move |_agent, task_id, _objective| {
            let wt = crate::storage::root(&ws).join("worktrees").join(task_id);
            std::fs::write(wt.join("w1.txt"), "work").unwrap();
            let lock = ws.join(".git").join("worktrees").join(task_id).join("index.lock");
            std::fs::write(lock, "").unwrap();
            (true, "wrote w1.txt".into())
        })));
        let out = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "write w1", "agent_id": "sisyphus" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        set_delegate_runner(None);
        assert_ne!(out.result["status"], "completed", "a failed commit must not be reported as completed: {}", out.result);
        let wt_path = out.result["worktreePath"]
            .as_str()
            .or_else(|| out.result["worktree_path"].as_str())
            .map(std::path::PathBuf::from)
            .expect("worktree path reported");
        assert!(wt_path.join("w1.txt").is_file(), "the uncommitted work must be kept on disk");
        let store = crate::p18_compact::ParallelAgentTaskStore::load(&dir);
        let rec = store.list().last().expect("task recorded");
        assert_eq!(rec.status, "failed");
        assert!(rec.changed_paths.is_empty(), "nothing was captured on the branch");

        // 2) 이름 · 이메일이 없는 저장소 — 인라인 identity 로 커밋이 기록된다.
        let ws = dir.clone();
        set_delegate_runner(Some(Box::new(move |_agent, task_id, _objective| {
            let wt = crate::storage::root(&ws).join("worktrees").join(task_id);
            std::fs::write(wt.join("w2.txt"), "work").unwrap();
            (true, "wrote w2.txt".into())
        })));
        let out = execute(
            "delegate_task",
            &json!({ "title": "T2", "prompt": "write w2", "agent_id": "sisyphus" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        set_delegate_runner(None);
        assert_eq!(out.result["status"], "completed", "{}", out.result);
        let log = git(&["log", "--all", "--name-only", "--format=%s"]);
        assert!(String::from_utf8_lossy(&log.stdout).contains("w2.txt"), "the delegate's commit must exist");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC5-4(실행 QA 5차): 비-git 작업 폴더의 위임 결과는 작업 폴더에 적용되지 않는다 — 그 사실을
    /// 경고로 싣는다(파일은 워크트리 폴더에 남는다).
    #[test]
    fn rc5_4_non_git_delegate_result_carries_a_not_applied_warning() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-rc5-4-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = dir.clone();
        set_delegate_runner(Some(Box::new(move |_agent, task_id, _objective| {
            let wt = crate::storage::root(&ws).join("worktrees").join(task_id);
            let _ = std::fs::create_dir_all(&wt);
            std::fs::write(wt.join("w1.txt"), "work").unwrap();
            (true, "wrote w1.txt".into())
        })));
        let out = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "write w1", "agent_id": "sisyphus" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        set_delegate_runner(None);
        assert!(out.ok, "{}", out.message);
        let warning = out.result["warning"].as_str().unwrap_or("");
        assert!(warning.contains("NOT applied"), "{}", out.result);
        assert!(out.result["message"].as_str().unwrap_or("").contains("NOT applied"));
        assert!(!dir.join("w1.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delegate_task_without_settings_fails() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // settings 없음 + fake 없음 — 에러(패닉 아님).
        set_delegate_runner(None);
        let out = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "P" }),
            Path::new("/tmp"),
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(!out.ok);
        assert!(out.message.contains("settings"));
    }

    #[test]
    fn freshness_not_read_blocks_write() {
        let dir = ws();
        std::fs::write(dir.join("f.txt"), "orig").unwrap();
        let mut ex = ToolExecutor::new("session:test");
        // 읽지 않은 파일 쓰기 — 차단.
        let out = ex.execute(
            "write_file",
            &json!({ "path": "f.txt", "content": "new" }),
            &dir,
            PermissionMode::WorkspaceWrite,
        );
        assert!(!out.ok);
        assert!(out.message.contains("not been read"));
        // 원문 유지.
        assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), "orig");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn freshness_read_then_write_ok() {
        let dir = ws();
        std::fs::write(dir.join("f.txt"), "orig").unwrap();
        let mut ex = ToolExecutor::new("session:test");
        let out = ex.execute("read_file", &json!({ "path": "f.txt" }), &dir, PermissionMode::WorkspaceWrite);
        assert!(out.ok);
        let out = ex.execute(
            "write_file",
            &json!({ "path": "f.txt", "content": "new" }),
            &dir,
            PermissionMode::WorkspaceWrite,
        );
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn freshness_changed_blocks_write() {
        let dir = ws();
        std::fs::write(dir.join("f.txt"), "orig").unwrap();
        let mut ex = ToolExecutor::new("session:test");
        let _ = ex.execute("read_file", &json!({ "path": "f.txt" }), &dir, PermissionMode::WorkspaceWrite);
        // 읽은 뒤 디스크 변경.
        std::fs::write(dir.join("f.txt"), "changed").unwrap();
        let out = ex.execute(
            "write_file",
            &json!({ "path": "f.txt", "content": "new" }),
            &dir,
            PermissionMode::WorkspaceWrite,
        );
        assert!(!out.ok);
        assert!(out.message.contains("changed on disk"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn executor_validates_required() {
        let dir = ws();
        let mut ex = ToolExecutor::new("session:test");
        let out = ex.execute("write_file", &json!({ "path": "x.txt" }), &dir, PermissionMode::WorkspaceWrite);
        assert!(!out.ok);
        assert!(out.message.contains("missing required parameter: content"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn executor_normalizes_name() {
        let dir = ws();
        let mut ex = ToolExecutor::new("session:test");
        // alias + camelCase 입력.
        let out = ex.execute(
            "readFile",
            &json!({ "path": "n.txt" }),
            &dir,
            PermissionMode::ReadOnly,
        );
        // 파일 없음 — 에러이되 "unknown tool" 이 아니다.
        assert!(!out.message.contains("unknown tool"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/08 P-8: 비동기 위임 여러 개를 워커 1개 런타임에서 동시에 돌려도 서로 줄 서지 않고
    /// (fake 를 잠금 밖에서 부른다) 워커도 묶이지 않는다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn p8_concurrent_async_delegates_neither_serialize_nor_starve_the_worker() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 각 fake 실행의 (시작, 끝) — 세 구간이 실제로 겹쳤는지로 "잠금에서 줄 서지 않음"을 본다
        // (워크트리 git 준비 시간은 머신마다 달라 총 소요 시간으로는 판정하지 않는다).
        let spans: std::sync::Arc<std::sync::Mutex<Vec<(Instant, Instant)>>> = Default::default();
        let spans_c = spans.clone();
        set_delegate_runner(Some(Box::new(move |agent, _task_id, _objective| {
            let start = Instant::now();
            std::thread::sleep(Duration::from_millis(1_500));
            spans_c.lock().unwrap().push((start, Instant::now()));
            (true, format!("{agent} ok"))
        })));
        let dir = std::env::temp_dir().join(format!("connect-p8-par-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ticks_c = ticks.clone();
        let ticker = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                ticks_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let inputs: Vec<Value> = (0..3)
            .map(|i| json!({ "title": format!("T{i}"), "prompt": "P", "agent_id": "executor" }))
            .collect();
        let outs = tokio::time::timeout(
            Duration::from_secs(30),
            futures_util::future::join_all(inputs.iter().map(|inp| dispatch_delegate_task_async(inp, &dir, None, None))),
        )
        .await
        .expect("concurrent delegates must not deadlock");
        ticker.abort();
        set_delegate_runner(None);
        assert!(outs.iter().all(|o| o.ok), "{:?}", outs.iter().map(|o| o.message.clone()).collect::<Vec<_>>());
        let spans = spans.lock().unwrap().clone();
        assert_eq!(spans.len(), 3);
        let last_start = spans.iter().map(|s| s.0).max().unwrap();
        let first_end = spans.iter().map(|s| s.1).min().unwrap();
        assert!(last_start < first_end, "the three fake runs did not overlap — delegates were serialized");
        assert!(ticks.load(std::sync::atomic::Ordering::SeqCst) >= 10, "worker starved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delegate_run_does_not_panic_inside_tokio_runtime() {
        let dir = ws();
        // 다른 병렬 테스트가 전역 DELEGATE_RUNNER 를 설정했을 수 있으므로 반환 유무와 무관하게
        // Tokio 런타임 내부에서 중첩 런타임 패닉 없이 완료됨을 검증한다.
        let res = delegate_run(&dir, None, "explore", "tokio-nested", "hello");
        if let Some(r) = res {
            assert_eq!(r.agent, "explore");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_supports_double_star_braces_and_path_scope() {
        let dir = ws();
        std::fs::create_dir_all(dir.join("src").join("sub")).unwrap();
        std::fs::write(dir.join("root.rs"), "fn r() {}").unwrap();
        std::fs::write(dir.join("src").join("a.rs"), "fn a() {}").unwrap();
        std::fs::write(dir.join("src").join("sub").join("b.toml"), "k = 1").unwrap();

        let out_rs = execute("glob", &json!({ "pattern": "**/*.rs" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out_rs.ok);
        let paths = out_rs.result["paths"].as_array().unwrap();
        assert!(paths.iter().any(|p| p == "root.rs"), "** must match 0 dirs");
        assert!(paths.iter().any(|p| p == "src/a.rs"));

        let out_brace = execute("glob", &json!({ "pattern": "**/*.{rs,toml}" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out_brace.ok);
        let bpaths = out_brace.result["paths"].as_array().unwrap();
        assert!(bpaths.iter().any(|p| p == "src/sub/b.toml"));

        let out_sub = execute("glob", &json!({ "pattern": "*.toml", "path": "src" }), &dir, PermissionMode::ReadOnly, None);
        assert!(out_sub.ok);
        assert_eq!(out_sub.result["paths"].as_array().unwrap(), &vec![json!("src/sub/b.toml")]);

        let out_missing = execute("glob", &json!({ "pattern": "*", "path": "does-not-exist" }), &dir, PermissionMode::ReadOnly, None);
        assert!(!out_missing.ok);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sh04_glob_does_not_recurse_forever_through_a_self_referential_junction() {
        // SH-04(코드감사 2026-12-01): Windows NTFS Junction(`mklink /J`)으로 상위 폴더를
        // 가리키는 순환 구조를 만들면, 예전 `walk_files`는 `symlink_metadata` 판정이
        // 없어 무한 재귀(스택 오버플로)에 빠졌다. `mklink /J`는 관리자 권한이 필요
        // 없으니 실제로 만들어 재현한다 — 실패하면(정책으로 막힌 CI 등) 건너뛴다.
        let dir = ws();
        std::fs::write(dir.join("root.rs"), "fn r() {}").unwrap();
        let link = dir.join("cycle");
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &link.to_string_lossy(), &dir.to_string_lossy()])
            .status();
        if !matches!(status, Ok(s) if s.success()) || !link.is_dir() {
            eprintln!("skip: could not create an NTFS junction in this environment");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        assert!(super::is_symlink_or_junction(&link), "junction must be detected");

        let started = std::time::Instant::now();
        let out = execute("glob", &json!({ "pattern": "**/*.rs" }), &dir, PermissionMode::ReadOnly, None);
        let elapsed = started.elapsed();
        assert!(out.ok, "{}", out.result);
        assert!(elapsed < std::time::Duration::from_secs(10), "took {elapsed:?} — walk must not follow the junction cycle");
        let paths = out.result["paths"].as_array().unwrap();
        assert!(paths.iter().any(|p| p == "root.rs"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B-03: `fixed:true` 면 정규식 메타문자를 글자 그대로 찾는다. 잘못된 정규식 오류는 `fixed` 를 안내한다.
    #[test]
    fn grep_fixed_searches_plain_text_and_invalid_regex_points_at_it() {
        let dir = ws();
        std::fs::write(dir.join("a.txt"), "call foo(1) now\nother line\n").unwrap();
        let fixed = execute("grep", &json!({ "pattern": "foo(1", "fixed": true }), &dir, PermissionMode::ReadOnly, None);
        assert!(fixed.ok, "{}", fixed.message);
        assert_eq!(fixed.result["matches"].as_array().unwrap().len(), 1);
        let regex = execute("grep", &json!({ "pattern": "foo(1" }), &dir, PermissionMode::ReadOnly, None);
        assert!(!regex.ok);
        assert!(regex.message.contains("fixed=true"), "{}", regex.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 49차 BUG-018: 폴더 검색은 키 · 비밀번호 파일을 빼고 몇 개를 뺐는지 말한다. 지정하면 찾고, AUTO 는 빼지 않는다.
    #[test]
    fn folder_grep_leaves_secret_files_out_and_says_so() {
        let dir = ws();
        std::fs::write(dir.join(".env"), "NEEDLE=secret-value\n").unwrap();
        std::fs::write(dir.join(".env.example"), "NEEDLE=sample\n").unwrap();
        std::fs::write(dir.join("a.txt"), "NEEDLE here\n").unwrap();
        let folder = execute("grep", &json!({ "pattern": "NEEDLE" }), &dir, PermissionMode::ReadOnly, None);
        assert!(folder.ok, "{}", folder.message);
        assert!(!folder.result.to_string().contains("secret-value"), "{}", folder.result);
        assert_eq!(folder.result["matches"].as_array().unwrap().len(), 2);
        assert_eq!(folder.result["skippedSensitiveFiles"], json!([".env"]));
        assert!(folder.message.contains("as `path`"), "{}", folder.message);
        let named = execute("grep", &json!({ "pattern": "NEEDLE", "path": ".env" }), &dir, PermissionMode::ReadOnly, None);
        assert!(named.result.to_string().contains("secret-value"), "{}", named.result);
        let mut settings = crate::config::Settings::default();
        settings.mode = crate::config::RunMode::Auto;
        let auto = execute("grep", &json!({ "pattern": "NEEDLE" }), &dir, PermissionMode::ReadOnly, Some(&settings));
        assert_eq!(auto.result["matches"].as_array().unwrap().len(), 3, "{}", auto.result);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S-04: 폴더 먼저·이름순, 폴더 이름은 `dirs` 에, 항목이 많으면 상한과 `truncated`.
    #[test]
    fn s04_list_dir_sorts_marks_folders_and_caps_the_list() {
        let dir = ws();
        std::fs::create_dir_all(dir.join("zeta")).unwrap();
        std::fs::create_dir_all(dir.join("Alpha")).unwrap();
        std::fs::write(dir.join("b.txt"), "x").unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let wm = PermissionMode::WorkspaceWrite;
        let out = execute("list_dir", &json!({ "path": "." }), &dir, wm, None);
        assert!(out.ok, "{}", out.message);
        assert_eq!(out.result["entries"], json!(["Alpha", "zeta", "a.txt", "b.txt"]));
        assert_eq!(out.result["dirs"], json!(["Alpha", "zeta"]));
        assert_eq!(out.result["truncated"], json!(false));
        let big = dir.join("big");
        std::fs::create_dir_all(&big).unwrap();
        for i in 0..(LIST_DIR_MAX_ENTRIES + 20) {
            std::fs::write(big.join(format!("f{i:04}.txt")), "").unwrap();
        }
        let out = execute("list_dir", &json!({ "path": "big" }), &dir, wm, None);
        assert_eq!(out.result["entries"].as_array().unwrap().len(), LIST_DIR_MAX_ENTRIES);
        assert_eq!(out.result["total"], json!(LIST_DIR_MAX_ENTRIES + 20));
        assert_eq!(out.result["truncated"], json!(true));
        assert!(out.message.contains("first"), "{}", out.message);
    }

    /// B-07: 경계 입력의 오류가 서로 어긋나지 않고 다음 행동을 알려 준다.
    #[test]
    fn b07_boundary_inputs_give_consistent_hints() {
        let dir = ws();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("f.txt"), "one\ntwo\n").unwrap();
        let wm = PermissionMode::WorkspaceWrite;
        let e = execute("edit_file", &json!({ "path": "sub", "search": "a", "replace": "b" }), &dir, wm, None);
        assert!(!e.ok);
        assert!(e.message.contains("directory") && e.message.contains("list_dir"), "{}", e.message);
        let l = execute("list_dir", &json!({ "path": "f.txt" }), &dir, wm, None);
        assert!(!l.ok);
        assert!(l.message.contains("read_file"), "{}", l.message);
        let r = execute("read_file", &json!({ "path": "f.txt", "limit": 0 }), &dir, wm, None);
        assert!(!r.ok);
        assert!(r.message.contains("limit"), "{}", r.message);
        let same = execute("edit_file", &json!({ "path": "f.txt", "search": "one", "replace": "one" }), &dir, wm, None);
        assert!(same.ok, "{}", same.message);
        assert_eq!(same.result["changed"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn b08_windows_powershell_resolves_to_the_system_binary_without_path() {
        let p = super::windows_powershell();
        assert!(p.is_file() || p == std::path::PathBuf::from("powershell"), "{}", p.display());
    }

    #[test]
    fn grep_supports_regex_path_scope_and_invalid_regex_error() {
        let dir = ws();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("top.txt"), "fn top_fn()\n").unwrap();
        std::fs::write(dir.join("src").join("mod.rs"), "pub fn helper_one() {}\n").unwrap();
        // UTF-16LE BOM file
        let mut u16_bytes = vec![0xFFu8, 0xFE];
        for ch in "fn wide_target\n".encode_utf16() {
            u16_bytes.extend_from_slice(&ch.to_le_bytes());
        }
        std::fs::write(dir.join("src").join("wide.txt"), u16_bytes).unwrap();

        let re_out = execute("grep", &json!({ "pattern": "fn\\s+helper_one", "path": "src" }), &dir, PermissionMode::ReadOnly, None);
        assert!(re_out.ok, "{}", re_out.message);
        let ms = re_out.result["matches"].as_array().unwrap();
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0]["path"], "src/mod.rs");

        let wide_out = execute("grep", &json!({ "pattern": "wide_target", "path": "src" }), &dir, PermissionMode::ReadOnly, None);
        assert!(wide_out.ok);
        assert_eq!(wide_out.result["matches"].as_array().unwrap().len(), 1);

        let bad_re = execute("grep", &json!({ "pattern": "[unclosed" }), &dir, PermissionMode::ReadOnly, None);
        assert!(!bad_re.ok);

        let bad_path = execute("grep", &json!({ "pattern": "fn", "path": "missing_dir" }), &dir, PermissionMode::ReadOnly, None);
        assert!(!bad_path.ok);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r07_r08_camel_case_and_snake_case_tool_inputs() {
        let dir = ws();
        let store = crate::context_store::ContextStore::open(&dir).unwrap();
        let art_id = store
            .store("", "test", "read_file", "code", "line1\nline2\nline3\nline4", "")
            .unwrap();

        let camel = execute(
            "context_restore",
            &json!({ "artifactId": art_id, "lineStart": 2, "lineEnd": 3 }),
            &dir,
            PermissionMode::ReadOnly,
            None,
        );
        assert!(camel.ok, "camelCase context_restore failed: {}", camel.message);
        let camel_text = camel.result["content"].as_str().unwrap_or("");
        assert!(camel_text.contains("line2") && camel_text.contains("line3"));

        let snake = execute(
            "context_restore",
            &json!({ "artifact_id": art_id, "line_start": 2, "line_end": 3 }),
            &dir,
            PermissionMode::ReadOnly,
            None,
        );
        assert!(snake.ok, "snake_case context_restore failed: {}", snake.message);
        assert_eq!(snake.result["content"], camel.result["content"]);

        std::fs::write(dir.join("grep_ci.txt"), "hello world\n").unwrap();
        let ci = execute(
            "grep",
            &json!({ "pattern": "HELLO", "caseSensitive": false }),
            &dir,
            PermissionMode::ReadOnly,
            None,
        );
        assert!(ci.ok, "camelCase grep caseSensitive failed: {}", ci.message);
        assert_eq!(ci.result["matches"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r13_windows_reserved_and_trailing_dot_space_paths_rejected() {
        let dir = ws();
        for bad in ["CON", "NUL.txt", "foo.", "bar "] {
            let out = execute(
                "write_file",
                &json!({ "path": bad, "content": "x" }),
                &dir,
                PermissionMode::WorkspaceWrite,
                None,
            );
            assert!(!out.ok, "dangerous path '{bad}' should be rejected");
        }
        let ok = execute(
            "write_file",
            &json!({ "path": "ok.txt", "content": "x" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(ok.ok, "normal path should succeed: {}", ok.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r20_mixed_line_endings_preserved_on_edit_and_patch() {
        let dir = ws();
        let f = dir.join("mixed.txt");
        std::fs::write(&f, b"a\r\nb\nc\r\nd\n").unwrap();

        let edited = execute(
            "edit_file",
            &json!({ "path": "mixed.txt", "search": "c", "replace": "c2" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(edited.ok, "mixed edit_file failed: {}", edited.message);
        assert_eq!(std::fs::read(&f).unwrap(), b"a\r\nb\nc2\r\nd\n");

        let diff = "--- a/mixed.txt\n+++ b/mixed.txt\n@@ -1,4 +1,4 @@\n a\n-b\n+b2\n c2\n d\n";
        let patched = execute(
            "patch_file",
            &json!({ "patch": diff }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(patched.ok, "mixed patch_file failed: {}", patched.message);
        assert_eq!(std::fs::read(&f).unwrap(), b"a\r\nb2\nc2\r\nd\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_tool_definitions_fit_under_8k_budget() {
        let defs = visible_definitions_compact(VisibilityMode::Full);
        assert!(defs.len() <= 10);
        let tokens = crate::compact::estimate_tools_tokens(&defs);
        assert!(tokens < 2_500, "compact tool tokens should stay under 2500, got {tokens}");
        let ro = visible_definitions_compact(VisibilityMode::ReadOnly);
        assert!(ro.iter().all(|d| {
            let n = d["function"]["name"].as_str().unwrap_or("");
            matches!(n, "read_file" | "glob" | "grep" | "list_dir")
        }));
    }

    #[test]
    fn background_cancel_signals_registered_sender() {
        let (tx, rx) = tokio::sync::watch::channel(false);
        let id = format!("test-bg-cancel-{}", uuid::Uuid::new_v4());
        background_cancels().lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), tx);
        assert!(cancel_background_job(&id));
        assert!(*rx.borrow(), "cancel_background_job must flip watch channel to true");
        background_cancels().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }

    #[test]
    fn parallel_agents_allow_non_git_false_blocks_plain_dir() {
        let dir = ws();
        let mut settings = crate::config::Settings::default();
        settings.raw["parallelAgents"]["allowNonGit"] = json!(false);
        let out = execute(
            "delegate_task",
            &json!({ "title": "T", "prompt": "P" }),
            &dir,
            PermissionMode::WorkspaceWrite,
            Some(&settings),
        );
        assert!(!out.ok);
        assert!(out.message.contains("allowNonGit"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// MA-08: 커밋이 없으면 하위 에이전트가 빈 폴더에서 일하게 되므로 기본으로 거절한다(설정으로 허용).
    #[test]
    fn delegation_is_refused_without_a_commit_unless_allowed() {
        let dir = ws();
        let mut settings = crate::config::Settings::default();
        let call = |settings: &crate::config::Settings| {
            execute("delegate_task", &json!({ "title": "T", "prompt": "P" }), &dir, PermissionMode::WorkspaceWrite, Some(settings))
        };
        let out = call(&settings);
        assert!(!out.ok && out.message.contains("allowNonGit"), "{}", out.message);
        // 커밋 없는 저장소도 같다.
        let _ = crate::safe_git::SafeGit::new(&dir).command().args(["init", "-q"]).status();
        assert!(!call(&settings).ok);
        let worker = execute("worker_task", &json!({ "title": "T", "prompt": "P" }), &dir, PermissionMode::WorkspaceWrite, Some(&settings));
        assert!(!worker.ok && worker.message.contains("allowNonGit"), "{}", worker.message);
        settings.raw["parallelAgents"]["allowNonGit"] = json!(true);
        assert!(sandbox_refusal(&dir, Some(&settings)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_dfa_avoids_exponential_backtracking_on_pathological_pattern() {
        let gs = compile_glob_set("*a*a*a*a*a*a*a*a*b").expect("compile globset");
        let target = format!("{}.txt", "a".repeat(80));
        let started = std::time::Instant::now();
        assert!(!gs.is_match(&target));
        assert!(started.elapsed() < std::time::Duration::from_millis(200));
    }

    #[test]
    fn parallel_grep_early_exits_at_match_cap_with_deterministic_order() {
        let dir = ws();
        for i in 0..15 {
            let body: String = (0..30).map(|l| format!("NEEDLE_TOK file_{i:02} line_{l:02}\n")).collect();
            std::fs::write(dir.join(format!("f_{i:02}.txt")), body).unwrap();
        }
        let out = execute(
            "grep",
            &json!({ "pattern": "NEEDLE_TOK" }),
            &dir,
            PermissionMode::ReadOnly,
            None,
        );
        assert!(out.ok);
        let matches = out.result["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 200);
        // 정렬 결정성 확인: (path, line) 오름차순
        for win in matches.windows(2) {
            let a = (win[0]["path"].as_str().unwrap(), win[0]["line"].as_u64().unwrap());
            let b = (win[1]["path"].as_str().unwrap(), win[1]["line"].as_u64().unwrap());
            assert!(a <= b, "matches must be deterministically sorted: {a:?} > {b:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skill_index_cache_hits_and_invalidates_on_skill_file_change() {
        let dir = ws();
        let skill_dir = crate::storage::root(&dir).join("skills").join("demo-cache");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_md = skill_dir.join("SKILL.md");
        std::fs::write(&skill_md, "---\nname: demo-cache\ndescription: v1\n---\nbody v1").unwrap();

        let idx1 = build_active_skill_index_cached(&dir, None);
        let idx2 = build_active_skill_index_cached(&dir, None);
        assert!(std::sync::Arc::ptr_eq(&idx1, &idx2), "unchanged skill tree must hit Arc cache");
        assert_eq!(idx1.list().iter().find(|r| r.name == "demo-cache").unwrap().description, "v1");

        // 파일 크기/내용 변경 시 즉시 무효화되어 v2를 읽어야 한다.
        std::fs::write(&skill_md, "---\nname: demo-cache\ndescription: v2-updated-longer\n---\nbody v2").unwrap();
        let idx3 = build_active_skill_index_cached(&dir, None);
        assert!(!std::sync::Arc::ptr_eq(&idx1, &idx3), "modified SKILL.md must invalidate cache");
        assert_eq!(
            idx3.list().iter().find(|r| r.name == "demo-cache").unwrap().description,
            "v2-updated-longer"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_supports_nested_braces_and_exact_200_grep_is_not_truncated() {
        let gs = compile_glob_set("src/{a,{b,c}}.rs").expect("native globset nested braces");
        assert!(gs.is_match("src/a.rs"));
        assert!(gs.is_match("src/b.rs"));
        assert!(gs.is_match("src/c.rs"));
        assert!(!gs.is_match("src/d.rs"));

        let dir = ws();
        let body: String = (0..200).map(|i| format!("EXACT200_TOKEN line {i}\n")).collect();
        std::fs::write(dir.join("exact.txt"), body).unwrap();
        let out = execute(
            "grep",
            &json!({ "pattern": "EXACT200_TOKEN" }),
            &dir,
            PermissionMode::ReadOnly,
            None,
        );
        assert!(out.ok);
        assert_eq!(out.result["matches"].as_array().unwrap().len(), 200);
        assert_eq!(out.result["truncated"], false, "exactly 200 matches must not report truncated=true");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skill_index_cache_invalidates_on_cwd_subdir_and_generated_skills() {
        let dir = ws();
        let sub_skill = dir.join("top-skill");
        std::fs::create_dir_all(&sub_skill).unwrap();
        let sub_md = sub_skill.join("SKILL.md");
        std::fs::write(&sub_md, "---\nname: top-skill\ndescription: init\n---\nbody").unwrap();

        let idx1 = build_active_skill_index_cached(&dir, None);
        assert_eq!(idx1.list().iter().find(|r| r.name == "top-skill").unwrap().description, "init");

        std::fs::write(&sub_md, "---\nname: top-skill\ndescription: updated-sub\n---\nbody").unwrap();
        let idx2 = build_active_skill_index_cached(&dir, None);
        assert!(!std::sync::Arc::ptr_eq(&idx1, &idx2), "editing cwd/<subdir>/SKILL.md must invalidate cache");
        assert_eq!(idx2.list().iter().find(|r| r.name == "top-skill").unwrap().description, "updated-sub");

        // skills-generated/index.json 변경도 캐시 무효화
        let gen_dir = crate::storage::root(&dir).join("skills-generated");
        std::fs::create_dir_all(&gen_dir).unwrap();
        let gen_idx = gen_dir.join("index.json");
        std::fs::write(
            &gen_idx,
            r#"[{"id":"g1","name":"gen-skill","description":"promoted","body":"hello","status":"promoted"}]"#,
        )
        .unwrap();
        let idx3 = build_active_skill_index_cached(&dir, None);
        assert!(!std::sync::Arc::ptr_eq(&idx2, &idx3), "creating skills-generated/index.json must invalidate cache");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_streams_large_file_slice_accurately() {
        let dir = ws();
        let big = dir.join("large.log");
        // > 2 MiB (each line ~100 bytes * 24,000 lines ≈ 2.4 MiB)
        let mut buf = String::with_capacity(2_500_000);
        for i in 1..=24_000 {
            buf.push_str(&format!("line-{i:05}: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n"));
        }
        std::fs::write(&big, &buf).unwrap();
        assert!(std::fs::metadata(&big).unwrap().len() > 2 * 1024 * 1024);

        let out = execute(
            "read_file",
            &json!({ "path": "large.log", "offset": 12000, "limit": 3 }),
            &dir,
            PermissionMode::WorkspaceWrite,
            None,
        );
        assert!(out.ok, "streamed read_file failed: {}", out.message);
        assert_eq!(out.result["totalLines"], 24_000);
        assert_eq!(out.result["truncated"], true);
        assert_eq!(out.result["nextOffset"], 12003);
        let content = out.result["content"].as_str().unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("line-12000:"));
        assert!(lines[2].starts_with("line-12002:"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_skills_index_cache_hits_and_invalidates() {
        let dir = ws();
        let sdir = crate::storage::root(&dir).join("skills").join("alpha");
        std::fs::create_dir_all(&sdir).unwrap();
        std::fs::write(sdir.join("SKILL.md"), "---\nname: alpha\ndescription: d1\n---\nbody1").unwrap();
        let cfg = json!({});
        let i1 = build_desktop_skills_index_cached(&dir, &cfg, false, Some(&dir));
        let i2 = build_desktop_skills_index_cached(&dir, &cfg, false, Some(&dir));
        assert!(std::sync::Arc::ptr_eq(&i1, &i2), "unchanged desktop skills view must reuse Arc cache");
        invalidate_skill_index_cache();
        let i3 = build_desktop_skills_index_cached(&dir, &cfg, false, Some(&dir));
        assert!(!std::sync::Arc::ptr_eq(&i2, &i3), "invalidate_skill_index_cache must drop cached Arc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ───────────── plan/17 묶음 F: delegate_task 의 depends_on ─────────────

    fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        f()
    }

    fn bg_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn bg_call(dir: &Path, title: &str, deps: &[String]) -> ToolOutcome {
        execute(
            "delegate_task",
            &json!({ "title": title, "prompt": "p", "agent_id": "executor", "background": true, "depends_on": deps }),
            dir,
            PermissionMode::WorkspaceWrite,
            None,
        )
    }

    fn task_status(dir: &Path, id: &str) -> Option<String> {
        crate::p18_compact::ParallelAgentTaskStore::load(dir).get(id).map(|t| t.status.clone())
    }

    /// B(depends_on A) 를 A 보다 먼저 시작해도 A 가 끝난 뒤에야 실행된다.
    #[test]
    fn f1_a_background_task_waits_for_its_dependency_to_finish() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("f1");
        let log: std::sync::Arc<std::sync::Mutex<Vec<(String, &'static str, Instant)>>> = Default::default();
        let log_c = log.clone();
        set_delegate_runner(Some(Box::new(move |_agent, task_id, objective| {
            log_c.lock().unwrap().push((objective.to_string(), "start", Instant::now()));
            if objective.contains("[A]") {
                std::thread::sleep(Duration::from_millis(1200));
            }
            log_c.lock().unwrap().push((objective.to_string(), "end", Instant::now()));
            let _ = task_id;
            (true, "ok".into())
        })));
        let a = bg_call(&dir, "A", &[]);
        assert!(a.ok, "{}", a.message);
        let a_task = a.result["taskId"].as_str().unwrap().to_string();
        let b = bg_call(&dir, "B", &[a_task.clone()]);
        assert!(b.ok, "{}", b.message);
        let b_task = b.result["taskId"].as_str().unwrap().to_string();
        assert!(wait_until(Duration::from_secs(20), || {
            task_status(&dir, &a_task).as_deref() == Some("completed") && task_status(&dir, &b_task).as_deref() == Some("completed")
        }));
        set_delegate_runner(None);
        let log = log.lock().unwrap().clone();
        let a_end = log.iter().find(|(o, k, _)| o.contains("[A]") && *k == "end").unwrap().2;
        let b_start = log.iter().find(|(o, k, _)| o.contains("[B]") && *k == "start").unwrap().2;
        assert!(b_start >= a_end, "B must not start before A has finished");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A 가 실패하면 B 는 시작하지 않고 실패하며, B 에 의존하는 C 도 연쇄로 실패한다.
    #[test]
    fn f2_a_failed_dependency_fails_its_dependents_without_running_them() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("f2");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_c = calls.clone();
        set_delegate_runner(Some(Box::new(move |_agent, _task_id, _objective| {
            calls_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(400));
            (false, "boom".into())
        })));
        let a = bg_call(&dir, "A", &[]);
        let a_task = a.result["taskId"].as_str().unwrap().to_string();
        let b = bg_call(&dir, "B", &[a_task]);
        assert!(b.ok, "{}", b.message);
        let b_task = b.result["taskId"].as_str().unwrap().to_string();
        let c = bg_call(&dir, "C", &[b_task.clone()]);
        assert!(c.ok, "{}", c.message);
        let c_task = c.result["taskId"].as_str().unwrap().to_string();
        assert!(wait_until(Duration::from_secs(20), || {
            task_status(&dir, &b_task).as_deref() == Some("failed") && task_status(&dir, &c_task).as_deref() == Some("failed")
        }));
        set_delegate_runner(None);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1, "only A may have run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 모르는 의존 id 는 영원히 기다리게 두지 않고 곧바로 오류로 돌려준다 · 의존이 없으면 예전과 같다.
    #[test]
    fn f3_an_unknown_dependency_is_rejected_at_once_and_no_dependency_changes_nothing() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("f3");
        set_delegate_runner(Some(Box::new(|agent, _t, _o| (true, format!("{agent} ok")))));
        let bad = bg_call(&dir, "B", &["no-such-task".to_string()]);
        assert!(!bad.ok);
        assert!(bad.message.contains("unknown task id 'no-such-task'"), "{}", bad.message);
        let plain = bg_call(&dir, "P", &[]);
        assert!(plain.ok, "{}", plain.message);
        assert_eq!(plain.result["status"], "running");
        let pid = plain.result["taskId"].as_str().unwrap().to_string();
        assert!(wait_until(Duration::from_secs(20), || task_status(&dir, &pid).as_deref() == Some("completed")));
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 대기 중인 작업을 취소하면 곧바로 끝나고(시작하지 않고) 실패로 기록된다.
    #[test]
    fn f4_cancelling_a_waiting_task_stops_the_wait() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("f4");
        let ran: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let ran_c = ran.clone();
        set_delegate_runner(Some(Box::new(move |_agent, _t, o| {
            ran_c.lock().unwrap().push(o.to_string());
            std::thread::sleep(Duration::from_millis(2500));
            (true, "ok".into())
        })));
        let a = bg_call(&dir, "A", &[]);
        let a_task = a.result["taskId"].as_str().unwrap().to_string();
        let b = bg_call(&dir, "B", &[a_task.clone()]);
        let (b_wid, b_task) = (b.result["id"].as_str().unwrap().to_string(), b.result["taskId"].as_str().unwrap().to_string());
        std::thread::sleep(Duration::from_millis(300));
        let started = Instant::now();
        assert!(cancel_background_job(&b_wid));
        assert!(wait_until(Duration::from_secs(5), || task_status(&dir, &b_task).as_deref() == Some("failed")));
        assert!(started.elapsed() < Duration::from_millis(1800), "the wait must end at once, took {:?}", started.elapsed());
        assert!(!ran.lock().unwrap().iter().any(|o| o.contains("[B]")), "B must not have started");
        assert!(wait_until(Duration::from_secs(20), || task_status(&dir, &a_task).as_deref() == Some("completed")));
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Q-25: 전경 위임도 `depends_on` 을 지킨다 — 모르는 id 는 거절, 도는 의존은 끝날 때까지 기다림, 실패한 의존 위에서는 시작하지 않음.
    #[test]
    fn f6_a_foreground_delegate_honours_depends_on() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("f6");
        let log: std::sync::Arc<std::sync::Mutex<Vec<(String, &'static str, Instant)>>> = Default::default();
        let log_c = log.clone();
        set_delegate_runner(Some(Box::new(move |_agent, _t, o| {
            log_c.lock().unwrap().push((o.to_string(), "start", Instant::now()));
            let fail = o.contains("[BAD]");
            std::thread::sleep(Duration::from_millis(if o.contains("[A]") { 700 } else { 50 }));
            log_c.lock().unwrap().push((o.to_string(), "end", Instant::now()));
            if fail { (false, "boom".into()) } else { (true, "ok".into()) }
        })));
        let fg = |title: &str, deps: &[String]| {
            execute(
                "delegate_task",
                &json!({ "title": title, "prompt": "p", "agent_id": "executor", "depends_on": deps }),
                &dir,
                PermissionMode::WorkspaceWrite,
                None,
            )
        };
        // 모르는 id — 시작하지 않고 되돌려 보낸다.
        let unknown = fg("F", &["no-such-task".to_string()]);
        assert!(!unknown.ok && unknown.message.contains("unknown task id 'no-such-task'"), "{}", unknown.message);
        assert!(log.lock().unwrap().is_empty(), "an unknown dependency must not start the sub-agent");
        // 도는 의존 — 끝난 뒤에 시작한다.
        let a = bg_call(&dir, "A", &[]);
        let a_task = a.result["taskId"].as_str().unwrap().to_string();
        let f = fg("F", &[a_task.clone()]);
        assert!(f.ok, "{}", f.message);
        let log_now = log.lock().unwrap().clone();
        let a_end = log_now.iter().find(|(o, k, _)| o.contains("[A]") && *k == "end").expect("A ended").2;
        let f_start = log_now.iter().find(|(o, k, _)| o.contains("[F]") && *k == "start").expect("F started").2;
        assert!(f_start >= a_end, "the foreground task must wait for its dependency");
        // 실패한 의존 — 그 위에서는 시작하지 않는다.
        let bad = bg_call(&dir, "BAD", &[]);
        let bad_task = bad.result["taskId"].as_str().unwrap().to_string();
        assert!(wait_until(Duration::from_secs(20), || task_status(&dir, &bad_task).as_deref() == Some("failed")));
        let on_bad = fg("G", &[bad_task]);
        assert!(!on_bad.ok && on_bad.message.contains("failed"), "{}", on_bad.message);
        assert!(!log.lock().unwrap().iter().any(|(o, _, _)| o.contains("[G]")), "G must not have started");
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Q-40: 마무리 때 끝나지 않은 백그라운드 위임에는 중지 신호를 보낸다 (기록만 실패로 바꾸고 스레드를 두지 않는다).
    #[test]
    fn f7_finishing_with_a_zero_limit_cancels_the_unfinished_jobs() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("f7");
        set_delegate_runner(Some(Box::new(|_a, _t, _o| {
            std::thread::sleep(Duration::from_millis(1500));
            (true, "ok".into())
        })));
        let a = bg_call(&dir, "A", &[]);
        assert!(a.ok, "{}", a.message);
        let wid = a.result["id"].as_str().unwrap().to_string();
        let watcher = background_cancels().lock().unwrap().get(&wid).expect("cancel sender").subscribe();
        assert!(!*watcher.borrow());
        assert_eq!(finish_background_jobs(&std::env::temp_dir(), Duration::ZERO, &|| true), 0, "다른 폴더의 작업은 건드리지 않는다");
        assert!(!*watcher.borrow());
        let unfinished = finish_background_jobs(&dir, Duration::from_millis(0), &|| true);
        assert_eq!(unfinished, 1);
        assert!(*watcher.borrow(), "the unfinished job must have been told to stop");
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 커밋 하나가 있는 저장소. git 이 없는 환경이면 `None`.
    fn bg_repo(tag: &str) -> Option<PathBuf> {
        let dir = bg_dir(tag);
        if !bg_git(&dir, &["init", "-q"]) {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        std::fs::write(dir.join("base.txt"), "base\n").unwrap();
        assert!(bg_git(&dir, &["add", "-A"]) && bg_git(&dir, &["commit", "-qm", "init"]));
        Some(dir)
    }

    fn bg_git(dir: &Path, args: &[&str]) -> bool {
        let mut cmd = crate::safe_git::SafeGit::new(dir).command();
        cmd.args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args);
        cmd.output().is_ok_and(|o| o.status.success())
    }

    fn run_bg_tool(name: &str, input: Value, dir: &Path) -> ToolOutcome {
        execute(name, &input, dir, PermissionMode::WorkspaceWrite, None)
    }

    /// plan/49 M-06·M-27·M-28: 도는 작업은 소식이 있을 때까지 기다리고, 끝난 작업은 바로 답한다. 엔진을 끝낼 때는 중지를 알리고
    /// 마지막 보고가 남을 때까지 기다린다.
    #[test]
    fn background_output_waits_for_a_running_task_only() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("m06");
        set_delegate_runner(Some(Box::new(|_a, _t, o| {
            std::thread::sleep(Duration::from_millis(1500));
            (!o.contains("[BAD]"), "the-report".into())
        })));
        let _ = take_finished_background_jobs(&dir);
        let job = bg_call(&dir, "SLOW", &[]);
        let id = job.result["id"].as_str().unwrap().to_string();
        let ask = |id: &str| run_bg_tool("background_output", json!({ "id": id }), &dir);
        BACKGROUND_OUTPUT_WAIT_MS.store(300, std::sync::atomic::Ordering::Relaxed);
        // 시작했다는 첫 출력에 곧바로 돌아올 수 있다 — 두 번째는 끝까지 기다린다.
        let first = ask(&id);
        let started = Instant::now();
        let second = ask(&id);
        let took = started.elapsed();
        BACKGROUND_OUTPUT_WAIT_MS.store(30_000, std::sync::atomic::Ordering::Relaxed);
        for out in [&first, &second] {
            assert!(out.ok && out.result["waited"] == true, "{}", out.result);
            assert!(out.result["note"].as_str().unwrap_or("").contains("still running"), "{}", out.result);
        }
        assert!(took >= Duration::from_millis(250), "기다리지 않고 답했다: {took:?}");
        // 끝나면 남은 시간을 채우지 않고 돌아온다.
        let started = Instant::now();
        let done = ask(&id);
        assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
        assert_eq!(done.result["status"], "completed", "{}", done.result);
        assert!(done.result.to_string().contains("the-report"), "{}", done.result);
        let again = ask(&id);
        assert!(again.result.get("waited").is_none() && again.result.get("note").is_none(), "끝난 작업은 기다리지 않는다: {}", again.result);

        // 끝난 것은 한 번만 알리고, 다른 폴더의 것은 섞이지 않는다. 중지한 것과 이미 결과를 읽은 것(SLOW)은 알리지 않는다.
        let bad = bg_call(&dir, "BAD", &[]);
        let stopped = bg_call(&dir, "STOP", &[]);
        let stopped_id = stopped.result["id"].as_str().unwrap().to_string();
        let cancel = run_bg_tool("background_cancel", json!({ "id": stopped_id }), &dir);
        assert!(cancel.ok && cancel.result["note"].as_str().unwrap_or("").contains("saving"), "{} {}", cancel.message, cancel.result);
        assert!(bad.ok && wait_until(Duration::from_secs(20), || running_background_jobs() == 0));
        assert!(take_finished_background_jobs(&std::env::temp_dir().join("elsewhere")).is_empty());
        assert_eq!(take_finished_background_jobs(&dir), [("BAD".to_string(), false)]);
        assert!(take_finished_background_jobs(&dir).is_empty());
        let task = crate::background::WorkerTaskStore::load(&dir).get(&stopped_id).cloned().unwrap();
        assert_eq!(task.status, crate::background::STOPPED);
        assert!(!task.output.is_empty(), "중지한 작업도 마지막 보고를 남긴다");

        // 끝낼 때: 기다린 만큼 저장이 끝나 "마치지 못하고 중단" 으로 덮이지 않는다.
        let last = bg_call(&dir, "LAST", &[]);
        assert_eq!(finish_background_jobs(&dir, Duration::ZERO, &|| true), 1);
        set_delegate_runner(None);
        let task = crate::background::WorkerTaskStore::load(&dir).get(last.result["id"].as_str().unwrap()).cloned().unwrap();
        assert!(!matches!(task.status.as_str(), crate::background::RUNNING | crate::background::PENDING), "{}", task.status);
        assert!(!task.output.iter().any(|line| line.contains("마치지 못하고")), "{:?}", task.output);
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/49 M-28: 다른 프로세스가 돌리는 작업은 여기서 멈출 수 없다 — 멈췄다고 답하지 않는다.
    #[test]
    fn a_task_of_another_process_is_not_reported_as_cancelled() {
        let dir = bg_dir("m28");
        let mut other = if cfg!(windows) {
            std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap()
        } else {
            std::process::Command::new("sleep").arg("60").spawn().unwrap()
        };
        let file = crate::storage::root(&dir).join("workers.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let task = |id: &str, status: &str| json!({ "id": id, "title": id, "status": status, "owner_pid": other.id() });
        std::fs::write(&file, json!([task("theirs", "running"), task("done", "completed")]).to_string()).unwrap();
        for tool in ["background_cancel", "worker_task_stop"] {
            let out = run_bg_tool(tool, json!({ "id": "theirs" }), &dir);
            assert!(!out.ok && out.message.contains("another Connect Code window"), "{tool}: {}", out.message);
        }
        let status = |id: &str| crate::background::WorkerTaskStore::load(&dir).get(id).unwrap().status.clone();
        assert_eq!(status("theirs"), crate::background::RUNNING);
        // 끝난 작업은 예전처럼 끝난 그대로라고 답한다.
        let done = run_bg_tool("background_cancel", json!({ "id": "done" }), &dir);
        assert!(!done.message.contains("another Connect Code window"), "{}", done.message);
        let _ = other.kill();
        let _ = other.wait();
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/49 M-07: A → 검토(바꾼 것 없음) → C 는 A 의 결과에서 시작하고, 같은 파일을 고쳐도 충돌로 거절되지 않는다.
    #[test]
    fn a_task_after_a_review_continues_from_the_reviewed_work() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(dir) = bg_repo("m07") else { return };
        let ws = dir.clone();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let seen_c = seen.clone();
        set_delegate_runner(Some(Box::new(move |_a, task_id, objective| {
            let file = crate::storage::root(&ws).join("worktrees").join(task_id).join("base.txt");
            let body = std::fs::read_to_string(&file).unwrap_or_default().replace('\r', "");
            if !objective.contains("[REVIEW]") {
                let step = if objective.contains("[A]") { "a" } else { "c" };
                std::fs::write(&file, format!("{body}{step}\n")).unwrap();
            }
            seen_c.lock().unwrap().push(body);
            (true, "ok".into())
        })));
        let run = |title: &str, deps: Vec<String>| {
            let out = run_bg_tool("delegate_task", json!({ "title": title, "prompt": "p", "agent_id": "executor", "depends_on": deps }), &dir);
            assert!(out.ok, "{title}: {}", out.message);
            out.result["taskId"].as_str().or(out.result["task_id"].as_str()).unwrap().to_string()
        };
        let a = run("A", vec![]);
        let review = run("REVIEW", vec![a]);
        run("C", vec![review]);
        set_delegate_runner(None);
        assert_eq!(*seen.lock().unwrap(), ["base\n", "base\na\n", "base\na\n"], "C 는 A 가 고친 것을 봐야 한다");
        let merged = run_bg_tool("apply_agent_merge", json!({ "all": true }), &dir);
        assert!(merged.ok, "{} {}", merged.message, merged.result);
        assert_eq!(std::fs::read_to_string(dir.join("base.txt")).unwrap().replace('\r', ""), "base\na\nc\n");
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/49 M-31·M-32·M-33: 위임에 이미지가 함께 가고, 못 보낸 이미지와 못 보는 변경을 결과에 적는다.
    #[test]
    fn a_delegation_says_what_the_sub_agent_did_not_get() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(dir) = bg_repo("m31") else { return };
        set_delegate_runner(Some(Box::new(|_a, _t, objective| (true, objective.to_string()))));
        let input = json!({
            "title": "T", "prompt": "look", "agent_id": "executor",
            "agent_images": { "send": ["C:/shots/one.png", "C:/shots/two.png"], "skipped": ["missing.png"] },
        });
        let out = run_bg_tool("delegate_task", input, &dir);
        assert!(out.ok, "{}", out.message);
        let message = out.result["message"].as_str().unwrap();
        assert!(message.contains("[Attachment: C:/shots/one.png]") && message.contains("[Attachment: C:/shots/two.png]"), "{message}");
        let note = out.result["note"].as_str().unwrap_or("");
        assert!(note.contains("missing.png") && !note.contains("uncommitted"), "{note}");

        std::fs::write(dir.join("base.txt"), "changed\n").unwrap();
        let worker = run_bg_tool("worker_task", json!({ "title": "W", "prompt": "p", "agent": "executor" }), &dir);
        assert!(worker.ok, "{}", worker.message);
        assert!(worker.result["note"].as_str().unwrap_or("").contains("1 uncommitted change"), "{}", worker.result);
        assert!(wait_until(Duration::from_secs(20), || running_background_jobs() == 0));
        set_delegate_runner(None);

        // git 이 답하지 못하면 "변경 없음" 이 아니라 모른다고 한다.
        std::fs::write(dir.join(".git/index"), "not an index").unwrap();
        let note = unseen_changes_note(&dir).unwrap_or_default();
        assert!(note.contains("did not say"), "{note}");
        assert!(unseen_changes_note(&bg_dir("m32")).is_none(), "git 저장소가 아니면 말할 것이 없다");
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn shown() -> crate::agent_manager::ShownDelegation {
        crate::agent_manager::ShownDelegation { name: "t".into(), instruction: "p".into(), background: true, images: 0 }
    }

    /// plan/44 S-09: 의존하는 작업을 기다리는 스레드는 실행 한도(`defaultConcurrency`)를 차지하지 않는다 ·
    /// 기다리는 작업이 너무 많이 쌓이지는 않는다.
    #[test]
    fn s09_waiting_jobs_do_not_take_execution_slots() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("s09");
        set_delegate_runner(Some(Box::new(|_a, _t, o| {
            if o.contains("[A]") {
                std::thread::sleep(Duration::from_millis(1500));
            }
            (true, "ok".into())
        })));
        let limit = |n: u64| {
            let mut s = crate::config::Settings::default();
            s.raw = json!({ "backgroundTasks": { "defaultConcurrency": n } });
            s
        };
        let two = limit(2);
        let obj = |t: &str| crate::multiedit::SubagentRunner::build_objective(t, "p", &[], &[], "");
        // A 실행 중, B 는 A 를 기다림 → 예전엔 한도 2 가 A·B 로 차 독립 작업 C 가 거절됐다.
        spawn_background_delegate(&dir, Some(&two), "A", "executor", "s09-a", &obj("A"), &[], &[], shown()).expect("A");
        spawn_background_delegate(&dir, Some(&two), "B", "executor", "s09-b", &obj("B"), &[], &["s09-a".to_string()], shown()).expect("B");
        let c = spawn_background_delegate(&dir, Some(&two), "C", "executor", "s09-c", &obj("C"), &[], &[], shown());
        assert!(c.is_ok(), "독립 작업 C 는 기다리는 B 때문에 거절되면 안 된다: {c:?}");
        // 기다리는 작업의 동시 상한.
        let wide = limit(16);
        let mut rejected = false;
        for i in 0..(MAX_WAITING_BACKGROUND_JOBS + 2) {
            let r = spawn_background_delegate(&dir, Some(&wide), &format!("W{i}"), "executor", &format!("s09-w{i}"), &obj("W"), &[], &["s09-a".to_string()], shown());
            if let Err(why) = &r {
                assert!(why.contains("waiting for dependencies"), "{why}");
                rejected = true;
                break;
            }
        }
        assert!(rejected, "기다리는 작업에는 상한이 있다");
        // 모두 끝나면 자리를 돌려준다.
        assert!(wait_until(Duration::from_secs(30), || BACKGROUND_WAITING.load(std::sync::atomic::Ordering::SeqCst) == 0));
        assert!(wait_until(Duration::from_secs(30), || running_background_jobs() == 0));
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/44 S-09 후속: 의존이 한꺼번에 풀려도 실행 한도(`defaultConcurrency`)를 넘어 동시에 돌지 않는다.
    #[test]
    fn s09_released_waiters_still_respect_the_execution_limit() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("s09b");
        let (now, peak): (std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicUsize>) = Default::default();
        let (now_c, peak_c) = (now.clone(), peak.clone());
        set_delegate_runner(Some(Box::new(move |_a, _t, o| {
            if o.contains("[A]") {
                std::thread::sleep(Duration::from_millis(800));
                return (true, "ok".into());
            }
            let n = now_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            peak_c.fetch_max(n, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(500));
            now_c.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            (true, "ok".into())
        })));
        let mut one = crate::config::Settings::default();
        one.raw = json!({ "backgroundTasks": { "defaultConcurrency": 1 } });
        let obj = |t: &str| crate::multiedit::SubagentRunner::build_objective(t, "p", &[], &[], "");
        spawn_background_delegate(&dir, Some(&one), "A", "executor", "s09b-a", &obj("A"), &[], &[], shown()).expect("A");
        for (title, tid) in [("B", "s09b-b"), ("C", "s09b-c"), ("D", "s09b-d")] {
            spawn_background_delegate(&dir, Some(&one), title, "executor", tid, &obj(title), &[], &["s09b-a".to_string()], shown()).expect(title);
        }
        for tid in ["s09b-b", "s09b-c", "s09b-d"] {
            assert!(wait_until(Duration::from_secs(40), || task_status(&dir, tid).as_deref() == Some("completed")), "{tid} must finish");
        }
        assert_eq!(peak.load(std::sync::atomic::Ordering::SeqCst), 1, "한도 1 인데 풀려 나온 작업이 동시에 돌았다");
        assert!(wait_until(Duration::from_secs(10), || running_background_jobs() == 0));
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 대기 시간 상한을 넘기면 실패로 끝난다(영원히 기다리지 않는다).
    #[test]
    fn f5_the_dependency_wait_has_a_limit() {
        let _guard = DELEGATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bg_dir("f5");
        DEPENDENCY_WAIT_LIMIT_MS.store(600, std::sync::atomic::Ordering::Relaxed);
        set_delegate_runner(Some(Box::new(|_a, _t, o| {
            if o.contains("[A]") {
                std::thread::sleep(Duration::from_millis(2500));
            }
            (true, "ok".into())
        })));
        let a = bg_call(&dir, "A", &[]);
        let a_task = a.result["taskId"].as_str().unwrap().to_string();
        let b = bg_call(&dir, "B", &[a_task.clone()]);
        let b_task = b.result["taskId"].as_str().unwrap().to_string();
        let ok = wait_until(Duration::from_secs(8), || task_status(&dir, &b_task).as_deref() == Some("failed"));
        DEPENDENCY_WAIT_LIMIT_MS.store(30 * 60 * 1000, std::sync::atomic::Ordering::Relaxed);
        assert!(ok, "B must give up after the limit");
        assert!(wait_until(Duration::from_secs(20), || task_status(&dir, &a_task).as_deref() == Some("completed")));
        set_delegate_runner(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod qa35_tool_tests {
    use super::*;

    fn ws(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cc-qa35-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(ex: &mut ToolExecutor, dir: &Path, name: &str, input: Value) -> ToolOutcome {
        ex.execute(name, &input, dir, PermissionMode::WorkspaceWrite)
    }

    #[test]
    fn non_string_content_never_empties_a_file() {
        let dir = ws("content");
        std::fs::write(dir.join("k.json"), "{\"a\":1}\n").unwrap();
        let mut ex = ToolExecutor::new("session:qa35a");
        assert!(run(&mut ex, &dir, "read_file", json!({ "path": "k.json" })).ok);
        for bad in [json!({ "a": 2 }), json!([1]), json!(true), json!(3)] {
            let out = run(&mut ex, &dir, "write_file", json!({ "path": "k.json", "content": bad }));
            assert!(!out.ok, "{}", out.message);
            assert_eq!(std::fs::read_to_string(dir.join("k.json")).unwrap(), "{\"a\":1}\n");
        }
        assert!(!run(&mut ex, &dir, "write_file", json!({ "path": "new.txt", "content": {} })).ok);
        assert!(!dir.join("new.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_search_and_missing_replace_change_nothing() {
        let dir = ws("edit");
        let original = "line1\nline2\n";
        std::fs::write(dir.join("f.txt"), original).unwrap();
        let mut ex = ToolExecutor::new("session:qa35b");
        for input in [
            json!({ "path": "f.txt", "search": "", "replace": "X" }),
            json!({ "path": "f.txt", "search": "   ", "replace": "X" }),
            json!({ "path": "f.txt", "search": "", "replace": "X", "replaceAll": true }),
            json!({ "path": "f.txt", "edits": [{ "search": "line1" }] }),
            json!({ "path": "f.txt", "edits": [{ "replace": "X" }] }),
        ] {
            let out = run(&mut ex, &dir, "edit_file", input.clone());
            assert!(!out.ok, "{input} -> {}", out.message);
            assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), original, "{input}");
        }
        // 지우겠다고 명시한 삭제와 정확한 공백 치환은 된다.
        assert!(run(&mut ex, &dir, "edit_file", json!({ "path": "f.txt", "edits": [{ "search": "line1\n", "replace": "" }] })).ok);
        std::fs::write(dir.join("t.txt"), "a\tb\n").unwrap();
        assert!(run(&mut ex, &dir, "edit_file", json!({ "path": "t.txt", "search": "\t", "replace": " " })).ok);
        assert_eq!(std::fs::read_to_string(dir.join("t.txt")).unwrap(), "a b\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_read_does_not_allow_whole_file_overwrite() {
        let dir = ws("partial");
        let body: String = (1..=50).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("big.txt"), &body).unwrap();
        let mut ex = ToolExecutor::new("session:qa35c");
        assert!(run(&mut ex, &dir, "read_file", json!({ "path": "big.txt", "limit": 2 })).ok);
        let write = json!({ "path": "big.txt", "content": "short\n" });
        let out = run(&mut ex, &dir, "write_file", write.clone());
        assert!(!out.ok && out.message.contains("only part"), "{}", out.message);
        // 편집은 되지만 그것으로 전체를 본 것이 되지는 않는다.
        assert!(run(&mut ex, &dir, "edit_file", json!({ "path": "big.txt", "search": "line 1\n", "replace": "first\n" })).ok);
        assert!(!run(&mut ex, &dir, "write_file", write.clone()).ok);
        // 나머지를 이어 읽으면 허용된다.
        assert!(run(&mut ex, &dir, "read_file", json!({ "path": "big.txt", "limit": 20 })).ok);
        assert!(run(&mut ex, &dir, "read_file", json!({ "path": "big.txt", "offset": 21 })).ok);
        let out = run(&mut ex, &dir, "write_file", write);
        assert!(out.ok, "{}", out.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_searches_large_files_and_reports_skipped_ones() {
        let dir = ws("grep");
        let mut big = "x".repeat(1_200_000);
        big.push_str("\nNEEDLE_HERE\n");
        std::fs::write(dir.join("big.log"), &big).unwrap();
        let mut ex = ToolExecutor::new("session:qa35d");
        for input in [json!({ "pattern": "NEEDLE_HERE", "path": "big.log" }), json!({ "pattern": "NEEDLE_HERE" })] {
            let out = run(&mut ex, &dir, "grep", input);
            assert_eq!(out.result["matches"].as_array().map(Vec::len), Some(1), "{}", out.result);
        }
        std::fs::write(dir.join("huge.log"), vec![b'x'; 11 * 1024 * 1024]).unwrap();
        let out = run(&mut ex, &dir, "grep", json!({ "pattern": "NEEDLE_HERE" }));
        assert_eq!(out.result["skippedLargeFiles"][0], "huge.log", "{}", out.result);
        assert!(out.message.contains("NOT searched"), "{}", out.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_file_handles_several_files_deletion_and_final_newline() {
        let dir = ws("patch");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+uno\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+fresh\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n";
        let mut ex = ToolExecutor::new("session:qa35e");
        let out = run(&mut ex, &dir, "patch_file", json!({ "patch": patch }));
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "uno\n");
        assert_eq!(std::fs::read_to_string(dir.join("new.txt")).unwrap(), "fresh\n");
        assert!(!dir.join("gone.txt").exists());
        let targets = crate::permissions::write_targets_of(&json!({ "patch": patch }));
        assert_eq!(targets, vec!["a.txt", "new.txt", "gone.txt"]);
        assert!(crate::permissions::confirmation_reason("write", &json!({ "patch": patch }), &dir).is_some());
        // 한 파일이라도 맞지 않으면 아무것도 쓰지 않는다.
        let broken = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-uno\n+dos\n--- a/new.txt\n+++ b/new.txt\n@@ -1 +1 @@\n-nope\n+x\n";
        assert!(!run(&mut ex, &dir, "patch_file", json!({ "patch": broken })).ok);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "uno\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deletion_patches_are_recognised_with_every_header_spelling_the_applier_accepts() {
        let dir = ws("delvariants");
        for header in [
            "--- a/x.txt\n+++ /dev/null\n",
            "--- a/x.txt\n+++ /dev/null\t2024-01-01 00:00:00\n",
            "--- a/x.txt\n+++  /dev/null\n",
            "--- x.txt\t2024-01-01\n+++ /dev/null\t2024-01-02\n",
        ] {
            let patch = format!("{header}@@ -1 +0,0 @@\n-bye\n");
            let input = json!({ "patch": patch });
            assert!(crate::permissions::confirmation_reason("write", &input, &dir).is_some(), "{header:?}");
            assert_eq!(crate::permissions::write_targets_of(&input), vec!["x.txt"], "{header:?}");
            std::fs::write(dir.join("x.txt"), "bye\n").unwrap();
            let mut ex = ToolExecutor::new("session:qa35del");
            assert!(run(&mut ex, &dir, "patch_file", input).ok, "{header:?}");
            assert!(!dir.join("x.txt").exists(), "the applier deletes it, so the permission check must ask: {header:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_headers_only_lose_a_and_b_when_both_sides_use_them_and_hunk_lines_are_not_headers() {
        let sections = patch_sections("--- a.txt\n+++ b.txt\n@@ -1 +1 @@\n-x\n+y\n");
        assert_eq!(sections[0].target, "b.txt");
        let sections = patch_sections("--- a/dir/a.txt\n+++ b/dir/a.txt\n@@ -1 +1 @@\n-x\n+y\n");
        assert_eq!(sections[0].target, "dir/a.txt");
        // 줄 `-- x` 를 지우고 `++ y` 를 더하는 hunk — 파일 머리말이 아니다.
        let patch = "--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1,2 @@\n--- x\n+++ y\n keep\n";
        let sections = patch_sections(patch);
        assert_eq!(sections.len(), 1, "{:?}", sections.iter().map(|s| s.target.clone()).collect::<Vec<_>>());
        assert_eq!(sections[0].target, "f.txt");
        let dir = ws("hdrs");
        std::fs::write(dir.join("f.txt"), "-- x\nkeep\n").unwrap();
        let mut ex = ToolExecutor::new("session:qa35hdr");
        assert!(run(&mut ex, &dir, "patch_file", json!({ "patch": patch })).ok);
        assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), "++ y\nkeep\n");
        // `./a.txt` 와 `a.txt` 는 같은 파일이다.
        let twice = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-1\n+2\n--- a/./a.txt\n+++ b/./a.txt\n@@ -1 +1 @@\n-2\n+3\n";
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        let out = run(&mut ex, &dir, "patch_file", json!({ "patch": twice }));
        assert!(!out.ok && out.message.contains("twice"), "{}", out.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_file_is_not_returned_as_text() {
        let dir = ws("bin");
        std::fs::write(dir.join("b.bin"), [0u8, 159, 146, 150, 0, 1]).unwrap();
        let mut ex = ToolExecutor::new("session:qa35f");
        let out = run(&mut ex, &dir, "read_file", json!({ "path": "b.bin" }));
        assert!(!out.ok && out.result["binary"] == true, "{}", out.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn document_creators_keep_existing_files_and_honor_inputs() {
        let dir = ws("docs");
        std::fs::write(dir.join("src.py"), "print(1)\n").unwrap();
        std::fs::write(dir.join("pic.png"), "keep").unwrap();
        let mut ex = ToolExecutor::new("session:qa35g");
        for (tool, input) in [
            ("docx_create", json!({ "path": "src.py", "paragraphs": ["x"] })),
            ("pdf_create", json!({ "path": "src.py", "lines": ["x"] })),
            ("image_create", json!({ "path": "pic.png", "width": 2, "height": 2 })),
        ] {
            assert!(!run(&mut ex, &dir, tool, input).ok, "{tool}");
        }
        assert_eq!(std::fs::read_to_string(dir.join("src.py")).unwrap(), "print(1)\n");
        assert_eq!(std::fs::read_to_string(dir.join("pic.png")).unwrap(), "keep");
        assert!(!run(&mut ex, &dir, "image_create", json!({ "path": "huge.png", "width": 100000, "height": 100000 })).ok);
        assert!(!run(&mut ex, &dir, "image_create", json!({ "path": "photo.jpg", "width": 2, "height": 2 })).ok);
        // 제어 문자가 섞여도 문서는 읽힌다.
        assert!(run(&mut ex, &dir, "docx_create", json!({ "path": "c.docx", "paragraphs": ["a\u{1}b & <c>"] })).ok);
        let read = run(&mut ex, &dir, "docx_read", json!({ "path": "c.docx" }));
        assert!(read.result.to_string().contains("ab & <c>"), "{}", read.result);
        // 수식은 수식으로 저장되고, 계산값이 없어도 읽을 때 남는다.
        let sheets = json!([{ "name": "S", "rows": [[1, 2, "=A1+B1", "== 구분 ==", { "type": "string", "value": "=글자" }]] }]);
        assert!(run(&mut ex, &dir, "excel_create", json!({ "path": "f.xlsx", "sheets": sheets })).ok);
        let read = run(&mut ex, &dir, "excel_read", json!({ "path": "f.xlsx", "sheet": "S" }));
        let cells = read.result["cells"].as_array().cloned().unwrap_or_default();
        assert_eq!(cells.len(), 5, "{}", read.result);
        assert_eq!(cells[2]["formula"], "=A1+B1");
        assert_eq!(cells[3]["value"], "== 구분 ==");
        assert_eq!(cells[4]["value"], "=글자");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_create_uses_the_requested_color() {
        let dir = ws("color");
        let mut ex = ToolExecutor::new("session:qa35h");
        assert!(run(&mut ex, &dir, "image_create", json!({ "path": "red.png", "width": 1, "height": 1, "r": 255, "g": 0, "b": 0 })).ok);
        let png = std::fs::read(dir.join("red.png")).unwrap();
        let at = png.windows(4).position(|w| w == b"IDAT").unwrap();
        let len = u32::from_be_bytes(png[at - 4..at].try_into().unwrap()) as usize;
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&png[at + 4..at + 4 + len]), &mut raw).unwrap();
        assert_eq!(raw, vec![0, 255, 0, 0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn excel_read_schema_exposes_optional_sheet_property() {
        let specs = office_specs();
        let spec = specs
            .iter()
            .find(|s| s.name == "excel_read")
            .expect("excel_read tool spec");
        let def = spec_to_definition(spec);
        let params = &def["function"]["parameters"];
        let props = params["properties"].as_object().expect("properties");
        assert!(props.contains_key("path"));
        assert!(props.contains_key("sheet"), "sheet must remain advertised as an optional property");
        assert!(props.contains_key("range"));
        let req = params["required"].as_array().expect("required");
        assert_eq!(req, &vec![json!("path")]);
    }

    #[test]
    fn skill_cache_key_stamps_installed_plugin_paths_settings_and_case_insensitive_dedup() {
        let dir = ws("p1-12-stamps");
        let _root = crate::session::TestRootGuard::set(&dir);
        let home = dir.join("fake-home");
        let ext_plug = dir.join("external-plugin");
        let ext_skill_dir = ext_plug.join("skills").join("CustomSkill");
        std::fs::create_dir_all(&ext_skill_dir).unwrap();
        std::fs::create_dir_all(home.join(".claude").join("plugins")).unwrap();
        let ext_skill_file = ext_skill_dir.join("SKILL.md");
        std::fs::write(&ext_skill_file, "---\nname: CustomSkill\ndescription: v1\n---\nbody v1\n").unwrap();
        std::fs::write(
            home.join(".claude").join("plugins").join("installed_plugins.json"),
            json!({
                "plugins": {
                    "custom@mkt": [{ "installPath": ext_plug.to_string_lossy(), "scope": "user" }]
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.join(".claude").join("settings.json"),
            json!({ "enabledPlugins": { "custom@mkt": true } }).to_string(),
        )
        .unwrap();

        let cfg = json!({
            "integrations": {
                "claudeCompat": { "enabled": true, "loadSkills": true, "autoLoadGlobalPlugins": true }
            }
        });
        let idx1 = build_desktop_skills_index_cached(&dir, &cfg, false, Some(&home));
        assert!(idx1.list().iter().any(|r| r.name == "CustomSkill"));

        // 대소문자만 다른 Claude 스킬 중복은 데스크톱 인덱스에서도 걸러진다.
        let ws_skill_dir = dir.join("customskill-ws");
        std::fs::create_dir_all(&ws_skill_dir).unwrap();
        std::fs::write(
            ws_skill_dir.join("SKILL.md"),
            "---\nname: customskill\ndescription: ws wins\n---\nws body\n",
        )
        .unwrap();
        let idx_dedup = build_desktop_skills_index_cached(&dir, &cfg, false, Some(&home));
        let matches: Vec<_> = idx_dedup
            .list()
            .iter()
            .filter(|r| r.name.eq_ignore_ascii_case("CustomSkill"))
            .collect();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].description, "ws wins");

        // installed_plugins.json 외부 installPath 와 enabledPlugins 변경 시 캐시 키가 바뀐다.
        let mut stamps_before = Vec::new();
        stamp_claude_skill_sources(&dir, Some(&home), &mut stamps_before);
        std::fs::write(&ext_skill_file, "---\nname: CustomSkill\ndescription: v2 longer\n---\nbody v2 longer\n").unwrap();
        std::fs::write(
            home.join(".claude").join("settings.json"),
            json!({ "enabledPlugins": { "custom@mkt": false } }).to_string(),
        )
        .unwrap();
        let mut stamps_after = Vec::new();
        stamp_claude_skill_sources(&dir, Some(&home), &mut stamps_after);
        assert_ne!(stamps_before, stamps_after);
        let idx2 = build_desktop_skills_index_cached(&dir, &cfg, false, Some(&home));
        assert!(!std::sync::Arc::ptr_eq(&idx_dedup, &idx2));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f02_patch_out_of_range_pure_addition_hunk_returns_err_without_panic() {
        let oob_patch = "--- a/x.txt\n+++ b/x.txt\n@@ -99,0 +99,1 @@\n+added\n";
        assert!(apply_patch("one\ntwo\n", oob_patch).is_err());
        assert!(apply_patch_preserving_mixed("one\r\ntwo\n", oob_patch).is_err());
        // 파일 끝 바로 뒤(start == len) 정상 추가는 허용된다.
        let eof_patch = "--- a/x.txt\n+++ b/x.txt\n@@ -3,0 +3,1 @@\n+three\n";
        assert_eq!(apply_patch("one\ntwo\n", eof_patch).unwrap(), "one\ntwo\nthree\n");
        assert_eq!(
            apply_patch_preserving_mixed("one\r\ntwo\n", eof_patch).unwrap(),
            "one\r\ntwo\nthree\n"
        );
    }

    /// TOOL-02: `@@ -N,0 … @@` 는 N 번째 줄 **뒤에** 넣는다(unified diff 규칙).
    #[test]
    fn tool02_pure_insertion_hunk_goes_after_the_named_line() {
        for (patch, expected) in [
            ("@@ -0,0 +1,1 @@\n+new\n", "new\none\ntwo\nthree\n"),
            ("@@ -1,0 +2,1 @@\n+new\n", "one\nnew\ntwo\nthree\n"),
            ("@@ -2,0 +3,1 @@\n+new\n", "one\ntwo\nnew\nthree\n"),
            ("@@ -3,0 +4,1 @@\n+new\n", "one\ntwo\nthree\nnew\n"),
            // 줄 수를 적지 않은 헤더는 예전처럼 그 줄 자리에 넣는다.
            ("@@ -1 +1 @@\n+new\n", "new\none\ntwo\nthree\n"),
        ] {
            assert_eq!(apply_patch("one\ntwo\nthree\n", patch).unwrap(), expected, "{patch}");
            let crlf = apply_patch_preserving_mixed("one\r\ntwo\r\nthree\r\n", patch).unwrap();
            assert_eq!(crlf.replace("\r\n", "\n"), expected, "{patch}");
        }
        assert!(apply_patch("one\n", "@@ -5,0 +6,1 @@\n+new\n").is_err());
    }

    #[test]
    fn f06_streaming_read_fingerprint_matches_sha256_prefix_and_f07_optional_paths() {
        let dir = ws("f06-stream");
        let p = dir.join("big.txt");
        let body = format!("{}\n", "hello-line-1234567890".repeat(120_000));
        std::fs::write(&p, &body).unwrap();
        let settings = crate::config::Settings::default();
        let meta = std::fs::metadata(&p).unwrap();
        let outcome = try_read_file_streaming_slice(
            &p,
            "big.txt",
            1,
            Some(5),
            meta.len(),
            &dir,
            Some(&settings),
            false,
        )
        .expect("streaming slice");
        let fp = outcome.result["fingerprint"].as_str().unwrap();
        assert_eq!(fp, file_fingerprint(&dir, "big.txt").unwrap());

        let opt_cfg = json!({
            "optional": {
                "calendar": { "enabled": true },
                "telegram": { "enabled": true },
                "otel": { "enabled": true },
                "oauth": { "enabled": true }
            }
        });
        let names: Vec<String> = visible_definitions_with_settings(VisibilityMode::Full, &opt_cfg)
            .into_iter()
            .filter_map(|v| v["function"]["name"].as_str().map(String::from))
            .collect();
        for tool in ["calendar_status", "telegram_status", "otel_status", "oauth_status"] {
            assert!(names.iter().any(|n| n == tool), "missing optional tool {tool}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod plan32_tests {
    use super::*;

    fn ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cc-y32-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(ex: &mut ToolExecutor, dir: &Path, name: &str, input: Value) -> ToolOutcome {
        ex.execute(name, &input, dir, PermissionMode::WorkspaceWrite)
    }

    /// Y-08: 아주 큰 `limit` 이 `start + limit` 덧셈을 넘치게 하지 않는다.
    #[test]
    fn read_file_with_a_huge_limit_does_not_overflow() {
        let dir = ws("limit");
        std::fs::write(dir.join("a.txt"), "a\nb\nc\n").unwrap();
        let mut ex = ToolExecutor::new("session:y08");
        let out = run(&mut ex, &dir, "read_file", json!({ "path": "a.txt", "offset": 2, "limit": u64::MAX }));
        assert!(out.ok, "{}", out.message);
        assert_eq!(out.result["content"], "b\nc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/43 R-01: 64 MiB 넘는 UTF-16(BOM) 파일은 스트리밍이 못 읽어 `std::fs::read` 로 통째로 올라가던 것 — 거절한다.
    #[test]
    fn a_huge_utf16_file_is_refused_instead_of_loaded_whole() {
        use std::io::Write;
        let dir = ws("utf16huge");
        let mut f = std::fs::File::create(dir.join("big16.txt")).unwrap();
        f.write_all(&[0xFF, 0xFE, b'a', 0]).unwrap();
        f.set_len(65 * 1024 * 1024).unwrap();
        drop(f);
        let mut ex = ToolExecutor::new("session:r01");
        let out = run(&mut ex, &dir, "read_file", json!({ "path": "big16.txt" }));
        assert!(!out.ok, "{}", out.message);
        assert_eq!(out.result["tooLarge"], true);
        assert!(out.message.contains("UTF-16"), "{}", out.message);
        // 작은 UTF-16 파일은 그대로 읽힌다.
        std::fs::write(dir.join("small16.txt"), [0xFF, 0xFE, b'h', 0, b'i', 0]).unwrap();
        let ok = run(&mut ex, &dir, "read_file", json!({ "path": "small16.txt" }));
        assert!(ok.ok, "{}", ok.message);
        assert_eq!(ok.result["content"], "hi");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Y-09: `edit_file` 의 `patch` 모드가 실행기 경로에서 사전 검증에 막히지 않는다.
    #[test]
    fn edit_file_patch_mode_passes_validation() {
        let dir = ws("editpatch");
        std::fs::write(dir.join("e.txt"), "one\n").unwrap();
        let mut ex = ToolExecutor::new("session:y09a");
        let patch = "--- a/e.txt\n+++ b/e.txt\n@@ -1 +1 @@\n-one\n+uno\n";
        let out = run(&mut ex, &dir, "edit_file", json!({ "path": "e.txt", "patch": patch }));
        assert!(out.ok, "{}", out.message);
        assert_eq!(std::fs::read_to_string(dir.join("e.txt")).unwrap(), "uno\n");
        // 아무 모드도 없으면 여전히 거절한다.
        assert!(!run(&mut ex, &dir, "edit_file", json!({ "path": "e.txt" })).ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Y-09: 읽고 → patch_file 로 고치고 → write_file 로 덮어쓰는 순서가 자기 패치 때문에 막히지 않는다.
    #[test]
    fn write_file_after_own_patch_file_is_not_treated_as_an_external_change() {
        let dir = ws("patchfresh");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let mut ex = ToolExecutor::new("session:y09b");
        assert!(run(&mut ex, &dir, "read_file", json!({ "path": "a.txt" })).ok);
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+uno\n";
        assert!(run(&mut ex, &dir, "patch_file", json!({ "patch": patch })).ok);
        let out = run(&mut ex, &dir, "write_file", json!({ "path": "a.txt", "content": "final\n" }));
        assert!(out.ok, "{}", out.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shell_output_over_the_kept_size_ends_with_a_mark_and_has_no_gap() {
        let dir = std::env::temp_dir().join(format!("cc-spill-max-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let command = if cfg!(windows) {
            "$a = 'x' * 1048576; 1..9 | ForEach-Object { $a }; 'tail-line'"
        } else {
            "a=$(head -c 1048576 /dev/zero | tr '\\0' x); for i in 1 2 3 4 5 6 7 8 9; do printf '%s\\n' \"$a\"; done; echo tail-line"
        };
        let (outcome, _) = run_bash_with_cancel(command, &dir, Duration::from_secs(120), None, None);
        let id = outcome.result["fullOutputArtifactId"].as_str().expect("saved");
        let full = crate::gate::ArtifactRepository::open(&dir).get(id).expect("artifact");
        assert!(full.trim_end().ends_with("[output cut at 8 MiB]"), "{} bytes", full.len());
        assert!(!full.contains("tail-line"), "a later line must not be joined on after the cut");
        assert!(outcome.result["fullOutputNote"].as_str().unwrap().contains("8 MiB"));
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cut_shell_output_is_kept_whole_for_context_restore() {
        let dir = std::env::temp_dir().join(format!("cc-spill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let command = if cfg!(windows) {
            "1..6000 | ForEach-Object { \"row $_ \" + ('x' * 80) }"
        } else {
            "i=1; while [ $i -le 6000 ]; do printf 'row %s %080d\\n' $i 0; i=$((i+1)); done"
        };
        let (outcome, _) = run_bash_with_cancel(command, &dir, Duration::from_secs(120), None, None);
        assert!(outcome.result["stdout"].as_str().unwrap().contains("output truncated"));
        let id = outcome.result["fullOutputArtifactId"].as_str().expect("saved");
        let full = crate::gate::ArtifactRepository::open(&dir).get(id).expect("artifact");
        assert!(full.contains("row 3000 ") && full.lines().count() >= 6000);
        let _ = std::fs::remove_dir_all(crate::storage::root(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
