/** Log contract: session persistence writes no execution logs. Optional reasoning echoes are bounded,
 * redacted and pruned by live tool IDs before saving; filesystem errors retain the existing save failure contract. */
import { mkdir, readFile, readdir, rename, stat, unlink, writeFile } from "node:fs/promises";
import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync as writeFileSyncNode } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { ContextWindowSettings, OperationMode, ServerProfile } from "../../config/schema.js";
import type { ChatMessage, ILLMProvider, ReasoningEchoRecord } from "../../providers/types.js";
import { readReasoningEcho } from "./ReasoningEcho.js";
import type { RuntimeEvent, RuntimeStopReason } from "./MessageTypes.js";
import { createId, parseJsonStrippingBom, lockedMutateJsonWithFallback, pruneTimestampedBackups, volatileFallbackFor, volatileFallbackPathFor, withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { runContextPreflight, type CompactionJournalPort, type ContextPreflightResult } from "./ContextPreflight.js";
import { isRealUserTurn } from "./SyntheticTurn.js";
import { compactionAnchorOriginal } from "./CompactionAnchor.js";
import { exportWriteFreshness, type PersistedWriteFreshness } from "../tools/WriteFreshnessMemory.js";
import type { ContinuityCapsuleV2 } from "./ContinuityCapsule.js";
import type { TokenCountConfidence, TokenCountSource, WindowSource } from "./ContextBudgetPlanner.js";
import type { MessageLedgerPort } from "../contextStore/MessageLedger.js";
import { BLOCK_VIEW_UNCONFIRMED_WARNING, type BlockCompactionPort } from "./BlockCompactor.js";
import {
  acquireRunLease as coordinatorAcquireRunLease,
  commitSessionPatch,
  isLeaseActive,
  releaseRunLease as coordinatorReleaseRunLease,
  renewRunLease as coordinatorRenewRunLease,
  type LeaseAcquireResult,
  type RunLease,
} from "./SessionMutationCoordinator.js";
import { acquireSidecarLease, releaseSidecarLease, sidecarLeasePath } from "./RunLeaseSidecar.js";
import { workspaceKey } from "./WorkspaceDataPaths.js";

export interface SessionSummary {
  id: string;
  createdAt: string;
  reason: string;
  text: string;
  /** Plan 120: continuity-capsule v2 fields. Absent on legacy (pre-Plan-120) summaries. */
  schemaVersion?: 2;
  strategy?: "semantic" | "extractive" | "extractive-fallback";
  beforeTokens?: number;
  afterTokens?: number;
  targetTokens?: number;
  sourceMessageCount?: number;
  retainedMessageCount?: number;
  windowSource?: WindowSource;
  tokenCountSource?: TokenCountSource;
  tokenCountConfidence?: TokenCountConfidence;
  capsule?: ContinuityCapsuleV2;
  /**
   * Plan 168 §8.3: 컨텍스트 저장소가 켜져 있었는데 압축 전 원장 sync 가 cold 구간 전부를 기록하지 못한 채 진행한 압축(강등)이면 `false`.
   * 그 압축의 원문은 다시 볼 수 없다. 저장소가 꺼져 있으면 이 필드는 없다.
   */
  ledgerComplete?: boolean;
  /**
   * Plan 172 §11.3: 블록 모드 압축이면 그 렌더가 담은 활성 최상위 블록 ID. `capsule` 은 그 블록들의 facts 를 capsule v2 로 옮긴 사본(60개 · 600자
   * 상한 — 원본 facts 는 저장소에 그대로)이라, 블록 모드를 끄거나 저장소가 없으면 capsule 경로가 이것을 일반 capsule 로 병합한다. 블록 모드가
   * 아니면 이 필드는 없다.
   */
  blockIds?: string[];
}

/**
 * `list()`가 내는 한 줄 (11회차 R11-2에서 `workspaceRoot`가 붙었다).
 *
 * 세션 저장소는 프로세스 cwd를 따르므로 여러 프로젝트의 대화가 한 디렉터리에 섞인다.
 * 어느 작업공간의 것인지는 record 안에만 있었고 목록에는 없었다.
 */
export interface SessionListing {
  id: string;
  path: string;
  updatedAt: string;
  /** 아주 오래된 record에는 없을 수 있다. 없으면 호출자가 "알 수 없음"으로 표시한다. */
  workspaceRoot?: string;
}

/** History-picker view of a stored session (see FileSessionStore.history). */
export interface SessionHistoryItem {
  id: string;
  /** First user message, one line, trimmed to ~60 chars. Empty when the session has no user turn. */
  title: string;
  updatedAt: string;
  /** Count of non-empty user/assistant turns. */
  messageCount: number;
  /** True when this is the currently active session (latest.json). */
  active: boolean;
}

export interface SessionSkillControls {
  careful?: boolean;
  freezePaths?: string[];
}

/**
 * `--session` 이 가리킨 자리가 **파일이 아니다** — QA v52 (BUG-052-02).
 *
 * 이것이 따로 있는 이유: 아래 `loadOrCreate` 의 catch 는 "읽을 수 없으면 손상된 대화이니
 * 보관해 두고 새로 시작한다" 였고, 그 보관은 `rename` 이다. 폴더를 주면 `readFile` 이
 * `EISDIR` 로 던지고 그 catch 가 **폴더를 통째로 옮겼다.** 실측: `--session <홈폴더>` 한 번에
 * 홈폴더가 `<홈폴더>.corrupted.<시각>` 이 되고, 원래 경로에는 새 세션 **파일**이 놓였다.
 *
 * 지우지는 않으니 되돌릴 수는 있다. 그러나 오타 하나로 폴더가 사라지고 그 사실을 한 줄
 * 알림으로만 알게 되는 것은 보관이 아니라 사고다. 읽을 수 없는 **파일**과 애초에 파일이
 * 아닌 **자리**는 해야 할 일이 다르다 — 앞의 것은 보관하고 새로 시작하면 되고, 뒤의 것은
 * **아무것도 건드리지 말고 멈춰서 말해야 한다.**
 */
export class SessionPathNotAFileError extends Error {
  constructor(readonly sessionPath: string) {
    super(`Session path is not a file: ${sessionPath}`);
    this.name = "SessionPathNotAFileError";
  }
}

/** 활성 대화 파일을 읽지 못한 원인 — 다른 프로그램의 잠금인가, 권한(읽기 전용 · 보안 소프트웨어)인가(4차 QA 검토 M1). */
export type SessionBlockReason = "locked" | "permission" | "unresponsive";

function blockedText(reason: SessionBlockReason): { en: string; ko: string } {
  if (reason === "unresponsive") {
    // 재검토 (e): 홈 아래 대화 폴더가 시간 안에 답하지 않았다(네트워크 홈 등) — 쓸 수 없다고 단정하고 빈 대화로 시작하지 않는다.
    return {
      en: "The conversation folder in the home folder did not respond in time (a network home folder may be unreachable), so the conversation could not be opened. Check the connection, then try again. Nothing was lost.",
      ko: "홈 폴더 아래 대화 폴더가 제때 응답하지 않아(네트워크 홈 폴더에 닿지 못했을 수 있습니다) 대화를 열지 못했습니다. 연결을 확인한 뒤 다시 시도하세요. 잃은 것은 없습니다.",
    };
  }
  return reason === "locked"
    ? {
      en: "The conversation file is locked by another program, so it cannot be read right now. Close the program holding it (backup or antivirus software, another editor), then try again. Nothing was lost.",
      ko: "다른 프로그램이 대화 파일을 잠가 지금은 읽을 수 없습니다. 그 파일을 잡고 있는 프로그램(백업 · 백신 · 다른 편집기)을 닫은 뒤 다시 시도하세요. 잃은 것은 없습니다.",
    }
    : {
      en: "CONNECT Code has no permission to read the conversation file (it may be blocked by file permissions or security software). Check the file's permissions, then try again. Nothing was lost.",
      ko: "CONNECT Code 에 대화 파일을 읽을 권한이 없습니다(파일 권한이나 보안 소프트웨어가 막고 있을 수 있습니다). 파일 권한을 확인한 뒤 다시 시도하세요. 잃은 것은 없습니다.",
    };
}

/**
 * 대화 파일이 있는데 읽을 수 없고(잠금 · 권한), 이어 갈 수 있다고 **확신할 수 있는** 사본(이 대화의 물러난 휘발성 사본 · 이 프로세스가 마지막으로
 * 다룬 같은 상태의 대화)도 없다 (4차 QA Q4-01). 예전에는 이것을 손상으로 보고 빈 대화로 시작해 앞 대화를 잃었다. 모르는 채로 새로 시작하지
 * 않고 멈춘다. 문구는 `localized`(ko · en)에 있다 — `message` 는 영어판이다.
 */
export class SessionFileBlockedError extends Error {
  readonly localized: { en: string; ko: string };
  constructor(readonly sessionPath: string, readonly code: string, readonly reason: SessionBlockReason) {
    const localized = blockedText(reason);
    super(localized.en);
    this.localized = localized;
    this.name = "SessionFileBlockedError";
  }
}

/**
 * 지금 대화를 이력에 남기지 못했다 — 새 채팅 · 전환 · `/clear` 는 그 대화를 덮지 않고 멈춘다(사용자 결정: `/clear` 도 보관한다). `message` 는 종전과 같은
 * `SESSION_ARCHIVE_FAILED`(호출부 · 시험의 계약)이고, 화면 문구는 `localized`(ko · en)에 있다.
 */
export class SessionArchiveFailedError extends Error {
  readonly localized = {
    en: "The current conversation could not be saved to the chat history, so it was not cleared or replaced. Check disk space and permissions of the conversation folder, then try again.",
    ko: "지금 대화를 대화 기록에 남기지 못해 지우거나 바꾸지 않았습니다. 대화 폴더의 디스크 공간과 권한을 확인한 뒤 다시 시도하세요.",
  };
  constructor() {
    super("SESSION_ARCHIVE_FAILED");
    this.name = "SessionArchiveFailedError";
  }
}

/** 저장 직전 활성 파일의 내용을 확인할 수 없다(읽기가 막혔다) — 덮지 않고 휘발성 자리에 쓴다. `save` 안에서만 쓴다. */
class SessionUnverifiedError extends Error {
  constructor() {
    super("SESSION_ACTIVE_UNVERIFIED");
  }
}

/**
 * 불변식 "어떤 대화 내용도 보존 없이 버리거나 덮지 않는다" 의 판정 (4차 QA 재검토). `loser` 의 메시지가 `winner` 의 앞부분과 **그대로** 같으면
 * `loser` 는 `winner` 에 들어 있다 — 버리거나 덮어도 잃는 것이 없다. 압축(요약) · 되감기로 앞부분이 달라졌으면 들어 있지 않은 것으로 본다(보수적).
 * 사용자 발화가 없는 대화는 남길 것이 없으므로 들어 있는 것으로 본다.
 */
export function conversationContains(winner: { messages: unknown[] }, loser: { messages: unknown[] }): boolean {
  if (!loser.messages.some((message) => (message as { role?: unknown } | null)?.role === "user")) return true;
  if (loser.messages.length > winner.messages.length) return false;
  for (let index = 0; index < loser.messages.length; index += 1) {
    if (JSON.stringify(loser.messages[index]) !== JSON.stringify(winner.messages[index])) return false;
  }
  return true;
}

/** 읽기를 막는 잠금 · 권한 오류(손상이 아니다 — 내용이 멀쩡할 수 있다). */
function isBlockedReadError(error: unknown): string | undefined {
  const code = (error as NodeJS.ErrnoException | undefined)?.code;
  return code === "EBUSY" || code === "EPERM" || code === "EACCES" || code === "EAGAIN" ? code : undefined;
}

/** 막힌 읽기를 다시 시도하는 횟수와 간격 — 순간 잠금(백신 · 백업 · 색인)은 이 안에 풀린다(검토 H2 · M1). */
const BLOCKED_READ_RETRIES = 5;
const BLOCKED_READ_DELAY_MS = 100;
let blockedReadDelayMs = BLOCKED_READ_DELAY_MS;

/** 시험 전용 — 막힌 읽기 재시도 간격을 줄인다(무작위 순서 시험이 수백 번 막힌다). 인자 없이 부르면 되돌린다. */
export function setBlockedReadDelayForTests(ms?: number): void {
  blockedReadDelayMs = ms ?? BLOCKED_READ_DELAY_MS;
}

/** 읽기 — 잠금 · 권한 오류면 짧게 다시 시도한다. 끝내 막히면 `blocked` 에 오류 코드. 그 밖의 오류는 `error`. */
async function readWithRetry(file: string): Promise<{ raw: string } | { blocked: string } | { error: unknown }> {
  for (let attempt = 0; ; attempt += 1) {
    try {
      return { raw: await readFile(file, "utf8") };
    } catch (error) {
      const code = isBlockedReadError(error);
      if (!code) return { error };
      if (attempt >= BLOCKED_READ_RETRIES) return { blocked: code };
      await new Promise((resolve) => setTimeout(resolve, blockedReadDelayMs));
    }
  }
}

function blockReasonOf(code: string): SessionBlockReason {
  return code === "EBUSY" || code === "EAGAIN" ? "locked" : "permission";
}

async function mtimeOf(file: string): Promise<number | undefined> {
  try {
    return (await stat(file)).mtimeMs;
  } catch {
    return undefined;
  }
}

/**
 * 이 프로세스가 마지막으로 읽거나 저장한 대화의 **스냅숏**과 그때 활성 파일의 수정 시각 — 활성 파일 경로별 하나 (4차 QA Q4-01, 검토 H2 · L6).
 * VS Code 는 턴마다 store 를 새로 만들므로 store 필드로는 못 남긴다. 활성 파일이 잠겨 읽히지 않을 때만 쓰고, 그때 활성 파일의 수정 시각이
 * `mtimeMs` 와 같을 때만 믿는다 — 다르면 다른 프로세스가 그 사이 썼다(메모가 낡았다).
 */
const lastKnownSessions = new Map<string, { record: SessionRecord; mtimeMs: number | undefined }>();

function sessionKeyOf(file: string): string {
  const resolved = path.resolve(file);
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

/** 시험 전용 — 프로세스 안 "마지막으로 아는 대화" 를 비운다(재시작 흉내). */
export function resetLastKnownSessions(): void {
  lastKnownSessions.clear();
}

function updatedAtMs(record: SessionRecord): number {
  const value = Date.parse(record.updatedAt ?? "");
  return Number.isFinite(value) ? value : 0;
}

/**
 * 읽히기는 했는데 **내가 아는 모양이 아니다** — QA v52 (BUG-052-01).
 *
 * `JSON.parse(...) as SessionRecord` 는 검사가 아니라 **단언**이다. 그래서 `{"hello":"world"}`
 * 도, 키 이름이 바뀐 다음 판 파일도 그대로 통과했고, 뒤의 분기들이 `workspaceRoot` 가
 * `undefined` 인 것을 보고 "다른 작업공간의 대화" 로 판정해 `promoteToHistory` 로 넘겼다.
 * 거기서 `!record?.id || !hasUserMessage(record)` 가 참이 되어 **"보존할 것이 없다"** 로
 * 결론났고, 알림도 보관본도 없이 파일이 덮였다.
 *
 * 실측(v52): 20턴짜리 대화를 키 이름만 바꿔 두고 앱을 다시 켜자 "최근 대화가 없습니다" 가
 * 뜨고, 메시지를 한 번 보내자 원본이 사라졌다. 보관본 0개, 알림 0개. 같은 자리에서
 * **깨진 JSON** 은 알림과 `.corrupted.<시각>` 보관본을 둘 다 남긴다 — 올바른 처리가 바로
 * 옆에 있었고 이 갈래만 그것을 타지 못했다.
 *
 * 그래서 "빈 대화라 남길 것이 없다" 와 "읽히는데 대화가 아니다" 를 가른다. 검사는 최소한으로
 * 한다 — 필드를 하나씩 따지면 판이 바뀔 때마다 멀쩡한 대화가 손상으로 분류된다. `id` 가
 * 문자열이고 `messages` 가 배열인지, 그 둘만 본다. 다만 배열의 원소가 객체가 아니면(null 등) 손상으로 본다 — 그 원소를 읽는
 * 곳마다 던져 목록 · 전송이 이유 없이 실패했기 때문이다 (종합 QA 2026-10-17, V-C3). 원소의 필드는 따지지 않는다.
 */
function looksLikeSessionRecord(value: unknown): value is SessionRecord {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Partial<SessionRecord>;
  return typeof record.id === "string" && Array.isArray(record.messages) && !hasForeignMessageEntries(record);
}

/**
 * `messages` 에 대화 메시지가 아닌 원소(null · 숫자 · 문자열 · 배열)가 있는가 (종합 QA 2026-10-17, V-C3).
 *
 * 실측: 원소 하나가 `null` 인 파일 하나 때문에 그 폴더의 대화 목록 전체가 실패했고, 그것이 활성 파일이면 전송이 이유 없이
 * 실패했다 — 원소마다 `m.role` 을 읽는 곳이 여럿이다. 그런 원소를 조용히 걸러 이어 쓰면 다음 저장이 원본을 덮으므로 고쳐 쓰지
 * 않고 **손상된 파일**로 다룬다: 활성 파일이면 기존 손상 보관 규칙(원본을 `.corrupted.<시각>` 으로 보관)을, 목록이면 그 파일만 건너뛴다.
 */
function hasForeignMessageEntries(record: Partial<SessionRecord>): boolean {
  return Array.isArray(record.messages)
    && record.messages.some((message: unknown) => typeof message !== "object" || message === null || Array.isArray(message));
}

export interface SessionRecord {
  /** Plan 174: explicit session override; absence follows the host's saved default. */
  ponytailMode?: "off" | "lite" | "full" | "ultra";
  /** Proven strict-provider echo only; never a message, index source, or compaction input. */
  reasoningEcho?: ReasoningEchoRecord[];
  id: string;
  createdAt: string;
  updatedAt: string;
  workspaceRoot: string;
  activeProfileId: string;
  mode: OperationMode;
  messages: ChatMessage[];
  events: RuntimeEvent[];
  summaries: SessionSummary[];
  compactedFrom?: string[];
  currentGoalId?: string;
  currentPlanId?: string;
  currentMultiEditId?: string;
  lastStopReason?: RuntimeStopReason;
  /** Plan 120 (RC-13): distinguishes a context-window overflow from any other provider_error so only
   * the former forces a compaction at the start of the NEXT run. Set ONLY when overflow recovery did
   * NOT resolve within the run (retry budget exhausted, or a single attempt made no progress) — a run
   * whose overflow recovery succeeds and continues normally never sets this. Consumed exactly once at
   * the top of the next run() call, which clears it immediately after reading it. */
  lastFailureKind?: "context_overflow";
  /** GUI_Plan 53 §5 (2026-10-16): estimated prompt tokens of a request the server dropped during prefill
   * (closed before [DONE], no output). Set together with `lastFailureKind` and consumed with it, so the
   * next run's forced compaction aims below a size this server is known to refuse. */
  lastFailedPromptTokens?: number;
  skillControls?: SessionSkillControls;
  /** Plan 121 §3.1: monotonically increasing on every persisted save (see FileSessionStore.save()),
   * regardless of which field changed. Legacy records without it are treated as revision 0. Lets
   * `commitSessionPatch` detect a concurrent save that happened while a compaction was computing. */
  revision?: number;
  /** Plan 121 §3.1 (Plan 120 §8.4): the active-run lease, when a run currently owns this session.
   * Expiry-based — a lease past `expiresAt` is treated as released without requiring its owner to
   * still be alive. Not yet acquired by any runtime call site (primitives only; see Plan 121). */
  activeRunLease?: RunLease;
  /** Plan 121 §3.6 (Plan 120 §7): monotonically increases each time a mutating tool succeeds in a run
   * (workspace changed). A capsule verification fact stamped at revision R is `stale` once this exceeds
   * R — a past test pass no longer looks current after later edits. Absent/legacy = 0. */
  mutationRevision?: number;
  /**
   * 사용자가 직접 붙인 대화 이름 (2026-08-24).
   *
   * 없으면 `sessionTitle()`이 예전처럼 첫 사용자 메시지에서 파생한다. 선택 필드이므로 이
   * 값을 모르는 구버전 reader는 그냥 무시하고, 파생 제목을 계속 쓴다. `FileSessionStore.renameById`가
   * 유일한 기록 지점이다.
   */
  title?: string;
  /**
   * 쓰기 신선도 기억 — 다음 프로세스가 같은 대화를 이어 갈 때 되살린다 (2026-10-22 QA 후속, C-BUG-004).
   * 선택 필드라 모르는 구버전 reader 는 무시한다. 형식 · 안전 규칙은 `WriteFreshnessMemory.PersistedWriteFreshness`.
   * `FileSessionStore.save` 가 유일한 기록 지점이다.
   */
  writeFreshness?: PersistedWriteFreshness;
}

/** Plan 120: dependencies FileSessionStore.compact() needs from the host to run the semantic
 * compactor (the store itself has no provider/settings access). */
export interface SessionCompactDeps {
  profile: ServerProfile;
  effectiveModel?: string;
  contextWindowSettings: ContextWindowSettings;
  maxOutputTokens: number;
  provider?: ILLMProvider;
  abortSignal?: AbortSignal;
  auxiliaryContext?: string[];
  /** Plan 167 리뷰 M-10: 넘침에서 학습한 창 — 런타임 입구와 같은 창으로 판단하게 넘긴다(`lookupKnownWindowBounds`). */
  learnedMaxTokens?: number;
  /** Plan 167 리뷰 M-10: 서버가 알린 창(서버 계측 캐시). */
  serverWindowTokens?: number;
  /** Plan 168 §8.3: `/compact` 의 원장 포트 — 압축 전 · 커밋 뒤 sync. 저장소가 꺼져 있으면 없다. */
  ledger?: MessageLedgerPort;
  /** 저장소가 켜져 있다 — `ledger` 가 없거나 sync 가 완전하지 않은 압축은 강등으로 기록한다. */
  ledgerRequired?: boolean;
  /** 강등 문구(`/compact` 응답에 덧붙인다). */
  onLedgerStatus?: (message: string) => void;
  /** Plan 171 §6.3: `/compact` 의 저널 포트(pre-compact 체크포인트). 저널이 꺼져 있으면 둘 다 없다. */
  journal?: CompactionJournalPort;
  journalRequired?: boolean;
  /**
   * Plan 172 §8.2: 블록 모드 포트(`contextWindow.compaction.blocks=auto` · 저장소 켜짐). 있으면 단계 A 는 `runContextPreflight` 에서, 단계 B(세션 파일)
   * · C 는 여기서 `commitSessionPatch` 결과로 한다. 없으면 수정 전과 같다.
   */
  blocks?: BlockCompactionPort;
}

export function createSessionRecord(workspaceRoot: string, activeProfileId: string, mode: OperationMode): SessionRecord {
  const now = new Date().toISOString();
  return {
    id: createId("session"),
    createdAt: now,
    updatedAt: now,
    workspaceRoot,
    activeProfileId,
    mode,
    messages: [],
    events: [],
    summaries: [],
  };
}

/**
 * 직전 대화 열기에서 일어난 복구 — QA v46 BUG-004.
 *
 * `corrupted`: 파일이 읽히지 않아 보관 후 새로 시작했다.
 * `replaced`:  다른 작업공간/프로필의 대화라 보관 후 새로 시작했다.
 */
export interface SessionRecoveryNotice {
  kind: "corrupted" | "replaced";
  /** 원본이 보관된 경로. 사용자가 직접 열어 볼 수 있는 실제 파일이다. */
  archivedPath: string;
  /**
   * 보관본이 **목록에 오르는 대화**로 승격됐을 때 그 id — QA v47 BUG-001.
   *
   * 값이 있으면 `sessions list` 에 뜨고 `sessions load`/`--session` 으로 이어갈 수 있다.
   * 없으면 `archivedPath` 의 파일로만 남아 있다는 뜻이고, 그때는 사용자에게 경로를 알리는
   * 것이 유일한 복구 수단이다.
   */
  sessionId?: string;
  /**
   * 잘린 활성 파일에서 살려 `sessionId` 의 `<id>.json` 으로 쓴 메시지 수 (QA 2026-10-22, V-BUG-010). 없으면 살려 쓴 것이
   * 없다 — 살릴 것이 없었거나, 같은 id 의 더 온전한 사본이 이미 목록에 있어 덮지 않았다(그때도 `sessionId` 는 있다).
   */
  salvagedMessages?: number;
  /**
   * 원본을 `.corrupted.<시각>` 으로 옮기지 못했다(파일 잠김 등) — 이때 `archivedPath` 는 원본 보관본이 아니라 살린 사본이다.
   * 화면은 "원본을 보관했다" 고 말하지 않는다 (QA 2026-10-22 독립 검토, V-BUG-010).
   */
  originalArchiveFailed?: boolean;
}

/**
 * 끝이 잘린 대화 파일에서 **끝까지 닫힌 메시지들**을 읽는다 (QA 2026-10-22, V-BUG-010).
 *
 * 저장은 tmp + rename 이라 우리 쓰기가 반쪽 파일을 남기지는 않는다. 그래도 디스크 · 동기화 도구 · 사람 손이 파일을
 * 자르면(실측: 반으로 자른 `latest.json`) 원본은 `.corrupted.<시각>` 으로 보관될 뿐 사람이 고쳐야만 쓸 수 있었다.
 * 저장 순서상 `id` · `workspaceRoot` 같은 머리와 `messages` 가 `events` 보다 앞이라, 잘린 파일의 앞쪽에는 대개
 * 대화 전체가 들어 있다.
 *
 * 규칙(보수적으로):
 *   - **끝이 열린 채 끝난 파일만** 다룬다. 구조가 닫혔는데 대화가 아닌 파일(`messages` 에 null 등)은 V-C3 의 결정
 *     그대로 손상으로만 다룬다 — 여기서 고쳐 읽지 않는다.
 *   - 루트 객체나 그 바로 아래 배열의 원소가 닫힌 자리에서만 자른다 — 메시지 객체를 반쯤 읽지 않는다.
 *   - 마지막 완결 턴(도구 호출 없는 assistant)까지만 남긴다. 답 없는 질문 · 결과 없는 도구 호출로 끝나면 다음 요청이
 *     provider 에서 깨진다.
 *   - 사용자 발화가 없으면 살린 것이 없다.
 */
function salvageTruncatedSession(original: string): SessionRecord | undefined {
  /*
   * 앞의 UTF-8 BOM 은 떼고 판정한다 (QA 2026-10-22 독립 검토). 메모장 같은 편집기가 붙이는 BOM 하나로 `JSON.parse` 가
   * 던져 **온전한** 대화도 손상으로 보관됐고, 끝이 닫혔다는 이유로 살리기 대상에서도 빠졌다. BOM 만 붙은 온전한 대화는
   * 그대로(자르지 않고) 목록에 올린다.
   */
  const hadBom = original.charCodeAt(0) === 0xfeff;
  const raw = hadBom ? original.slice(1) : original;
  if (hadBom) {
    try {
      const whole = JSON.parse(raw) as unknown;
      if (looksLikeSessionRecord(whole)) return hasUserMessage(whole) ? withSalvageDefaults(whole) : undefined;
    } catch {
      // 잘리기까지 했다 — 아래에서 닫힌 부분을 찾는다.
    }
  }
  const closers: string[] = [];
  const cuts: Array<{ end: number; tail: string }> = [];
  let inString = false;
  let escaped = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (inString) {
      if (escaped) escaped = false;
      else if (ch === "\\") escaped = true;
      else if (ch === "\"") inString = false;
      continue;
    }
    if (ch === "\"") inString = true;
    else if (ch === "{") closers.push("}");
    else if (ch === "[") closers.push("]");
    else if (ch === "}" || ch === "]") {
      if (closers.pop() !== ch) return undefined; // 짝이 어긋났다 — 잘린 것이 아니라 망가진 것이다
      if (closers.length >= 1 && closers.length <= 2) cuts.push({ end: i + 1, tail: [...closers].reverse().join("") });
    }
  }
  if (closers.length === 0) return undefined; // 끝이 닫혔다 — 잘린 파일이 아니다
  // 뒤에서부터 몇 자리만 — 대개 마지막 자리가 바로 읽힌다. 파싱은 파일 크기에 비례하므로 무한히 시도하지 않는다.
  for (let k = cuts.length - 1; k >= 0 && k >= cuts.length - 8; k -= 1) {
    let candidate: unknown;
    try {
      candidate = JSON.parse(raw.slice(0, cuts[k].end) + cuts[k].tail);
    } catch {
      continue;
    }
    if (!looksLikeSessionRecord(candidate)) continue;
    const record = candidate;
    const messages = [...record.messages];
    while (messages.length > 0) {
      const last = messages[messages.length - 1];
      if (last.role === "assistant" && !(Array.isArray(last.toolCalls) && last.toolCalls.length > 0)) break;
      messages.pop();
    }
    record.messages = messages;
    if (!hasUserMessage(record)) return undefined;
    return withSalvageDefaults(record);
  }
  return undefined;
}

/**
 * 읽기 전용 등으로 대화가 대체 경로(`latest.json`)로 물러나 저장될 때, 거기 이미 있던 이전 저장본을 `.backup.<시각>` 으로 먼저 남긴다
 * (2026-11-09 QA R3-003).
 *
 * 호스트가 턴마다 프로세스를 새로 띄우면(VS2022) 매 턴이 "읽기 전용 원본 + 이번 턴" 으로 시작해 같은 대체 경로에 쓴다 — 앞선 턴의 저장본을
 * 덮어 대화가 턴마다 하나씩 사라졌다(재현). 복사는 best-effort 다: 못 해도 저장 자체를 막지 않는다(막으면 대화를 어디에도 못 남긴다).
 * 이름은 `pruneTimestampedBackups` 가 최근 몇 개만 남긴다. 목록(`*.json`)에는 오르지 않는다.
 */
function keepPriorRelocatedCopy(target: string, current: string): void {
  if (path.resolve(target) === path.resolve(current)) return;
  try {
    if (existsSync(target)) copyFileSync(target, `${target}.backup.${Date.now()}`);
  } catch {
    // 보존 사본을 못 만들어도 저장은 계속한다.
  }
}

/**
 * 재검토(불변식): 저장이 휘발성 자리로 물러나 그 자리의 사본을 덮기 **전에**, 그 사본이 지금 쓰는 대화에 들어 있지 않으면(다른 대화 · 갈라진 턴)
 * 활성 파일 옆에 새 id 이력으로 남긴다 — `.backup.<시각>` 은 목록에 오르지 않아, 그 턴이 대화 목록에서 사라졌다(무작위 순서 시험이 찾았다).
 * 동기 · best-effort(물러남 경로가 동기 콜백이다). 남긴 파일 경로를 돌려준다. `keepPriorRelocatedCopy` 의 `.backup` 은 그대로 함께 남는다.
 */
function preserveRelocatedCopyBeforeOverwrite(target: string, primaryPath: string, session: SessionRecord): string | undefined {
  try {
    if (!existsSync(target)) return undefined;
    const existing = parseJsonStrippingBom(readFileSync(target, "utf8"));
    if (!looksLikeSessionRecord(existing) || conversationContains(session, existing)) return undefined;
    const id = createId("session");
    const kept = path.join(path.dirname(primaryPath), `${id}.json`);
    const tmp = `${kept}.${process.pid}.${Date.now()}.tmp`;
    mkdirSync(path.dirname(kept), { recursive: true });
    writeFileSyncNode(tmp, JSON.stringify({ ...existing, id }, null, 2), "utf8");
    renameSync(tmp, kept);
    return kept;
  } catch {
    return undefined;
  }
}

/** 잘려 나간 뒤쪽 배열을 빈 것으로 채운다 — 목록 · 재개가 그 칸을 배열로 읽는다. */
function withSalvageDefaults(record: SessionRecord): SessionRecord {
  if (!Array.isArray(record.events)) record.events = [];
  if (!Array.isArray(record.summaries)) record.summaries = [];
  return record;
}

export class FileSessionStore {
  private selector?: string;

  /**
   * @param filePath 세션 파일 경로, 또는 선택자. 없으면 기본 경로를 쓴다.
   * @param workspaceRoot 이 대화가 속한 작업공간 — QA v47 BUG-002. 기본 경로의 둘째 갈래와
   *   권한 실패 시의 물러남 경로가 이 값을 쓴다. 주지 않으면 프로세스 cwd 를 쓰므로
   *   기존 호출자의 동작은 그대로다. CLI 는 `--cwd` 를 여기로 넘긴다 — 그러지 않으면
   *   되돌리기·memory.md·LOG 는 `--cwd` 를 따라가는데 대화만 엉뚱한 폴더에 쌓인다.
   */
  constructor(filePath?: string, private readonly workspaceRoot?: string) {
    this.defaultPrimary = filePath === undefined ? defaultSessionPath(workspaceRoot) : undefined;
    const resolved = filePath ?? defaultSessionPath(workspaceRoot);
    if (isSessionSelector(resolved)) {
      this.selector = resolved;
      this.filePath = defaultSessionPath(workspaceRoot);
    } else {
      this.filePath = resolved;
    }
    // QA1029 K: 기본 경로가 이 작업공간의 활성 파일인데 아직 없고 예전 단일 `latest.json` 이 있으면, 첫 비동기 사용에서 옮길지 본다.
    this.legacyAdoptionPending = filePath === undefined && workspaceRoot !== undefined
      && path.resolve(this.filePath) === path.resolve(workspaceSessionPath(workspaceRoot))
      && !existsSync(this.filePath) && existsSync(legacyHomeSessionPath());
  }

  private filePath: string;
  private legacyAdoptionPending: boolean;
  /** 기본 경로로 만든 store 의 활성 자리(홈 아래). 명시 경로 · 선택자는 `undefined` — 그 자리는 호출자가 정했다. */
  private readonly defaultPrimary?: string;
  /** 홈 아래 대화 폴더를 쓸 수 없어 휘발성 자리를 쓰는 중이면 그 안내(검토 M2). */
  private volatileNotice?: { en: string; ko: string };
  private volatileNoticeTaken = false;

  /**
   * 기본 경로의 자리를 정한다 (Q4-02, 검토 M2 · L4). 홈 아래 대화 폴더를 쓸 수 있으면 활성 자리(홈), 없으면 휘발성 자리 — 대화 파일 옆의
   * 실행 잠금(run-lease)도 함께 간다(예전에는 잠금이 홈 아래를 고집해 모든 명령이 약 7초 뒤 "Could not acquire file lock" 으로 끝났다).
   * 작업공간으로는 가지 않는다(결정 7). 판정은 실제로 읽거나(`create=false` — 폴더를 만들지 않는다) 쓸 때(`create=true`) 하고, 프로세스 내내
   * 고정하지 않는다 — 홈이 고쳐지면 다음 호출부터 활성 자리로 돌아가고, 남은 휘발성 사본은 `loadOrCreate` 가 이어 받아 저장이 되돌린다.
   */
  private async ensureLocation(create: boolean, options: { reuseKnown?: boolean; requireAnswer?: boolean } = {}): Promise<void> {
    const primary = this.defaultPrimary;
    if (!primary || this.selector) return;
    if (path.resolve(this.filePath) !== path.resolve(primary) && this.relocatedFrom === undefined && this.volatileNotice === undefined) return; // 옛 단일 파일 채택 등
    // 재검토 (e): 저장(창 닫기 포함)은 이미 아는 판정을 다시 재지 않는다 — 새로 재면 최대 3초 기다려 창 닫기 저장 시간(2.5초)을 넘길 수 있다.
    const verdict = (options.reuseKnown ? knownSessionsDirVerdict(path.dirname(primary)) : undefined) ?? (await sessionsDirUsable(path.dirname(primary), create));
    if (verdict === "unknown") {
      // 재검토 (e): 시간 초과는 "못 씀" 이 아니라 "모름" 이다 — 휘발성 자리의 빈 대화로 시작하지 않는다. 대화를 여는 쪽은 멈추고, 저장은 원래 자리를 시도한다.
      if (options.requireAnswer) throw new SessionFileBlockedError(primary, "ETIMEDOUT", "unresponsive");
      return;
    }
    if (verdict === "usable") {
      if (this.volatileNotice) {
        this.volatileNotice = undefined;
        this.filePath = primary;
      }
      return;
    }
    const relocated = this.relocatedPathFor(primary);
    if (!relocated) return;
    this.filePath = relocated;
    this.volatileNotice = {
      en: "CONNECT Code cannot create or write its conversation folder in the home folder, so this conversation is kept in a temporary folder and may be lost. Fix the home folder (or its permissions) to keep conversations.",
      ko: "홈 폴더 아래 CONNECT Code 대화 폴더를 만들거나 쓸 수 없어 이 대화를 임시 폴더에 둡니다. 사라질 수 있습니다. 대화를 보존하려면 홈 폴더(또는 그 권한)를 고치세요.",
    };
  }

  /**
   * 재검토(불변식): 홈이 한때 안 돼 휘발성 자리에서 만든 **이력**(새 채팅 · 전환 · 갈라짐으로 남긴 `<id>.json`)을 홈이 돌아오면 홈의 대화 폴더로
   * 옮긴다 — 그대로 두면 대화 목록(`history()`)이 홈 폴더만 보므로 그 대화들이 목록에서 사라진다(무작위 순서 시험이 찾았다). 옮기기는
   * `writeHistoryWithoutLoss` 규칙(덮지 않음)이고, 옮긴 원본은 `.backup.<시각>` 으로 은퇴한다. 활성 사본(`latest*.json`)은 `loadOrCreate` 가 따로 잇는다.
   */
  private async adoptVolatileHistory(): Promise<void> {
    const primary = this.defaultPrimary;
    if (!primary || this.selector || path.resolve(this.filePath) !== path.resolve(primary)) return;
    const relocated = this.relocatedPathFor(primary);
    if (!relocated) return;
    const dir = path.dirname(relocated);
    if (!existsSync(dir)) return;
    const names = (await readdir(dir).catch(() => [] as string[])).filter((name) => name.endsWith(".json") && !/^latest(?:-|\.json$)/i.test(name) && !name.includes("run-lease"));
    for (const name of names) {
      const source = path.join(dir, name);
      const read = await readWithRetry(source);
      if (!("raw" in read)) continue;
      let record: unknown;
      try {
        record = parseJsonStrippingBom(read.raw);
      } catch {
        continue;
      }
      if (!looksLikeSessionRecord(record)) continue;
      const kept = await this.writeHistoryWithoutLoss(record, path.dirname(primary)).catch(() => "failed" as const);
      if (kept === "failed") continue;
      await rename(source, `${source}.backup.${Date.now()}`).catch(() => undefined);
    }
  }

  /**
   * 대화 폴더가 지금 휘발성 자리인가 — 그렇다면 그 안내와 경로(doctor · `/storage` 용, 통합 검토: VS Code 는 창마다 한 번만 알리고 그 뒤로는 여기서
   * 보인다). 읽기 판정만 한다(폴더를 만들지 않는다). 휘발성이 아니면 `undefined`.
   */
  async volatileLocationStatus(): Promise<{ path: string; message: { en: string; ko: string } } | undefined> {
    await this.resolveSelector(false);
    await this.ensureLocation(false);
    return this.volatileNotice ? { path: this.filePath, message: this.volatileNotice } : undefined;
  }

  /**
   * 홈 아래 대화 폴더를 쓸 수 없어 이 store 가 휘발성 자리를 쓰는 중이면 안내를 한 번 돌려준다(검토 M2 — 사용자 결정: 휘발 + 경고). 호스트는 실행마다
   * 새 store 를 만들므로 실행마다 알린다.
   */
  takeVolatileNotice(): { en: string; ko: string } | undefined {
    if (!this.volatileNotice || this.volatileNoticeTaken) return undefined;
    this.volatileNoticeTaken = true;
    return this.volatileNotice;
  }

  /**
   * 예전 단일 활성 파일(`~/.connect-code/sessions/latest.json`)을 이 작업공간의 활성 파일로 옮긴다 (QA1029 K).
   *
   * 옮기는 것은 **이 작업공간의 대화일 때만**이다. 다른 작업공간의 것이면 그대로 둔다 — 같은 폴더라 목록 · 이력 · id 로 불러오기에
   * 그대로 보이고(고아가 아니다), 그 작업공간이 처음 열 때 옮겨 간다. 복사가 아니라 이름 바꾸기다 — 같은 id 의 사본 둘이 목록에
   * 남지 않게.
   *
   * 다른 프로세스(이전 판의 창 · CLI)가 그 파일을 **지금 몰고 있으면**(lease 가 살아 있으면) 옮기지 않고 이번에는 그 파일을 그대로
   * 쓴다. 옮기면 그 실행의 다음 저장이 옛 이름으로 다시 생겨 대화가 둘로 갈라지고, lease 도 서로 다른 파일에 걸려 같은 대화를
   * 두 프로세스가 몰게 된다. 이름 바꾸기는 그 파일의 저장 잠금 안에서 한다. 실패해도 아무것도 잃지 않는다(원본이 제자리에 남는다).
   */
  private async adoptLegacyActive(): Promise<void> {
    if (!this.legacyAdoptionPending || !this.workspaceRoot) return;
    this.legacyAdoptionPending = false;
    const legacy = legacyHomeSessionPath();
    if (existsSync(this.filePath) || !existsSync(legacy)) return;
    let owner: unknown;
    try {
      owner = (parseJsonStrippingBom(await readFile(legacy, "utf8")) as Partial<SessionRecord> | null)?.workspaceRoot;
    } catch {
      return; // 못 읽는 파일은 그 자리에 둔다 — 그 대화의 주인이 아닐 수 있다.
    }
    if (typeof owner !== "string" || workspaceSessionKey(owner) !== workspaceSessionKey(this.workspaceRoot)) return;
    /*
     * 옮기는 동안 그 파일의 lease 를 **잡는다** (독립 검토 MEDIUM 2).
     *
     * 이제 "만료" 는 "버려짐" 이 아니다 — 멈췄던 주인은 digest 가 그대로면 늦게라도 갱신한다(RunLeaseSidecar). 만료된 lease 를 비었다고
     * 보고 이름만 바꾸면, 돌아온 주인(작업공간을 넘기지 않는 호출자 — 예: TelegramBotBridge)은 갱신에 성공하고 다음 저장으로
     * `latest.json` 을 다시 만든다(같은 id 사본). 옮기기 전용 digest 로 lease 를 가져가면, 살아 있는 주인이 있을 때는 busy 로 물러나고,
     * 끝난 뒤 그 lease 를 지우므로 돌아온 주인은 renew-false 로 멈춘다.
     */
    const legacyLease = sidecarLeasePath(legacy);
    const migrationOwner = `session-migration:${process.pid}:${createId("adopt")}`;
    let taken = false;
    try {
      taken = (await acquireSidecarLease(legacyLease, migrationOwner, 60_000)).outcome === "acquired";
    } catch {
      taken = false;
    }
    if (!taken) {
      this.filePath = legacy;
      return;
    }
    const target = this.filePath;
    try {
      await withFileLock(`${legacy}.lock`, async () => {
        if (existsSync(target) || !existsSync(legacy)) return;
        await rename(legacy, target);
      }).catch(() => undefined);
    } finally {
      await releaseSidecarLease(legacyLease, migrationOwner).catch(() => undefined);
    }
    // 옮기지 못했으면(잠금 · 공유 위반) 이번에는 옛 파일을 그대로 쓴다 — 빈 새 파일로 갈라지지 않게.
    if (!existsSync(target) && existsSync(legacy)) this.filePath = legacy;
  }

  get path(): string {
    return this.filePath;
  }

  /**
   * Resolve any pending session selector to a concrete file path and return it. Use this (not the
   * bare `path` getter) when a caller needs the real session file BEFORE `loadOrCreate`/`load` — e.g.
   * the VSIX host acquiring the run lease. The `path` getter returns `defaultSessionPath()` while a
   * selector is still unresolved, so reading it early would key the lease to the wrong file and let a
   * concurrent CLI (which resolves via `loadOrCreate` first) escape the same-session guard.
   */
  async resolvePath(): Promise<string> {
    await this.resolveSelector(false);
    await this.adoptLegacyActive();
    // 호스트는 이 경로로 실행 잠금(run-lease)을 잡는다 — 쓸 자리를 이때 정한다(Q4-02).
    await this.ensureLocation(true);
    return this.filePath;
  }

  /**
   * 직전 `loadOrCreate` 가 대화를 **복구했는지** — QA v46 BUG-004.
   *
   * 복구 자체는 잘 동작했다(원본을 보관하고 새로 시작한다). 없던 것은 **알림**이라,
   * `PlanStore.migrationPreview()` 가 이미 쓰는 방식 그대로 호스트가 읽어 갈 수 있게 둔다.
   * 사용자가 보는 것은 "대화가 사라졌다" 이고, 옆에 보관본이 있다는 사실은 여기서만 나온다.
   *
   * 매 호출 시작에 지운다 — 남겨 두면 아무 일도 없던 다음 실행에 옛 알림이 붙어, 사용자는
   * 매번 대화가 복구된 줄 안다.
   */
  lastRecovery(): SessionRecoveryNotice | undefined {
    this.deliveredRecovery = this.recovery;
    return this.recovery;
  }

  private recovery: SessionRecoveryNotice | undefined;
  /** 호스트가 이미 읽어 간 알림 — 보관 호출은 이것만 지운다 (종합 QA 2026-10-17, V-C3 후속). */
  private deliveredRecovery: SessionRecoveryNotice | undefined;

  /**
   * 이미 읽힌 알림만 지운다 (종합 QA 2026-10-17, V-C3 후속).
   *
   * 보관 호출(`archiveAndStartNew` · `preserveActiveBeforeReplacing`)이 무조건 지우면 `loadOrCreate` 가 남기고 호스트가 아직 읽지
   * 않은 "손상 파일을 보관했다" 알림이 화면에 닿지 못한다. 그렇다고 아예 두면 저장소가 작업 폴더마다 재사용되므로 다음 실행에
   * 옛 알림이 다시 붙는다 — 그래서 읽힌 것만 지운다.
   */
  private clearDeliveredRecovery(): void {
    if (this.recovery === this.deliveredRecovery) this.recovery = undefined;
  }

  /**
   * 읽히지 않거나 대화가 아닌 활성 파일을 원본 그대로 `.corrupted.<시각>` 으로 보관하고 그 사실을 남긴다.
   *
   * `loadOrCreate` 에만 있던 규칙이다. 데스크톱의 "새 대화"(`archiveAndStartNew`)와 재개(`preserveActiveBeforeReplacing`)는
   * 같은 파일을 "남길 것이 없다" 로 보고 그 위에 새 대화를 써서 원본이 알림 없이 사라졌다 (종합 QA 2026-10-17, V-C3/V-C5).
   * 보관은 best-effort 다 — 실패해도 새 대화를 막지 않는다(막으면 다시는 새로 시작할 수 없는 방이 된다).
   */
  private async archiveCorruptedActive(raw?: string): Promise<void> {
    // Corrupted session file — archive it so the user can recover manually.
    const archived = `${this.filePath}.corrupted.${Date.now()}`;
    await rename(this.filePath, archived).catch(() => undefined);
    // QA v46 BUG-004: 보관했다는 사실을 호스트가 말할 수 있게 남긴다.
    if (existsSync(archived)) this.recovery = { kind: "corrupted", archivedPath: archived };
    await pruneTimestampedBackups(this.filePath);
    /*
     * 잘린 파일이면 닫힌 메시지들을 목록에 올린다 (QA 2026-10-22, V-BUG-010). 원본 보관은 위에서 끝났고 그대로다 —
     * 이것은 그 위에 더하는 것이다. 활성 자리는 종전처럼 새 대화이므로 "새 대화로 시작했다" 는 세 호스트의 문구가
     * 그대로 참이고, 알림의 `sessionId` 로 "목록에서 이어 가라" 를 말할 수 있다. 실패해도 새 대화를 막지 않는다.
     */
    const salvaged = raw === undefined ? undefined : salvageTruncatedSession(raw);
    if (!salvaged) return;
    const kept = await this.keepSalvaged(salvaged).catch(() => undefined);
    if (!kept) return;
    if (!this.recovery) this.recovery = { kind: "corrupted", archivedPath: kept.path, originalArchiveFailed: true };
    this.recovery.sessionId = salvaged.id;
    if (kept.written) this.recovery.salvagedMessages = salvaged.messages.length;
  }

  /**
   * 살린 대화를 `<id>.json` 으로 목록에 올린다 (V-BUG-010). 같은 id 의 이력이 이미 있으면 **불변식 규칙**(`writeHistoryWithoutLoss`)을 따른다 —
   * 그 이력이 살린 대화에 들어 있으면 덮고, 살린 대화가 그 이력에 들어 있으면 그대로 가리키고(`written: false`), 서로 다르면 새 id 로 남긴다.
   * 예전에는 메시지 수만 비교해, 압축돼 더 짧은 최신 이력을 낡은 사본으로 덮었다(재검토 H-B). 활성 파일이 바로 그 `<id>.json` 이면 하지 않는다.
   */
  private async keepSalvaged(record: SessionRecord, dir: string = path.dirname(this.filePath)): Promise<{ path: string; written: boolean } | undefined> {
    return this.writeHistoryWithoutLoss(record, dir);
  }

  /**
   * 대화를 이력 파일로 남기되 **어떤 내용도 보존 없이 덮지 않는다** (재검토 — 불변식의 이력 쪽 한 곳). 대상은 `<id>.json`.
   * - 대상이 없다 → 쓴다.  - 대상이 이 대화에 들어 있다(앞부분이 같다) → 덮는다(잃는 것이 없다).
   * - 이 대화가 대상에 들어 있다 → 쓰지 않고 대상을 가리킨다.  - 서로 다르거나 대상을 읽을 수 없다 → 대상을 두고 **새 id** 로 쓴다.
   * 사용자 발화가 없으면(남길 것이 없다) `undefined`. 쓰다가 실패하면 던진다(부르는 쪽이 "남기지 못했다" 로 대응한다).
   */
  private async writeHistoryWithoutLoss(record: SessionRecord, dir: string = path.dirname(this.filePath)): Promise<{ path: string; written: boolean } | undefined> {
    if (!record?.id || !hasUserMessage(record)) return undefined;
    const target = path.join(dir, `${record.id}.json`);
    if (path.resolve(target) === path.resolve(this.filePath)) return undefined;
    if (existsSync(target)) {
      const read = await readWithRetry(target);
      // 대상 자리가 파일이 아니거나(폴더 등) 읽기 오류면 쓰지 못한 것으로 던진다 — 부르는 쪽(새 채팅)은 활성 파일을 건드리지 않는다
      // (session-rotation 의 계약). 막힌 것(잠금)은 아래에서 새 id 로 남긴다.
      if ("error" in read) throw read.error;
      let existing: unknown;
      try {
        existing = "raw" in read ? parseJsonStrippingBom(read.raw) : undefined;
      } catch {
        existing = undefined;
      }
      if (looksLikeSessionRecord(existing)) {
        if (conversationContains(existing, record)) return { path: target, written: false };
        if (conversationContains(record, existing)) return { path: await this.writeVerified(target, record), written: true };
      }
      // 서로 다르거나 확인할 수 없다 — 대상을 두고 새 id 로 남긴다.
      const id = createId("session");
      const kept = await this.writeVerified(path.join(dir, `${id}.json`), { ...record, id });
      this.preservedHistory.push(kept);
      return { path: kept, written: true };
    }
    return { path: await this.writeVerified(target, record), written: true };
  }

  /** 원자적 쓰기 + 읽기 확인(QA v47 BUG-001 — 쓰기가 성공했다고 보고했는데 바이트가 닿지 않은 경우를 잡는다). */
  private async writeVerified(target: string, record: SessionRecord): Promise<string> {
    await mkdir(path.dirname(target), { recursive: true });
    await writeJsonAtomic(target, record);
    const verified = JSON.parse(await readFile(target, "utf8")) as SessionRecord;
    if (verified.id !== record.id) throw new Error("archive id mismatch");
    return target;
  }

  /**
   * 불변식의 "더 새 쪽이 이긴다" 쪽 한 곳 (재검토): `loser` 를 버리거나 덮기 **전에** 부른다. `loser` 가 `winner` 에 들어 있으면 그대로 참.
   * 아니면 `loser` 를 새 id 이력으로 남긴 뒤 참(그 사실은 `takePreservedNotice` 로 알린다). 남기지 못하면 거짓 — 부르는 쪽은 버리거나 덮지 않는다.
   */
  private async preserveUnlessContained(winner: SessionRecord | undefined, loser: SessionRecord, dir: string): Promise<boolean> {
    if (winner && conversationContains(winner, loser)) return true;
    if (!hasUserMessage(loser)) return true;
    try {
      const id = createId("session");
      this.preservedHistory.push(await this.writeVerified(path.join(dir, `${id}.json`), { ...loser, id }));
      return true;
    } catch {
      return false;
    }
  }

  /** 이번 store 가 버리거나 덮지 않으려고 따로 남긴 이력 파일들(재검토). */
  private readonly preservedHistory: string[] = [];

  /**
   * 대화 내용을 잃지 않으려고 새 id 의 이력으로 따로 남긴 것이 있으면 안내를 한 번 돌려준다(재검토) — 두 대화가 갈라졌다는 사실이다. 호스트는
   * 저장 뒤 저장 물러남 안내와 함께 알린다.
   */
  takePreservedNotice(): { en: string; ko: string } | undefined {
    if (this.preservedHistory.length === 0) return undefined;
    const ids = this.preservedHistory.map((file) => path.basename(file, ".json")).join(", ");
    this.preservedHistory.length = 0;
    return {
      en: `Two versions of this conversation had different turns, so the one not continued here was kept in the chat history (${ids}) instead of being overwritten. Open it from History to see those turns.`,
      ko: `이 대화의 두 판에 서로 다른 턴이 있어, 여기서 이어 가지 않은 쪽을 덮지 않고 대화 기록에 따로 남겼습니다(${ids}). 그 턴은 기록에서 열어 볼 수 있습니다.`,
    };
  }

  /**
   * 활성 파일을 읽는다 — 없으면 `undefined`, 있는데 읽히지 않거나 대화가 아니면 위 규칙대로 보관한 뒤 `undefined`.
   * 디렉터리 같은 "파일이 아닌 것" 은 건드리지 않는다(보관하면 `rename` 이 폴더를 옮긴다 — BUG-052-02).
   *
   * 파싱이 아닌 **읽기** 오류(EBUSY/EPERM — 백신 잠금, EISDIR …)는 "보관할 것 없음" 이 아니다. 내용을 모르는 채로 돌아가면
   * 호출부가 그 자리에 새 대화를 써서 멀쩡한 대화를 덮을 수 있다 — `SESSION_ARCHIVE_FAILED` 로 던져 덮기 전에 멈춘다
   * (종합 QA 2026-10-17, V-C3 후속). 파일이 없는 것(ENOENT)만 종전대로 "보관할 것 없음" 이다.
   */
  private async readActiveOrArchiveCorrupted(): Promise<SessionRecord | undefined> {
    let candidate: unknown;
    let raw: string | undefined;
    try {
      raw = await readFile(this.filePath, "utf8");
      candidate = parseJsonStrippingBom(raw);
    } catch (error) {
      if (error instanceof SyntaxError) {
        await this.archiveCorruptedActive(raw);
        return undefined;
      }
      if ((error as NodeJS.ErrnoException | undefined)?.code === "ENOENT") return undefined;
      throw new SessionArchiveFailedError();
    }
    // 검토 H3: 보관 경로(새 채팅 · 전환)도 같은 대화의 더 새 휘발성 사본을 본다 — 잠금이 풀린 직후 새 채팅을 하면 잠긴 동안의 턴이 이력에서 빠졌다.
    if (looksLikeSessionRecord(candidate)) {
      const newer = await this.newerRelocatedCopy(candidate);
      if (!newer) return candidate;
      // 재검토 (d): 사본이 이겨도, 곧 덮일 활성 파일에만 있는 턴이 있으면 먼저 새 id 이력으로 남긴다(남기지 못하면 덮기 전에 멈춘다).
      if (!(await this.preserveUnlessContained(newer, candidate, path.dirname(this.filePath)))) throw new SessionArchiveFailedError();
      return newer;
    }
    await this.archiveCorruptedActive(raw);
    return undefined;
  }

  /** 활성 파일의 휘발성 자리(저장이 물러나는 곳). 이미 휘발성 자리를 쓰고 있거나 임시 폴더를 모르면 `undefined`. */
  private relocatedPathFor(primary: string = this.filePath): string | undefined {
    try {
      const relocated = volatileFallbackPathFor(primary);
      return path.resolve(relocated) === path.resolve(primary) ? undefined : relocated;
    } catch {
      return undefined;
    }
  }

  /**
   * 휘발성 사본을 읽는다 — 없으면 `undefined`. 막히면(잠금 · 권한 — 갓 쓴 TEMP 파일을 백신이 검사하는 일이 흔하다) 짧게 다시 시도하고, 끝내
   * 막히면 `{ blocked }` — 부르는 쪽은 내용을 모르는 사본을 은퇴시키거나 무시해 이어 가지 않는다(재검토 H-A). 대화가 아니면(깨짐 · 잘림)
   * `.corrupted.<시각>` 으로 은퇴시키고 `undefined`(검토 L5).
   */
  private async readRelocatedCopy(primary: string = this.filePath): Promise<{ path: string; record: SessionRecord } | { path: string; blocked: string } | undefined> {
    const relocated = this.relocatedPathFor(primary);
    if (!relocated || !existsSync(relocated)) return undefined;
    const read = await readWithRetry(relocated);
    if ("blocked" in read) return { path: relocated, blocked: read.blocked };
    if ("error" in read) return undefined;
    let parsed: unknown;
    try {
      parsed = parseJsonStrippingBom(read.raw);
    } catch {
      parsed = undefined;
    }
    if (!looksLikeSessionRecord(parsed)) {
      await rename(relocated, `${relocated}.corrupted.${Date.now()}`).catch(() => undefined);
      return undefined;
    }
    return { path: relocated, record: parsed };
  }

  /**
   * 활성 파일을 읽었을 때 — 휘발성 자리에 **같은 대화의 더 새 사본**이 있으면 그것 (4차 QA Q4-01). 같은 시각이면 사본(사본은 활성 파일이 막힌
   * 뒤에 쓰였다). 사본을 읽을 수 없으면 활성 파일로 잇고 사본은 그대로 둔다(내용을 모르니 은퇴시키지 않는다 — 다음 저장의 은퇴가 읽을 수 있을 때
   * 불변식대로 처리한다). 이 함수는 읽기만 한다 — 이긴 쪽이 덮을 활성 파일의 보존은 덮는 자리(`save` · 보관 경로)가 한다.
   */
  private async newerRelocatedCopy(current: SessionRecord): Promise<SessionRecord | undefined> {
    const copy = await this.readRelocatedCopy();
    if (!copy || !("record" in copy)) return undefined;
    return copy.record.id === current.id && updatedAtMs(copy.record) >= updatedAtMs(current) ? copy.record : undefined;
  }

  /**
   * 활성 파일을 읽을 수 없거나(막힘 — `primaryMtime` 은 그 파일의 수정 시각) 없을 때(`undefined`) 이어 갈 대화 — **확신할 수 있는 것만** (검토 H1 · H2).
   * 1. 이 프로세스의 메모는 활성 파일이 그 뒤로 바뀌지 않았을 때(수정 시각이 같을 때)만 믿는다. 같은 대화의 사본이 더 새것이면 사본.
   * 2. 메모가 없으면 사본은 이 프로세스가 아는 대화와 같은 id 일 때(메모가 낡았어도 id 는 안다), 그리고 활성 파일이 사본보다 나중에 쓰이지
   *    않았을 때만 — `/clear` · 새 채팅 · 전환 뒤에 남은 옛 대화의 사본이 되살아나 현재 대화를 덮던 길(H1)을 막는다.
   * 사본이 있는데 읽을 수 없으면 `"blocked"` — 모르는 채로 메모나 빈 대화로 잇지 않는다(재검토 H-A).
   */
  private async continuationWithoutPrimary(primaryMtime: number | undefined): Promise<SessionRecord | "blocked" | undefined> {
    const memo = lastKnownSessions.get(sessionKeyOf(this.filePath));
    const validMemo = memo && memo.mtimeMs === primaryMtime ? memo.record : undefined;
    const read = await this.readRelocatedCopy();
    if (read && !("record" in read)) return "blocked";
    const copy = read?.record;
    if (validMemo) return structuredClone(copy && copy.id === validMemo.id && updatedAtMs(copy) >= updatedAtMs(validMemo) ? copy : validMemo);
    if (!copy) return undefined;
    if (memo && memo.record.id !== copy.id) return undefined;
    if (primaryMtime !== undefined && updatedAtMs(copy) < primaryMtime) return undefined;
    return copy;
  }

  /**
   * 활성 파일에 저장이 성공했으면 휘발성 사본을 은퇴시킨다 (Q4-01, 검토 H1, 재검토 H-A · H-B) — **불변식대로**:
   * - 읽을 수 없으면 그대로 둔다(내용을 확인할 수 없다).
   * - 같은 대화의 사본: 방금 쓴 대화에 들어 있으면(앞부분이 같다) `.backup.<시각>`. 아니면 새 id 이력으로 남긴 뒤에만 은퇴.
   * - **다른 대화**의 사본(`/clear` · 새 채팅 · 전환으로 활성 자리가 바뀌었다): `<id>.json` 이력으로 올리되 그 이력이 이미 있고 다르면 덮지
   *   않고 새 id 로 남긴다(`writeHistoryWithoutLoss`). 남기지 못하면 은퇴시키지 않는다.
   * - 깨진 사본은 `readRelocatedCopy` 가 `.corrupted.<시각>` 으로 은퇴시킨다. 지우지 않고 보존 사본 규칙(`pruneTimestampedBackups`)에 맡긴다.
   */
  private async retireRelocatedCopy(primaryPath: string, winner: SessionRecord): Promise<void> {
    const copy = await this.readRelocatedCopy(primaryPath);
    if (!copy || !("record" in copy)) return;
    const dir = path.dirname(primaryPath);
    if (copy.record.id !== winner.id) {
      const kept = await this.writeHistoryWithoutLoss(copy.record, dir).catch(() => "failed" as const);
      if (kept === "failed" || (!kept && hasUserMessage(copy.record))) return;
    } else if (!(await this.preserveUnlessContained(winner, copy.record, dir))) {
      return;
    }
    await rename(copy.path, `${copy.path}.backup.${Date.now()}`).catch(() => undefined);
    await pruneTimestampedBackups(copy.path).catch(() => undefined);
  }

  async loadOrCreate(workspaceRoot: string, activeProfileId: string, mode: OperationMode): Promise<SessionRecord> {
    this.recovery = undefined;
    await this.resolveSelector();
    await this.adoptLegacyActive();
    // 재검토 (e): 홈 판정이 시간 안에 끝나지 않으면 빈 대화로 시작하지 않고 멈춘다(원인: 홈 응답 없음).
    await this.ensureLocation(true, { requireAnswer: true });
    await this.adoptVolatileHistory();
    this.resumeBase = undefined;
    /*
     * 검토 M2: 활성 파일이 없는데 이 대화의 휘발성 사본이 있으면(홈이 한때 안 돼 TEMP 에 썼다가 고쳐졌다) 그것에서 잇는다 — 다음 저장이 활성
     * 자리로 되돌리고 사본은 은퇴한다. 예전에는 사본이 있는 한 그 뒤의 모든 실행이 TEMP 에 쌓였다.
     */
    const primaryExists = existsSync(this.filePath);
    const orphanRead = primaryExists ? undefined : await this.continuationWithoutPrimary(undefined);
    // 사본이 있는데 읽을 수 없다 — 빈 대화로 시작하면 그 사본의 대화를 모르는 채로 갈라진다(재검토 H-A).
    if (orphanRead === "blocked") throw new SessionFileBlockedError(this.relocatedPathFor() ?? this.filePath, "EBUSY", "locked");
    const orphan = orphanRead;
    if (orphan) {
      this.resumeBase = { mtimeMs: undefined };
      lastKnownSessions.set(sessionKeyOf(this.filePath), { record: structuredClone(orphan), mtimeMs: undefined });
    }
    if (primaryExists || orphan) {
      let parsed: SessionRecord | undefined = orphan;
      /*
       * QA v52: 여기서 갈라야 하는 것이 **셋**이다.
       *
       *   파일이 아니다          → 아무것도 건드리지 않고 던진다 (BUG-052-02)
       *   파일인데 못 읽는다     → 보관하고 새로 시작한다 (기존 동작)
       *   읽히는데 대화가 아니다 → 위와 같이 보관한다 (BUG-052-01, 전에는 조용히 덮였다)
       *
       * 첫째를 catch 가 함께 삼키면 `rename` 이 **폴더를** 옮긴다.
       */
      if (!orphan) {
        let unusable = false;
        let blocked: string | undefined;
        let raw: string | undefined;
        try {
          const stats = await stat(this.filePath);
          if (!stats.isFile()) throw new SessionPathNotAFileError(this.filePath);
          // 검토 H2 · M1: 순간 잠금(백신 · 백업 · 색인)은 짧게 다시 읽어 넘긴다 — 메모로 물러나는 것은 그 뒤에도 막힐 때뿐이다.
          const read = await readWithRetry(this.filePath);
          if ("error" in read) throw read.error;
          if ("blocked" in read) {
            blocked = read.blocked;
          } else {
            raw = read.raw;
            const candidate = parseJsonStrippingBom(raw);
            if (looksLikeSessionRecord(candidate)) parsed = candidate;
            else unusable = true;
          }
        } catch (error) {
          if (error instanceof SessionPathNotAFileError) throw error;
          unusable = true;
        }
        if (unusable) await this.archiveCorruptedActive(raw);
        /*
         * 4차 QA Q4-01: 저장이 휘발성 자리로 물러났던 동안의 턴을 잃지 않는다. 같은 대화의 물러난 사본이 활성 파일보다 새것이면 그것에서 잇는다.
         * 활성 파일이 막혀 읽히지 않으면 확신할 수 있는 대화(`continuationWithoutPrimary`)에서 잇고, 없으면 멈춘다 — 잠금(locked)과 권한(permission)을
         * 다르게 말한다(검토 M1). 사본 · 메모에서 이었으면 그때 활성 파일의 수정 시각을 기준으로 남긴다 — 저장이 그 사이 다른 프로세스가 쓴 활성
         * 파일을 덮지 않게(검토 H2, `save`). 경로(`this.filePath`)는 활성 파일 그대로 둔다 — 저장은 늘 활성 파일을 먼저 시도한다.
         */
        const primaryMtime = unusable ? undefined : await mtimeOf(this.filePath);
        if (parsed) {
          const relocated = await this.newerRelocatedCopy(parsed);
          if (relocated) {
            parsed = relocated;
            this.resumeBase = { mtimeMs: primaryMtime };
          }
        } else if (blocked) {
          const continued = await this.continuationWithoutPrimary(primaryMtime);
          if (!continued || continued === "blocked") throw new SessionFileBlockedError(this.filePath, blocked, blockReasonOf(blocked));
          parsed = continued;
          this.resumeBase = { mtimeMs: primaryMtime };
        }
        if (parsed) lastKnownSessions.set(sessionKeyOf(this.filePath), { record: structuredClone(parsed), mtimeMs: primaryMtime });
      }
      if (parsed) {
        /*
         * 같은 작업공간인지는 활성 파일 이름과 **같은 키**로 가른다 (QA1029 K 독립 검토 MEDIUM 1). VS Code 의 fsPath 는 드라이브 글자가
         * 소문자(`c:\proj`), CLI 의 cwd 는 대문자(`C:\Proj`)다. 원문으로 비교하면 같은 `latest-<key>.json` 을 두 호스트가 서로
         * "다른 작업공간" 으로 보고 번갈아 밀어냈다 — K 가 막으려던 바로 그 모양이다. 저장된 원문은 그대로 둔다.
         */
        const sameWorkspace = typeof parsed.workspaceRoot === "string" && (parsed.workspaceRoot === workspaceRoot || workspaceSessionKey(parsed.workspaceRoot) === workspaceSessionKey(workspaceRoot));
        if (sameWorkspace && parsed.activeProfileId === activeProfileId && parsed.mode === mode) {
          return parsed;
        }
        // Mode-only switch (plan/edit/multi-edit/run) within the same workspace+profile keeps the
        // conversation: switch the mode in place instead of discarding history, so the webview chat
        // log survives a mode change.
        if (sameWorkspace && parsed.activeProfileId === activeProfileId) {
          /*
           * 모드만 바꾸고 **여기서 저장하지 않는다** (종합 QA 2026-10-17 3차 회귀 실행, BUG-052).
           *
           * 읽은 사본을 그 자리에서 다시 쓰면, 읽기와 이 쓰기 사이에 다른 고치기(되감기 · 이동 · 기억 넣기)가 쓴 내용을 읽기 전
           * 사본으로 되돌린다 — 데스크톱에서 되감은 질문이 되살아났다(부하 1/3, 결정적 시험으로 재현). 이 사본으로 도는 실행이
           * 끝에 저장하므로 모드도 그때 함께 남는다. 실행 없이 끝나면 다음 읽기가 다시 같은 자리에서 모드를 맞춘다.
           */
          parsed.mode = mode;
          return parsed;
        }
        /*
         * 작업공간/프로필이 다르다 — 밀려나는 대화를 **목록에 남긴다** (QA v47 BUG-001).
         *
         * 예전에는 `latest.json.backup.<시각>` 으로 이름만 바꿨다. 파일은 남지만 그 이름은
         * `session-*.json` 이 아니라서 `list()`·`history()`·`loadById()` 어디에도 잡히지
         * 않는다. 결과는 **오류 없는 소실**이었다: 비-git 폴더 A→B 로 옮겨 한 번 실행하면
         * A 의 대화가 `sessions list` 에서 사라진다(v47 실측, 재현 3/3 — 실제 사용자의
         * 263메시지 대화가 이 상태였다).
         *
         * 승격 경로는 이미 있었다. `archiveAndStartNew` 가 `<id>.json` 으로 쓰고 읽어서
         * 확인까지 한다. 이 분기만 그것을 쓰지 않았다 — 이 저장소가 반복해 겪는 모양이다.
         *
         * 승격이 **실패하면** 옛 `.backup.` 경로로 되돌아간다. 목록에 보이는 것보다
         * 잃지 않는 것이 우선이다. 사용자 발화가 없는 빈 대화는 둘 다 하지 않는다 —
         * 보존할 것이 없고, 목록과 폴더만 빈 항목으로 채운다.
         */
        let promotedPath: string | undefined;
        let promotionFailed = false;
        try {
          promotedPath = await this.promoteToHistory(parsed);
        } catch {
          promotionFailed = true;
        }
        if (promotedPath) {
          this.recovery = { kind: "replaced", archivedPath: promotedPath, sessionId: parsed.id };
        } else if (promotionFailed) {
          const replaced = `${this.filePath}.backup.${Date.now()}`;
          await rename(this.filePath, replaced).catch(() => undefined);
          // QA v46 BUG-004: 이쪽도 사용자에게는 "대화가 사라졌다" 로 보인다.
          if (existsSync(replaced)) this.recovery = { kind: "replaced", archivedPath: replaced };
          await pruneTimestampedBackups(this.filePath);
        } else if (parsed.messages.length > 0) {
          /*
           * 승격이 "남길 것이 없다" 고 했는데 **내용은 있다** — QA v52 (BUG-052-01 후속).
           *
           * `promoteToHistory` 는 `!record?.id || !hasUserMessage(record)` 면 `undefined` 를
           * 준다. 그 규칙은 `createSessionRecord` 가 만든 **진짜 빈 대화**를 두고 한 것이다 —
           * 보존할 것이 없고, 목록과 폴더만 빈 항목으로 채우기 때문이다.
           *
           * 그런데 같은 조건이 "**읽히기는 하는데 내가 아는 사용자 발화를 못 찾겠다**" 에도
           * 참이 된다. 다음 판이 메시지 모양을 바꿨거나, `messages` 에 다른 것이 들어 있는
           * 경우다. 그때 바로 아래 `save(mismatch)` 가 파일을 덮는다 — 알림도 보관본도 없이.
           *
           * 실측(v52): `{"id":"…","messages":[1,2,3]}` 와 키 이름이 바뀐 20턴짜리 대화가
           * 둘 다 이 길로 사라졌다. 비어 있는 것과 이해하지 못하는 것은 다르다. 앞의 것은
           * 그냥 덮고, 뒤의 것은 남긴다.
           */
          const replaced = `${this.filePath}.backup.${Date.now()}`;
          await rename(this.filePath, replaced).catch(() => undefined);
          if (existsSync(replaced)) this.recovery = { kind: "replaced", archivedPath: replaced };
          await pruneTimestampedBackups(this.filePath);
        }
        const mismatch = createSessionRecord(workspaceRoot, activeProfileId, mode);
        this.resumeBase = undefined; // 밀려나는 대화는 위에서 남겼다 — 이 저장은 그 자리를 새 대화로 바꾸는 것이 의도다.
        await this.save(mismatch);
        return mismatch;
      }
    }
    const session = createSessionRecord(workspaceRoot, activeProfileId, mode);
    await this.save(session);
    return session;
  }

  async load(): Promise<SessionRecord> {
    await this.resolveSelector();
    await this.adoptLegacyActive();
    await this.ensureLocation(false);
    const read = await readWithRetry(this.filePath);
    if ("raw" in read) {
      const primary = parseJsonStrippingBom(read.raw) as SessionRecord;
      // 같은 대화의 물러난 사본이 더 새것이면 그것이 최신이다(Q4-01).
      return (looksLikeSessionRecord(primary) ? await this.newerRelocatedCopy(primary) : undefined) ?? primary;
    }
    // 4차 QA Q4-01 · 검토 H1 · M2: 막혔거나(잠금 · 권한) 없으면 확신할 수 있는 대화(이 대화의 사본 · 같은 상태의 메모)로 보여 준다.
    const missing = "error" in read && (read.error as NodeJS.ErrnoException | undefined)?.code === "ENOENT";
    if ("error" in read && !missing) throw read.error;
    const fallback = await this.continuationWithoutPrimary(missing ? undefined : await mtimeOf(this.filePath));
    if (fallback && fallback !== "blocked") return fallback;
    if ("blocked" in read) throw new SessionFileBlockedError(this.filePath, read.blocked, blockReasonOf(read.blocked));
    throw read.error;
  }

  async list(): Promise<SessionListing[]> {
    await this.resolveSelector(false);
    await this.ensureLocation(false); // 재검토: 활성 자리(홈 · 휘발성)를 `loadOrCreate` 와 같게 본다
    return listSessionsInDir(path.dirname(this.filePath));
  }

  /**
   * Preserve the current active session (latest.json) as its own `<id>.json` file so it becomes a
   * listable history entry, then callers can start a new chat / switch without losing it. No-op when
   * there is no active session file, it is unreadable, it has no user turn, or the active file already
   * IS the `<id>.json` target. Best-effort — never throws.
   */
  /**
   * 대화를 자기 id 의 파일(`<id>.json`)로 써서 **목록에 오르는 이력**으로 만든다 — QA v47 BUG-001.
   *
   * 보존할 것이 없으면(빈 대화, id 없음, 이미 그 파일 자신) `undefined` 를 돌려주고,
   * **쓰다가 실패하면 던진다.** 두 경우를 가르는 것이 중요하다 — 부르는 쪽이
   * "남길 게 없었다" 와 "남기지 못했다" 에 다르게 대응해야 하기 때문이다.
   *
   * 원자적 쓰기 + 읽기 확인: 이름 바꾸기는 파일이 통째로 보이거나 아예 안 보이게 하고,
   * 읽기 확인은 쓰기가 성공했다고 보고했는데 바이트가 디스크에 닿지 않은 경우(디스크 가득,
   * 할당량, 백신 보류)를 잡는다. 이 저장소에서 그 믿음의 대가가 사용자의 대화다.
   */
  private async promoteToHistory(record: SessionRecord | undefined): Promise<string | undefined> {
    if (!record) return undefined;
    // 재검토 H-B: 같은 id 의 이력이 이미 있고 내용이 다르면 덮지 않는다 — 불변식 규칙(`writeHistoryWithoutLoss`)을 따른다.
    return (await this.writeHistoryWithoutLoss(record))?.path;
  }

  async archiveActive(): Promise<void> {
    await this.resolveSelector(false);
    await this.ensureLocation(false); // 재검토: 활성 자리(홈 · 휘발성)를 `loadOrCreate` 와 같게 본다
    let record: SessionRecord | undefined;
    try {
      record = parseJsonStrippingBom(await readFile(this.filePath, "utf8")) as SessionRecord;
    } catch {
      return;
    }
    if (!record || !record.id || !hasUserMessage(record)) return;
    const target = path.join(path.dirname(this.filePath), `${record.id}.json`);
    if (path.resolve(target) === path.resolve(this.filePath)) return;
    // 재검토 H-B: best-effort 라도 다른 내용의 이력을 덮지 않는다(불변식 규칙). 실패는 종전처럼 삼킨다.
    if (looksLikeSessionRecord(record)) {
      await this.writeHistoryWithoutLoss(record).catch(() => undefined);
      return;
    }
    /*
     * tmp + rename, not a bare write (감사 P1-7).
     *
     * This is the only store in the repository that wrote a session file
     * directly, and it writes into the directory `list()` and `history()`
     * enumerate and `JSON.parse`. A reader arriving mid-write got truncated
     * JSON, and both readers swallow a parse failure with `continue` — so the
     * symptom was not an error but a conversation quietly missing from the
     * picker. The temp name does not end in `.json`, so an in-flight write is
     * invisible to those listings too.
     *
     * Still best-effort: the `.catch` stays because this runs on shutdown and
     * switch paths where a failure must not stop the thing the user asked for.
     */
    await writeJsonAtomic(target, record).catch(() => undefined);
  }

  /**
   * Preserve the active session and replace it with a fresh one, or change
   * nothing (GUI_Plan 48 §4.8).
   *
   * `archiveActive()` above is best-effort by design — it is called on paths
   * where losing the archive is acceptable. This one is not: it backs the
   * desktop's "새 대화" button, where a silent archive failure followed by a
   * successful overwrite would delete the conversation the user was told had
   * been kept.
   *
   * The write order is what makes that impossible. There is no atomic
   * two-file operation available, so instead of claiming one, the steps are
   * ordered so that no single failure can lose data:
   *
   *   1. read the active file — nothing to preserve? then nothing can be lost
   *   2. write the archive and **read it back** to confirm it landed
   *   3. only then replace the active file
   *
   * A failure at 1 or 2 throws before anything is overwritten. A failure at 3
   * leaves the archive on disk *and* the original still in place — a duplicate,
   * which is recoverable, rather than a hole.
   *
   * Returns the new record. Throws `SESSION_ARCHIVE_FAILED` if the previous
   * conversation could not be preserved, so the caller must not proceed as if
   * it had been.
   */
  async archiveAndStartNew(
    workspaceRoot: string,
    activeProfileId: string,
    mode: OperationMode,
  ): Promise<SessionRecord> {
    this.clearDeliveredRecovery();
    await this.resolveSelector(false);
    await this.ensureLocation(true); // 재검토: 활성 자리(홈 · 휘발성)를 `loadOrCreate` 와 같게 본다
    // No readable active session: nothing to preserve as a conversation — but the unreadable bytes are kept
    // as `.corrupted.<시각>` rather than overwritten below (종합 QA 2026-10-17, V-C3/V-C5).
    const existing = await this.readActiveOrArchiveCorrupted();

    // An untouched session is not a conversation. Archiving it would put an
    // empty entry in the recent list every time someone pressed "새 대화".
    /*
     * 승격은 `promoteToHistory` 한 곳에 있다 (QA v47 BUG-001).
     *
     * 예전에는 이 블록이 tmp+rename 과 읽기 확인을 **자기 손으로** 했고, `loadOrCreate` 의
     * 불일치 분기는 그것을 쓰지 못한 채 단순 이름 바꾸기를 했다. 같은 일을 두 벌로 들고
     * 있으면 한쪽이 뒤처지는데, 실제로 뒤처진 쪽이 사용자의 대화를 목록에서 지웠다.
     */
    try {
      await this.promoteToHistory(existing);
    } catch {
      throw new SessionArchiveFailedError();
    }
    // 검토 H3: 승격한 대화의 휘발성 사본은 은퇴시킨다 — 내용은 방금 이력에 들어갔다.
    if (existing) await this.retireRelocatedCopy(this.filePath, existing);

    const fresh = createSessionRecord(workspaceRoot, activeProfileId, mode);
    await this.save(fresh);
    return fresh;
  }

  /**
   * 활성 대화(`latest.json`)를 **다른 대화가 그 자리를 차지하기 전에** 이력으로 남긴다
   * (2026-09-30 종합 QA, BUG-001).
   *
   * `archiveAndStartNew` 는 "새 대화" 경로만 지킨다. 최근 대화 A 를 열어 이어 쓰는 경로는
   * A 를 메모리에 대기시켰다가 그 실행의 저장이 `latest.json` 을 통째로 A 로 덮는데, 그 자리에
   * 있던 대화 B 를 어디에도 남기지 않았다 — 오류도 안내도 없이 목록에서 사라졌다(재현 1/1,
   * 디스크: 재개 뒤 latest=A+새 턴, 보관본=A, B 없음).
   *
   * `archiveActive` 는 쓸 수 없다. 그것은 실패를 삼키는 best-effort 인데, 여기서 실패를 삼키면
   * 곧 이어질 덮어쓰기가 대화를 **지우는** 것이 된다. 그래서 `archiveAndStartNew` 와 같이
   * 승격이 실패하면 던진다 — 부르는 쪽은 덮어쓰기를 하지 않아야 한다.
   *
   * 아무것도 하지 않는 경우: 읽을 활성 파일이 없다, 대화가 아니다(사용자 발화가 없다),
   * 이미 `replacementId` 자신이다(같은 대화를 다시 여는 것).
   */
  async preserveActiveBeforeReplacing(replacementId: string): Promise<void> {
    this.clearDeliveredRecovery();
    await this.resolveSelector(false);
    await this.ensureLocation(true); // 재검토: 활성 자리(홈 · 휘발성)를 `loadOrCreate` 와 같게 본다
    // 읽히지 않는 활성 파일은 곧 이어질 저장이 덮는다 — 그 전에 원본을 보관하고 알린다 (종합 QA 2026-10-17, V-C3/V-C5).
    const existing = await this.readActiveOrArchiveCorrupted();
    if (!existing) return;
    if (existing.id === replacementId) return;
    try {
      await this.promoteToHistory(existing);
    } catch {
      throw new SessionArchiveFailedError();
    }
    await this.retireRelocatedCopy(this.filePath, existing); // 검토 H3
  }

  /** Load a stored session by its id (or file basename), searching the sessions directory. */
  async loadById(id: string): Promise<SessionRecord> {
    await this.resolveSelector(false);
    await this.ensureLocation(false); // 재검토: 활성 자리(홈 · 휘발성)를 `loadOrCreate` 와 같게 본다
    const dir = path.dirname(this.filePath);
    const matches = (await listSessionsInDir(dir)).filter(
      (item) => item.id === id || path.basename(item.path, ".json") === id,
    );
    /*
     * 같은 id 의 사본이 여럿이면 **활성 사본**(`latest.json`)이 정본이다 (데스크톱 GUI_Plan 53 독립 검토 CRITICAL, 2026-10-17).
     * 실행은 언제나 활성 파일에 쓰고, `<id>.json` 은 그 대화를 밀어낼 때 남긴 그 시점의 사본이다. `updatedAt` 만으로 고르면
     * 옛 사본의 시각이 어떤 이유로든 앞서는 순간 그것이 골라지고, 다음 실행의 저장이 최신 턴을 지운다.
     */
    const match = matches.find((item) => path.resolve(item.path) === path.resolve(this.filePath)) ?? matches[0];
    if (!match) throw new Error(`Session not found: ${id}`);
    const record = parseJsonStrippingBom(await readFile(match.path, "utf8")) as SessionRecord;
    // 검토 H3: 활성 사본이면 `load()` 와 같은 내용(같은 대화의 더 새 휘발성 사본)을 돌려준다.
    if (path.resolve(match.path) === path.resolve(this.filePath) && looksLikeSessionRecord(record)) return (await this.newerRelocatedCopy(record)) ?? record;
    return record;
  }

  /**
   * History-picker list: every stored session enriched with a title/messageCount, deduped by id
   * (the active copy wins over an archived duplicate, otherwise the most recently updated), sorted
   * newest first. Only sessions that have a user turn — or the active one — are included.
   */
  async history(activeId?: string): Promise<SessionHistoryItem[]> {
    await this.resolveSelector(false);
    await this.ensureLocation(false); // 재검토: 활성 자리(홈 · 휘발성)를 `loadOrCreate` 와 같게 본다
    const dir = path.dirname(this.filePath);
    const names = await readdir(dir).catch(() => []);
    const byId = new Map<string, SessionHistoryItem>();
    for (const name of names.filter((item) => item.endsWith(".json"))) {
      let record: SessionRecord;
      try {
        record = parseJsonStrippingBom(await readFile(path.join(dir, name), "utf8")) as SessionRecord;
      } catch {
        continue;
      }
      // Same rule as `asSessionSummary`: a lease sidecar in this directory has no `id`, and a
      // record with no `updatedAt` would reach the sort below with nothing to compare.
      if (!record || typeof record.id !== "string" || typeof record.updatedAt !== "string") continue;
      // `messages` 가 없거나 대화가 아닌 원소가 든 파일 하나가 목록 전체를 실패시키지 않게 그 파일만 건너뛴다 (종합 QA 2026-10-17, V-C3).
      if (!Array.isArray(record.messages) || hasForeignMessageEntries(record)) continue;
      // 검토 H3: 활성 파일이면 `load()` 와 같은 내용(같은 대화의 더 새 휘발성 사본)을 보인다.
      if (path.resolve(path.join(dir, name)) === path.resolve(this.filePath)) record = (await this.newerRelocatedCopy(record)) ?? record;
      const active = activeId !== undefined && record.id === activeId;
      if (!active && !hasUserMessage(record)) continue;
      const item: SessionHistoryItem = {
        id: record.id,
        title: sessionTitle(record),
        updatedAt: record.updatedAt,
        messageCount: countDisplayMessages(record),
        active,
      };
      const existing = byId.get(record.id);
      if (!existing || (item.active && !existing.active) || (!existing.active && item.updatedAt > existing.updatedAt)) {
        byId.set(record.id, item);
      }
    }
    return [...byId.values()].sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  }

  /** Delete the `<id>.json` archive (best-effort). Never removes the active latest.json. */
  async removeArchive(id: string): Promise<void> {
    await this.resolveSelector(false);
    const file = path.join(path.dirname(this.filePath), `${id}.json`);
    if (path.resolve(file) === path.resolve(this.filePath)) return;
    await unlink(file).catch(() => undefined);
    // Its lease sidecar goes with it, for the same reason as in `deleteById` (9회차 R9-2): nothing
    // else names that file once the session it belongs to is gone.
    if (!(await leaseIsLive(file))) await unlink(sidecarLeasePath(file)).catch(() => undefined);
  }

  /**
   * Delete every on-disk copy of one session id, including `latest.json` when
   * it is that session. `history()` can intentionally show both an archived
   * copy and the active copy under one id; removing only the archive would
   * make a supposedly deleted recent conversation reappear on the next list.
   *
   * The caller is responsible for refusing active runtime sessions. Paths are
   * selected from files enumerated in the session directory and matched against
   * their parsed record id, never built from caller-controlled path fragments.
   */
  async deleteById(id: string): Promise<boolean> {
    await this.resolveSelector(false);
    await this.ensureLocation(false); // 재검토: 활성 자리(홈 · 휘발성)를 `loadOrCreate` 와 같게 본다
    const dir = path.dirname(this.filePath);
    const matches = (await listSessionsInDir(dir)).filter((item) => item.id === id);
    if (matches.length === 0) return false;
    /*
     * **하나씩, 정본을 마지막에** 지운다 (데스크톱 GUI_Plan 53 남은 위험 R4, 2026-10-17).
     *
     * `Promise.all` 은 첫 실패에서 바로 거절하고, 나머지 삭제는 그 뒤에도 진행됐다. 대화를 다른 폴더로 옮기던 중 옛 사본 삭제가
     * 잠금(EBUSY)으로 실패하고 최신 사본 삭제가 늦게 끝나면, 부르는 쪽은 "아무것도 안 지워졌다" 고 보고 옮긴 사본을 지웠고 —
     * 그 뒤 최신 사본이 지워져 최신 내용이 어디에도 남지 않았다(재현됨). 정본(`loadById` 와 같은 규칙: 활성 사본, 없으면 가장
     * 최신)을 마지막에, 앞의 삭제가 끝난 뒤에 지우면 어디서 실패하든 정본은 남는다.
     */
    const canonical = matches.find((item) => path.resolve(item.path) === path.resolve(this.filePath)) ?? matches[0]!;
    for (const item of [...matches.filter((entry) => entry !== canonical), canonical]) await unlink(item.path);
    // 재검토 LOW: 지운 대화의 휘발성 사본도 함께 은퇴시킨다(이력으로 올리지 않고 `.backup`) — 남겨 두면 활성 파일이 없을 때 그 사본에서
    // 이어 가 지운 대화가 되살아났다. 사용자가 지우라고 한 대화다.
    const copy = await this.readRelocatedCopy(this.relocatedFrom ?? this.defaultPrimary ?? this.filePath);
    if (copy && "record" in copy && copy.record.id === id) {
      await rename(copy.path, `${copy.path}.backup.${Date.now()}`).catch(() => undefined);
      await pruneTimestampedBackups(copy.path).catch(() => undefined);
    }
    /*
     * The lease sidecar belongs to the session, so it goes with it (9회차 R9-2).
     *
     * Without this, deleting a recent conversation left `<session>.run-lease.json` behind for good:
     * nothing else names that file, and the release path can only remove the lease of a session
     * something is still running. Orphans of exactly this kind are what made the sessions directory
     * 190 lease files against one real session.
     *
     * Best-effort by design — a sidecar that cannot be removed must not fail a deletion the user
     * already asked for, and a missing one is the state we wanted.
     */
    // QA1029 K 독립 검토 LOW: 작업공간마다 활성 파일(`latest-<key>.json`)이 생기면서, 이 목록에는 **다른 창이 지금 몰고 있는** 대화도
    // 보인다. 그 lease 를 지우면 그 실행이 다음 갱신에서 renew-false 로 끊기고 그 사이 다른 호스트가 같은 대화를 잡을 수 있다 —
    // 살아 있는 lease 는 남긴다(그 실행이 끝나며 스스로 지운다).
    await Promise.all(matches.map(async (item) => {
      if (await leaseIsLive(item.path)) return;
      await unlink(sidecarLeasePath(item.path)).catch(() => undefined);
    }));
    return true;
  }

  /**
   * 다른 store 의 대화를 이 store 의 이력(`<id>.json`)으로 들인다 — 데스크톱 GUI_Plan 53 §3 "다른 폴더로 옮기기".
   *
   * 원본을 지우는 것은 부르는 쪽 몫이다. 여기서는 **쓰고 읽어서 확인한 뒤** id 를 돌려준다 — 확인이 실패하면 쓴 것을
   * 지우고 던진다. 그래서 부르는 쪽은 이 함수가 돌아온 뒤에만 원본을 지우면, 어느 지점에서 실패해도 대화가 한 곳에는
   * 온전히 남는다.
   *
   * 같은 id 가 이미 있으면(예: 지우지 못한 옛 사본) 덮지 않고 새 id 를 준다 — 남의 대화를 덮는 것보다 낫다.
   * `latest.json`(이 폴더의 진행 중 대화)은 건드리지 않는다.
   */
  async adoptRecord(record: SessionRecord): Promise<string> {
    await this.resolveSelector(false);
    const dir = path.dirname(this.filePath);
    await mkdir(dir, { recursive: true });
    const taken = (await listSessionsInDir(dir)).some((item) => item.id === record.id);
    // id 는 파일 이름이 된다 — 경로 조각(`..\`, 구분자)이 든 id 는 세션 폴더 밖에 쓰게 하므로 받지 않고 새로 준다(독립 검토).
    // Windows 예약 이름(CON · NUL · COM1 …, 확장자가 붙어도)도 받지 않는다 — 예전 Windows 에서는 파일이 아니라 장치로 열린다(남은 위험 R9).
    const reservedName = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$/i.test(record.id);
    const safeId = /^[A-Za-z0-9][A-Za-z0-9._-]{0,199}$/.test(record.id) && !record.id.includes("..") && !reservedName;
    const adopted: SessionRecord = taken || !safeId ? { ...record, id: createId("session") } : record;
    const target = path.join(dir, `${adopted.id}.json`);
    await writeJsonAtomic(target, adopted);
    try {
      const verified = JSON.parse(await readFile(target, "utf8")) as SessionRecord;
      if (verified.id !== adopted.id || verified.messages?.length !== adopted.messages.length) throw new Error("SESSION_ADOPT_VERIFY_FAILED");
    } catch (error) {
      await unlink(target).catch(() => undefined);
      throw error;
    }
    return adopted.id;
  }

  /**
   * id 가 같은 모든 저장 사본의 **내용**을 고친다 — 데스크톱 GUI_Plan 53 §1 "되감기" 가 쓴다.
   *
   * `renameById` 와 같은 규칙으로 파일을 찾고(활성 `latest.json` 과 `<id>.json` 이 둘 다 같은 id 를 가질 수 있다) 파일마다
   * 잠금 아래 읽고-고치고-쓴다. 이름 변경과 다른 점: 내용이 바뀌므로 **`revision` 을 올린다** — 동시에 돌던 압축의 CAS 가
   * 이 변경을 덮지 못하게 하려는 것이 그 카운터의 목적이다. `updatedAt` 도 갱신한다.
   *
   * **정본 하나에서 결과를 만들어 모든 사본에 같은 결과를 쓴다** (독립 검토 CRITICAL, 2026-10-17). 사본마다 따로 고치면 옛
   * `<id>.json` 이 옛 내용 + 변경으로 쓰이고 그 `updatedAt` 이 가장 최신이 되어, `loadById` 가 그것을 골랐다 — 다음 실행의
   * 저장이 최신 턴을 지웠다. 정본은 `loadById` 와 같은 규칙(활성 `latest.json` 우선)으로 고른다.
   *
   * `mutate` 는 정본에 **한 번만** 돈다. 던지면 어떤 사본도 쓰지 않고 그대로 던진다(예: 고칠 대상이 화면이 본 것과 다르다).
   * 돌려주는 값은 쓴 파일 수다.
   */
  async updateById(id: string, mutate: (record: SessionRecord) => void): Promise<number> {
    await this.resolveSelector(false);
    const dir = path.dirname(this.filePath);
    const matches = (await listSessionsInDir(dir)).filter((item) => item.id === id);
    if (matches.length === 0) return 0;
    const canonical = matches.find((item) => path.resolve(item.path) === path.resolve(this.filePath)) ?? matches[0]!;
    const ordered = [canonical, ...matches.filter((item) => item !== canonical)];
    let next: SessionRecord | undefined;
    let updated = 0;
    for (const item of ordered) {
      await withFileLock(`${item.path}.lock`, async () => {
        const raw = await readFile(item.path, "utf8").catch(() => undefined);
        if (raw === undefined) return;
        let record: SessionRecord;
        try {
          record = parseJsonStrippingBom(raw) as SessionRecord;
        } catch {
          return;
        }
        if (record.id !== id) return;
        if (!next) {
          mutate(record);
          record.revision = (record.revision ?? 0) + 1;
          record.updatedAt = new Date().toISOString();
          next = record;
        }
        await writeJsonAtomic(item.path, next);
        updated += 1;
      });
    }
    return updated;
  }

  /**
   * Give one stored conversation a name of its own (2026-08-24 사용자 요청).
   *
   * 제목은 원래 첫 사용자 메시지에서 **파생**된다(`sessionTitle`). 그것은 목록을 채우는
   * 데는 충분하지만 사용자가 바꿀 수 없다. `title`을 선택 필드로 두어, 있으면 그것을 쓰고
   * 없으면 예전 그대로 파생한다 — 구버전 reader는 모르는 필드를 무시하므로 하위 호환이다.
   *
   * 세 가지를 일부러 하지 않는다.
   *
   * 1. **`updatedAt`을 건드리지 않는다.** `history()`가 그 값으로 정렬하므로, 이름만 바꿨는데
   *    대화가 목록 맨 위로 튀어 오르면 사용자가 하지 않은 일이 일어난 것처럼 보인다.
   * 2. **`revision`을 올리지 않는다.** 그 카운터는 `commitSessionPatch`의 CAS용이고, 여기서
   *    올리면 동시에 돌던 compaction의 CAS를 **실패**시킨다 — 라벨 하나를 위해 진짜 작업을
   *    깨뜨리는 교환이다. 대신 이 이름이 유실될 수 있는 유일한 경우(활성 세션을 들고 있는
   *    실행이 `save()`로 메모리 사본 전체를 덮어쓰는 것)는 호출자가 메모리 사본도 함께
   *    갱신해서 막는다 — 데스크톱 에이전트가 그렇게 한다.
   * 3. **`save()`를 쓰지 않는다.** `save()`는 언제나 `this.filePath`(활성 `latest.json`)에
   *    쓰므로 아카이브된 대화의 이름은 바꿀 수 없다. `deleteById`와 같이 id로 파일을 찾는다.
   *
   * `history()`는 한 id에 대해 아카이브 사본과 활성 사본을 **둘 다** 들고 있을 수 있으므로
   * 일치하는 파일을 전부 패치한다. 빈 이름은 필드를 지워 파생 제목으로 되돌린다.
   */
  async renameById(id: string, title: string | undefined): Promise<boolean> {
    await this.resolveSelector(false);
    const dir = path.dirname(this.filePath);
    const matches = (await listSessionsInDir(dir)).filter((item) => item.id === id);
    if (matches.length === 0) return false;
    const normalized = normalizeSessionTitle(title);
    let changed = false;
    for (const item of matches) {
      await withFileLock(`${item.path}.lock`, async () => {
        const raw = await readFile(item.path, "utf8").catch(() => undefined);
        if (raw === undefined) return;
        let record: SessionRecord;
        try {
          record = parseJsonStrippingBom(raw) as SessionRecord;
        } catch {
          // 읽는 쪽이 이미 그렇게 하듯, 깨진 파일 하나가 나머지를 막지 않는다.
          return;
        }
        if (record.id !== id) return;
        if (normalized === undefined) delete record.title;
        else record.title = normalized;
        await writeJsonAtomic(item.path, record);
        changed = true;
      });
    }
    return changed;
  }

  private saveRelocation?: { from: string; to: string };

  async save(session: SessionRecord): Promise<void> {
    await this.resolveSelector(false);
    const echo = readReasoningEcho(session.reasoningEcho, session.messages);
    if (echo.length) session.reasoningEcho = echo;
    else delete session.reasoningEcho;
    session.updatedAt = new Date().toISOString();
    // 이 대화의 쓰기 신선도 기억을 함께 싣는다 — 다음 프로세스가 되살린다 (2026-10-22 QA 후속, C-BUG-004).
    const freshness = exportWriteFreshness(session);
    if (freshness) session.writeFreshness = freshness;
    else delete session.writeFreshness;
    // 재검토 (e): 이미 아는 판정을 다시 재지 않는다(창 닫기 저장이 3초 판정을 기다리지 않게).
    await this.ensureLocation(true, { reuseKnown: true });
    // 4차 QA Q4-01: 앞 저장이 휘발성 자리로 물러났어도 **활성 파일을 먼저 다시 시도한다** — 잠금이 풀리면 그 사이의 턴을 포함한 대화가
    // 활성 파일로 돌아간다. 예전에는 물러난 뒤 이 store 의 모든 저장이 휘발성 자리로만 갔다.
    const primaryPath = this.relocatedFrom ?? this.filePath;
    const state = { filePath: primaryPath };
    const base = this.resumeBase;
    // Plan 121 §3.1 (invariant 16, partial): bump `revision` under the same file lock, reading the
    // current on-disk value first so the counter strictly advances past whatever any other writer
    // (any process, any call site) last persisted. Content still wins exactly as before — this is
    // bookkeeping only, not a CAS rejection — so no existing caller's success/failure behavior
    // changes. It is what makes commitSessionPatch's CAS check meaningful for the compact path.
    try {
      await lockedMutateJsonWithFallback(
        state,
        async () => {
          /*
           * 재검토 (불변식): 메모 · 사본에서 이어 온 대화가 활성 파일을 **덮기 전에** 그 내용을 본다(잠금 안). 활성 파일의 대화가 이 대화에
           * 들어 있으면(앞부분이 같다 — 수정 시각만 바뀐 경우 포함) 그대로 덮는다. 아니면(다른 프로세스가 그 사이 다른 턴을 썼다 · 같은 대화가
           * 갈라졌다) 활성 파일의 대화를 새 id 이력으로 남긴 **뒤에** 덮는다 — 이 대화(화면에 보이는 쪽)가 활성으로 남아 다음 턴이 그대로 잇고,
           * 다른 쪽 턴은 기록에서 열 수 있다(`takePreservedNotice`). 내용을 확인할 수 없거나 남기지 못하면 덮지 않고 휘발성 자리에 쓴다.
           * 휘발성 자리로 물러나는 두 번째 호출(`state.filePath` 가 바뀜)은 활성 파일을 건드리지 않으므로 보지 않는다.
           */
          if (base && state.filePath === primaryPath) await this.guardActiveBeforeOverwrite(primaryPath, session);
          // 한 번 읽어 두 가지를 정한다 — 다음 revision(종전 `nextRevision` 과 같은 규칙)과 디스크의 대화 이름(`adoptStoredTitle`).
          const onDisk = await readFile(state.filePath, "utf8").then((raw) => parseJsonStrippingBom(raw) as SessionRecord | null).catch(() => undefined);
          adoptStoredTitle(session, onDisk);
          session.revision = onDisk ? (onDisk.revision ?? 0) + 1 : (session.revision ?? 0) + 1;
          return session;
        },
        // 1.8.0 S3a (F2 · 결정 7): 물러날 곳은 **이 세션 파일의 휘발성 자리**다(OS 임시 폴더, `volatileFallbackFor`). 예전에는
        // 작업공간(또는 cwd)의 `.connect-code/sessions/latest.json` 이었다 — 앱이 저장소 안에 대화를 쓰는 길이었다. 다음 프로세스는
        // 활성 파일이 없거나 막혔을 때 같은 자리를 계산해 다시 찾는다(QA v47 BUG-002 의 "물러난 대화를 영영 못 찾음" 은 그대로 막힌다).
        () => {
          const target = volatileFallbackFor(primaryPath, "sessions");
          const kept = preserveRelocatedCopyBeforeOverwrite(target, primaryPath, session);
          if (kept) this.preservedHistory.push(kept);
          keepPriorRelocatedCopy(target, primaryPath);
          return target;
        },
      );
    } catch (error) {
      if (!(error instanceof SessionUnverifiedError)) throw error;
      // 이미 휘발성 자리가 활성이면(홈을 쓸 수 없다) 더 물러날 곳이 없다 — 확인하지 못한 내용을 덮지 않고 멈춘다.
      if (!this.relocatedPathFor(primaryPath)) throw new SessionFileBlockedError(primaryPath, "EBUSY", "locked");
      const target = volatileFallbackFor(primaryPath, "sessions");
      const kept = preserveRelocatedCopyBeforeOverwrite(target, primaryPath, session);
      if (kept) this.preservedHistory.push(kept);
      keepPriorRelocatedCopy(target, primaryPath);
      await mkdir(path.dirname(target), { recursive: true });
      await writeJsonAtomic(target, session);
      state.filePath = target;
    }
    // 저장이 다른 자리로 물러났다 — 삼키면 다시 열 때 그 대화가 보이지 않는다. 호스트가 묻게 남긴다 (2026-11-04 QA BUG-018).
    if (state.filePath !== primaryPath) {
      this.saveRelocation = { from: primaryPath, to: state.filePath };
      this.relocatedFrom = primaryPath;
      this.filePath = state.filePath;
      await pruneTimestampedBackups(state.filePath);
      // 활성 파일은 그대로다 — 메모의 기준 시각도 그대로(활성 파일이 그 뒤로 바뀌지 않았을 때만 이 메모를 믿는다).
      lastKnownSessions.set(sessionKeyOf(primaryPath), { record: structuredClone(session), mtimeMs: await mtimeOf(primaryPath) });
      return;
    }
    this.relocatedFrom = undefined;
    this.resumeBase = undefined;
    this.filePath = primaryPath;
    // L6: 메모는 저장에 성공한 스냅숏과 그때 활성 파일의 수정 시각이다(호출자가 계속 고치는 객체 자체가 아니다).
    lastKnownSessions.set(sessionKeyOf(primaryPath), { record: structuredClone(session), mtimeMs: await mtimeOf(primaryPath) });
    await this.retireRelocatedCopy(primaryPath, session);
  }

  /**
   * 덮기 전 활성 파일 확인(재검토 — 불변식). `save` 의 잠금 안에서, 메모 · 사본에서 이어 온 대화가 활성 파일을 덮을 때만 부른다.
   * 활성 파일이 없으면 통과. 대화가 이 대화에 들어 있으면 통과. 아니면 새 id 이력으로 남긴 뒤 통과. 깨진 파일은 `.corrupted.<시각>` 로 복사해 둔 뒤 통과.
   * 읽을 수 없거나(막힘) 남기지 못하면 `SessionUnverifiedError` — `save` 가 덮지 않고 휘발성 자리에 쓴다.
   */
  private async guardActiveBeforeOverwrite(primaryPath: string, session: SessionRecord): Promise<void> {
    if (!existsSync(primaryPath)) return;
    const read = await readWithRetry(primaryPath);
    if ("blocked" in read) throw new SessionUnverifiedError();
    if ("error" in read) {
      if ((read.error as NodeJS.ErrnoException | undefined)?.code === "ENOENT") return;
      throw new SessionUnverifiedError();
    }
    let disk: unknown;
    try {
      disk = parseJsonStrippingBom(read.raw);
    } catch {
      disk = undefined;
    }
    if (!looksLikeSessionRecord(disk)) {
      try {
        copyFileSync(primaryPath, `${primaryPath}.corrupted.${Date.now()}`);
      } catch {
        throw new SessionUnverifiedError();
      }
      return;
    }
    if (!(await this.preserveUnlessContained(session, disk, path.dirname(primaryPath)))) throw new SessionUnverifiedError();
  }

  /** 마지막 저장이 물러났을 때 원래 활성 파일 — 다음 저장이 그것을 먼저 다시 시도한다(Q4-01). */
  private relocatedFrom?: string;
  /** 메모 · 사본에서 이어 왔다(검토 H2) — 그때 본 활성 파일의 수정 시각(없으면 파일이 없었다). 저장은 덮기 전에 활성 파일 내용을 확인한다. */
  private resumeBase?: { mtimeMs: number | undefined };

  /** 마지막 `save` 가 권한 문제로 다른 경로에 저장했으면 그 사실을 한 번 돌려준다 (BUG-018). 아니면 `undefined`. */
  takeSaveRelocation(): { from: string; to: string } | undefined {
    const relocation = this.saveRelocation;
    this.saveRelocation = undefined;
    return relocation;
  }

  /** Plan 121 §3.1: acquire this session's active-run lease under CAS. See
   * SessionMutationCoordinator.acquireRunLease — not yet called by any runtime call site. */
  async acquireRunLease(ownerDigest: string, ttlMs: number): Promise<LeaseAcquireResult> {
    await this.resolveSelector(false);
    return coordinatorAcquireRunLease(this.filePath, ownerDigest, ttlMs);
  }

  /** Extend an already-held lease. Returns false when it expired or was reassigned. */
  async renewRunLease(ownerDigest: string, ttlMs: number): Promise<boolean> {
    await this.resolveSelector(false);
    return coordinatorRenewRunLease(this.filePath, ownerDigest, ttlMs);
  }

  /** Best-effort release; no-op if `ownerDigest` no longer holds the lease. */
  async releaseRunLease(ownerDigest: string): Promise<void> {
    await this.resolveSelector(false);
    return coordinatorReleaseRunLease(this.filePath, ownerDigest);
  }

  /**
   * 새 대화로 시작한다 — **지우기 전에 지금 대화를 `<id>.json` 이력으로 올린다**(사용자 결정, 2026-11-15). 예전에는 이력에 남기지 않고 버렸다.
   * 새 채팅과 같은 보관 경로(`archiveAndStartNew` — 불변식의 `writeHistoryWithoutLoss`)를 쓴다: 사용자 발화가 없는 빈 대화는 남기지 않고, 보관에
   * 실패하면 지우지 않고 `SessionArchiveFailedError` 를 던진다. `/clear` · VS Code 새 채팅 · VS2022 `ui-session new` 가 모두 이것을 쓴다.
   */
  async clear(workspaceRoot: string, activeProfileId: string, mode: OperationMode): Promise<SessionRecord> {
    return this.archiveAndStartNew(workspaceRoot, activeProfileId, mode);
  }

  /**
   * Plan 120 §10.2: manual /compact runs the same semantic compactor as the automatic entry points,
   * forced (bypasses the proactive trigger threshold — invariant 14: an already-small session still
   * resolves honestly to `not-needed` rather than a fabricated summary).
   */
  async compact(session: SessionRecord, deps: SessionCompactDeps): Promise<ContextPreflightResult> {
    await this.resolveSelector(false);
    const baseRevision = session.revision ?? 0;
    const hadFailureKind = session.lastFailureKind !== undefined;
    const preflight = await runContextPreflight(session, session.messages, deps.contextWindowSettings, {
      reason: "manual",
      forceCompact: true,
      profile: deps.profile,
      effectiveModel: deps.effectiveModel,
      maxOutputTokens: deps.maxOutputTokens,
      provider: deps.provider,
      abortSignal: deps.abortSignal,
      auxiliaryContext: deps.auxiliaryContext,
      learnedMaxTokens: deps.learnedMaxTokens,
      serverWindowTokens: deps.serverWindowTokens,
      // Plan 168 §8.3: 여섯 번째 압축 진입점(`/compact`). 저장소가 꺼져 있으면 셋 다 없다 — 옵션이 예전과 같다.
      ...(deps.ledger ? { ledger: deps.ledger } : {}),
      ...(deps.ledgerRequired ? { ledgerRequired: true } : {}),
      ...(deps.onLedgerStatus ? { onLedgerStatus: deps.onLedgerStatus } : {}),
      ...(deps.journal ? { journal: deps.journal } : deps.journalRequired ? { journalRequired: true } : {}),
      // Plan 172 §8.2: 수동 경로는 자기 세션 파일 경로를 안다(§8.3 — 블록의 `session_file`).
      ...(deps.blocks ? { blocks: { ...deps.blocks, sessionFilePath: this.filePath }, manual: true } : {}),
    });
    if (preflight.result.outcome !== "compacted") {
      // Nothing patch-worthy changed (not-needed/blocked/cancelled) — plain save, same as before
      // Plan 121 (no concurrent-mutation risk when the candidate was never adopted in memory).
      await this.save(session);
      return preflight;
    }
    const candidate = preflight.result.candidate;
    const blockCommit = preflight.blockCommit;
    /** Plan 172 §8.5: 단계 C 를 끝내지 못했으면 성공으로 꾸미지 않는다. */
    const unconfirmed = (result: ContextPreflightResult): ContextPreflightResult => ({ ...result, warning: `${result.warning ?? ""} ${BLOCK_VIEW_UNCONFIRMED_WARNING}`.trim() });
    let commit: Awaited<ReturnType<typeof commitSessionPatch>>;
    try {
      // 4차 QA 검토 H2: 휘발성 사본 · 메모에서 이어 온 대화의 revision 은 활성 파일의 계보가 아니다 — CAS 커밋은 "충돌" 로 보고 디스크 내용을
      // 살아 있는 객체에 덮어 잠긴 동안의 턴을 지운다. 그때는 아래 저장 경로(`save` — 활성 파일이 그 뒤로 바뀌었는지 보는 쪽)로 간다.
      if (this.resumeBase) throw new Error("SESSION_RESUMED_FROM_COPY");
      commit = await commitSessionPatch(this.filePath, baseRevision, {
        messages: session.messages,
        summaries: session.summaries,
        compactedFrom: session.compactedFrom,
        clearFailure: hadFailureKind && session.lastFailureKind === undefined,
      });
    } catch {
      // Coordinator I/O failure (e.g. session file briefly unreadable) — degrade to the pre-Plan-121
      // blind save rather than losing an already-computed, already-validated candidate.
      try {
        await this.save(session);
      } catch (error) {
        // 맹목 저장도 실패 — 블록은 `pending` 으로 남고 다음 적재 때 세션 파일 기준으로 조정된다(§8.2 표).
        blockCommit?.release();
        throw error;
      }
      if (blockCommit && !(await blockCommit.finalize({ kind: "applied", durability: "durable", auditReason: "blind-save-fallback" }))) return unconfirmed(preflight);
      return preflight;
    }
    if (commit.outcome === "conflict") {
      // Someone else saved this session while the compactor was running (Plan 120 invariant 16):
      // adopt the current on-disk truth into the live object instead of clobbering it with our
      // now-superseded candidate, and report a conflict rather than a false "compacted".
      // Plan 172: 블록은 `rejected`(view-conflict) + `compression_rejected` — `compression_committed` 는 남기지 않는다(V-12).
      if (blockCommit) await blockCommit.finalize({ kind: "view-conflict" });
      Object.assign(session, commit.current);
      return {
        tokenEstimate: candidate.beforeTokens,
        compacted: false,
        warning: "Context compaction computed but not saved: the session changed concurrently. Run /compact again.",
        messages: session.messages,
        result: {
          outcome: "conflict",
          beforeTokens: candidate.beforeTokens,
          afterTokens: candidate.afterTokens,
          targetTokens: candidate.targetTokens,
          windowTokens: candidate.windowTokens,
        },
      };
    }
    // Plan 121 fix: adopt ONLY the coordinator-assigned revision/updatedAt. The patch-owned fields
    // (messages/summaries/compactedFrom) are already the truth in memory from runContextPreflight, and
    // `commit.record` was rebuilt from a disk read whose other fields (mutationRevision, lastStopReason,
    // currentGoalId/PlanId, events, ...) can be STALE relative to in-memory-only changes made since the
    // last save — Object.assign would silently revert those (e.g. resurrect an already-stale verification
    // by rolling mutationRevision back). Only the revision counter needs syncing to disk truth.
    session.revision = commit.record.revision;
    session.updatedAt = commit.record.updatedAt;
    // Plan 172: 세션 파일이 반영됐다 — 단계 C(`active · durable`). 실패하면 블록은 `pending` 으로 남고 다음 열기에서 파일 참조 기준으로 다시 완료한다.
    if (blockCommit && !(await blockCommit.finalize({ kind: "applied", durability: "durable" }))) return unconfirmed(preflight);
    return preflight;
  }

  /**
   * 대화를 사람이 읽고 공유할 문서로 — QA v46 UX-3.
   *
   * `system` 메시지는 **뺀다.** 그것은 제품이 모델에게 준 지시문이고, 사용자가 쓴 적도 읽은
   * 적도 없다. 예전에는 문서의 두 번째 절이 `__connect_tool_use_contract__` 로 시작해서, 대화를
   * 동료에게 보내려던 사용자가 내부 지시문을 함께 배포하게 됐다.
   *
   * 세션 파일은 건드리지 않는다 — 여기서 지우면 대화를 이어갈 수 없고, 내보내기가 **데이터를
   * 바꾸는** 명령이 된다. 바꾸는 것은 보여 주는 방식뿐이다. `--format json` 도 그대로 둔다:
   * 그쪽 계약은 "있는 그대로" 이고 복구·디버깅에 쓰인다.
   */
  exportMarkdown(session: SessionRecord): string {
    const messages = session.messages
      .filter((message) => message.role !== "system")
      .map((message) => `## ${message.role}\n\n${message.content}`)
      .join("\n\n");
    return `# CONNECT Code Session ${session.id}\n\n- Profile: ${session.activeProfileId}\n- Mode: ${session.mode}\n- Updated: ${session.updatedAt}\n\n${messages}\n`;
  }

  private async resolveSelector(required = true): Promise<void> {
    if (!this.selector) return;
    const selector = this.selector;
    const dir = path.dirname(defaultSessionPath());
    const sessions = await listSessionsInDir(dir);
    const match = sessions.find((item) => item.id === selector || path.basename(item.path, ".json") === selector);
    if (match) {
      this.filePath = match.path;
      this.selector = undefined;
      return;
    }
    if (required) throw new Error(`Session not found: ${selector}`);
    this.filePath = path.join(dir, `${selector}.json`);
    this.selector = undefined;
  }
}

/**
 * A parsed `*.json` from the sessions directory that is actually a session.
 *
 * The directory is shared: the foreground run lease lives beside its session as
 * `<session>.run-lease.json` (RunLeaseSidecar), and a fallback lease lands here
 * as `<digest>.run-lease.json`. Those parse as JSON perfectly well, so the
 * `try/catch` around `JSON.parse` never saw them — they arrived as records with
 * `updatedAt === undefined` and the sort below threw
 * `Cannot read properties of undefined (reading 'localeCompare')`, taking down
 * `sessions list`, `/session list`, `loadById`, `deleteById` and selector
 * resolution on any machine that had ever started a run (measured 2026-08-23:
 * 190 lease files against 1 real session).
 *
 * Shape, not filename: a name-based skip would have to be extended for every
 * future sidecar, and the next one would fail the same way. `history()` already
 * guarded this way (`!record.id`); this is the same rule, applied where the
 * sort actually reads the field.
 */
function asSessionSummary(value: unknown, file: string): SessionListing | undefined {
  const record = value as Partial<SessionRecord> | null;
  if (!record || typeof record.id !== "string" || typeof record.updatedAt !== "string") return undefined;
  /*
   * `workspaceRoot`도 함께 낸다 (11회차 R11-2).
   *
   * 이 저장소는 **프로세스의 cwd**를 따르므로(당시의 `localFallbackPath`, 1.8.0 에서 없앰) 서로 다른 프로젝트의 대화가
   * 한 디렉터리에 쌓인다. 실측: 홈 디렉터리의 22개가 네 개 프로젝트의 것이었고, 목록에는
   * 그것을 가려낼 열이 하나도 없었다 — id·시각·경로가 전부 같은 디렉터리를 가리킨다.
   *
   * record는 자기 작업공간을 이미 알고 있었고 이 함수가 그 JSON을 이미 파싱하고 있었다.
   * 선택 필드다 — 아주 오래된 record에는 없을 수 있고, 없으면 호출자가 그렇게 표시한다.
   */
  const workspaceRoot = typeof record.workspaceRoot === "string" ? record.workspaceRoot : undefined;
  return { id: record.id, path: file, updatedAt: record.updatedAt, workspaceRoot };
}

async function listSessionsInDir(dir: string): Promise<SessionListing[]> {
  const names = await readdir(dir).catch(() => []);
  const sessions: SessionListing[] = [];
  for (const name of names.filter((item) => item.endsWith(".json"))) {
    const file = path.join(dir, name);
    try {
      const summary = asSessionSummary(parseJsonStrippingBom(await readFile(file, "utf8")), file);
      if (summary) sessions.push(summary);
    } catch {
      // Ignore invalid session files.
    }
  }
  return sessions.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
}

function hasUserMessage(record: SessionRecord): boolean {
  // 디스크에서 막 읽은 기록에도 쓰인다 — `messages` 가 없거나 원소가 객체가 아니어도 던지지 않는다 (종합 QA 2026-10-17, V-C3).
  if (!Array.isArray(record.messages)) return false;
  return record.messages.some(
    (m) => typeof m === "object" && m !== null && m.role === "user" && typeof m.content === "string" && m.content.trim().length > 0,
  );
}

function isDisplayMessage(role: string, content: unknown): content is string {
  return (role === "user" || role === "assistant") && typeof content === "string" && content.trim().length > 0;
}

function countDisplayMessages(record: SessionRecord): number {
  return record.messages.filter((m) => isDisplayMessage(m.role, m.content)).length;
}

/** First user turn, collapsed to one line and trimmed to 60 chars. Empty when there is none. */
/**
 * 대화 이름을 저장 가능한 형태로 다듬는다.
 *
 * 이 값은 목록의 한 줄과 `title` 속성에 그대로 들어가므로, 줄바꿈과 제어문자를 남기면
 * 한 항목이 여러 줄을 차지하거나 툴팁이 깨진다. 상한 200자는 파생 제목의 60자보다 넉넉하되
 * 목록을 무너뜨리지 않는 선이다. 빈 값은 `undefined` — "이름을 지우고 파생으로 되돌린다".
 */
export function normalizeSessionTitle(title: string | undefined): string | undefined {
  if (typeof title !== "string") return undefined;
  // 제어문자는 코드포인트로 거른다. 정규식 이스케이프(\u0000 같은 것)는 도구를 거치는
  // 동안 실제 NUL 바이트로 바뀌어 소스에 박히는 사고가 나기 쉽다.
  const stripped = Array.from(title)
    .map((ch) => {
      const code = ch.codePointAt(0) ?? 0;
      return code < 0x20 || code === 0x7f ? " " : ch;
    })
    .join("");
  const cleaned = stripped.replace(/\s+/g, " ").trim();
  if (cleaned.length === 0) return undefined;
  return cleaned.length > 200 ? cleaned.slice(0, 200) : cleaned;
}

/**
 * 저장은 디스크의 대화 이름을 따른다 (2026-11-18, 대화 이름 바꾸기). 이름은 `renameById` 만 쓰는 값인데, 실행 중인 호스트 · 같은 대화를 연
 * 다른 창 · CLI 가 들고 있는 메모리 사본에는 옛 이름(또는 이름 없음)이 있다 — 그 사본의 다음 `save` 가 방금 붙인 이름을 덮거나 지웠다.
 * 같은 대화(id 가 같다)의 파일일 때만 따른다. 파일이 없거나 다른 대화면 메모리 값 그대로다(`/rename` 이 아직 저장되지 않은 대화에 붙인 이름).
 * 대화 내용(`messages` 등)은 보지도 바꾸지도 않는다 — 내용 보존 불변식과 무관한 이름표만이다.
 */
function adoptStoredTitle(session: SessionRecord, onDisk: SessionRecord | null | undefined): void {
  if (!onDisk || typeof onDisk !== "object" || onDisk.id !== session.id) return;
  if (typeof onDisk.title === "string") session.title = onDisk.title;
  else delete session.title;
}

/** 목록 · 호스트 표시(VS Code 뷰 설명)에 쓰는 대화 제목 — 붙인 이름, 없으면 첫 사람 질문에서 파생. */
export function sessionTitle(record: SessionRecord): string {
  // 사용자가 붙인 이름이 있으면 그것이 답이다. 파생은 이름이 없을 때의 대비책이다.
  const named = normalizeSessionTitle(record.title);
  if (named !== undefined) return named;
  /*
   * 첫 **사람의** 질문 (Plan 167 리뷰 L-12(1)). 엔진이 지은 user 턴(합성 · 훅 문맥 · 계획 단계 · goal 회차)은 건너뛴다. 압축 앵커는
   * 압축으로 사라진 첫 요청의 유일한 사본이므로 머리말을 벗긴 원문을 쓴다 — 예전에는 `[Original request — …]` 가 제목이 됐다.
   */
  let text = "";
  for (const message of record.messages) {
    if (message.role !== "user" || typeof message.content !== "string" || message.content.trim().length === 0) continue;
    const candidate = compactionAnchorOriginal(message) ?? (isRealUserTurn(message) ? message.content : undefined);
    if (candidate?.trim()) {
      text = candidate.trim().replace(/\s+/g, " ");
      break;
    }
  }
  return text.length > 60 ? `${text.slice(0, 60)}…` : text;
}

/**
 * 대화가 사는 곳. **사용자 홈 하나**다 (2026-08-24 사용자 결정 A).
 *
 * ## 무엇이 바뀌었나 — 우선순위가 뒤집혔다
 *
 * 종전에는 `<process.cwd()>/.connect-code/sessions/latest.json`이 **있으면 그것이 이겼고**,
 * 없을 때만 홈으로 갔다. 그래서 "내 대화가 어디 있나"의 답이 CLI를 어느 디렉터리에서
 * 띄웠는지에 달려 있었다 — VS Code 확장에서는 사용자가 그 값을 정할 수조차 없다(확장 호스트의
 * cwd는 VS Code가 정한다). 11회차 R11-2가 본 것이 그 예측 불가다.
 *
 * 이제 홈이 먼저다. 어디서 실행하든 같은 목록이 나온다.
 *
 * ## cwd 갈래를 지우지 **않은** 이유
 *
 * (1.8.0 S3a: 그 갈래는 이제 cwd · 작업공간이 아니라 **OS 임시 폴더의 휘발성 자리**를 본다 — `relocatedSessionCopy` 참조.
 * 아래 설명의 "cwd" 는 그 자리로 읽는다.)
 *
 * 그것은 실수로 생긴 것이 아니라 **권한 오류 복구 경로**다. `save()`는 홈에 쓰지 못하면
 * `lockedMutateJsonWithFallback`으로 물러난 자리(`volatileFallbackFor`)에 기록한다.
 * 그렇게 물러나 저장된 대화를 **다음 프로세스가 다시 찾는 유일한 방법**이 이 갈래였다.
 * 지워 버리면 홈에 못 쓰는 환경에서 매 실행이 빈 대화로 시작하고, 물러나 저장된 것들은
 * 영영 보이지 않는다.
 *
 * 그래서 없애지 않고 **순서만** 바꿨다: 홈에 대화가 있으면 홈, 없을 때만 cwd를 본다.
 * 정상 환경에서는 첫 갈래에서 끝나고, 물러난 환경에서는 홈이 비어 있으므로 둘째 갈래가
 * 그대로 복구를 해낸다.
 *
 * 데이터는 옮기지 않는다. `sessions.path`를 명시한 사용자는 애초에 이 함수를 지나지 않는다.
 */
function defaultSessionPath(workspaceRoot?: string): string {
  const home = legacyHomeSessionPath();
  /*
   * QA1029 K (VSCODE-BUG-001 · DESKTOP OBS-2): 작업공간을 아는 호출자는 **작업공간마다** 활성 파일을 갖는다.
   *
   * 예전에는 모든 창 · 작업공간 · 호스트가 홈의 `latest.json` 하나와 그 lease 하나를 함께 썼다. 다른 작업공간의 두 VS Code 창이
   * 번갈아 쓰면 서로의 활성 대화를 밀어냈고(승격으로 잃지는 않았다), 한 창이 실행 중이면 다른 작업공간 창의 첫 메시지가
   * "driven by another CONNECT-Code process" 로 거절됐다(QA1029 VS Code 1/1). 같은 폴더에 `latest-<key>.json` 으로 두므로 목록 ·
   * 이력 · id 로 불러오기 · lease 사이드카 · 물러남 경로는 그대로 따라온다. 예전 단일 파일은 `adoptLegacyActive` 가 옮긴다.
   * 작업공간을 모르는 호출자(폴더 없는 창 등)는 종전 그대로 홈의 `latest.json` 이다.
   */
  /*
   * 순수 계산이다 — 디스크를 보지 않고 아무것도 만들지 않는다(검토 L4). 홈 아래 대화 폴더를 쓸 수 없을 때 휘발성 자리로 가는 판정은
   * `FileSessionStore.ensureLocation` 이 실제로 읽거나 쓸 때 한다. 물러난 사본을 다시 찾는 복구(QA v47 BUG-002)는 `loadOrCreate` · `load` 가
   * 활성 파일이 없거나 막혔을 때 한다(`continuationWithoutPrimary`) — 예전에는 사본이 있는 한 이 함수가 그 사본을 활성 파일로 골라, 홈이
   * 고쳐진 뒤에도 대화가 계속 TEMP 에 쌓였다(검토 M2).
   */
  if (workspaceRoot) return workspaceSessionPath(workspaceRoot);
  return home;
}

/** 쓸 수 없다고 본 판정을 다시 보기 전까지의 시간 — 홈이 고쳐지면 곧 돌아가되(검토 M2), 도달 불가 네트워크 홈을 매 호출 기다리지 않게. */
const SESSIONS_DIR_RECHECK_MS = 30_000;
/** 폴더 만들기 시험의 상한 — 도달 불가 네트워크 홈에서 멈추지 않게(검토 L4). */
const SESSIONS_DIR_PROBE_TIMEOUT_MS = 3_000;
type SessionsDirVerdict = "usable" | "unusable" | "unknown";
/** 판정 메모 — 거짓은 `SESSIONS_DIR_RECHECK_MS` 동안 다시 재지 않는다. 쓸 수 있었던(만들어 본) 판정은 저장 경로가 재사용한다. */
const sessionsDirVerdicts = new Map<string, { usable: boolean; at: number }>();
let sessionsDirProbeOverride: ((dir: string, create: boolean) => Promise<boolean>) | undefined;
let sessionsDirProbeTimeoutMs = SESSIONS_DIR_PROBE_TIMEOUT_MS;

function sessionsDirKey(dir: string): string {
  return process.platform === "win32" ? path.resolve(dir).toLowerCase() : path.resolve(dir);
}

/** 시험 전용 — 대화 폴더 판정 메모를 비운다. */
export function resetSessionLocationCache(): void {
  sessionsDirVerdicts.clear();
}

/** 시험 전용 — 폴더 판정을 바꿔 끼운다(응답 없는 홈 흉내). 인자 없이 부르면 되돌린다. */
export function setSessionsDirProbeForTests(probe?: (dir: string, create: boolean) => Promise<boolean>, timeoutMs?: number): void {
  sessionsDirProbeOverride = probe;
  sessionsDirProbeTimeoutMs = timeoutMs ?? SESSIONS_DIR_PROBE_TIMEOUT_MS;
}

/** 이미 아는 판정(나이 무관) — 저장 경로가 새로 재지 않고 쓴다(재검토 (e)). 모르면 `undefined`. */
function knownSessionsDirVerdict(dir: string): SessionsDirVerdict | undefined {
  const known = sessionsDirVerdicts.get(sessionsDirKey(dir));
  return known === undefined ? undefined : known.usable ? "usable" : "unusable";
}

/**
 * 대화 폴더를 쓸 수 있는가 (Q4-02, 검토 M2 · L4, 재검토 (e)). 비동기 · 시간 제한.
 * - `create` 면(저장 · 실행 잠금 직전) 만들어 본다 — 경로의 중간이 파일(ENOTDIR · EEXIST), 없는 드라이브(ENOENT), 쓰기 금지(EPERM · EACCES)면 못 씀.
 * - 아니면(읽기) 만들지 않는다 — 있으면 씀, 없으면 가장 가까운 있는 조상이 폴더일 때 씀(파일이 막고 있거나 드라이브가 없으면 못 씀).
 * - **시간 초과는 "모름"(`unknown`)** 이다 — 못 씀으로 단정하면 휘발성 자리의 빈 대화로 시작했다. 모름은 기억하지 않는다.
 * 못 씀은 `SESSIONS_DIR_RECHECK_MS` 동안 기억한다 — 프로세스 내내 고정하지 않는다.
 */
async function sessionsDirUsable(dir: string, create: boolean): Promise<SessionsDirVerdict> {
  const key = sessionsDirKey(dir);
  const known = sessionsDirVerdicts.get(key);
  if (known && !known.usable && Date.now() - known.at < SESSIONS_DIR_RECHECK_MS) return "unusable";
  const probe = (sessionsDirProbeOverride ? sessionsDirProbeOverride(dir, create) : (async (): Promise<boolean> => {
    if (create) {
      await mkdir(dir, { recursive: true });
      return (await stat(dir)).isDirectory();
    }
    for (let current = path.resolve(dir); ; current = path.dirname(current)) {
      const info = await stat(current).catch((error: NodeJS.ErrnoException) => (error?.code === "ENOENT" ? undefined : null));
      if (info === null) return false;
      if (info) return info.isDirectory();
      if (path.dirname(current) === current) return false;
    }
  })()).catch(() => false);
  let timer: NodeJS.Timeout | undefined;
  const timeout = new Promise<"timeout">((resolve) => {
    timer = setTimeout(() => resolve("timeout"), sessionsDirProbeTimeoutMs);
    timer.unref?.();
  });
  const outcome = await Promise.race([probe, timeout]).finally(() => clearTimeout(timer));
  if (outcome === "timeout") return "unknown";
  if (!outcome) sessionsDirVerdicts.set(key, { usable: false, at: Date.now() });
  else if (create) sessionsDirVerdicts.set(key, { usable: true, at: Date.now() });
  return outcome ? "usable" : "unusable";
}

/** 예전(그리고 작업공간을 모르는 호출자의) 단일 활성 파일. */
function legacyHomeSessionPath(): string {
  return path.join(os.homedir(), ".connect-code", "sessions", "latest.json");
}

/**
 * 작업공간 키 (QA1029 K) — 정규화한 작업공간 경로의 sha256 앞 16자. 경로 원문을 파일 이름에 싣지 않는다(계정명 · 폴더 이름).
 * 끝 구분자를 떼고, Windows 에서는 대소문자를 가리지 않는다(같은 폴더를 `C:\Work` 와 `c:\work\` 로 연 두 창이 같은 대화를 본다).
 * 알고리즘은 중앙 데이터 폴더(1.8.0)와 공유하려고 `WorkspaceDataPaths.workspaceKey` 로 옮겼다 — 글자 하나 다르지 않다.
 */
function workspaceSessionKey(workspaceRoot: string): string {
  return workspaceKey(workspaceRoot);
}

/** 이 작업공간의 활성 대화 파일 — `~/.connect-code/sessions/latest-<key>.json` (QA1029 K). 호스트가 같은 파일을 가리키게 export 한다. */
export function workspaceSessionPath(workspaceRoot: string): string {
  return path.join(os.homedir(), ".connect-code", "sessions", `latest-${workspaceSessionKey(workspaceRoot)}.json`);
}

/** 이 대화 파일을 다른 프로세스가 지금 몰고 있나 — 사이드카 lease 가 만료 전이면 참. 못 읽으면 "몰지 않음". */
async function leaseIsLive(sessionFile: string): Promise<boolean> {
  try {
    const lease = JSON.parse(await readFile(sidecarLeasePath(sessionFile), "utf8")) as RunLease;
    return typeof lease?.expiresAt === "string" && isLeaseActive(lease);
  } catch {
    return false;
  }
}

function isSessionSelector(value: string): boolean {
  return !value.includes("/") && !value.includes("\\") && !value.endsWith(".json");
}
