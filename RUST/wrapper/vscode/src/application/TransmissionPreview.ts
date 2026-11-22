/**
 * Application Service — Transmission Preview
 *
 * Provides transparency about what data is being transmitted to external
 * endpoints. Used to inform the user before sending data to remote providers.
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/01 §APP-011; GUI_Plan/12 §6
 */

import type { StartRunRequest, ContextReference } from "./contracts/requests.js";

export type EndpointClassification = "local" | "private" | "remote";

export interface TransmissionPreview {
  classification: EndpointClassification;
  endpointLabel: string;
  /** What will be transmitted. */
  transmissionItems: TransmissionItem[];
  /** Total estimated bytes being sent. */
  estimatedBytes: number;
  /**
   * Rough token estimate for the whole request (GUI_Plan 06 CODE-009, B-2).
   *
   * This is an ESTIMATE, not a tokenizer result. Shipping a real tokenizer to
   * the desktop is disproportionate for a gauge, so callers must present the
   * number as approximate — a precise-looking figure gets believed.
   */
  estimatedTokens: number;
  /**
   * The active model's context window in tokens, when the caller knows it.
   * Absent means "unknown"; the gauge then shows usage without a ceiling
   * rather than inventing one.
   */
  contextWindowTokens?: number;
  /** Whether any secrets/credentials are included (should always be false). */
  includesSecrets: boolean;
  /** Human-readable summary for the user. */
  summary: string;
}

/**
 * Approximate a token count from raw text.
 *
 * English-ish text averages ~4 characters per token, but CJK runs closer to
 * one token per character. Splitting the two keeps a Korean prompt from being
 * reported at a quarter of its real cost, which would make the gauge worse
 * than useless for this product's primary audience.
 */
export function estimateTokenCount(text: string): number {
  if (!text) return 0;
  let cjk = 0;
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    if (
      (code >= 0x1100 && code <= 0x11ff) || // Hangul Jamo
      (code >= 0x3040 && code <= 0x30ff) || // Kana
      (code >= 0x3400 && code <= 0x4dbf) || // CJK Ext A
      (code >= 0x4e00 && code <= 0x9fff) || // CJK Unified
      (code >= 0xac00 && code <= 0xd7af) || // Hangul Syllables
      (code >= 0xf900 && code <= 0xfaff)    // CJK Compatibility
    ) cjk += 1;
  }
  const total = [...text].length;
  return Math.ceil(cjk + (total - cjk) / 4);
}

/** Same approximation applied to a size we only know in bytes. */
function estimateTokensFromBytes(bytes: number): number {
  return Math.ceil(bytes / 4);
}

export interface TransmissionItem {
  kind: "message" | "file" | "selection" | "image" | "document" | "context" | "folder" | "skill";
  label: string;
  sizeBytes: number;
  preview?: string;
  /**
   * 이 항목에 비밀값이 들어 있을 수 있다 (GUI_Plan 51 §4.3.4).
   *
   * 사용자가 고른 스킬 파일에 붙는다. 화면이 경고를 띄우는 근거이고, `preview`는
   * 비워 둔다 — 경고하면서 내용을 보여 주면 경고가 무의미하다.
   */
  sensitive?: boolean;
}

/**
 * Classify an endpoint URL as local, private, or remote.
 */
export function classifyEndpoint(url: string): EndpointClassification {
  try {
    const hostname = new URL(url).hostname.toLowerCase().replace(/^\[|\]$/g, "");
    if (hostname === "localhost" || hostname === "127.0.0.1" || hostname === "::1") return "local";
    const octets = hostname.split(".").map((part) => Number(part));
    const validIpv4 = octets.length === 4 && octets.every((part) => Number.isInteger(part) && part >= 0 && part <= 255);
    if (validIpv4 && (octets[0] === 10 || (octets[0] === 172 && octets[1] >= 16 && octets[1] <= 31) || (octets[0] === 192 && octets[1] === 168))) return "private";
    return "remote";
  } catch {
    return "remote";
  }
}

/**
 * Build a transmission preview for a run request.
 */
export function buildTransmissionPreview(
  request: StartRunRequest,
  endpointUrl: string,
  options?: {
    providerLabel?: string;
    modelLabel?: string;
    /** Active model's context window, when declared on the profile (B-2). */
    contextWindowTokens?: number;
  }): TransmissionPreview {

  const classification = classifyEndpoint(endpointUrl);
  const items: TransmissionItem[] = [];
  let totalBytes = 0;

  // Message
  const messageBytes = new TextEncoder().encode(request.message).byteLength;
  items.push({
    kind: "message",
    label: "사용자 메시지",
    sizeBytes: messageBytes,
    preview: request.message.slice(0, 200),
  });
  totalBytes += messageBytes;

  // Context references
  if (request.contextRefs) {
    for (const ref of request.contextRefs) {
      /*
       * 이미지는 추정하지 않는다 (GUI_Plan 52 A-3).
       *
       * `estimateContextSize` 는 경로 모양으로 본문 크기를 가늘하는데, 이미지는 본문이
       * 프롬프트에 들어가지 않아 그 추정이 무엇도 말하지 않는다. 준비한 쪽이 아는
       * 실제 바이트가 있으면 그것을 쓴다.
       */
      const refBytes = ref.bytes ?? estimateContextSize(ref);
      items.push({
        kind: ref.kind,
        label: contextRefLabel(ref),
        sizeBytes: refBytes,
        preview: ref.path,
      });
      totalBytes += refBytes;
    }
  }

  /*
   * 적용된 스킬 (GUI_Plan 51 §4.3.4).
   *
   * 이름과 크기만 싣는다. 본문은 preview에도 넣지 않는다 — 이 preview는 화면으로 가고,
   * 비밀값이 의심되는 스킬을 경고하면서 그 내용을 함께 보여 줄 수는 없다.
   */
  if (request.appliedSkill) {
    items.push({
      kind: "skill",
      label: request.appliedSkill.name,
      sizeBytes: request.appliedSkill.bytes,
      sensitive: request.appliedSkill.secretSuspected === true,
    });
    totalBytes += request.appliedSkill.bytes;
  }

  // Settings/profile context (estimated)
  const settingsBytes = 500; // rough estimate for settings context
  items.push({
    kind: "context",
    label: "프로필/설정 컨텍스트",
    sizeBytes: settingsBytes,
  });
  totalBytes += settingsBytes;

  // System prompt (estimated)
  const systemPromptBytes = 2000;
  items.push({
    kind: "context",
    label: "시스템 프롬프트",
    sizeBytes: systemPromptBytes,
  });
  totalBytes += systemPromptBytes;

  const endpointLabel = options?.providerLabel
    ? `${options.providerLabel} (${options.modelLabel ?? "model"})`
    : endpointUrl;

  const summary = buildSummary(classification, endpointLabel, items, totalBytes);

  // The message is the only item whose real text we hold, so estimate it
  // directly and fall back to the byte heuristic for everything else.
  const estimatedTokens = estimateTokenCount(request.message)
    + estimateTokensFromBytes(totalBytes - messageBytes);

  return {
    classification,
    endpointLabel,
    transmissionItems: items,
    estimatedBytes: totalBytes,
    estimatedTokens,
    contextWindowTokens: options?.contextWindowTokens && options.contextWindowTokens > 0
      ? options.contextWindowTokens
      : undefined,
    includesSecrets: false, // Secrets are never included in transmission content
    summary,
  };
}

function estimateContextSize(ref: ContextReference): number {
  // Rough estimates based on context kind
  switch (ref.kind) {
    case "file":
      return 10000; // Average file content
    case "selection":
      return 2000;
    case "folder":
      return 50000; // Folder listing
    case "image":
      return 500000; // Image data (base64)
    case "document":
      return 20000;
    default:
      return 5000;
  }
}

function contextRefLabel(ref: ContextReference): string {
  switch (ref.kind) {
    case "file":
      return `파일: ${ref.path}`;
    case "selection":
      return `선택 영역: ${ref.path}${ref.range ? ` (${ref.range.startLine}-${ref.range.endLine})` : ""}`;
    case "folder":
      return `폴더: ${ref.path}`;
    case "image":
      return `이미지: ${ref.path}`;
    case "document":
      return `문서: ${ref.path}`;
    default:
      return ref.path;
  }
}

function buildSummary(
  classification: EndpointClassification,
  endpointLabel: string,
  items: TransmissionItem[],
  totalBytes: number,
): string {
  const classificationLabel =
    classification === "local" ? "로컬 엔드포인트"
    : classification === "private" ? "사설망 엔드포인트"
    : "원격 엔드포인트";

  const sizeLabel = formatBytes(totalBytes);

  const itemSummary = items
    .map((i) => `  - ${i.label} (${formatBytes(i.sizeBytes)})`)
    .join("\n");

  return `전송 대상: ${classificationLabel} (${endpointLabel})
전송 데이터 크기: ${sizeLabel}
전송 항목:
${itemSummary}

비밀값(API 키 등)은 전송 내용에 포함되지 않으며, 인증 헤더로만 전송됩니다.`;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}
