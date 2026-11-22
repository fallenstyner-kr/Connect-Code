/**
 * 메시지 정규화 직렬화와 해시 — Plan 168 §8.1.
 *
 * - 인코딩: 키 사전순 · 공백 없음 · `undefined` 키 생략 · 문자열은 `JSON.stringify` 이스케이프(`stableStringify`). 시험 벡터(V-20)가
 *   바이트를 고정한다 — 인코딩이 바뀌면 모든 해시가 바뀌므로 바꿀 때는 `v` 를 올리고 구판 해시를 함께 읽는다.
 * - tool 인자는 언제나 `stableStringify(input)` 이다. `rawArguments`(Plan 167 F-08 — 32KB 를 넘으면 생략)는 해시에 쓰지 않는다 —
 *   있고 없음이 해시를 바꾸면 같은 메시지가 경로에 따라 다른 원장 메시지가 된다(V-13e).
 * - 이미지는 `ImageAttachment` 의 실제 필드 중 `{path, mime, bytes}` 만(`width` · `height` · `data` 는 넣지 않는다).
 * - 원장 비교에 쓰는 것은 **redaction 전** 정규화 바이트의 해시다(`ChatMessage.hash` = `original_sha256`).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 직렬화와 해시다.
 */
import { createHash } from "node:crypto";
import type { ChatMessage } from "../../providers/types.js";
import { stableStringify } from "../runtime/StableStringify.js";
import { CANONICAL_MESSAGE_VERSION, type MessageRole } from "./types.js";

export interface CanonicalToolCall {
  id: string;
  name: string;
  arguments: string;
}

export interface CanonicalImage {
  path: string;
  mime: string;
  bytes: number;
}

export interface CanonicalMessageV1 {
  v: 1;
  role: MessageRole;
  content: string;
  toolCallId?: string;
  toolCalls?: CanonicalToolCall[];
  images?: CanonicalImage[];
  interrupted?: true;
}

/** tool 인자의 정규형 — `input` 이 없거나 직렬화할 수 없으면 `"null"`. */
export function canonicalArguments(input: unknown): string {
  const encoded = stableStringify(input === undefined ? null : input) as string | undefined;
  return typeof encoded === "string" ? encoded : "null";
}

export function canonicalize(message: ChatMessage): CanonicalMessageV1 {
  const canonical: CanonicalMessageV1 = { v: CANONICAL_MESSAGE_VERSION, role: message.role, content: typeof message.content === "string" ? message.content : String(message.content ?? "") };
  if (typeof message.toolCallId === "string") canonical.toolCallId = message.toolCallId;
  if (Array.isArray(message.toolCalls) && message.toolCalls.length > 0) {
    canonical.toolCalls = message.toolCalls.map((call) => ({ id: String(call.id), name: String(call.name), arguments: canonicalArguments(call.input) }));
  }
  if (Array.isArray(message.images) && message.images.length > 0) {
    canonical.images = message.images.map((image) => ({ path: String(image.path), mime: String(image.mime), bytes: Number(image.bytes) || 0 }));
  }
  if (message.interrupted === true) canonical.interrupted = true;
  return canonical;
}

/** 정규 인코딩 — 키 사전순, 공백 없음, `undefined` 키 생략(위 `canonicalize` 가 이미 뺐다). */
export function encodeCanonical(canonical: CanonicalMessageV1): string {
  const compact: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(canonical)) {
    if (value !== undefined) compact[key] = value;
  }
  return stableStringify(compact);
}

/** sha256(UTF-8 바이트) hex. */
export function contentHash(encoded: string): string {
  return createHash("sha256").update(encoded, "utf8").digest("hex");
}

/** 한 메시지의 원장 비교 해시(redaction 전). */
export function originalHashOf(message: ChatMessage): string {
  return contentHash(encodeCanonical(canonicalize(message)));
}

/** 저장본 정규 JSON 을 다시 읽는다. 모양이 맞지 않으면 `undefined` — 호출자가 "복원 불가" 로 답한다. */
export function decodeCanonical(encoded: string): CanonicalMessageV1 | undefined {
  try {
    const parsed = JSON.parse(encoded) as Partial<CanonicalMessageV1>;
    if (!parsed || typeof parsed !== "object" || parsed.v !== CANONICAL_MESSAGE_VERSION) return undefined;
    if (parsed.role !== "system" && parsed.role !== "user" && parsed.role !== "assistant" && parsed.role !== "tool") return undefined;
    if (typeof parsed.content !== "string") return undefined;
    return parsed as CanonicalMessageV1;
  } catch {
    return undefined;
  }
}
