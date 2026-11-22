/**
 * 중복 `read_file` 결과의 **그림자 측정** — 보낼 메시지에서 "참조로 바꿨다면" 줄었을 건수 · 바이트를 센다 (2026-11-08, 설계안 A 의 측정 단계).
 *
 * ## 무엇을 하지 않는가
 * 아무것도 바꾸지 않는다. 입력 배열과 메시지를 읽기만 하고, 모델로 나가는 요청 · 세션 · 원장 · 되돌리기 원본은 그대로다. 결과는 호출자가
 * 실행 로그의 기존 trace 에만 남긴다(`ConversationRuntime` 의 실제 송신 지점, `logging.execution.level === "trace"` 일 때만 계산).
 * 실제 대체(설계안 A)는 실사용의 반복 비율을 이 측정으로 확인한 뒤의 별도 단계다.
 *
 * ## 후보 규칙 (설계 보고 `Debug/qa-20261107-ctx-design/REPORT.md` 의 면제 규칙)
 * - 성공한 `read_file` 결과(문자열 JSON)이고, 같은 경로 · **내용 문자열이 완전히 같은** 앞 사본이 있을 때만. 첫 사본은 언제나 원문으로 둔다.
 * - 사이에 같은 경로의 `edit_file` · `write_file` 호출이 있으면(성공이든 실패든) 그 뒤 읽기는 새 기준이다 — 편집 실패 뒤 재읽기가 참조가 되면
 *   모델이 최신 전체를 못 받고 같은 search 를 반복한다. `patch_file` 은 대상 경로를 풀지 않고 기억 전체를 지운다(보수적).
 * - 오류 결과, 부분 읽기(범위 인자 또는 `[showing …` · `[file truncated: …` · `[read_file: …` 머리말), 약 4 KB 미만 결과는 제외한다.
 * - `tool_call_id` 짝은 바뀌지 않는다 — 후보는 기존 tool 메시지의 id 를 그대로 가리키고, 대체를 가정해도 내용만 짧아진다.
 *
 * ## 비용
 * 메시지를 한 번 훑는다. 같은 내용 비교는 `Map` 의 문자열 키(길이 × 1 회)이고 바이트 수는 `Buffer.byteLength` 다 — O(보낼 tool 결과 바이트).
 * 증분 · 캐시는 두지 않는다: 압축 · 되감기 · 재개로 히스토리가 바뀌어도 매번 현재 뷰에서 다시 세므로 어긋날 일이 없다.
 *
 * ## 로그 계약
 * 이 모듈은 기록하지 않는다(순수 함수). 호출자가 trace(`category` 없음 = `trace` 수준에서만 영속)에 건수 · 바이트 요약만 싣는다 — 경로 · 내용은 싣지 않는다.
 */
import type { ChatMessage } from "../../providers/types.js";
import { normalizeToolName } from "../tools/ToolName.js";

/** 이보다 작은 결과는 대상이 아니다(UTF-8 바이트, tool 메시지 본문 기준). */
export const DUPLICATE_READ_MIN_BYTES = 4096;

export interface DuplicateReadCandidate {
  /** 참조로 바뀌었을 tool 메시지의 `toolCallId` — 짝은 그대로다. */
  toolCallId: string;
  /** 원문을 담은 첫 사본의 `toolCallId`. */
  firstToolCallId: string;
  /** 지금 보내는 tool 메시지 본문의 UTF-8 바이트. */
  bytes: number;
  /** 참조문으로 바꿨다면 줄었을 바이트. */
  savedBytes: number;
}

export interface DuplicateReadShadowResult {
  candidates: DuplicateReadCandidate[];
  count: number;
  savedBytes: number;
  /** 성공한 `read_file` 결과의 수와 바이트(비율의 분모). */
  readResults: number;
  readBytes: number;
}

/** 대체했다면 쓸 참조문 — 절약 바이트를 정확히 세기 위해서만 만든다. */
export function duplicateReadReference(firstToolCallId: string, path: string): string {
  return `[read_file: identical to the earlier result of call ${firstToolCallId} for ${path} — the file has not changed since; refer to that result above.]`;
}

const PARTIAL_HEADERS = ['"[showing ', '"[file truncated:', '"[read_file:'];
const RANGE_ARGS = ["offset", "limit", "byte_offset", "byteOffset"];

export function findDuplicateReads(messages: readonly ChatMessage[]): DuplicateReadShadowResult {
  const calls = new Map<string, { name: string; input: unknown }>();
  // 정규화한 경로 → (내용 → 첫 사본의 id)
  const firstByPath = new Map<string, Map<string, string>>();
  const candidates: DuplicateReadCandidate[] = [];
  let readResults = 0;
  let readBytes = 0;
  let savedBytes = 0;
  for (const message of messages) {
    if (message.role === "assistant" && message.toolCalls) {
      for (const toolCall of message.toolCalls) {
        const name = normalizeToolName(toolCall.name);
        calls.set(toolCall.id, { name, input: toolCall.input });
        if (name === "patch_file") firstByPath.clear();
        else if (name === "edit_file" || name === "write_file") {
          const target = pathOf(toolCall.input);
          if (target === undefined) firstByPath.clear();
          else for (const key of [...firstByPath.keys()]) if (samePath(key, target)) firstByPath.delete(key);
        }
      }
      continue;
    }
    if (message.role !== "tool" || !message.toolCallId) continue;
    const origin = calls.get(message.toolCallId);
    if (!origin || origin.name !== "read_file") continue;
    const content = message.content;
    // 성공한 결과는 문자열 JSON 이다. 실패는 `{"error":…}` 객체라 따옴표로 시작하지 않는다.
    if (typeof content !== "string" || !content.startsWith('"')) continue;
    if (PARTIAL_HEADERS.some((header) => content.startsWith(header))) continue;
    const target = pathOf(origin.input);
    if (target === undefined || hasRangeArgs(origin.input)) continue;
    const bytes = Buffer.byteLength(content, "utf8");
    readResults += 1;
    readBytes += bytes;
    if (bytes < DUPLICATE_READ_MIN_BYTES) continue;
    let byContent: Map<string, string> | undefined;
    for (const [key, value] of firstByPath) if (samePath(key, target)) { byContent = value; break; }
    if (!byContent) {
      byContent = new Map();
      firstByPath.set(target, byContent);
    }
    const first = byContent.get(content);
    if (first === undefined) {
      byContent.set(content, message.toolCallId);
      continue;
    }
    const reference = Buffer.byteLength(JSON.stringify(duplicateReadReference(first, target)), "utf8");
    const saved = Math.max(0, bytes - reference);
    candidates.push({ toolCallId: message.toolCallId, firstToolCallId: first, bytes, savedBytes: saved });
    savedBytes += saved;
  }
  return { candidates, count: candidates.length, savedBytes, readResults, readBytes };
}

function pathOf(input: unknown): string | undefined {
  if (!input || typeof input !== "object") return undefined;
  const value = (input as Record<string, unknown>).path;
  if (typeof value !== "string") return undefined;
  const normalized = value.trim().replace(/\\/g, "/").replace(/^(?:\.\/)+/, "");
  return normalized ? normalized : undefined;
}

function hasRangeArgs(input: unknown): boolean {
  if (!input || typeof input !== "object") return false;
  return RANGE_ARGS.some((key) => (input as Record<string, unknown>)[key] !== undefined);
}

/**
 * 같은 파일을 가리키는가 — 같거나, 한쪽이 다른 쪽의 마디 경계 꼬리다(`D:/w/src/a.ts` 와 `src/a.ts`). 대소문자는 무시한다. 편집의 면제를
 * 넓게 적용하는 쪽(더 많이 지운다)이라 측정은 덜 세는 쪽으로만 틀린다.
 */
function samePath(left: string, right: string): boolean {
  const a = left.toLowerCase();
  const b = right.toLowerCase();
  if (a === b) return true;
  const [long, short] = a.length > b.length ? [a, b] : [b, a];
  return long.endsWith(short) && long.charAt(long.length - short.length - 1) === "/";
}
