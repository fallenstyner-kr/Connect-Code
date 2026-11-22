/**
 * 원장 저장본 만들기 — Plan 168 §8.1.1(원장의 민감 정보, 리뷰 H5 · 3차 수정 H-4).
 *
 * 원장은 tool 메시지까지 기록하므로 그대로 두면 `.env` 를 `read_file` 한 결과가 영구히 남는다. 그래서 저장 전에:
 *
 * 1. **tool 메시지의 대상 경로** — 같은 `toolCallId` 의 assistant `toolCalls` 입력에서 얻는다.
 *    - `read_file` · `read_media_file` · `file_info` · `list_dir`: `path` / `paths`.
 *    - `bash`(별칭 `shell`): 명령 토큰 중 경로 모양 인자(`type .env` · `cat .env` 의 `.env`).
 *    - MCP · 알 수 없는 도구: 대상 미상 → 비밀 값 가림만.
 *    대상이 하나라도 민감하면 content 를 placeholder(원문 없음, 원본 해시만)로 바꾸고 `restricted` 로 기록한다.
 * 2. **결과가 여러 파일에서 오는 도구** — `grep` 은 구조화 결과의 `matches[].path`, `bash` 는 출력 줄 머리의 `<경로>:` 로 줄 단위
 *    판정한다. 민감 파일의 일치 줄은 그 파일당 placeholder 한 줄 `[sensitive file match omitted: <상대경로>]` 로 바꾼다. 이렇게
 *    일부만 바꾼 메시지는 `restricted` 가 아니다(다른 파일의 일치는 남는다) — `redacted` 로 표시한다.
 * 3. **민감 경로에 쓰는 호출의 인자** — assistant `toolCalls` 중 쓰기 대상(`PermissionPolicy.writeTargetsOf` — `path` · `from` ·
 *    `to` · `paths` · patch 머리)이 민감하면 그 호출의 arguments 를 placeholder(원본 인자 해시만)로 바꾸고 `restricted` 로 기록한다
 *    (리뷰 Medium: `write_file {path:".env", content}` 의 content 가 평문으로 남았다).
 * 4. **모든 메시지** — content 와 tool 인자에 `redactSecretValues`(경로를 줄이지 않는 비밀 값 가림)를 건다.
 *
 * 대상 판정 전에 tool 호출을 실행기와 **같은 정규화**(`normalizeToolCall` — `file_path` · `filePath` · `cmd` · `Command` 같은 별칭과
 * 대소문자)로 맞춘다 — 실행기는 별칭으로도 `.env` 를 읽는데 원본 키만 보면 그 출력이 평문으로 남는다(리뷰 High).
 *
 * 판정 입력은 작업공간 상대 경로(구분자 `/`)이고, win32 · macOS 에서는 대소문자를 무시한다(`.ENV` · `ID_RSA`). 모델에게 가는 결과는 바꾸지
 * 않는다(Plan 166 Q-2 — 읽기는 막지 않는다). 바뀌는 것은 원장 저장본뿐이다. 판정은 Plan 169 착지로 저장 판정용 추가 목록을 포함한
 * `isSensitiveForStorage` 다(`.npmrc` · `.netrc` 를 읽은 결과도 placeholder).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 변환이다. 파일계를 만지지 않는다.
 */
import * as path from "node:path";
import { createHash } from "node:crypto";
import type { ChatMessage, ToolUseBlock } from "../../providers/types.js";
import { writeTargetsOf } from "../permissions/PermissionPolicy.js";
import { isSensitiveForStorage } from "../permissions/SensitivePath.js";
import { redactSecretValues, SECRET_VALUE_RULES_VERSION } from "../runtime/LogRedaction.js";
import { EXECUTOR_ARGUMENT_ALIASES } from "../tools/EditInput.js";
import { normalizeToolCall } from "../tools/ToolCallNormalizer.js";
import { normalizeToolInput, normalizeToolName } from "../tools/ToolName.js";
import type { CanonicalMessageV1 } from "./CanonicalMessage.js";
import type { MessageSensitivity } from "./types.js";

export const SENSITIVE_PATH_RULES_VERSION = "sensitive-path/1";
export const SENSITIVE_MATCH_RULES_VERSION = "sensitive-file-match/1";
/**
 * 짝 호출이 view 에 없는 tool 결과(고아 — 옛 세션 · 가져온 기록) — 대상 경로를 판정할 수 없다. 원문(비밀 값만 가림)은 남기되
 * `restricted` 로 두어 색인 · 복원 대상에서 빼고, 조회에는 `read-only-archive` 로 표시한다(§8.5 — 실행 히스토리와 섞지 않는다).
 */
export const ORPHAN_TOOL_RESULT_RULES_VERSION = "orphan-tool-result/1";

/** 민감 tool 결과 대신 저장하는 내용 — 원문 없이 원본 해시만. 키 순서가 저장 형식이다. */
export function sensitivePlaceholder(originalSha256: string): string {
  return JSON.stringify({ placeholder: "sensitive tool output not stored", reason: "sensitive path", originalSha256 });
}

/** 민감 경로에 쓰는 호출의 인자 대신 저장하는 내용 — 원문 없이 원본 인자 문자열의 해시만. */
export function sensitiveArgumentsPlaceholder(originalArgumentsSha256: string): string {
  return JSON.stringify({ placeholder: "sensitive tool arguments not stored", reason: "sensitive path", originalSha256: originalArgumentsSha256 });
}

export function sensitiveMatchPlaceholder(relativePath: string): string {
  return `[sensitive file match omitted: ${relativePath}]`;
}

const PATH_INPUT_TOOLS: ReadonlySet<string> = new Set(["read_file", "read_media_file", "file_info", "list_dir"]);

export interface StorageContext {
  workspaceRoot: string;
  platform: NodeJS.Platform;
  /** 같은 view 에서 이 id 의 tool 호출을 찾는다(없으면 대상 미상). */
  toolCallFor: (toolCallId: string) => ToolUseBlock | undefined;
}

export interface StoredRepresentation {
  stored: CanonicalMessageV1;
  sensitivity: MessageSensitivity;
  redacted: boolean;
  /** 적용한 규칙 판 — 가리지 않았으면 빈 배열. */
  rules: string[];
}

function pathModule(platform: NodeJS.Platform): path.PlatformPath {
  return platform === "win32" ? path.win32 : path.posix;
}

/** 대상 문자열 → 작업공간 상대(`/` 구분). */
export function workspaceRelativeTarget(target: string, ctx: Pick<StorageContext, "workspaceRoot" | "platform">): string {
  const p = pathModule(ctx.platform);
  const rel = p.relative(ctx.workspaceRoot, p.resolve(ctx.workspaceRoot, target));
  return rel.split(p.sep).join("/").replace(/\\/g, "/");
}

/**
 * 저장 판정 — Plan 169 §6.1 착지로 `isSensitiveForStorage`(정규식 세 개 + 저장 판정용 추가 목록 `.npmrc` · `.netrc` · `*.kdbx` …,
 * Windows · macOS 는 대소문자 무시)로 바꿨다. 아티팩트 저장(게이트)도 같은 함수를 쓴다.
 */
export function isSensitiveTarget(target: string, ctx: Pick<StorageContext, "workspaceRoot" | "platform">): boolean {
  const cleaned = target.trim();
  if (!cleaned) return false;
  return isSensitiveForStorage(workspaceRelativeTarget(cleaned, ctx), ctx.platform);
}

/**
 * 실행기가 받을 모양으로 — 이름 별칭 · 키 대소문자 · 인자 별칭(`ToolExecutor` 와 같은 `normalizeToolCall`). 스키마 철자 복원은 필요 없다.
 *
 * 돌려주는 것은 **입력 변형의 목록**이다. 보통은 하나지만, 같은 인자를 두 철자로 다른 값으로 보낸 호출(`bash {command:"ls", cmd:"pwd"}`)은
 * `normalizeToolCall` 이 던진다 — 실행기는 그 호출을 거절하지만 assistant 턴은 뷰에 남는다. 그 예외가 sync 까지 올라가면 그 메시지가
 * 뷰에 있는 동안 이 세션의 모든 sync 가 실패했다(재검토 N1). 그래서 잡고, 키를 snake_case 로만 맞춘 입력에서 별칭 표의 **철자마다
 * 값 하나씩** 변형을 만든다 — 판정은 모든 변형을 본다(하나라도 민감하면 민감).
 */
function normalizedCalls(call: ToolUseBlock): Array<{ name: string; input: Record<string, unknown> }> {
  try {
    const normalized = normalizeToolCall(call.name, call.input, () => undefined);
    return [{ name: normalized.name, input: asRecord(normalized.input) }];
  } catch {
    const name = normalizeToolName(call.name);
    const snake = asRecord(normalizeToolInput(call.input));
    const table = EXECUTOR_ARGUMENT_ALIASES[name] ?? {};
    const base: Record<string, unknown> = { ...snake };
    const valuesByTarget = new Map<string, unknown[]>();
    for (const [from, to] of Object.entries(table)) {
      for (const key of [to, from]) {
        if (snake[key] === undefined) continue;
        const values = valuesByTarget.get(to) ?? [];
        if (!values.includes(snake[key])) values.push(snake[key]);
        valuesByTarget.set(to, values);
      }
      delete base[from];
    }
    const variants: Array<{ name: string; input: Record<string, unknown> }> = [];
    for (const [target, values] of valuesByTarget) {
      for (const value of values) variants.push({ name, input: { ...base, [target]: value } });
    }
    return variants.length > 0 ? variants : [{ name, input: base }];
  }
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

/**
 * 셸 명령의 낱말 — 셸 연산자 · 따옴표 · `,` · `+` · `=` 에서 끊는다(리뷰 M-4: `node -e "readFileSync('.env','utf8')"` · `--file=.env`). 플래그
 * (`-n`)는 뺀다. 글롭 낱말(`.env*`)은 글롭 문자를 뗀 바탕 이름도 함께 낸다. 문자열을 이어 붙여 만든 경로(`'.e'+'nv'`)처럼 실행해야만 아는
 * 대상은 정적 판정의 한계다(Plan 169 §15.7).
 */
export function commandPathTokens(command: string): string[] {
  const tokens: string[] = [];
  for (const raw of command.split(/[\s|;&<>()'"`,+=]+/)) {
    const token = raw.replace(/^@/, "");
    if (!token || token.startsWith("-")) continue;
    tokens.push(token);
    if (/[*?[\]{}]/.test(token)) {
      const base = token.replace(/[*?[\]{}].*$/, "");
      if (base && base !== token && !base.endsWith("/") && !base.endsWith("\\")) tokens.push(base);
    }
  }
  return tokens;
}

/** tool 호출 입력에서 판정 대상 경로를 뽑는다. `undefined` = 대상 미상(MCP · 알 수 없는 도구). */
export function toolTargets(call: ToolUseBlock): string[] | undefined {
  let targets: string[] | undefined;
  for (const { name, input } of normalizedCalls(call)) {
    if (PATH_INPUT_TOOLS.has(name)) {
      targets ??= [];
      if (typeof input.path === "string") targets.push(input.path);
      if (Array.isArray(input.paths)) for (const value of input.paths) if (typeof value === "string") targets.push(value);
    } else if (name === "bash") {
      targets ??= [];
      if (typeof input.command === "string") targets.push(...commandPathTokens(input.command));
    }
  }
  return targets;
}

/** 이 호출이 민감 경로에 쓰는가 — 쓰기 정책과 같은 대상 추출(`writeTargetsOf`)을 정규화한 입력(변형 모두)에 건다. */
function writesSensitivePath(call: ToolUseBlock, ctx: Pick<StorageContext, "workspaceRoot" | "platform">): boolean {
  return normalizedCalls(call).some(({ input }) => writeTargetsOf(input).some((target) => isSensitiveTarget(target, ctx)));
}

/** 출력 한 줄 머리의 `<경로>:` — 드라이브 문자 경로(`D:\a\.env:3:x`)는 두 번째 `:` 까지. 경로 모양이 아니면 `undefined`. */
export function leadingPathOfLine(line: string): string | undefined {
  const drive = /^([A-Za-z]:[\\/][^:\r\n]*):/.exec(line);
  if (drive) return drive[1];
  const plain = /^([^:\s][^:\r\n]*?):/.exec(line);
  return plain ? plain[1] : undefined;
}

/**
 * 여러 줄 문자열에서 민감 파일 머리의 줄을 파일당 placeholder 한 줄로 바꾼다. 바뀐 것이 없으면 같은 문자열을 돌려준다.
 */
export function omitSensitiveFileLines(text: string, ctx: Pick<StorageContext, "workspaceRoot" | "platform">): string {
  if (!text.includes("\n") && !text.includes(":")) return text;
  const lines = text.split("\n");
  const seen = new Set<string>();
  let changed = false;
  const out: string[] = [];
  for (const line of lines) {
    const head = leadingPathOfLine(line);
    if (head !== undefined && isSensitiveTarget(head, ctx)) {
      changed = true;
      const rel = workspaceRelativeTarget(head, ctx);
      if (!seen.has(rel)) {
        seen.add(rel);
        out.push(sensitiveMatchPlaceholder(rel));
      }
      continue;
    }
    out.push(line);
  }
  return changed ? out.join("\n") : text;
}

/** JSON 값 안의 모든 문자열에 `omitSensitiveFileLines` 를 건다(깊이 제한). 바뀌었는지 함께 돌려준다. */
function omitInJsonStrings(value: unknown, ctx: Pick<StorageContext, "workspaceRoot" | "platform">, depth = 0): { value: unknown; changed: boolean } {
  if (depth > 6) return { value, changed: false };
  if (typeof value === "string") {
    const next = omitSensitiveFileLines(value, ctx);
    return { value: next, changed: next !== value };
  }
  if (Array.isArray(value)) {
    let changed = false;
    const next = value.map((item) => {
      const result = omitInJsonStrings(item, ctx, depth + 1);
      changed ||= result.changed;
      return result.value;
    });
    return { value: changed ? next : value, changed };
  }
  if (value && typeof value === "object") {
    let changed = false;
    const next: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(value as Record<string, unknown>)) {
      const result = omitInJsonStrings(item, ctx, depth + 1);
      changed ||= result.changed;
      next[key] = result.value;
    }
    return { value: changed ? next : value, changed };
  }
  return { value, changed: false };
}

interface GrepMatch {
  path?: unknown;
  line?: unknown;
  text?: unknown;
}

/** grep 구조화 결과 — 민감 파일의 일치 항목들을 그 파일당 한 항목으로. 모양이 다르면 `undefined`. */
function omitSensitiveGrepMatches(content: string, ctx: Pick<StorageContext, "workspaceRoot" | "platform">): { content: string; changed: boolean } | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch {
    return undefined;
  }
  if (!parsed || typeof parsed !== "object" || !Array.isArray((parsed as { matches?: unknown }).matches)) return undefined;
  const record = parsed as { matches: GrepMatch[] };
  const seen = new Set<string>();
  let changed = false;
  const matches: GrepMatch[] = [];
  for (const match of record.matches) {
    const file = match && typeof match.path === "string" ? match.path : undefined;
    if (file !== undefined && isSensitiveTarget(file, ctx)) {
      changed = true;
      const rel = workspaceRelativeTarget(file, ctx);
      if (!seen.has(rel)) {
        seen.add(rel);
        matches.push({ ...match, text: sensitiveMatchPlaceholder(rel) });
      }
      continue;
    }
    matches.push(match);
  }
  // Plan 169 envelope(재검증 N-7): 게이트가 줄인 grep 결과의 `gate`(증거 · 발췌 `path:line:text` 줄)에도 같은 규칙을 줄 단위로.
  const gate = (record as { gate?: unknown }).gate;
  const gateResult = gate !== undefined ? omitInJsonStrings(gate, ctx) : { value: gate, changed: false };
  if (!changed && !gateResult.changed) return { content, changed: false };
  return { content: JSON.stringify({ ...record, matches, ...(gateResult.changed ? { gate: gateResult.value } : {}) }), changed: true };
}

/** grep 결과가 JSON 으로 읽히지 않을 때(훅이 잘랐다) — `"path":"…"` 가 민감 파일을 하나라도 말하면 전체를 가린다. */
function rawMentionsSensitivePath(content: string, ctx: Pick<StorageContext, "workspaceRoot" | "platform">): boolean {
  for (const match of content.matchAll(/"path"\s*:\s*"((?:[^"\\]|\\.)*)"/g)) {
    let value: string;
    try {
      value = JSON.parse(`"${match[1]}"`) as string;
    } catch {
      value = match[1] ?? "";
    }
    if (isSensitiveTarget(value, ctx)) return true;
  }
  return false;
}

/**
 * 저장본 — §8.1.1 의 세 단계. `canonical` 은 redaction 전 정규형, `originalSha256` 은 그 해시다.
 */
export function storedRepresentation(
  message: ChatMessage,
  canonical: CanonicalMessageV1,
  originalSha256: string,
  ctx: StorageContext,
): StoredRepresentation {
  const rules: string[] = [];
  let content = canonical.content;
  let sensitivity: MessageSensitivity = "project";

  let contentIsPlaceholder = false;
  if (message.role === "tool" && (typeof message.toolCallId !== "string" || !ctx.toolCallFor(message.toolCallId))) {
    sensitivity = "restricted";
    rules.push(ORPHAN_TOOL_RESULT_RULES_VERSION);
  } else if (message.role === "tool" && typeof message.toolCallId === "string") {
    const call = ctx.toolCallFor(message.toolCallId);
    const name = call ? normalizeToolName(call.name) : undefined;
    const targets = call ? toolTargets(call) : undefined;
    if (targets && targets.some((target) => isSensitiveTarget(target, ctx))) {
      content = sensitivePlaceholder(originalSha256);
      contentIsPlaceholder = true;
      sensitivity = "restricted";
      rules.push(SENSITIVE_PATH_RULES_VERSION);
    } else if (name === "grep") {
      const omitted = omitSensitiveGrepMatches(content, ctx);
      if (omitted?.changed) {
        content = omitted.content;
        rules.push(SENSITIVE_MATCH_RULES_VERSION);
      } else if (!omitted && rawMentionsSensitivePath(content, ctx)) {
        content = sensitivePlaceholder(originalSha256);
        contentIsPlaceholder = true;
        sensitivity = "restricted";
        rules.push(SENSITIVE_PATH_RULES_VERSION);
      }
    } else if (name === "bash") {
      let parsed: unknown;
      let isJson = true;
      try {
        parsed = JSON.parse(content);
      } catch {
        isJson = false;
      }
      if (isJson) {
        const result = omitInJsonStrings(parsed, ctx);
        if (result.changed) {
          content = JSON.stringify(result.value);
          rules.push(SENSITIVE_MATCH_RULES_VERSION);
        }
      } else {
        const next = omitSensitiveFileLines(content, ctx);
        if (next !== content) {
          content = next;
          rules.push(SENSITIVE_MATCH_RULES_VERSION);
        }
      }
    }
  }

  const stored: CanonicalMessageV1 = { ...canonical, content };

  // 3. 민감 경로에 쓰는 호출의 인자 — 원문 대신 해시만.
  const sensitiveCallIds = new Set<string>();
  if (message.role === "assistant" && Array.isArray(message.toolCalls)) {
    for (const call of message.toolCalls) {
      if (call && typeof call.id === "string" && writesSensitivePath(call, ctx)) sensitiveCallIds.add(call.id);
    }
  }
  if (stored.toolCalls && sensitiveCallIds.size > 0) {
    stored.toolCalls = stored.toolCalls.map((call) => sensitiveCallIds.has(call.id)
      ? { ...call, arguments: sensitiveArgumentsPlaceholder(createHash("sha256").update(call.arguments, "utf8").digest("hex")) }
      : call);
    sensitivity = "restricted";
    rules.push(SENSITIVE_PATH_RULES_VERSION);
  }

  // 4. 비밀 값 — placeholder 가 아닌 본문과 인자에만.
  let secretChanged = false;
  if (!contentIsPlaceholder) {
    const redactedContent = redactSecretValues(stored.content);
    secretChanged = redactedContent !== stored.content;
    stored.content = redactedContent;
  }
  if (stored.toolCalls) {
    stored.toolCalls = stored.toolCalls.map((call) => {
      if (sensitiveCallIds.has(call.id)) return call;
      const args = redactSecretValues(call.arguments);
      if (args !== call.arguments) secretChanged = true;
      return args === call.arguments ? call : { ...call, arguments: args };
    });
  }
  if (secretChanged) rules.push(SECRET_VALUE_RULES_VERSION);
  return { stored, sensitivity, redacted: rules.length > 0, rules };
}
