/**
 * 도구 출력 게이트 — Plan 169 §5.2. 도구 결과가 모델로 가는 **단일 지점**(`ToolExecutor` 본체가 부른다 — 훅이 아니다, §2.4).
 *
 * 처리 순서(한 시도마다):
 *   1. 민감도 판정(§6): 민감 경로(read_file 경로 · bash 명령의 경로 인자 · grep 일치 파일)는 원본을 보관 · 색인하지 않는다. 결과는 지금처럼
 *      (Q-2 — 읽기는 막지 않는다) + `original:{stored:false, reason:"sensitive path"}`.
 *   2. 원본 확정: sink 가 붙잡은 바이트(bash stdout/stderr · 상한을 넘은 grep 전체 · 웹 본문 · MCP 결과) 또는 직렬화 결과 → 디코딩 →
 *      `redactSecretValues`(경로를 줄이지 않는 비밀 값 가림) → blob · `artifacts` 행(저장소가 있을 때만). 축소할 때 · 실패일 때 ·
 *      `storeSmallSuccess` 일 때 보관한다.
 *   3. 분류(`OutputClassifier`) · 4. 증거(`EvidenceExtractor` — 원본 전체에서 발췌) · 4a. 암묵 의도 발췌(`rankChunksInMemory`)
 *   5. envelope(`ToolResultEnvelope`) — 작은 출력은 그대로, 큰 출력은 증거 + 발췌 + head/tail + 원본 참조, 모두 프로파일 반환 총량 안.
 *   6. 지표(`metrics`, operation='tool-gate') — raw 바이트와 모델 전달 바이트를 따로(INV-10).
 *
 * 저장소가 없어도(꺼짐 · 열 수 없음) 분류 · 증거 · head/tail · 발췌는 동작한다 — 증거 우선 반환은 저장소 없이 얻는 이득이다. 이 게이트는
 * 이미 실행한 결과를 ingest 할 뿐 명령을 다시 실행하지 않는다(§5.9). 예외는 호출자(`ToolExecutor`)가 잡아 원래 결과를 그대로 보낸다.
 *
 * `context_search` · `context_restore` · `context_status`(Plan 170)는 축소 · 보관 · 색인 대상이 아니다 — 분류 · 지표만(§5.4, V-31).
 *
 * ## 로그 계약
 *
 * - 무엇을: 호출마다 `metrics` 한 행(operation='tool-gate', raw/returned 바이트 · 소요 · 성공, detail 은 도구 이름 · 분류 · 보관 수 ·
 *   축소 여부). 원문 · 경로 · 명령은 싣지 않는다.
 * - 어느 레벨: 저장소(DB)에만 — 저장소가 없으면 기록하지 않는다. 게이트 실패는 호출자가 `trace-step`(tool 범주 → `trace` 레벨)으로
 *   남긴다.
 * - 실패 시: 무해하다. 보관 실패는 `stored:false` 사유로 정직하게 표시하고 결과는 그대로 간다. 지표 기록 실패는 삼킨다.
 */
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import * as path from "node:path";
import { DEFAULT_TOOL_OUTPUT_PROTECTED_TOOLS, type ToolOutputProfileSetting, type ToolOutputSettings } from "../../../config/schema.js";
import type { ArtifactRepository, ArtifactRowInput, ArtifactSourceKind } from "../../contextStore/ArtifactRepository.js";
import type { ContextStoreHandle } from "../../contextStore/ContextStoreHost.js";
import type { ContextIndexer } from "../../contextStore/ContextIndexer.js";
import { commandPathTokens, isSensitiveTarget, omitSensitiveFileLines, sensitiveMatchPlaceholder, workspaceRelativeTarget } from "../../contextStore/LedgerRedaction.js";
import { ContextStoreError } from "../../contextStore/types.js";
import { redactSecretValues, redactSecretValuesYielding } from "../../runtime/LogRedaction.js";
import { classifyBashCommand } from "../impls/Bash/BashValidation.js";
import { decodeCaptured, MemoryArtifactSink, rawSha256Of, type CapturedStream } from "./ArtifactSink.js";
import { StreamingArtifactSink, type StreamedCapture } from "./StreamingArtifactSink.js";
import { extractEvidence, type EnvelopeClassification } from "./EvidenceExtractor.js";
import { classifyOutput } from "./OutputClassifier.js";
import { selectExtractedHtmlEvidence } from "./selectors/html.js";
import { chunkLines, distinctiveTerms, rankChunksInMemory, type TextChunk } from "./rankChunksInMemory.js";
import {
  buildEnvelope, countLines, isProtectedToolName, jsonBytes, UNSTORED_FAILED, UNSTORED_QUOTA, UNSTORED_SENSITIVE, UNSTORED_STORE_OFF, utf8Bytes,
  type EnvelopeStream, type OriginalInfo, type StoredOriginal,
} from "./ToolResultEnvelope.js";

// ── 프로파일(§4) ──────────────────────────────────────────────────────────

export type ToolOutputProfileId = Exclude<ToolOutputProfileSetting, "auto">;

export interface ToolOutputProfile {
  id: ToolOutputProfileId;
  /** 이 이하(UTF-8 바이트)의 출력은 그대로 간다. */
  inlineBytes: number;
  /** 선제 색인 기준(Plan 170). 복원용 보관의 하한이 아니다(§4). */
  autoArchiveBytes: number;
  returnTokens: number;
  /** 모델 반환 총량(전체 envelope, UTF-8 바이트) = 토큰 × 4(보수적 환산 — 영문 1 토큰 ≈ 4 글자). */
  returnBytes: number;
  evidenceLines: number;
  readFileBytes: number;
}

const KIB = 1024;
export const TOOL_OUTPUT_PROFILE_TABLE: Readonly<Record<ToolOutputProfileId, ToolOutputProfile>> = Object.freeze({
  "minimal-32k": { id: "minimal-32k", inlineBytes: 2 * KIB, autoArchiveBytes: 8 * KIB, returnTokens: 500, returnBytes: 2_000, evidenceLines: 20, readFileBytes: 16 * KIB },
  "balanced-64k": { id: "balanced-64k", inlineBytes: 4 * KIB, autoArchiveBytes: 16 * KIB, returnTokens: 1_000, returnBytes: 4_000, evidenceLines: 40, readFileBytes: 32 * KIB },
  "research-128k": { id: "research-128k", inlineBytes: 8 * KIB, autoArchiveBytes: 32 * KIB, returnTokens: 2_000, returnBytes: 8_000, evidenceLines: 80, readFileBytes: 64 * KIB },
});

/** 창 크기에서 자동 선택(§4) — 창을 모르면 `balanced-64k`. */
export function resolveToolOutputProfile(setting: ToolOutputProfileSetting | undefined, windowTokens: number | undefined): ToolOutputProfile {
  if (setting && setting !== "auto") return TOOL_OUTPUT_PROFILE_TABLE[setting];
  if (windowTokens === undefined || !Number.isFinite(windowTokens) || windowTokens <= 0) return TOOL_OUTPUT_PROFILE_TABLE["balanced-64k"];
  if (windowTokens <= 40_000) return TOOL_OUTPUT_PROFILE_TABLE["minimal-32k"];
  if (windowTokens <= 96_000) return TOOL_OUTPUT_PROFILE_TABLE["balanced-64k"];
  return TOOL_OUTPUT_PROFILE_TABLE["research-128k"];
}

/** 게이트의 축소 · 보관 · 색인 대상에서 빼는 도구(Plan 170 — 복원한 내용을 다시 보관하지 않는다, §5.4). */
export const GATE_EXCLUDED_TOOLS: ReadonlySet<string> = new Set(["context_search", "context_restore", "context_status"]);

/** run 문맥(§4) — `ConversationRuntime` 이 요청마다 넘긴다. */
export interface GateRunContext {
  /** `resolveWindow` 의 W(모르면 없음). */
  windowTokens?: number;
  /** 이번 요청의 도구 목록 이름 — 복원 힌트는 `context_restore` 가 보일 때만. */
  visibleToolNames?: readonly string[];
  /** 이번 run 의 마지막 실제 사용자 턴(§5.10). 없으면 발췌하지 않는다. */
  implicitIntent?: string;
  /**
   * 남은 송신 예산(토큰) — Plan 167 F-03 송신 게이트가 판정 직후 `max(0, W − safetyReserve − promptUpper − minAnswerTokens)` 로 구한다(출력
   * 예약 `maxTokens` 는 빼지 않는다, 재검증 N-1). 게이트 자신은 읽지 않는다 — 소비처는 Plan 170 의 `context_restore` · `context_search`.
   * 창을 모르면 없다.
   */
  remainingInputBudgetTokens?: number;
  /** Plan 170 §8.2 — 작업 뷰의 envelope 에서 아티팩트의 저장소 세대를 찾는다(격리 뒤 행이 없을 때). 게이트는 읽지 않는다. */
  findEnvelopeGeneration?: (artifactId: string) => number | undefined;
  /** Plan 172 §12 — 작업 뷰의 블록 렌더(구조화 필드 `blockIds`)에 이 블록이 있는가(격리 뒤 행이 없을 때). 게이트는 읽지 않는다. */
  findBlockInView?: (blockId: string) => boolean;
}

export interface GateProcessInput {
  runId: string;
  toolCallId: string;
  attempt: number;
  toolName: string;
  input: unknown;
  ok: boolean;
  content: unknown;
  sink?: MemoryArtifactSink;
}

export interface GateProcessOutput {
  content: unknown;
  /** 게이트가 결과를 다뤘다(절단 훅이 건너뛴다). */
  processed: boolean;
  /** 실패 힌트 정규식 입력에 앞에 붙일 증거(§5.8). */
  evidence: string[];
  /** 보관한 아티팩트 id(시험 · 실행 로그 요약용). */
  artifactIds: string[];
  rawBytes: number;
  returnedBytes: number;
}

export interface ToolOutputGateOptions {
  settings: ToolOutputSettings;
  workspaceRoot: string;
  sessionId?: string;
  /** 저장소 손잡이 — 켜져 있고 열 수 있을 때만 원본을 보관한다. */
  contextStore?: ContextStoreHandle;
  platform?: NodeJS.Platform;
  /** 절단 훅의 보호 목록(`hooks.toolOutputTruncator.protectedTools`) — 게이트도 줄이지 않는다(리뷰 H-3). 없으면 기본 목록. */
  protectedTools?: readonly string[];
}

/**
 * 파일 기반 행의 해시를 잴 최대 크기 — 넘으면 해시 없이 크기 · 수정 시각만. 해시가 없으면 색인기는 파일을 다시 읽어 검증할 수 없고(문맥 가림 불가),
 * 그 부분 읽기는 키 본문 한 줄 규칙으로 가린다(갭 보고서 #5). 색인기의 검증 읽기 상한(`INDEX_SOURCE_MAX_BYTES`) 이하여야 한다 — qa170-recheck-fixes3 가 대조한다.
 */
export const FILE_HASH_MAX_BYTES = 16 * 1024 * 1024;
/** 암묵 의도 질의의 사용자 턴 부분 상한(글자). */
const INTENT_MAX_CHARS = 4_000;

function stringField(value: unknown, key: string): string | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const field = (value as Record<string, unknown>)[key];
  return typeof field === "string" ? field : undefined;
}

function numberField(value: unknown, key: string): number | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const field = (value as Record<string, unknown>)[key];
  return typeof field === "number" && Number.isFinite(field) ? field : undefined;
}

function serialize(content: unknown): string {
  if (typeof content === "string") return content;
  try {
    return JSON.stringify(content) ?? "";
  } catch {
    return String(content);
  }
}

function sha256Hex(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

/** URL 의 query · fragment 를 떼고 자격 증명을 가린다 — 저장 locator 에는 토큰이 실린 query 를 남기지 않는다(§6.3). */
function urlLocator(url: string): string {
  const withoutQuery = url.split(/[?#]/, 1)[0] ?? url;
  return redactSecretValues(withoutQuery).slice(0, 300);
}

/** 이 호출의 명령 · 인자 요약(§5.10 질의의 두 번째 부분). */
export function callSummary(toolName: string, input: unknown): string {
  if (toolName === "bash" || toolName === "shell") return stringField(input, "command") ?? "";
  if (toolName === "grep") return stringField(input, "pattern") ?? "";
  if (toolName === "web_fetch") {
    const url = stringField(input, "url") ?? "";
    try {
      return new URL(url).pathname.replace(/[/_-]+/g, " ");
    } catch {
      return "";
    }
  }
  if (toolName.startsWith("mcp_")) return toolName.replace(/^mcp_/, "").replace(/_/g, " ");
  return "";
}

export class ToolOutputGate {
  private runContext: GateRunContext = {};
  private readonly platform: NodeJS.Platform;

  constructor(private readonly options: ToolOutputGateOptions) {
    this.platform = options.platform ?? process.platform;
  }

  setRunContext(context: GateRunContext): void {
    this.runContext = { ...context };
  }

  profile(): ToolOutputProfile {
    return resolveToolOutputProfile(this.options.settings.profile, this.runContext.windowTokens);
  }

  /** 호출 하나의 sink — 원본 상한은 `maxRawArtifactMiB`. */
  createSink(call?: Pick<GateProcessInput, "runId" | "toolCallId" | "attempt" | "toolName" | "input">): MemoryArtifactSink {
    const limit = Math.max(1, this.options.settings.maxRawArtifactMiB) * 1024 * 1024;
    const repository = this.repository();
    if (call && repository && (call.toolName === "bash" || call.toolName === "shell")
      && !commandPathTokens(stringField(call.input, "command") ?? "").some(token => this.sensitive(token))) {
      return new StreamingArtifactSink(limit, repository, stream => ({
        ...this.rowBase(call, call.toolName, call.attempt), sourceKind: sourceKindOf(call.toolName, stream), sourceLocator: this.locatorOf(call),
        mimeType: "text/plain", classification: "streamed", indexState: "pending",
      }), line => omitSensitiveFileLines(line, { workspaceRoot: this.options.workspaceRoot, platform: this.platform }));
    }
    return new MemoryArtifactSink(limit);
  }

  /** read_file 호출당 바이트 상한(§5.4) — 0 이면 프로파일 값. */
  readFileMaxBytes(configured: number | undefined): number {
    return configured && configured > 0 ? configured : this.profile().readFileBytes;
  }

  private repository(): ArtifactRepository | undefined {
    try {
      return this.options.contextStore?.active ? this.options.contextStore.artifacts() : undefined;
    } catch {
      return undefined;
    }
  }

  /** Plan 170 색인기 — 저장소가 켜져 있고 열 수 있을 때만. */
  private indexer(): ContextIndexer | undefined {
    try {
      return this.options.contextStore?.active ? this.options.contextStore.indexer() : undefined;
    } catch {
      return undefined;
    }
  }

  private sensitive(target: string): boolean {
    return isSensitiveTarget(target, { workspaceRoot: this.options.workspaceRoot, platform: this.platform });
  }

  async process(input: GateProcessInput): Promise<GateProcessOutput> {
    const started = Date.now();
    const sink = input.sink;
    await sink?.settle();
    const captured = sink ? sink.seal() : [];
    try {
      if (input.content === undefined) return this.passThrough(input, captured, started, false);
      if (GATE_EXCLUDED_TOOLS.has(input.toolName)) return this.passThrough(input, captured, started, false);
      // 절단 훅이 보호하는 도구(todo_write · plan_decompose · excel_ · browser_ …)는 내용이 곧 상태다 — 분류 · 지표만(리뷰 H-3).
      if (isProtectedToolName(input.toolName, this.options.protectedTools ?? DEFAULT_TOOL_OUTPUT_PROTECTED_TOOLS)) return this.passThrough(input, captured, started, false);
      if (input.toolName === "read_file") return await this.processReadFile(input, captured, started);
      return await this.processGeneral(input, captured, started);
    } finally {
      sink?.release();
    }
  }

  /** 다루지 않는 결과 — 그대로. 저장소가 있으면 지표만. */
  private async passThrough(input: GateProcessInput, captured: CapturedStream[], started: number, processed: boolean): Promise<GateProcessOutput> {
    const returnedBytes = jsonBytes(input.content);
    const rawBytes = captured.length > 0 ? captured.reduce((sum, entry) => sum + entry.rawBytes, 0) : returnedBytes;
    await this.recordMetric(input, rawBytes, returnedBytes, started, { classification: input.content === undefined ? "none" : "excluded", artifacts: 0, reduced: false });
    return { content: input.content, processed, evidence: [], artifactIds: [], rawBytes, returnedBytes };
  }

  /** read_file — 결과는 문자열 그대로(감싸지 않는다, §5.4). 저장소가 있으면 파일 기반 행. */
  private async processReadFile(input: GateProcessInput, captured: CapturedStream[], started: number): Promise<GateProcessOutput> {
    const target = stringField(input.input, "path") ?? "";
    const repository = this.repository();
    const artifactIds: string[] = [];
    if (repository && input.ok && target) {
      const restricted = this.sensitive(target);
      const rel = workspaceRelativeTarget(target, { workspaceRoot: this.options.workspaceRoot, platform: this.platform });
      const fileMeta = restricted ? {} : await this.fileMeta(target);
      // Plan 170 §6: 읽은 구간만 색인한다 — 머리말에서 구간을 읽고 본문만 넘긴다(파일 전체가 아니다).
      const read = typeof input.content === "string" ? readFileSpan(input.content) : undefined;
      try {
        const stored = await repository.recordFile({
          ...this.rowBase(input, "read_file", 1),
          sourceKind: "file",
          sourceLocator: redactSecretValues(rel).slice(0, 300),
          byteLength: typeof input.content === "string" ? utf8Bytes(input.content) : 0,
          mimeType: "text/plain",
          classification: "file",
          sensitivity: restricted ? "restricted" : "project",
          ...fileMeta,
          ...(read?.lineEnd !== undefined ? { readLineStart: read.lineStart, readLineEnd: read.lineEnd } : {}),
        });
        artifactIds.push(stored.artifactId);
        if (!restricted && read && read.text.length > 0) {
          await this.indexer()?.afterArtifactStored(stored.artifactId, read.text, { firstLine: read.lineStart });
        }
      } catch {
        // 파일 기반 행은 색인 입력일 뿐이다 — 기록 실패는 결과를 바꾸지 않는다.
      }
    }
    const returnedBytes = jsonBytes(input.content);
    await this.recordMetric(input, returnedBytes, returnedBytes, started, { classification: "file", artifacts: artifactIds.length, reduced: false });
    return { content: input.content, processed: true, evidence: [], artifactIds, rawBytes: returnedBytes, returnedBytes };
  }

  private async fileMeta(target: string): Promise<{ fileSha256?: string; fileMtime?: string }> {
    try {
      const absolute = path.resolve(this.options.workspaceRoot, target);
      const info = await stat(absolute);
      if (!info.isFile()) return {};
      const mtime = new Date(info.mtimeMs).toISOString();
      if (info.size > FILE_HASH_MAX_BYTES) return { fileMtime: mtime };
      const data = await readFile(absolute);
      return { fileSha256: createHash("sha256").update(data).digest("hex"), fileMtime: mtime };
    } catch {
      return {};
    }
  }

  private rowBase(input: Pick<GateProcessInput, "runId" | "toolCallId" | "attempt">, toolName: string, attempt: number): Pick<ArtifactRowInput, "sessionId" | "runId" | "toolCallId" | "attempt" | "toolName"> {
    return {
      ...(this.options.sessionId ? { sessionId: this.options.sessionId } : {}),
      runId: input.runId,
      toolCallId: input.toolCallId,
      attempt: Math.max(attempt, input.attempt),
      toolName,
    };
  }

  private async processGeneral(input: GateProcessInput, captured: CapturedStream[], started: number): Promise<GateProcessOutput> {
    const profile = this.profile();
    const toolName = input.toolName;
    const isBash = toolName === "bash" || toolName === "shell";
    const command = isBash ? stringField(input.input, "command") ?? stringField(input.content, "command") ?? "" : "";

    // 1. 민감도 — sink 를 열기 전에 정했어야 하지만 1단계는 메모리에만 붙잡으므로 보관 직전 판정으로 같은 효과다(§6.3: 임시 파일 없음).
    const restricted = isBash && commandPathTokens(command).some((token) => this.sensitive(token));

    // 2. 원본(디코딩본) 모으기.
    // bash 의 빈 스트림(stderr 없음 등)은 원본이 아니다 — 보관 · 서술하지 않는다.
    const streams = this.originalTexts(input, captured, isBash).filter((entry) => !isBash || entry.text.length > 0);
    // 분류 · 증거 · 발췌가 읽는 글은 앞 · 뒤 각 2 MiB + 가운데의 문제 줄 후보(리뷰 M-7 · 재검토 N-1 — 보관은 전문). 동기 CPU 가 출력 크기에
    // 비례해 커지지 않게 가운데는 낱말 찾기로만 훑고 조각마다 양보한다. 창을 썼으면 envelope 에 `gate.analysis` 로 말한다.
    // 같은 글의 창은 한 번만 만든다(bash 스트림이 하나면 합친 글과 같다).
    const windows = new Map<string, AnalysisWindow>();
    const windowOf = async (text: string): Promise<AnalysisWindow> => {
      const cached = windows.get(text);
      if (cached) return cached;
      const made = await analysisWindow(text);
      windows.set(text, made);
      return made;
    };
    const fullWindow = await windowOf(isBash
      ? [streams.find((s) => s.stream === "stdout")?.text ?? "", streams.find((s) => s.stream === "stderr")?.text ?? ""].filter((text) => text.length > 0).join("\n")
      : toolName === "grep" ? grepLines(streams[0]?.text ?? serialize(input.content))
        // MCP 크기 초과 원본은 직렬화 JSON 한 줄이다 — 풀어서 문자열 잎을 줄 단위로 본다(리뷰 L-4).
        : streams[0]?.fromSink ? (toolName.startsWith("mcp_") ? textOfSerialized(streams[0].text) : streams[0].text) : textOfContent(input.content));
    const fullText = fullWindow.text;
    const rawBytes = streams.reduce((sum, entry) => sum + entry.rawBytes, 0);
    const deliveredBytes = utf8Bytes(serialize(input.content));
    const originalBytes = isBash ? streams.reduce((sum, entry) => sum + (entry.streamed ? entry.rawBytes : utf8Bytes(entry.text)), 0) : deliveredBytes;
    // 줄이는가: 원본이 inline 상한을 넘거나, 도구가 이미 원본보다 적게 돌려줬다(상한을 넘은 grep · MCP 머리 · HTML 추출) — 그때는 원본 참조가
    // 있어야 모델이 나머지를 찾는다.
    const toolReduced = !isBash && streams.some((entry) => entry.fromSink) && rawBytes > deliveredBytes;
    let reduce = originalBytes > profile.inlineBytes || toolReduced;

    // 3 · 4. 분류와 증거(원본 전체에서).
    const exitCode = numberField(input.content, "exitCode");
    const classification = classifyOutput({ toolName, text: fullText, ...(isBash ? { bashLane: classifyBashCommand(command, { workspaceRoot: this.options.workspaceRoot }).lane } : {}) });
    // web_fetch 의 HTML 은 도구가 parse5 로 뽑은 제목 · 텍스트 · 표 수가 증거다 — 원시 HTML 을 다시 훑지 않는다(리뷰 H-1).
    const webExtracted = toolName === "web_fetch" && classification === "html" && typeof stringField(input.content, "text") === "string";
    const extracted = restricted
      ? { classification: classification as EnvelopeClassification, evidence: [] as string[] }
      : webExtracted
        ? {
          classification: "html" as EnvelopeClassification,
          evidence: selectExtractedHtmlEvidence({
            ...(stringField(input.content, "title") !== undefined ? { title: stringField(input.content, "title")! } : {}),
            text: stringField(input.content, "text")!,
            ...(numberField(input.content, "tables") !== undefined ? { tables: numberField(input.content, "tables")! } : {}),
          }, { maxLines: profile.evidenceLines }),
        }
      : extractEvidence({ classification, text: fullText, maxLines: profile.evidenceLines, workspaceRoot: this.options.workspaceRoot, ...(exitCode !== undefined ? { exitCode } : {}), failed: !input.ok, command, ...(fullWindow.segments.length > 1 ? { segmentStarts: segmentStartLines(fullWindow) } : {}) });

    // 리뷰 M-2: inline 이하로 판정된 bash 결과는 도구의 옛 앞+뒤 절단본(stdout 앞 1,536 + 뒤 2,048 · stderr 뒤 1,024)이 아니라 sink 가
    // 받은 전문을 보낸다 — 아니면 중간이 표시 · 포인터 없이 사라진다.
    const inlineBase = (): unknown => {
      const content = input.content;
      if (!isBash || restricted || !content || typeof content !== "object" || Array.isArray(content) || !streams.some((entry) => entry.fromSink)) return content;
      const record: Record<string, unknown> = { ...(content as Record<string, unknown>) };
      for (const entry of streams) {
        if (entry.fromSink && (entry.stream === "stdout" || entry.stream === "stderr")) record[entry.stream] = entry.text;
      }
      if (record.stderrTruncated === true && streams.some((entry) => entry.fromSink && entry.stream === "stderr")) record.stderrTruncated = false;
      return record;
    };
    // 재검토 N-2: inline 상한(2/4/8 KiB)이 반환 예산(2,000/4,000/8,000 B)보다 크고 JSON 이스케이프(ANSI · 역슬래시)가 글을 키운다 — 줄이지
    // 않을 결과라도 그대로 보낸 envelope 가 예산을 넘으면 줄인다(보관 · 표식 · 증거를 갖춘 축소 경로로).
    if (!reduce && !restricted) {
      const unreduced = buildEnvelope({ base: inlineBase(), ok: input.ok, reduce: false, streams: [], classification: extracted.classification, evidence: extracted.evidence, hits: [], terms: [], restoreVisible: false, budgetBytes: profile.returnBytes });
      if (unreduced.returnedBytes > profile.returnBytes) reduce = true;
    }

    // 2(이어서). 보관.
    const repository = this.repository();
    const wantStore = reduce || !input.ok || this.options.settings.storeSmallSuccess;
    const originals: OriginalInfo[] = [];
    const artifactIds: string[] = [];
    for (const entry of streams) {
      if (restricted) {
        originals.push({ ...UNSTORED_SENSITIVE, ...(entry.truncatedRaw ? { truncatedRaw: true as const } : {}) });
        continue;
      }
      if (!repository || !wantStore) {
        originals.push({ ...UNSTORED_STORE_OFF, ...(entry.truncatedRaw ? { truncatedRaw: true as const } : {}) });
        continue;
      }
      if (entry.streamed) {
        const result = entry.streamed.original;
        originals.push(result);
        if (result.stored) {
          artifactIds.push(result.artifactId);
          try { repository.completeStream(result.artifactId, { classification: extracted.classification, ...(exitCode !== undefined ? { exitCode } : {}), timedOut: (input.content as Record<string, unknown>)?.timedOut === true, aborted: (input.content as Record<string, unknown>)?.aborted === true }); } catch { /* Content remains restorable even if supplementary outcome metadata fails. */ }
          // Undefined text queues bounded range indexing, rather than retaining the 100/200MB original in RAM.
          await this.indexer()?.afterArtifactStored(result.artifactId, undefined, { evidence: extracted.evidence });
        }
        continue;
      }
      const result = await this.storeOriginal(repository, input, entry, extracted.classification, exitCode, extracted.evidence);
      originals.push(result);
      if (result.stored) artifactIds.push(result.artifactId);
    }

    // 4a. 암묵 의도 발췌(축소할 때만, 민감 결과 제외).
    let hits: TextChunk[] = [];
    let terms: string[] = [];
    const intent = this.runContext.implicitIntent?.trim();
    if (reduce && !restricted && intent && !streams.some(entry => entry.streamed)) {
      const query = `${intent.slice(0, INTENT_MAX_CHARS)} ${callSummary(toolName, input.input)}`;
      // 발췌는 모델 전달본에서(§5.10). 줄 번호가 보관한 원본의 줄 번호와 맞도록 **스트림마다** 나눠 청크를 만들고 `stream` 을 단다
      // (bash 는 stdout · stderr 가 따로 보관된다). web_fetch 는 원시 HTML 이 아니라 추출 텍스트(`stream:"text"` — 보관본이 아니다).
      // 줄 번호가 보관본과 맞는 것은 bash 스트림과 문자열 결과뿐이다. 구조화 결과(직렬화 JSON 한 줄로 보관)의 발췌는 표시 전용
      // `stream:"display"` 다(리뷰 M-8) — 복원 좌표로 쓰지 않는다.
      const tagged = async (text: string, stream: string): Promise<TextChunk[]> => analysisChunks(await windowOf(text)).map((chunk) => ({ ...chunk, stream }));
      const chunks: TextChunk[] = isBash
        ? (await Promise.all(streams.map((entry) => tagged(entry.text, entry.stream)))).flat()
        : toolName === "web_fetch"
          ? await tagged(stringField(input.content, "text") ?? fullText, "text")
          : toolName === "grep"
            ? analysisChunks(fullWindow).map((chunk) => ({ ...chunk, stream: "match-lines" }))
            : typeof input.content === "string" && !streams[0]?.fromSink
              ? await tagged(input.content, streams[0]?.stream ?? "result")
              : analysisChunks(fullWindow).map((chunk) => ({ ...chunk, stream: "display" }));
      hits = rankChunksInMemory(chunks, query, 3);
      terms = distinctiveTerms(chunks, query);
    }

    // 5. envelope.
    const envelopeStreams: EnvelopeStream[] = [];
    if (isBash && !restricted) {
      for (const entry of streams) {
        const index = streams.indexOf(entry);
        if (entry.stream === "stdout" || entry.stream === "stderr") envelopeStreams.push({ field: entry.stream, text: entry.text, original: originals[index]! });
      }
    } else if (typeof input.content === "string" && !restricted) {
      envelopeStreams.push({ field: "output", text: input.content, original: originals[0] ?? UNSTORED_STORE_OFF });
    } else if (toolName === "web_fetch" && typeof stringField(input.content, "text") === "string") {
      envelopeStreams.push({ field: "text", text: stringField(input.content, "text")!, original: originals[0] ?? UNSTORED_STORE_OFF });
    }
    // 대표 원본: bash 는 내용이 있는 stdout, 없으면 내용이 있는 첫 스트림(stderr).
    const primaryIndex = isBash
      ? [streams.findIndex((entry) => entry.stream === "stdout" && entry.text.length > 0), streams.findIndex((entry) => entry.text.length > 0), 0].find((index) => index >= 0) ?? 0
      : 0;
    const primary = originals[primaryIndex];
    const others = originals.filter((original) => original !== primary);
    const restoreVisible = this.runContext.visibleToolNames?.includes("context_restore") === true;
    let base = !reduce && !restricted ? inlineBase() : input.content;
    // 리뷰 M-6: grep 을 줄일 때 앞 원소만 남기면 첫 파일만 보인다 — 파일마다 돌아가며 놓고(원래 순서로 되돌리지 않는다) 파일별 개수 표를 단다.
    if (toolName === "grep" && reduce && !restricted) base = grepEnvelopeBase(base, streams[0]?.fromSink ? streams[0].text : undefined);
    const envelope = restricted
      ? restrictedEnvelope(base, primary)
      : buildEnvelope({
        base,
        ok: input.ok,
        reduce,
        streams: envelopeStreams,
        classification: extracted.classification,
        evidence: extracted.evidence,
        hits,
        terms,
        ...(primary ? { original: primary } : {}),
        ...(others.length > 0 ? { others } : {}),
        restoreVisible,
        budgetBytes: profile.returnBytes,
        ...(streams.some(entry => entry.streamed)
          ? { analysis: { headBytes: 32768, tailBytes: 32768, skippedBytes: Math.max(0, rawBytes - utf8Bytes(fullText)), middleScanned: true, middleExcerptCapped: true as const } }
          : fullWindow.info ? { analysis: fullWindow.info } : {}),
      });

    // 6. 지표.
    await this.recordMetric(input, rawBytes, envelope.returnedBytes, started, { classification: extracted.classification, artifacts: artifactIds.length, reduced: reduce });
    return { content: envelope.content, processed: true, evidence: extracted.evidence, artifactIds, rawBytes, returnedBytes: envelope.returnedBytes };
  }

  /** sink 가 붙잡은 스트림, 없으면 직렬화 결과 하나. */
  private originalTexts(input: GateProcessInput, captured: CapturedStream[], isBash: boolean): OriginalText[] {
    const out: OriginalText[] = [];
    for (const entry of captured) {
      const streamed = (entry as StreamedCapture).streamed;
      const decoded = streamed ? { text: streamed.preview, encoding: streamed.encoding } : decodeCaptured(entry);
      out.push({
        stream: entry.stream,
        text: decoded.text,
        encoding: decoded.encoding,
        rawBytes: entry.rawBytes,
        rawSha256: streamed?.rawHash ?? rawSha256Of(entry),
        truncatedRaw: entry.truncatedRaw,
        mime: entry.hint.mime,
        fromSink: true,
        ...(streamed ? { streamed } : {}),
      });
    }
    if (out.length > 0) return out;
    if (isBash) {
      // sink 에 아무것도 오지 않은 bash 결과(실행 전 거절 · 시험 대역) — 결과의 stdout · stderr 필드가 원본이다.
      for (const field of ["stdout", "stderr"] as const) {
        const text = stringField(input.content, field) ?? "";
        out.push({ stream: field, text, encoding: "utf-8", rawBytes: utf8Bytes(text), rawSha256: sha256Hex(text), truncatedRaw: false, mime: "text/plain", fromSink: false });
      }
      return out;
    }
    const text = serialize(input.content);
    return [{
      stream: "result",
      text,
      encoding: "utf-8",
      rawBytes: utf8Bytes(text),
      rawSha256: sha256Hex(text),
      truncatedRaw: false,
      mime: typeof input.content === "string" ? "text/plain" : "application/json",
      fromSink: false,
    }];
  }

  /** 저장본 = (민감 파일 줄 제외) → `redactSecretValues` → UTF-8. */
  private async storeOriginal(repository: ArtifactRepository, input: GateProcessInput, entry: OriginalText, classification: EnvelopeClassification, exitCode: number | undefined, evidenceForIndex: readonly string[] = []): Promise<OriginalInfo> {
    const ctx = { workspaceRoot: this.options.workspaceRoot, platform: this.platform };
    let text = entry.text;
    let lineRuleChanged = false;
    if (input.toolName === "grep") {
      const filtered = omitSensitiveGrepOriginal(text, (file) => this.sensitive(file), (file) => workspaceRelativeTarget(file, ctx));
      // 리뷰 M-3: 원본이 상한에서 잘려 JSON 으로 읽히지 않으면 파일 단위로 거를 수 없다 — 민감 경로가 보이면 보관하지 않는다.
      if (filtered === undefined) return { ...UNSTORED_SENSITIVE, ...(entry.truncatedRaw ? { truncatedRaw: true as const } : {}) };
      lineRuleChanged = filtered !== text;
      text = filtered;
    } else if (input.toolName === "bash" || input.toolName === "shell") {
      const filtered = omitSensitiveFileLines(text, ctx);
      lineRuleChanged = filtered !== text;
      text = filtered;
    }
    // 큰 원본은 줄 경계 조각마다 가리고 사이에 양보한다(리뷰 M-7 — 20 MB 한 번에 2.7초 동기).
    const redacted = await redactSecretValuesYielding(text);
    const changed = lineRuleChanged || redacted !== text;
    const timedOut = input.content && typeof input.content === "object" ? (input.content as Record<string, unknown>).timedOut === true : false;
    const aborted = input.content && typeof input.content === "object" ? (input.content as Record<string, unknown>).aborted === true : false;
    try {
      const stored = await repository.storeText(redacted, {
        ...this.rowBase(input, input.toolName, input.attempt),
        sourceKind: sourceKindOf(input.toolName, entry.stream),
        sourceLocator: this.locatorOf(input),
        lineCount: countLines(redacted),
        rawSha256: entry.rawSha256,
        rawByteLength: entry.rawBytes,
        rawEncoding: entry.encoding,
        mimeType: entry.mime ?? "text/plain",
        classification,
        ...(exitCode !== undefined ? { exitCode } : {}),
        timedOut,
        aborted,
        truncatedRaw: entry.truncatedRaw,
        redacted: changed,
      });
      // Plan 170 §6: 보관한 직후 색인 — ≤64 KiB 는 그 자리에서 트랜잭션 하나, 크면 큐. 실패해도 보관 결과는 그대로다.
      await this.indexer()?.afterArtifactStored(stored.artifactId, redacted, { evidence: evidenceForIndex });
      const original: StoredOriginal = {
        stored: true,
        artifactId: stored.artifactId,
        stream: entry.stream,
        bytes: stored.byteLength,
        lines: countLines(redacted),
        sha256: (stored.sha256 ?? "").slice(0, 12),
        generation: stored.generation,
        ...(changed ? { redacted: true as const } : {}),
        ...(entry.truncatedRaw ? { truncatedRaw: true as const } : {}),
      };
      return original;
    } catch (error) {
      const base = error instanceof ContextStoreError && error.code === "QUOTA_EXCEEDED" ? UNSTORED_QUOTA : UNSTORED_FAILED;
      return { ...base, ...(entry.truncatedRaw ? { truncatedRaw: true as const } : {}) };
    }
  }

  private locatorOf(input: Pick<GateProcessInput, "toolName" | "input">): string {
    const name = input.toolName;
    if (name === "bash" || name === "shell") return redactSecretValues(stringField(input.input, "command") ?? "").slice(0, 120);
    if (name === "web_fetch") return urlLocator(stringField(input.input, "url") ?? "");
    if (name === "grep") return `grep:${redactSecretValues(stringField(input.input, "pattern") ?? "").slice(0, 120)}`;
    return name;
  }

  private async recordMetric(input: GateProcessInput, rawBytes: number, returnedBytes: number, started: number, detail: { classification: string; artifacts: number; reduced: boolean }): Promise<void> {
    const repository = this.repository();
    if (!repository) return;
    await repository.recordMetric({
      ...(this.options.sessionId ? { sessionId: this.options.sessionId } : {}),
      rawBytes,
      returnedBytes,
      durationMs: Date.now() - started,
      success: input.ok,
      detail: { tool: input.toolName.slice(0, 64), ...detail, attempt: input.attempt },
    });
  }
}

interface OriginalText {
  streamed?: NonNullable<StreamedCapture["streamed"]>;
  stream: string;
  text: string;
  encoding: string;
  rawBytes: number;
  rawSha256: string;
  truncatedRaw: boolean;
  mime?: string;
  fromSink: boolean;
}

function sourceKindOf(toolName: string, stream: string): ArtifactSourceKind {
  if (stream === "stdout") return "tool-stdout";
  if (stream === "stderr") return "tool-stderr";
  if (toolName === "web_fetch") return "web";
  if (toolName.startsWith("mcp_")) return "mcp";
  return "tool-result";
}

/** 민감 결과: 결과는 지금처럼, `gate.original` 에 미보관 사유만(§6.2). 문자열 결과는 감싸지 않는다. */
function restrictedEnvelope(content: unknown, original: OriginalInfo | undefined): { content: unknown; returnedBytes: number } {
  if (!content || typeof content !== "object" || Array.isArray(content)) return { content, returnedBytes: jsonBytes(content) };
  const next = { ...(content as Record<string, unknown>), gate: { original: { stored: false, reason: (original && !original.stored ? original.reason : UNSTORED_SENSITIVE.reason) } } };
  return { content: next, returnedBytes: jsonBytes(next) };
}

/**
 * 분류 · 증거 · 발췌가 읽는 글 — 문자열 결과는 그대로, 구조화 결과는 **문자열 잎을 줄바꿈으로 이은 것**(JSON 직렬화는 줄바꿈이 `\n` 으로
 * 이스케이프되어 줄 단위 정규식이 보지 못한다). 잎이 없으면 직렬화본. 보관하는 원본은 따로 직렬화본이다.
 */
function textOfContent(content: unknown): string {
  if (typeof content === "string") return content;
  const leaves: string[] = [];
  const visit = (value: unknown, depth: number): void => {
    if (depth > 8 || leaves.length > 10_000) return;
    if (typeof value === "string") {
      if (value.length > 0) leaves.push(value);
      return;
    }
    if (Array.isArray(value)) {
      for (const item of value) visit(item, depth + 1);
      return;
    }
    if (value && typeof value === "object") for (const item of Object.values(value as Record<string, unknown>)) visit(item, depth + 1);
  };
  visit(content, 0);
  return leaves.length > 0 ? leaves.join("\n") : serialize(content);
}

/**
 * read_file 결과의 읽은 구간(Plan 170 §6) — 머리말(`[showing lines a-b of N.]` · `[file truncated: showing lines a-b …]` ·
 * `[… showing line N bytes x-y …]`)을 떼고 본문과 시작 줄을 준다. 머리말이 없으면 파일 전체(1줄부터). 한 줄의 바이트 조각은 다음 실행이
 * 파일에서 같은 조각을 다시 꺼낼 수 없으므로 `lineEnd` 를 주지 않는다(그 자리의 동기 색인만). offset 이 끝을 넘은 안내는 본문이 없다.
 */
export function readFileSpan(content: string): { text: string; lineStart: number; lineEnd?: number } | undefined {
  if (/^\[read_file: offset \d+ is past end/.test(content)) return undefined;
  const range = /^\[(?:file truncated: )?showing lines (\d+)-(\d+) of \d+[^\]\n]*\]\n/.exec(content);
  if (range) return { text: content.slice(range[0].length), lineStart: Number(range[1]), lineEnd: Number(range[2]) };
  const piece = /^\[(?:file truncated: )?showing line (\d+) bytes [^\]\n]*\]\n/.exec(content);
  if (piece) return { text: content.slice(piece[0].length), lineStart: Number(piece[1]) };
  if (content.startsWith("[")) {
    const header = /^\[[^\]\n]*\]\n/.exec(content);
    if (header && /showing|truncated/.test(header[0])) return undefined;
  }
  const lines = countLines(content);
  return { text: content, lineStart: 1, ...(lines > 0 ? { lineEnd: lines } : {}) };
}

// ── 리뷰 수정 라운드의 보조 함수(Plan 169 §15.7) ─────────────────────────────

/** 분석용 글의 앞 · 뒤 상한(글자) — 보관은 전문, 분류 · 증거 · 발췌만 이 안에서(리뷰 M-7). */
export const ANALYSIS_HEAD_CHARS = 2 * 1024 * 1024;
export const ANALYSIS_TAIL_CHARS = 2 * 1024 * 1024;

function lfCount(text: string, from: number, to: number): number {
  let count = 0;
  for (let at = text.indexOf("\n", from); at >= 0 && at < to; at = text.indexOf("\n", at + 1)) count += 1;
  return count;
}

/**
 * 가운데 훑기(재검토 N-1): 앞 · 뒤 밖의 가운데에서 문제 줄 후보만 고른다 — 이 낱말이 든 줄과 그 뒤 몇 줄(jest 의 `●` · assertion · 프레임이
 * 실패 줄 뒤에 온다). 후보 판정은 낱말 찾기 하나(줄마다 정규식을 돌리지 않는다)이고 고른 줄에만 같은 선택기가 돈다.
 */
const MIDDLE_CANDIDATE_RE = /FAIL|[Ee]rror|ERROR|✖|✗|×|panic|●|[Ff]ailed|Exception|not ok/g;
const MIDDLE_CONTEXT_AFTER = 4;
/** 가운데에서 고른 줄의 상한(글자 · 묶음 수) — 넘으면 더 고르지 않고 `middleExcerptCapped`. */
export const MIDDLE_EXCERPT_MAX_CHARS = 256 * 1024;
const MIDDLE_EXCERPT_MAX_SEGMENTS = 2_000;
/** 한 줄의 상한(선택기의 `splitLines` 와 같은 2,000자). */
const MIDDLE_LINE_MAX_CHARS = 2_000;
/** 훑는 조각 — 조각마다 양보한다(이벤트 루프 정지 목표). */
const MIDDLE_SLICE_CHARS = 1024 * 1024;
/** 가운데 훑기의 시간 상한 — 넘으면 멈추고 `middleScanned:false`(정직한 표시). */
const MIDDLE_SCAN_DEADLINE_MS = 3_000;

/** 분석 창이 원본을 다 보지 않았다는 표시(`gate.analysis`, 구조화 필드 — Plan 169 §15.6). 바이트는 UTF-8. */
export interface AnalysisWindowInfo {
  headBytes: number;
  tailBytes: number;
  /** 분류 · 선택기에 들어가지 않은 가운데 바이트(가운데 전체 − 고른 줄). */
  skippedBytes: number;
  /** 가운데를 문제 줄 후보로 끝까지 훑었다(시간 상한에 걸리면 false). */
  middleScanned: boolean;
  /** 고른 줄이 상한(`MIDDLE_EXCERPT_MAX_CHARS`)에 닿아 그 뒤 후보는 싣지 않았다. */
  middleExcerptCapped?: true;
}

export interface AnalysisWindow {
  /** 분류 · 증거가 읽는 글 — 조각들을 줄바꿈으로 이은 것. 작으면 원문 그대로. */
  text: string;
  /** 줄 번호를 아는 조각(원본의 줄 번호 그대로) — 발췌 청크를 만든다. */
  segments: Array<{ text: string; firstLine: number }>;
  /** 창을 썼을 때만. 작은 글에는 없다(envelope 바이트가 수정 전과 같다). */
  info?: AnalysisWindowInfo;
}

function yieldToLoop(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

/**
 * 분석용 창(리뷰 M-7 + 재검토 N-1): 앞 2 MiB + **가운데의 문제 줄 후보** + 뒤 2 MiB(줄 경계). 작으면 그대로. 가운데는 1 MiB 조각마다
 * 낱말 찾기로 훑고 조각 사이에 양보한다 — 실패가 가운데에 있어도 증거에 들어가고, 잘렸다는 사실은 `info` 로 말한다.
 */
export async function analysisWindow(text: string): Promise<AnalysisWindow> {
  if (text.length <= ANALYSIS_HEAD_CHARS + ANALYSIS_TAIL_CHARS) return { text, segments: [{ text, firstLine: 1 }] };
  const headEndRaw = text.lastIndexOf("\n", ANALYSIS_HEAD_CHARS);
  const headEnd = headEndRaw < 0 ? ANALYSIS_HEAD_CHARS : headEndRaw;
  const tailFromRaw = text.indexOf("\n", text.length - ANALYSIS_TAIL_CHARS);
  const tailStart = tailFromRaw < 0 ? text.length - ANALYSIS_TAIL_CHARS : tailFromRaw + 1;
  const head = text.slice(0, headEnd);
  const tail = text.slice(tailStart);
  // 가운데: head 끝의 LF 다음 ~ tail 시작 전.
  const middleStart = Math.min(text.length, headEndRaw < 0 ? headEnd : headEnd + 1);
  const middleEnd = Math.max(middleStart, tailStart);
  let line = lfCount(text, 0, middleStart) + 1;
  let lineAt = middleStart;
  const excerpts: Array<{ text: string; firstLine: number }> = [];
  let excerptChars = 0;
  let capped = false;
  let scanned = true;
  const startedAt = Date.now();
  let at = middleStart;
  let consumedUntil = middleStart;
  while (at < middleEnd) {
    let sliceEnd = Math.min(middleEnd, at + MIDDLE_SLICE_CHARS);
    if (sliceEnd < middleEnd) {
      const newline = text.indexOf("\n", sliceEnd);
      sliceEnd = newline < 0 || newline >= middleEnd ? middleEnd : newline + 1;
    }
    MIDDLE_CANDIDATE_RE.lastIndex = 0;
    const slice = text.slice(at, sliceEnd);
    for (let match = MIDDLE_CANDIDATE_RE.exec(slice); match && !capped; match = MIDDLE_CANDIDATE_RE.exec(slice)) {
      const absolute = at + match.index;
      const lineStart = Math.max(middleStart, text.lastIndexOf("\n", absolute - 1) + 1);
      // 그 줄과 뒤 몇 줄 — 가운데 밖으로 넘지 않는다.
      let blockEnd = lineStart;
      for (let n = 0; n <= MIDDLE_CONTEXT_AFTER && blockEnd < middleEnd; n += 1) {
        const next = text.indexOf("\n", blockEnd);
        blockEnd = next < 0 || next >= middleEnd ? middleEnd : next + 1;
      }
      line += lfCount(text, lineAt, lineStart);
      lineAt = lineStart;
      const block = text.slice(lineStart, blockEnd).replace(/\n$/, "").split("\n").map((piece) => (piece.length > MIDDLE_LINE_MAX_CHARS ? piece.slice(0, MIDDLE_LINE_MAX_CHARS) : piece)).join("\n");
      const previous = excerpts[excerpts.length - 1];
      if (previous && previous.firstLine + countLines(previous.text) === line) {
        previous.text = `${previous.text}\n${block}`;
      } else {
        excerpts.push({ text: block, firstLine: line });
      }
      excerptChars += block.length + 1;
      if (excerptChars >= MIDDLE_EXCERPT_MAX_CHARS || excerpts.length >= MIDDLE_EXCERPT_MAX_SEGMENTS) capped = true;
      // 고른 묶음 뒤에서 다시 찾는다(같은 줄을 두 번 고르지 않는다).
      line += lfCount(text, lineAt, blockEnd);
      lineAt = blockEnd;
      consumedUntil = blockEnd;
      MIDDLE_CANDIDATE_RE.lastIndex = Math.max(match.index + 1, blockEnd - at);
    }
    // 고른 묶음이 조각 끝을 넘었으면 그 뒤에서 잇는다(같은 줄을 두 번 고르지 않는다).
    at = Math.max(sliceEnd, consumedUntil);
    if (at < middleEnd) {
      if (Date.now() - startedAt > MIDDLE_SCAN_DEADLINE_MS) {
        scanned = false;
        break;
      }
      await yieldToLoop();
    }
  }
  line += lfCount(text, lineAt, tailStart);
  const segments = [{ text: head, firstLine: 1 }, ...excerpts, { text: tail, firstLine: line }];
  const excerptBytes = excerpts.reduce((sum, entry) => sum + utf8Bytes(entry.text), 0);
  const middleBytes = utf8Bytes(text.slice(middleStart, middleEnd));
  return {
    text: segments.map((segment) => segment.text).join("\n"),
    segments,
    info: {
      headBytes: utf8Bytes(head),
      tailBytes: utf8Bytes(tail),
      skippedBytes: Math.max(0, middleBytes - excerptBytes),
      middleScanned: scanned,
      ...(capped ? { middleExcerptCapped: true as const } : {}),
    },
  };
}

/**
 * 창 글(`window.text` — 조각을 줄바꿈으로 이은 것)에서 각 조각이 시작하는 줄 번호(0부터, 선택기의 `splitLines` 기준) — 첫 조각 뒤부터
 * (169 재검토 Low-2: 선택기가 한 실패의 뒤 줄을 모을 때 조각을 넘지 않게).
 */
export function segmentStartLines(window: AnalysisWindow): number[] {
  const starts: number[] = [];
  let line = 0;
  for (let index = 0; index < window.segments.length; index += 1) {
    if (index > 0) starts.push(line);
    line += window.segments[index]!.text.replace(/\r\n?/g, "\n").split("\n").length;
  }
  return starts;
}

/** 발췌 청크 — 창의 조각마다(원본의 줄 번호 그대로). */
export function analysisChunks(window: AnalysisWindow): TextChunk[] {
  if (window.segments.length === 1) return chunkLines(window.segments[0]!.text);
  return window.segments.flatMap((segment) => chunkLines(segment.text, undefined, segment.firstLine));
}

/** 직렬화 JSON 원본 → 문자열 잎을 줄로 이은 글(파싱 실패 · 상한 잘림이면 원문). */
function textOfSerialized(serialized: string): string {
  try {
    return textOfContent(JSON.parse(serialized));
  } catch {
    return serialized;
  }
}

/** 잘린 grep JSON 에서 보이는 `"path":"…"` 값 중 민감 경로가 있는가. 선형 훑기. */
function rawMentionsSensitivePath(serialized: string, sensitive: (file: string) => boolean): boolean {
  const pattern = /"path":"((?:[^"\\]|\\.){1,1024})"/g;
  const seen = new Set<string>();
  for (let match = pattern.exec(serialized); match; match = pattern.exec(serialized)) {
    let file: string;
    try {
      file = JSON.parse(`"${match[1]}"`) as string;
    } catch {
      file = match[1]!;
    }
    if (seen.has(file)) continue;
    seen.add(file);
    if (sensitive(file)) return true;
  }
  return false;
}

/** grep 을 줄일 때의 본문 — 일치를 파일마다 돌아가며(원래 순서로 되돌리지 않는다) + 파일별 개수 표(상위 100 파일). */
function grepEnvelopeBase(content: unknown, fullSerialized: string | undefined): unknown {
  if (!content || typeof content !== "object" || Array.isArray(content)) return content;
  const record = content as Record<string, unknown>;
  let all: unknown[] | undefined;
  if (fullSerialized) {
    try {
      const parsed = JSON.parse(fullSerialized) as { matches?: unknown[] };
      if (Array.isArray(parsed.matches)) all = parsed.matches;
    } catch {
      all = undefined;
    }
  }
  const source = all ?? (Array.isArray(record.matches) ? record.matches : undefined);
  if (!source) return content;
  const byFile = new Map<string, unknown[]>();
  for (const match of source) {
    const file = match && typeof match === "object" && typeof (match as { path?: unknown }).path === "string" ? (match as { path: string }).path : "";
    const list = byFile.get(file);
    if (list) list.push(match);
    else byFile.set(file, [match]);
  }
  const interleaved: unknown[] = [];
  const queues = [...byFile.values()];
  const limit = Array.isArray(record.matches) ? Math.max(record.matches.length, Math.min(source.length, 500)) : source.length;
  for (let round = 0; interleaved.length < limit; round += 1) {
    let progressed = false;
    for (const queue of queues) {
      if (interleaved.length >= limit) break;
      if (round < queue.length) {
        interleaved.push(queue[round]);
        progressed = true;
      }
    }
    if (!progressed) break;
  }
  const perFile: Record<string, number> = {};
  for (const [file, list] of [...byFile.entries()].sort((x, y) => y[1].length - x[1].length || (x[0] < y[0] ? -1 : 1)).slice(0, 100)) perFile[file] = list.length;
  return { ...record, matches: interleaved, matchesPerFile: perFile, ...(byFile.size > 100 ? { filesWithMatches: byFile.size } : {}) };
}

// `redactSecretValuesYielding` 는 `LogRedaction` 으로 옮겼다(Plan 173 — MCP 사이드카 번들이 게이트 · HTML 파서를 끌고 오지 않게). 같은 이름으로 다시 내보낸다.
export { redactSecretValuesYielding } from "../../runtime/LogRedaction.js";

/** grep 의 원본 JSON(`{matches:[{path,line,text}]}`) → 증거 · 발췌용 줄(`path:line:text`). 모양이 다르면 원문. */
function grepLines(serialized: string): string {
  try {
    const parsed = JSON.parse(serialized) as { matches?: Array<{ path?: unknown; line?: unknown; text?: unknown }> };
    if (!Array.isArray(parsed.matches)) return serialized;
    return parsed.matches.map((match) => `${String(match.path)}:${String(match.line)}:${String(match.text)}`).join("\n");
  } catch {
    return serialized;
  }
}

/**
 * grep 원본에서 민감 파일의 일치를 그 파일당 placeholder 한 항목으로(§6.3 — 혼합 결과는 파일 단위 판정). JSON 으로 읽히지 않으면(상한에서
 * 잘림) 보이는 `"path"` 값을 훑어 민감 경로가 하나라도 있으면 `undefined`(보관하지 않음 — 리뷰 M-3), 없으면 원문.
 */
function omitSensitiveGrepOriginal(serialized: string, sensitive: (file: string) => boolean, relative: (file: string) => string): string | undefined {
  let parsed: { matches?: Array<{ path?: unknown; line?: unknown; text?: unknown }> } & Record<string, unknown>;
  try {
    parsed = JSON.parse(serialized) as typeof parsed;
  } catch {
    return rawMentionsSensitivePath(serialized, sensitive) ? undefined : serialized;
  }
  if (!Array.isArray(parsed.matches)) return serialized;
  const seen = new Set<string>();
  let changed = false;
  const matches: Array<Record<string, unknown>> = [];
  for (const match of parsed.matches) {
    const file = typeof match.path === "string" ? match.path : undefined;
    if (file !== undefined && sensitive(file)) {
      changed = true;
      const rel = relative(file);
      if (!seen.has(rel)) {
        seen.add(rel);
        matches.push({ ...match, text: sensitiveMatchPlaceholder(rel) });
      }
      continue;
    }
    matches.push(match as Record<string, unknown>);
  }
  return changed ? JSON.stringify({ ...parsed, matches }) : serialized;
}
