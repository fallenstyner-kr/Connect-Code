/** Log contract: pure protocol normalization; no logging or persistent side effects. */
import { isDeepStrictEqual } from "node:util";
import { normalizeToolInput, normalizeToolName, toSnakeCase } from "../engine/tools/ToolName.js";
import type { ToolCallErrorReason, ToolUseBlock } from "./types.js";

export interface ProviderToolCallInput {
  id?: string;
  name?: string;
  input?: unknown;
  arguments?: unknown;
}

export type ProviderToolCallBridgeResult =
  | { ok: true; toolCall: ToolUseBlock }
  | { ok: false; name: string; message: string; reason: ToolCallErrorReason };

export function normalizeProviderToolCall(call: ProviderToolCallInput): ProviderToolCallBridgeResult {
  const hasName = typeof call.name === "string" && call.name.trim().length > 0;
  const rawName = hasName ? call.name!.trim() : "unknown";
  const name = normalizeToolName(rawName);
  const parsed = parseProviderToolInput(call.input ?? call.arguments ?? {});
  // Plan 122 RC-08: a call with no name is `missing-name`; an unparseable arguments payload is
  // `invalid-json` (the JSON-repair passes in parseProviderToolInput already ran and failed).
  if (!hasName) return { ok: false, name, message: "tool call had no name", reason: "missing-name" };
  if (!parsed.ok) return { ok: false, name, message: parsed.message, reason: "invalid-json" };
  const input = normalizeProviderToolInput(name, parsed.value);
  // Plan 167 review (security L-1): an input nested so deeply that JSON.stringify overflows the stack (≈4,800 levels on
  // Node 24 — a few KB of brackets) would make every later re-send and session save throw. Refuse it here, as a
  // structured tool-call error the model can correct, instead of executing it. Fixed wording — no argument text.
  if (!isSerializable(input)) return { ok: false, name, message: "tool arguments are nested too deeply", reason: "invalid-json" };
  return {
    ok: true,
    toolCall: {
      id: typeof call.id === "string" && call.id.trim() ? call.id : createToolCallId(name),
      name,
      input,
    },
  };
}

function isSerializable(value: unknown): boolean {
  try {
    JSON.stringify(value);
    return true;
  } catch {
    return false;
  }
}

/** Plan 167 F-08: 원문을 보존하는 상한(UTF-8 바이트). 큰 인자(파일 쓰기)는 이미 `input` 에 있어 넘으면 세션이 약 2배가 된다. */
export const MAX_RAW_TOOL_ARGUMENTS_BYTES = 32 * 1024;

/**
 * 모델이 낸 인자 원문을 tool call 에 붙인다 (Plan 167 F-08).
 *
 * 붙이는 조건은 셋이다 — 원문이 repair 없이 `JSON.parse` 되고, 그 결과가 정규화된 `input` 과 같고(별칭·키 정규화로
 * 바뀌었으면 원문은 실행한 인자가 아니다), 32KB 이하. 하나라도 아니면 원래 호출을 그대로 돌려준다 — 재전송은 지금처럼
 * `input` 재직렬화다. 로그 계약: 계측 없음(순수 함수).
 */
export function attachRawArguments(toolCall: ToolUseBlock, raw: string): ToolUseBlock {
  if (Buffer.byteLength(raw, "utf8") > MAX_RAW_TOOL_ARGUMENTS_BYTES) return toolCall;
  if (!rawArgumentsMatch(raw, toolCall.input)) return toolCall;
  return { ...toolCall, rawArguments: raw };
}

/**
 * 원문이 유효한 JSON 이고 `input` 과 깊이 같은가 — 저장(`attachRawArguments`)과 재전송(`MessageAdapter`)이 같은 판정을 쓴다.
 * 판정할 수 없으면(파싱 실패, 깊은 중첩으로 `isDeepStrictEqual` 의 RangeError — 깊이 약 1,000 에서 난다) false: 원문을 쓰지 않고
 * 재직렬화로 돌아간다. 던지면 수신 쪽에서는 provider 스트림이, 송신 쪽에서는 그 뒤의 모든 요청이 죽는다(Plan 167 리뷰 보안 L-1).
 */
export function rawArgumentsMatch(raw: string, input: unknown): boolean {
  try {
    return isDeepStrictEqual(JSON.parse(raw), input ?? {});
  } catch {
    return false;
  }
}

/**
 * 글로 흘러나온 도구 호출 마크업의 시작 표식 — `extractToolCallBlocks` 가 호출로 읽는 봉투들이다 (종합 QA 2026-10-17, 4차 검토 LOW).
 * 대소문자를 가리지 않는다: 추출(`/gi`)과 provider 의 버퍼 판정(`toLowerCase`)이 이미 그렇다.
 */
// 태그 이름이 끝나야 봉투다 — `<invoke-button>` · `<tool_calls_summary>` 는 다른 태그다 (종합 QA 2026-10-17, 5차 검토 M2). 글 끝도 경계다(잘린 꼬리).
const TEXT_TOOL_CALL_MARKUP_START = /<(?:tool_call|invoke|function_calls)(?=[\s>/]|$)/gi;

/**
 * 멈춘 답에서 도구 호출 마크업부터 뒤를 버린다 (종합 QA 2026-10-17, 4차 검토 LOW).
 *
 * 마크업은 답이 아니라 실행하지 않기로 한 명령이다. 기록에 남으면 화면의 "중단됨" 아래에 보이고, 다음 요청에 실려 모델이 그것을 호출
 * 예시로 읽는다. 이 판정을 provider 의 중단 갈래와 런타임의 저장 갈래가 **같이** 쓴다 — 표식 목록을 두 곳에 두면 한쪽만 늘어난다.
 *
 * 코드 안의 표식은 건너뛴다 (종합 QA 2026-10-17, 5차 검토 M2). 위치를 가리지 않으면 펜스 · 인라인 백틱 안의 예시에서 잘려, provider 가
 * 쥐지 않아 사용자가 이미 본 문단이 저장 기록 · 재개 화면 · 다음 요청에서 사라졌다.
 */
export function cutAtTextToolCallMarkup(text: string): string {
  /*
   * 글을 한 번만 훑는다 (종합 QA 2026-10-17, r6 M3). 종전에는 후보마다 글 처음부터 펜스 상태를 다시 셌다 — 펜스 안 `<invoke …>`
   * 16k 개(432KB)에 3초, 중단 답 저장 · provider 의 upstream 중단에서 동기로. 후보는 앞에서 뒤로 오므로 줄 커서를 앞으로만 옮기며
   * 펜스 상태를 넘기고, 한 줄의 인라인 코드 구간은 그 줄에서 처음 필요할 때 한 번 계산한다. 판정 규칙은 그대로다:
   * 코드 펜스(``` · ~~~) 줄과 그 안은 코드, 닫히지 않은 펜스는 글 끝까지 코드(멈춘 답은 펜스 도중에 끊긴다), 같은 줄의 짝 맞은
   * 백틱 안은 코드, 닫히지 않은 백틱은 그 줄이 글의 마지막 줄일 때만(끊긴 꼬리) 코드.
   */
  let fence: string | undefined; // 지금 줄 **앞에서** 열린 펜스
  let lineStart = 0;
  let lineEnd = -1;
  let line = "";
  let marker: string | undefined;
  let spans: Array<{ start: number; end: number }> | undefined;
  let spanIndex = 0;
  for (const match of text.matchAll(TEXT_TOOL_CALL_MARKUP_START)) {
    const at = match.index;
    while (at > lineEnd) {
      if (lineEnd >= 0) {
        // 앞 줄을 떠난다 — 펜스 상태만 넘긴다.
        if (fence !== undefined) {
          if (marker !== undefined && marker[0] === fence[0] && marker.length >= fence.length && line.trim() === marker) fence = undefined;
        } else if (marker !== undefined) {
          fence = marker;
        }
        lineStart = lineEnd + 1;
      }
      const newline = text.indexOf("\n", lineStart);
      lineEnd = newline < 0 ? text.length : newline;
      line = text.slice(lineStart, lineEnd);
      marker = /^ {0,3}(`{3,}|~{3,})/.exec(line)?.[1];
      spans = undefined;
      spanIndex = 0;
    }
    if (fence !== undefined || marker !== undefined) continue; // 펜스 안이거나 펜스 줄
    spans ??= inlineCodeSpans(line);
    const offset = at - lineStart;
    while (spanIndex < spans.length && offset >= spans[spanIndex]!.end) spanIndex += 1;
    const span = spans[spanIndex];
    const inside = span !== undefined && span.start < offset && (span.end !== Infinity || lineEnd === text.length);
    if (!inside) return text.slice(0, at);
  }
  return text;
}

/**
 * 한 줄의 인라인 코드 구간 — 여는 백틱 줄기와 길이가 같은 다음 줄기까지 (r6 M3). 짝이 없는 줄기부터 줄 끝까지는 `end: Infinity` 다
 * (그 줄이 글의 마지막 줄일 때만 코드다). 줄기를 앞으로만 읽으므로 줄 길이에 선형이다.
 */
function inlineCodeSpans(line: string): Array<{ start: number; end: number }> {
  const spans: Array<{ start: number; end: number }> = [];
  const run = /`+/g;
  for (let open = run.exec(line); open; open = run.exec(line)) {
    const ticks = open[0];
    let close: RegExpExecArray | null;
    do close = run.exec(line); while (close && close[0] !== ticks);
    spans.push({ start: open.index, end: close ? close.index : Infinity });
    if (!close) break;
  }
  return spans;
}

export function extractTextToolCalls(text: string, allowedToolNames: string[] = []): ToolUseBlock[] {
  const allowed = new Set(allowedToolNames.map((name) => normalizeToolName(name)));
  const blocks = extractToolCallBlocks(text);
  const calls: ToolUseBlock[] = [];
  for (const block of blocks) {
    const parsed = parseJsonTextToolCall(block, allowed) ?? parseXmlTextToolCall(block, allowed);
    if (!parsed) continue;
    const normalized = normalizeProviderToolCall(parsed);
    if (normalized.ok) calls.push(normalized.toolCall);
  }
  return calls;
}

export function parseProviderToolInput(value: unknown): { ok: true; value: unknown } | { ok: false; message: string } {
  if (typeof value !== "string") return { ok: true, value: value ?? {} };
  const trimmed = value.trim();
  if (!trimmed) return { ok: true, value: {} };
  try {
    return { ok: true, value: JSON.parse(trimmed) };
  } catch {
    let extracted: string | undefined;
    try {
      extracted = extractFirstJsonObject(trimmed);
      if (extracted) {
        try {
          return { ok: true, value: JSON.parse(extracted) };
        } catch {
          // Fall through to the control-char salvage below.
        }
      }
    } catch {
      // extractFirstJsonObject threw (e.g. depth exceeded); fall through.
    }
    // Plan 76: weak local models routinely emit a whole markdown document as write_file's `content`
    // with LITERAL newlines/tabs inside the JSON string — which JSON forbids, so JSON.parse fails and
    // the tool call is dropped (the autopilot "tool arguments were not valid JSON" failure). Re-escape
    // control characters that appear while inside a string, then retry. Structure outside strings is
    // untouched, so this repairs the string payload without ever fabricating fields.
    const repaired = escapeControlCharsInStrings(extracted ?? trimmed);
    if (repaired !== (extracted ?? trimmed)) {
      try {
        return { ok: true, value: JSON.parse(repaired) };
      } catch {
        // Fall through to the error below.
      }
    }
    return { ok: false, message: "tool arguments were not valid JSON" };
  }
}

/**
 * Plan 76: re-escape control characters (raw newline/carriage-return/tab and other chars below U+0020)
 * that appear INSIDE a JSON string. Only characters while `inString` is true are escaped; the JSON
 * structure (braces, commas, keys) is left exactly as-is. This targets the single most common malformed
 * tool-arguments pattern from local models — a multi-line text value pasted in without escaping.
 */
function escapeControlCharsInStrings(text: string): string {
  let out = "";
  let inString = false;
  let escaped = false;
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (escaped) {
      out += char;
      escaped = false;
      continue;
    }
    if (char === "\\") {
      out += char;
      escaped = true;
      continue;
    }
    if (char === "\"") {
      inString = !inString;
      out += char;
      continue;
    }
    if (inString) {
      const code = char.charCodeAt(0);
      if (code < 0x20) {
        if (char === "\n") out += "\\n";
        else if (char === "\r") out += "\\r";
        else if (char === "\t") out += "\\t";
        else out += `\\u${code.toString(16).padStart(4, "0")}`;
        continue;
      }
    }
    out += char;
  }
  return out;
}

export function normalizeProviderToolInput(toolName: string, input: unknown): unknown {
  const normalized = normalizeToolInput(input);
  if (!normalized || typeof normalized !== "object" || Array.isArray(normalized)) return normalized ?? {};
  const values = normalized as Record<string, unknown>;
  const aliases = ARGUMENT_ALIASES[normalizeToolName(toolName)] ?? {};
  const out: Record<string, unknown> = {};
  // Pass 1: canonical fields (keys with no alias mapping) claim their slot first, so a stray alias
  // emitted alongside the real field (e.g. `shell` next to `command`) can never clobber it — Object.entries
  // order is otherwise arbitrary and a naive single pass let whichever key came last silently win.
  for (const [key, value] of Object.entries(values)) {
    const normalizedKey = toSnakeCase(key);
    if (!(normalizedKey in aliases)) out[normalizedKey] = value;
  }
  // Pass 2: aliased fields only fill a slot the canonical pass left empty.
  for (const [key, value] of Object.entries(values)) {
    const normalizedKey = toSnakeCase(key);
    const target = aliases[normalizedKey];
    if (target && !(target in out)) out[target] = value;
  }
  return out;
}

export const ARGUMENT_ALIASES: Record<string, Record<string, string>> = {
  bash: {
    cmd: "command",
    command_line: "command",
    commandline: "command",
    shell: "command",
    // Known to the executor table but not here until 2026-08-07 — the one real
    // drift the subset check in `tool-input-key-casing.test.ts` found on its
    // first run. This layer sees strictly rawer input than the executor does,
    // so it can never correctly know fewer aliases (GUI_Plan 44 감사 G-5).
    shell_command: "command",
  },
  read_file: pathAliases(),
  write_file: {
    ...pathAliases(),
    text: "content",
    value: "content",
  },
  edit_file: {
    ...pathAliases(),
    old_string: "search",
    old_str: "search",
    old_text: "search",
    search_text: "search",
    new_string: "replace",
    new_str: "replace",
    new_text: "replace",
    replacement: "replace",
    replace_text: "replace",
  },
  patch_file: {
    diff: "patch",
    unified_diff: "patch",
  },
  glob: {
    query: "pattern",
    glob: "pattern",
  },
  grep: {
    query: "pattern",
    search: "pattern",
    text: "pattern",
  },
  todo_write: {
    todo: "items",
    todos: "items",
    items_list: "items",
  },
  ask_user_question: {
    prompt: "question",
    text: "question",
    options: "choices",
  },
};

function pathAliases(): Record<string, string> {
  return {
    file: "path",
    file_path: "path",
    filepath: "path",
    filename: "path",
    path_name: "path",
  };
}

const MAX_TOOL_INPUT_JSON_DEPTH = 100;

function extractFirstJsonObject(value: string): string | undefined {
  const start = value.indexOf("{");
  if (start < 0) return undefined;
  let depth = 0;
  let inString = false;
  let escaped = false;
  for (let index = start; index < value.length; index += 1) {
    const char = value[index];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (char === "\\") {
      escaped = true;
      continue;
    }
    if (char === "\"") {
      inString = !inString;
      continue;
    }
    if (inString) continue;
    if (char === "{") {
      depth += 1;
      // Guard against pathological inputs that would push JSON.parse into a deep recursion
      // and trip native stack limits. 100 levels is well beyond any legitimate tool input.
      if (depth > MAX_TOOL_INPUT_JSON_DEPTH) {
        throw new Error(`tool input JSON exceeded maximum depth of ${MAX_TOOL_INPUT_JSON_DEPTH}`);
      }
    }
    if (char === "}") {
      depth -= 1;
      if (depth === 0) return value.slice(start, index + 1);
    }
  }
  return undefined;
}

// Plan 127 (D-05): Anthropic-style `<invoke name="tool">…</invoke>` blocks. A model trained on that
// dialect emits them as plain text when it is driven through a provider that does not speak it — the
// reported run leaked `<invoke name="patch_file">` and stray `</parameter></function></tool_call>`
// closers straight into the assistant message, so a real tool call was rendered as narration and the
// iteration did nothing. The block body is `<parameter name=…>` pairs, which parseXmlTextToolCall
// already understands; only the envelope was unrecognized. The tool name lives on the `invoke` tag
// itself, so it is injected as a synthetic `<parameter name="name">` for that parser to pick up.
const INVOKE_BLOCK = /<invoke\b[^>]*\bname\s*=\s*["']([^"']+)["'][^>]*>([\s\S]*?)<\/invoke>/gi;

function extractInvokeBlocks(text: string): string[] {
  const blocks: string[] = [];
  for (const match of text.matchAll(INVOKE_BLOCK)) {
    const name = match[1]?.trim();
    const body = match[2]?.trim();
    if (!name || !body) continue;
    blocks.push(`<parameter name="name">${name}</parameter>\n${body}`);
  }
  return blocks;
}

function extractToolCallBlocks(text: string): string[] {
  const blocks: string[] = [];
  const closed = /<tool_call\b[^>]*>([\s\S]*?)<\/tool_call>/gi;
  for (const match of text.matchAll(closed)) {
    if (match[1]?.trim()) blocks.push(match[1].trim());
  }
  if (blocks.length > 0) return blocks;
  // Checked before the `<tool_call` fallback below: the reported leak nests an <invoke> inside a
  // half-emitted `<tool_call>`/`</function_calls>` envelope, and the invoke tag is the reliable
  // signal (it carries the tool name) while the outer envelope is often unbalanced.
  const invokes = extractInvokeBlocks(text);
  if (invokes.length > 0) return invokes;
  const start = text.toLowerCase().indexOf("<tool_call");
  if (start < 0) {
    const rawJson = extractFirstJsonObject(stripMarkdownFenceHint(text));
    return rawJson ? [rawJson] : [];
  }
  const markerEnd = text.indexOf(">", start);
  const rest = markerEnd >= 0 ? text.slice(markerEnd + 1) : text.slice(start);
  return rest.trim() ? [rest.trim()] : [];
}

function stripMarkdownFenceHint(text: string): string {
  return text
    .replace(/^\s*```(?:json|javascript|js|typescript|ts)?\s*/i, "")
    .replace(/\s*```\s*$/i, "")
    .replace(/^\s*(?:json|javascript|js|typescript|ts)\s*\n/i, "");
}

function parseJsonTextToolCall(block: string, allowed: Set<string>): ProviderToolCallInput | undefined {
  const parsed = parseProviderToolInput(block);
  if (!parsed.ok || !parsed.value || typeof parsed.value !== "object" || Array.isArray(parsed.value)) return undefined;
  const value = parsed.value as Record<string, unknown>;
  const rawName = stringField(value, "name") ?? stringField(value, "tool") ?? stringField(value, "tool_name") ?? stringField(value, "function");
  if (!rawName) return undefined;
  const name = normalizeToolName(rawName);
  if (allowed.size > 0 && !allowed.has(name)) return undefined;
  return {
    name,
    input: value.arguments ?? value.input ?? value.parameters ?? stripNameFields(value),
  };
}

function parseXmlTextToolCall(block: string, allowed: Set<string>): ProviderToolCallInput | undefined {
  // Qwen's native textual form observed against the authenticated local server
  // (Plan 176). Accept only a complete single function and its named parameters;
  // the normal executor still applies schema validation and permission checks.
  const trimmed = block.trim();
  const fn = trimmed.match(/^<function=([A-Za-z_][\w.-]*)>/i);
  if (fn) {
    if (!trimmed.toLowerCase().endsWith("</function>")) return undefined;
    const name = normalizeToolName(fn[1]!);
    if (allowed.size > 0 ? !allowed.has(name) : !looksLikeToolName(name)) return undefined;
    const parameters = scanXmlParameters(trimmed.slice(fn[0].length, -"</function>".length), true);
    if (!parameters?.length) return undefined;
    const input: Record<string, unknown> = Object.create(null) as Record<string, unknown>;
    for (const parameter of parameters) {
      const key = toSnakeCase(parameter.name);
      if (["__proto__", "prototype", "constructor"].includes(key) || Object.hasOwn(input, key)) return undefined;
      const raw = decodeXml(parameter.value);
      input[key] = key === "content" ? raw.replace(/^\r?\n/, "").replace(/\r?\n$/, "") : raw.trim();
    }
    return { name, input };
  }
  const params = (scanXmlParameters(block, false) ?? [])
    .map((parameter) => ({ name: normalizeToolName(decodeXml(parameter.name)), value: decodeXml(parameter.value).trim() }))
    .filter((param) => param.name && param.value);
  if (params.length === 0) return undefined;

  const namedTool = params.find((param) => allowed.size === 0 ? looksLikeToolName(param.name) : allowed.has(param.name));
  if (namedTool) {
    return { name: namedTool.name, input: scalarToolInput(namedTool.name, namedTool.value) };
  }

  const nameParam = params.find((param) => ["name", "tool", "tool_name", "function"].includes(param.name));
  if (!nameParam) return undefined;
  const name = normalizeToolName(nameParam.value);
  if (allowed.size > 0 && !allowed.has(name)) return undefined;
  const argParam = params.find((param) => ["arguments", "args", "input", "parameters", "json"].includes(param.name));
  if (argParam) return { name, arguments: argParam.value };
  const input: Record<string, unknown> = {};
  for (const param of params) {
    if (param === nameParam) continue;
    input[param.name] = param.value;
  }
  return { name, input };
}

/** Single forward scan: a missing close must not retry at every nested opener. */
function scanXmlParameters(text: string, strict: boolean): Array<{ name: string; value: string }> | undefined {
  const header = strict ? /<parameter=([A-Za-z_][\w.-]*)>/gi : /<parameter\s+name=["']([^"']+)["']\s*>/gi;
  const closing = /<\/parameter>/gi;
  const parameters: Array<{ name: string; value: string }> = [];
  let cursor = 0;
  for (let match = header.exec(text); match; match = header.exec(text)) {
    if (strict && text.slice(cursor, match.index).trim()) return undefined;
    closing.lastIndex = header.lastIndex;
    const close = closing.exec(text);
    if (!close) return strict ? undefined : parameters;
    parameters.push({ name: match[1]!, value: text.slice(header.lastIndex, close.index) });
    cursor = closing.lastIndex;
    header.lastIndex = cursor;
  }
  if (strict && text.slice(cursor).trim()) return undefined;
  return parameters;
}

function scalarToolInput(toolName: string, value: string): unknown {
  switch (normalizeToolName(toolName)) {
    case "bash":
      return { command: value };
    case "read_file":
      return { path: value };
    case "glob":
      return { pattern: value };
    case "grep":
      return { pattern: value };
    default:
      return { input: value };
  }
}

function looksLikeToolName(name: string): boolean {
  return /^(bash|shell|read_file|readfile|write_file|writefile|edit_file|edit|patch_file|patchfile|glob|grep|todo_write|todowrite|registry_status|tool_search)$/i.test(name);
}

function stringField(value: Record<string, unknown>, key: string): string | undefined {
  const found = value[key];
  return typeof found === "string" && found.trim() ? found.trim() : undefined;
}

function stripNameFields(value: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, fieldValue] of Object.entries(value)) {
    if (["name", "tool", "tool_name", "function"].includes(key)) continue;
    out[key] = fieldValue;
  }
  return out;
}

function decodeXml(value: string): string {
  return value
    .replace(/&quot;/g, "\"")
    .replace(/&apos;/g, "'")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&");
}

// Monotonic counter so two tool_call blocks parsed from the SAME text response (which share
// Date.now() at millisecond resolution) never collide on id — a collision breaks tool_call/tool_result
// pairing and can produce a duplicate tool_use id in provider requests.
let toolCallIdCounter = 0;

function createToolCallId(name: string): string {
  toolCallIdCounter = (toolCallIdCounter + 1) % 1_000_000;
  return `tool-${name}-${Date.now().toString(36)}-${toolCallIdCounter.toString(36)}`;
}
