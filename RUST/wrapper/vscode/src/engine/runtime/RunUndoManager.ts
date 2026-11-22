import { createHash, randomUUID } from "node:crypto";
import { existsSync, realpathSync } from "node:fs";
import { hostname } from "node:os";
import { mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import type { OperationMode, UndoSettings } from "../../config/schema.js";
import { forgetWriteFreshness } from "../tools/WriteFreshnessMemory.js";
import { createId } from "./AtomicFile.js";
import { RunMutationTracker, isAbsolutePath, isGeneratedCachePath, isProductRuntimePath } from "./RunMutationTracker.js";
import { RunUndoStore, type UndoBlobRef, type UndoCheckpoint, type UndoFileEntry, type UndoFileState, type UndoNonReversibleEffect, type UndoPhaseSegment } from "./RunUndoStore.js";
import type { SessionRecord } from "./Session.js";

export interface RestoreFileAction {
  path: string;
  /** `skip-unknown`: 다시 적용의 목표가 기록되지 않았다(옛 기록의 자리표시) — 건드리지 않는다 (종합 QA 2026-10-17, r5 HIGH). */
  op: "write" | "delete" | "skip-uncaptured" | "noop" | "skip-unknown";
  conflict: boolean;
  /**
   * 기대 상태에 해시가 없어 "실행 뒤에 아무도 안 고쳤다" 를 증명할 수 없는 파일 (2026-10-22 QA 후속, C-BUG-002). 목표 내용은 있다 —
   * 부분 복원(`applyRestore` 의 `partial`)은 `force` 일 때만 이것을 덮어쓴다.
   */
  unverifiable?: true;
  /** 복원하지 못하는(또는 `force` 없이는 하지 않는) 이유 — 사람이 읽는 문장 (C-BUG-002). */
  reason?: string;
}

export interface RestorePlan {
  checkpoint: UndoCheckpoint;
  action: "undo" | "redo";
  files: RestoreFileAction[];
  conflicts: string[];
  /** Targets whose original content was never captured — cannot be restored even with --force. */
  uncaptured: string[];
  restorable: boolean;
  sessionWillRestore: boolean;
  warnings: string[];
  nonReversible: UndoNonReversibleEffect[];
  /** 단계 하나만 되돌리는 계획이면 그 단계 (종합 QA 2026-10-17, P3-13). 없으면 실행 전체다. */
  phaseId?: string;
  /**
   * 이 단계보다 먼저 되돌리거나(되돌리기면 같은 파일을 건드린 **뒤의 적용된** 단계) 다시 적용해야 하는(다시 적용이면 같은 파일을
   * 건드린 **앞의 되돌린** 단계) 단계들 (종합 QA 2026-10-17, M-8). 비어 있지 않으면 `restorable` 은 거짓이고 `force` 로도 넘지
   * 못한다. 단계 계획에만 있다.
   */
  phaseOrderBlockers?: string[];
}

const UNREADABLE_FILE = "unreadable";

export interface UndoResult {
  checkpointId: string;
  action: "undo" | "redo";
  status: "completed" | "blocked" | "failed";
  filesRestored: number;
  filesDeleted: number;
  conflicts: string[];
  message: string;
  /**
   * 이 실행에서 잡지 못한 변경의 수 (종합 QA 2026-10-17, A1). 0 보다 크면 되돌리기가 그것을 되돌리지 **않았다** —
   * `message` 도 그렇게 말한다. 화면은 "되돌렸습니다" 옆에 이 사실을 함께 보여야 한다.
   */
  untrackedEffects: number;
  /** 대화도 되돌렸는가 — 화면의 "session restored" 는 계획이 아니라 이 사실을 말한다 (2026-10-22 QA 후속, C-BUG-002). */
  sessionRestored: boolean;
  /** 되돌리지 못하고 남긴 파일과 그 이유 (C-BUG-002). 부분 복원이면 비어 있지 않다. */
  notRestored: Array<{ path: string; reason: string }>;
}

/**
 * 이 프로세스 인스턴스의 식별값 (독립 검토 review18-data 2). 모듈을 읽을 때 한 번 만든다 — 같은 PID 를 다음 프로세스가 받아도 이 값은
 * 다르다(컨테이너 · Windows 의 PID 재사용).
 */
const PROCESS_INSTANCE = randomUUID();

function thisHost(): string {
  try {
    return hostname();
  } catch {
    return "";
  }
}

/**
 * 다른 PID 의 프로세스가 살아 있는가 (2026-10-22 QA 후속, C-BUG-005). AGENTS.md §8.3.6 의 규율대로 `ESRCH` 만 "죽었다" 로 읽는다 —
 * `EPERM`(다른 사용자 소유) · 판별 실패는 살아 있음이다. 죽은 실행의 기록을 산 실행의 것으로 보면 되돌리기가 늦어질 뿐이지만, 반대는
 * 지금 쓰고 있는 실행의 파일을 되돌린다.
 */
function otherProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as { code?: string }).code !== "ESRCH";
  }
}

/**
 * 끝나지 못한 실행의 기록인가 (2026-10-22 QA 후속, C-BUG-005). 실행 중에 증분으로 쓴 `open` 기록이 남았고 그것을 쓴 프로세스가
 * 없다 — 강제 종료 · 충돌로 `commit` 이 돌지 못했다. `/undo list` 가 이렇게 표시하고 되돌리기 대상으로 받는다. 살아 있는 프로세스의
 * 기록(지금 도는 실행)은 아니다.
 *
 * 판정 순서 (독립 검토 review18-data 2 · 8):
 *   1. `abandoned` — 이 프로세스가 `commit` 에 실패해 더는 끝내지 않는다. 중단됨.
 *   2. 다른 호스트가 쓴 기록 — 여기서는 그 프로세스를 볼 수 없다. **판정하지 않는다(살아 있음)**. 네트워크 드라이브의 진행 중 실행을
 *      되돌리지 않게.
 *   3. 우리 PID — 인스턴스가 기록돼 있고 우리 것과 다르면 같은 PID 를 받은 **이전** 프로세스다. 중단됨. 같거나 없으면(옛 기록) 살아 있음.
 *   4. 다른 PID — `ESRCH` 면 중단됨. 살아 있는 PID 가 다른 프로그램의 재사용인지는 여기서 가를 수 없다(남은 위험 — "still running" 으로 남는다).
 */
export function isInterruptedCheckpoint(checkpoint: UndoCheckpoint): boolean {
  if (checkpoint.status !== "open") return false;
  if (checkpoint.abandoned === true) return true;
  if (checkpoint.ownerPid === undefined) return false;
  if (checkpoint.ownerHost !== undefined && checkpoint.ownerHost !== thisHost()) return false;
  if (checkpoint.ownerPid === process.pid) return checkpoint.ownerInstance !== undefined && checkpoint.ownerInstance !== PROCESS_INSTANCE;
  return !otherProcessAlive(checkpoint.ownerPid);
}

/** 담지 못한 이유를 문장으로 (C-BUG-002). 이 필드가 없는 옛 기록은 추적기가 남긴 경고 "Not restorable (…): 경로" 에서 찾는다. */
function uncapturedReasonText(checkpoint: UndoCheckpoint, relPath: string, state: UndoFileState): string {
  switch (state.uncapturedReason) {
    case "too-large": return "exceeds undo.maxFileBytes, so its content was not saved";
    case "budget": return "the run's checkpoint exceeded undo.maxTotalBytes, so its content was not saved";
    case "unreadable": return "it could not be read when its state was captured";
    case "unknown-after": return "it changed after its tool stopped and the run's final state was never recorded";
    case "interrupted": return "the run was interrupted before this file's final state was recorded";
    default: break;
  }
  const warning = checkpoint.warnings.find((w) => w.startsWith("Not restorable (") && w.endsWith(`: ${relPath}`));
  const match = warning ? /^Not restorable \(([^)]*)\)/.exec(warning) : null;
  return match ? match[1] : "its content was not captured";
}

/** Session fields restored by undo/redo. Identity/host fields are intentionally preserved. */
const RESTORABLE_SESSION_FIELDS = [
  "messages",
  "events",
  "summaries",
  "compactedFrom",
  "currentGoalId",
  "currentPlanId",
  "currentMultiEditId",
  "lastStopReason",
  "skillControls",
] as const;

interface ActiveCheckpoint {
  checkpoint: UndoCheckpoint;
  tracker: RunMutationTracker;
  /** `startPhase` 로 연 단계 추적기들, 연 순서대로 (P3-13). 비어 있으면 종전과 같다. */
  phases: ActivePhase[];
  /** 이 체크포인트의 추적기들이 함께 쓰는 용량 예산 (종합 QA 2026-10-17, M-7). */
  budget: { capturedBytes: number };
}

/** 열린 체크포인트의 단계 하나 (P3-13). */
export interface ActivePhase {
  phaseId: string;
  title?: string;
  tracker: RunMutationTracker;
  /** 호출자가 넘긴 단계 id — 순서 밖 재시도로 `phaseId` 에 꼬리가 붙어도 이것은 그대로다 (LOW). */
  requestedId?: string;
}

/**
 * 기록된 전 · 후가 실제로 다른가 (종합 QA 2026-10-17, LOW). 둘 다 없거나, 둘 다 있고 해시가 같으면 바뀐 것이 없다 — 결과 카드의
 * 분류기(`deriveChangeSummary`)와 같은 판단이다. 한쪽이라도 해시가 없으면 증명할 수 없으므로 바뀐 것으로 둔다.
 */
function entryChanged(entry: UndoFileEntry): boolean {
  if (entry.before.exists !== entry.after.exists) return true;
  if (!entry.before.exists) return false;
  return entry.before.sha256 === undefined || entry.before.sha256 !== entry.after.sha256;
}

/**
 * 여러 추적기를 실행 하나의 기록으로 합친다 (종합 QA 2026-10-17, P3-13).
 *
 * 단계마다 추적기를 따로 열면 실행 전체의 변경은 그 합이다. 한 추적기가 하던 것과 같은 규칙으로 합친다 — 경로마다 처음 본
 * 전 상태와 마지막 후 상태. 체크포인트(`commit`)와 데스크톱 결과 카드가 같은 함수를 써서 둘이 다른 목록을 말하지 않는다.
 */
export function mergeMutationTrackers(trackers: readonly RunMutationTracker[]) {
  const entries = new Map<string, UndoFileEntry>();
  for (const tracker of trackers) {
    for (const entry of tracker.getEntries()) {
      const seen = entries.get(entry.path);
      // 뒤 추적기가 후 상태를 재지 못했으면(중단 · 마감) 그 `after` 는 자리표시다 — 앞의 진짜 후 상태를 남긴다 (종합 QA 2026-10-17, M-6).
      entries.set(entry.path, seen ? { ...seen, after: tracker.hasRecordedAfter(entry.path) ? entry.after : seen.after } : { ...entry });
    }
  }
  const sum = (read: (tracker: RunMutationTracker) => number) => trackers.reduce((total, tracker) => total + read(tracker), 0);
  return {
    getEntries: (): UndoFileEntry[] => [...entries.values()],
    getWarnings: (): string[] => [...new Set(trackers.flatMap((tracker) => tracker.getWarnings()))],
    getNonReversibleEffects: (): UndoNonReversibleEffect[] => trackers.flatMap((tracker) => tracker.getNonReversibleEffects()),
    getUnverifiedCount: (): number => sum((tracker) => tracker.getUnverifiedCount()),
    getUntrackedEffectCount: (): number => sum((tracker) => tracker.getUntrackedEffectCount()),
    getUntrackedPaths: (): string[] => [...new Set(trackers.flatMap((tracker) => tracker.getUntrackedPaths()))],
    hasChanges: (): boolean => entries.size > 0,
  };
}

/**
 * 단계 몇 개를 되돌린 실행에서 파일이 지금 있어야 할 모양 (P3-13).
 *
 * 전체 되돌리기의 충돌 검사는 "지금 파일 = 실행 후" 를 본다. 단계를 되돌린 뒤에는 그 파일이 실행 후가 아니라 그 단계 전이므로,
 * 그대로 두면 사용자가 손대지 않았는데도 충돌로 막힌다. 그래서 기대값을 남은(적용된) 단계로 다시 계산한다 — 경로마다 그것을
 * 마지막으로 바꾼 적용된 단계의 후, 그런 단계가 없으면 실행 전. 되돌린 단계가 없으면 `undefined` — 종전 그대로다.
 */
/** 계획이 가리키는 단계 구간 — 실행 전체 계획이면 `undefined` (P3-13). */
function phaseOf(plan: RestorePlan): UndoPhaseSegment | undefined {
  return plan.phaseId === undefined ? undefined : plan.checkpoint.phases?.find((phase) => phase.phaseId === plan.phaseId);
}

/** 이 계획이 되돌리지 못하는 효과의 수 — 단계 계획이면 그 단계의 것만 (P3-13). */
function untrackedOf(plan: RestorePlan): number {
  const segment = phaseOf(plan);
  return segment ? segment.untrackedEffects ?? 0 : plan.checkpoint.untrackedEffects ?? 0;
}

function withPhaseStatus(phase: UndoPhaseSegment, action: "undo" | "redo"): UndoPhaseSegment {
  const { status: _previous, ...rest } = phase;
  return action === "undo" ? { ...rest, status: "undone" } : rest;
}

/**
 * 체크포인트의 추적기들에서 후 상태를 재지 못한 엔트리를 채운다 (종합 QA 2026-10-17, r5 HIGH).
 *
 * 쓰기 전에 멈춘 도구의 후 상태는 자리표시(`exists:false`)다. 그대로 저장하면 M-5 의 noop 되돌리기 뒤에 다시 적용이 그 "없음" 을
 * 목표로 삼아 실행이 지우지 않은 파일을 지웠다. 구간의 끝 모양은 같은 경로를 **뒤에** 건드린 추적기의 전 상태이고(그 추적기가
 * 처음 본 모양), 그런 추적기가 없으면 지금 디스크다. 순서는 합치기(`mergeMutationTrackers`)와 같다 — 실행 추적기 다음 단계들.
 * 그 모양이 이 구간의 전 상태와 다르면 사이에 누가 바꾼 것인지 모르므로 "모름" 으로 둔다 (r6 H3 — `settlePendingAfters` 참고).
 */
async function settleTrackers(active: ActiveCheckpoint): Promise<void> {
  const trackers = [active.tracker, ...active.phases.map((phase) => phase.tracker)];
  for (const [index, tracker] of trackers.entries()) {
    const later = trackers.slice(index + 1);
    await tracker.settlePendingAfters((relPosix) => {
      for (const next of later) {
        const entry = next.getEntries().find((candidate) => candidate.path === relPosix);
        if (entry) return entry.before;
      }
      return undefined;
    });
  }
}

/**
 * 다시 적용의 목표가 증명되지 않은 엔트리 (종합 QA 2026-10-17, r5 HIGH — 옛 기록).
 *
 * 이 수정 전의 체크포인트에는 쓰기 전에 멈춘 도구의 자리표시 후 상태(`exists:false`)가 그대로 저장돼 있다. 진짜 삭제도 같은
 * 모양이라 후 상태만으로는 가를 수 없다. 가를 수 있는 것은 출처다 — `write_file` · `edit_file` 은 파일을 지우지 못하므로, 있던
 * 파일의 후 상태가 "없음" 이면 그 도구가 남긴 사실이 아니다. 그런 목표로는 다시 적용이 지우지 않는다. `patch_file` · `move_path` ·
 * `tool` · 셸 스캔은 정말 지울 수 있어 여기서 가려내지 못한다(남은 위험).
 *
 * 마감 때 후 상태를 채운 기록(`afterSettled`)에는 쓰지 않는다 (r6 M1). 출처는 그 경로를 **처음** 건드린 도구라, 같은 실행에서
 * edit_file 뒤에 move_path · 셸 rm 이 정말 지운 경로도 이 모양이 됐고 다시 적용이 그 삭제를 건너뛰어 원본과 사본을 둘 다 남겼다.
 */
function redoTargetUnproven(checkpoint: UndoCheckpoint, entry: UndoFileEntry): boolean {
  if (checkpoint.afterSettled === true) return false;
  return (entry.source === "write_file" || entry.source === "edit_file") && entry.before.exists && !entry.after.exists;
}

/**
 * 실행 중인 체크포인트를 디스크에 남길 모양 (2026-10-22 QA 후속, C-BUG-005).
 *
 * `commit` 과 같은 합치기를 쓰되 마감(`settleTrackers`)은 하지 않는다 — 지금 도는 도구의 후 상태는 아직 모른다. 그런 경로의 후 상태는
 * "모름"(`uncapturedReason: "interrupted"`, 해시 없음)으로 싣는다: 이 기록이 남는다는 것은 실행이 끝나지 못했다는 뜻이고, 그때 그
 * 경로가 어땠는지 아무도 재지 않았다. 되돌리기는 전 상태와 같으면 할 일이 없고(`noop`), 다르면 증명 없이 덮지 않는다(`unverifiable`).
 * 후 상태를 잰 경로 중 바뀐 것이 없는 것(실패한 편집)은 `commit` 과 같이 뺀다.
 */
function openSnapshot(active: ActiveCheckpoint): UndoCheckpoint {
  const trackers = [active.tracker, ...active.phases.map((phase) => phase.tracker)];
  const merged = active.phases.length > 0 ? mergeMutationTrackers(trackers) : active.tracker;
  const phaseChanged = phaseChangedPaths(active.phases);
  const files: UndoFileEntry[] = [];
  for (const entry of merged.getEntries()) {
    if (!trackers.some((tracker) => tracker.hasRecordedAfter(entry.path))) {
      files.push({ ...entry, after: { exists: true, uncaptured: true, uncapturedReason: "interrupted" } });
    } else if (entryChanged(entry) || phaseChanged.has(entry.path)) {
      files.push(entry);
    }
  }
  /*
   * 셸 명령이 도는 중이다 (독립 검토 review18-data 3). 그 명령이 바꾸는 파일은 끝난 뒤의 비교(`endBashScan`)로만 잡히므로, 그 사이에
   * 프로세스가 죽으면 기록에 없다. 그 사실을 기록이 말하게 한다 — 잡지 못한 효과로 세고 경고를 단다. 명령이 끝나면 다음 기록에서 사라진다.
   */
  const shellRunning = trackers.some((tracker) => tracker.hasPendingBashScan());
  const untrackedEffects = merged.getUntrackedEffectCount() + (shellRunning ? 1 : 0);
  const warnings = merged.getWarnings();
  if (shellRunning) warnings.push(SHELL_IN_FLIGHT_WARNING);
  return {
    ...active.checkpoint,
    status: "open",
    ownerPid: process.pid,
    ownerHost: thisHost(),
    ownerInstance: PROCESS_INSTANCE,
    afterSettled: true,
    files,
    warnings,
    nonReversibleEffects: merged.getNonReversibleEffects(),
    ...(untrackedEffects > 0 ? { untrackedEffects } : {}),
  };
}

/** 열린 기록이 셸 명령 도중에 쓰였다는 경고 (review18-data 3). `/undo list` 가 이 문장을 찾아 "셸 중 중단" 으로 표시한다. */
export const SHELL_IN_FLIGHT_WARNING = "A shell command was running when this record was last written; files it changed are not tracked and will not be restored.";

/**
 * 어느 단계 구간이든 바꾼 경로 (독립 검토 review18-data 1). 실행 전체의 순변화가 없어도(1 단계 A→B, 2 단계 B→A) 그 경로는 실행 기록에
 * 남아야 한다 — 단계 하나를 되돌린 뒤의 전체 되돌리기 · 기대 모양(`shapeAfterPhaseUndos`)이 실행 기록의 파일 목록을 돈다. 빼면 2 단계만
 * 되돌려 B 가 된 파일을 전체 되돌리기가 놓쳐 실행 전(A)으로 돌아가지 않았다(이번 변경이 만든 퇴행).
 */
function phaseChangedPaths(phases: readonly ActivePhase[]): Set<string> {
  return new Set(phases.flatMap((phase) => phase.tracker.getEntries().filter(entryChanged).map((entry) => entry.path)));
}

function shapeAfterPhaseUndos(checkpoint: UndoCheckpoint): Map<string, UndoFileState> | undefined {
  const phases = checkpoint.phases;
  if (!phases?.some((phase) => phase.status === "undone")) return undefined;
  const touched = new Set(phases.flatMap((phase) => phase.files.map((file) => file.path)));
  const shape = new Map<string, UndoFileState>();
  for (const entry of checkpoint.files) shape.set(entry.path, touched.has(entry.path) ? entry.before : entry.after);
  for (const phase of phases) {
    if (phase.status === "undone") continue;
    for (const file of phase.files) shape.set(file.path, file.after);
  }
  return shape;
}

export class RunUndoManager {
  private active: ActiveCheckpoint | undefined;
  /**
   * 증분 기록을 차례로 쓴다 (2026-10-22 QA 후속, C-BUG-005). 기록마다 쓰는 시점의 최신 모양을 만들므로, 늦게 끝난 앞의 쓰기가
   * 뒤의 모양을 덮지 않는다. `commit` 은 이것을 기다린 뒤에 커밋한다 — 늦은 증분 기록이 커밋된 기록을 `open` 으로 되돌리지 않게.
   */
  private persistChain: Promise<void> = Promise.resolve();
  /** 증분 기록을 한 번이라도 쓴 체크포인트 id — 커밋하지 않고 끝나면 지운다. */
  private persistedOpenId: string | undefined;

  constructor(
    private readonly workspaceRoot: string,
    private readonly store: RunUndoStore,
    private readonly settings: UndoSettings,
  ) {}

  get enabled(): boolean {
    return this.settings.enabled;
  }

  /**
   * Open a checkpoint before an AI run: snapshot the session, create a tracker for file
   * mutations, and return the tracker so the host can wire it into the ToolExecutor. Returns
   * undefined when undo is disabled (callers then run without tracking).
   */
  async startPrompt(prompt: string, session: SessionRecord, mode: OperationMode, activeProfileId: string): Promise<RunMutationTracker | undefined> {
    if (!this.settings.enabled) return undefined;
    const budget = { capturedBytes: 0 };
    const id = createId("undo");
    const tracker = new RunMutationTracker(this.workspaceRoot, this.store, {
      maxFileBytes: this.settings.maxFileBytes,
      maxTotalBytes: this.settings.maxTotalBytes,
      excludeGlobs: this.settings.excludeGlobs,
      bashScanMaxFiles: this.settings.bashScanMaxFiles,
      bashScanMaxMs: this.settings.bashScanMaxMs,
      sharedBudget: budget,
      onChange: () => this.persistOpen(id),
    });
    const beforeSessionBlob = await this.writeSessionBlob(session);
    this.active = {
      tracker,
      budget,
      checkpoint: {
        id,
        workspaceRoot: this.workspaceRoot,
        sessionId: session.id,
        prompt: prompt.slice(0, 2000),
        mode,
        activeProfileId,
        status: "open",
        createdAt: new Date().toISOString(),
        beforeSessionBlob,
        files: [],
        warnings: [],
        nonReversibleEffects: [],
      },
      phases: [],
    };
    return tracker;
  }

  /** The tracker for the currently-open checkpoint (so it can be attached to a run). */
  get activeTracker(): RunMutationTracker | undefined {
    return this.active?.tracker;
  }

  /**
   * 열린 체크포인트 안에 단계 구간을 연다 (종합 QA 2026-10-17, P3-13).
   *
   * 계획 실행은 단계마다 새 런타임을 만든다. 호스트가 그 런타임에 이 추적기를 붙이면 그 단계가 바꾼 파일이 따로 담겨, 결과
   * 카드가 단계마다 되돌릴 수 있다. 같은 단계가 다시 돌면(재시도) 같은 구간을 이어 쓴다 — 한 단계의 시도들을 따로 되돌리게
   * 하면 사용자가 모르는 경계를 묻게 된다. 열린 체크포인트가 없으면 `undefined`(되돌리기가 꺼졌거나 시작이 실패했다).
   * 부르지 않으면 종전과 같다 — CLI · VS Code 는 부르지 않는다.
   */
  startPhase(phaseId: string, title?: string): RunMutationTracker | undefined {
    const active = this.active;
    if (!active) return undefined;
    const last = active.phases[active.phases.length - 1];
    if (last && (last.requestedId ?? last.phaseId) === phaseId) return last.tracker;
    const tracker = new RunMutationTracker(this.workspaceRoot, this.store, {
      maxFileBytes: this.settings.maxFileBytes,
      maxTotalBytes: this.settings.maxTotalBytes,
      excludeGlobs: this.settings.excludeGlobs,
      bashScanMaxFiles: this.settings.bashScanMaxFiles,
      bashScanMaxMs: this.settings.bashScanMaxMs,
      sharedBudget: active.budget,
      onChange: () => this.persistOpen(active.checkpoint.id),
    });
    /*
     * 순서 밖 재시도(1 → 2 → 1)는 새 구간이다 (종합 QA 2026-10-17, LOW). 앞 구간을 이어 쓰면 그 구간의 후 상태가 뒤 단계보다
     * 나중인데 순서는 앞이라 합치기 · 순서 검사가 시간을 거꾸로 읽고, 같은 id 의 구간을 둘 두면 단계 찾기와 화면 키가 겹친다.
     * 그래서 시간 순서대로 새 구간을 열고 id 에 꼬리를 붙인다. 제목은 같다.
     */
    const repeats = active.phases.filter((phase) => (phase.requestedId ?? phase.phaseId) === phaseId).length;
    const segmentId = repeats === 0 ? phaseId : `${phaseId}~${repeats + 1}`;
    active.phases.push({ phaseId: segmentId, ...(title ? { title } : {}), tracker, requestedId: phaseId });
    return tracker;
  }

  /**
   * 열린 체크포인트를 지금 모양으로 디스크에 남긴다 (2026-10-22 QA 후속, C-BUG-005). 추적기가 기록을 바꿀 때마다 부르고, 도구는
   * 그것을 기다린 뒤에 쓴다 — 그래서 쓰기 도중에 프로세스가 죽어도 원본이 이미 기록돼 있다. 종전에는 체크포인트가 `commit` 때에만
   * 저장돼, 강제 종료된 실행의 쓰기는 디스크에 남고 되돌릴 기록은 없었다(실측: `/undo list` 에 이전 턴만).
   */
  private persistOpen(id: string): Promise<void> {
    const next = this.persistChain.then(async () => {
      const active = this.active;
      if (!active || active.checkpoint.id !== id) return;
      // 열린 기록 파일 하나만 쓴다 — 인덱스를 다시 쓰지 않는다 (review18-data 4, `RunUndoStore.saveOpen`).
      await this.store.saveOpen(openSnapshot(active));
      this.persistedOpenId = id;
    });
    this.persistChain = next.catch(() => undefined);
    return next;
  }

  /** 커밋하지 않고 끝난 실행의 증분 기록을 지운다 (C-BUG-005). 지우지 못하면 다음 실행이 "중단된 실행" 으로 본다 — 해가 없다. */
  private async dropPersistedOpen(id: string): Promise<void> {
    await this.persistChain;
    if (this.persistedOpenId !== id) return;
    this.persistedOpenId = undefined;
    await this.store.remove(id);
  }

  /** 열린 체크포인트의 단계 구간들 (P3-13) — 결과 카드가 단계별 요약을 만든다. 없으면 빈 목록이다. */
  get activePhases(): readonly ActivePhase[] {
    return this.active?.phases ?? [];
  }

  /**
   * Finalize the open checkpoint after a run: capture the after-session snapshot and tracked file
   * entries. Discards the checkpoint when nothing changed. Starting a new committed checkpoint
   * discards any redoable (undone) checkpoints — standard undo/redo semantics.
   */
  async commit(session: SessionRecord, runId?: string): Promise<UndoCheckpoint | undefined> {
    const active = this.active;
    this.active = undefined;
    if (!active) return undefined;
    // 늦게 끝나는 증분 기록이 아래의 커밋을 `open` 으로 덮지 않게 먼저 끝낸다 (C-BUG-005). `active` 를 비웠으므로 새 증분은 없다.
    await this.persistChain;
    try {
      return await this.commitActive(active, session, runId);
    } catch (error) {
      /*
       * 커밋에 실패했다 (독립 검토 review18-data 8). 증분 기록은 `open` 으로 남는데 쓴 프로세스(이것)는 살아 있으니, 이 프로세스가 끝날
       * 때까지 "실행 중" 으로 보여 되돌릴 수 없었다. 이 프로세스는 그 기록을 더는 끝내지 않으므로 `abandoned` 로 표시한다 — 바로 중단된
       * 실행으로 보이고 `/undo <id>` 로 되돌린다. 표시도 실패하면 종전과 같다(프로세스가 끝나면 중단됨).
       */
      await this.abandonPersistedOpen(active.checkpoint.id).catch(() => undefined);
      throw error;
    }
  }

  private async abandonPersistedOpen(id: string): Promise<void> {
    if (this.persistedOpenId !== id) return;
    const record = (await this.store.list()).find((c) => c.id === id);
    if (!record || record.status !== "open") return;
    await this.store.saveOpen({ ...record, abandoned: true });
  }

  private async commitActive(active: ActiveCheckpoint, session: SessionRecord, runId: string | undefined): Promise<UndoCheckpoint | undefined> {
    await settleTrackers(active);
    // 단계 구간이 있으면 실행 전체는 그 합이다 (P3-13). 없으면 추적기 하나 그대로 — 종전과 같다.
    const tracker = active.phases.length > 0
      ? mergeMutationTrackers([active.tracker, ...active.phases.map((phase) => phase.tracker)])
      : active.tracker;
    const checkpoint = active.checkpoint;
    // 후 상태의 자리표시는 위에서 모두 채웠다 — 다시 적용이 옛 기록용 휴리스틱을 쓰지 않게 표시한다 (r6 M1).
    checkpoint.afterSettled = true;
    /*
     * 바뀌지 않은 파일은 되돌리기 대상이 아니다 (2026-10-22 QA 후속, C-BUG-002). 실패한 도구(찾기 실패한 edit_file)도 전 · 후를 찍으므로
     * 엔트리가 생긴다. 내용을 담은 파일이면 되돌리기가 `noop` 으로 넘어갔지만, 담지 못한 파일(상한 초과)이면 그 엔트리가 실행 전체의
     * 되돌리기를 막았다 — 아무것도 바꾸지 않은 파일 때문에. 전 · 후 해시가 같다는 증명이 있을 때만 뺀다(`entryChanged`).
     */
    // 단계가 바꿨다가 되돌린 경로(순변화 없음)는 남긴다 — 단계 되돌리기 뒤의 전체 되돌리기가 그 경로를 돌아야 한다 (review18-data 1).
    const phaseChanged = phaseChangedPaths(active.phases);
    checkpoint.files = tracker.getEntries().filter((entry) => entryChanged(entry) || phaseChanged.has(entry.path));
    checkpoint.warnings = tracker.getWarnings();
    checkpoint.nonReversibleEffects = tracker.getNonReversibleEffects();
    const segments: UndoPhaseSegment[] = active.phases
      // 엔트리만 있고 바뀐 것이 없는 단계(실패한 편집 · 읽기만)는 싣지 않는다 — 라이브 카드(`buildPhaseChangeSummaries`)가
      // 그런 단계를 빼므로, 기록이 싣으면 다시 켠 뒤의 카드가 없던 단계를 보인다 (종합 QA 2026-10-17, LOW).
      .filter((phase) => phase.tracker.getEntries().some(entryChanged))
      .map((phase) => {
        const untracked = phase.tracker.getUntrackedEffectCount();
        return {
          phaseId: phase.phaseId,
          ...(phase.title ? { title: phase.title } : {}),
          // 단계 안에서도 바뀌지 않은 파일은 뺀다 — 단계 되돌리기 · 순서 검사(M-8)를 아무것도 안 바꾼 파일이 막지 않게 (C-BUG-002).
          files: phase.tracker.getEntries().filter(entryChanged),
          ...(untracked > 0 ? { untrackedEffects: untracked } : {}),
        };
      });
    if (segments.length > 0) checkpoint.phases = segments;
    const untrackedEffects = tracker.getUntrackedEffectCount();
    if (untrackedEffects > 0) checkpoint.untrackedEffects = untrackedEffects;
    checkpoint.runId = runId;

    const afterSessionBlob = await this.writeSessionBlob(session);
    const sessionChanged = !checkpoint.beforeSessionBlob || checkpoint.beforeSessionBlob.sha256 !== afterSessionBlob.sha256;
    if (checkpoint.files.length === 0 && !sessionChanged) {
      // Nothing happened — do not persist a checkpoint, and drop the incremental record if one was written (C-BUG-005).
      await this.dropPersistedOpen(checkpoint.id).catch(() => undefined);
      return undefined;
    }
    checkpoint.afterSessionBlob = afterSessionBlob;
    checkpoint.status = "committed";
    checkpoint.committedAt = new Date().toISOString();

    // New AI run invalidates the redo stack.
    const all = await this.store.list();
    for (const cp of all) {
      if (cp.status === "undone") await this.store.update(cp.id, { status: "discarded" });
    }
    await this.store.save(checkpoint);
    // 커밋이 열린 기록을 대신했다 — 뒤의 실패(prune)가 이 기록을 `abandoned` 로 되돌리지 않게 여기서 잊는다 (review18-data 8).
    if (this.persistedOpenId === checkpoint.id) this.persistedOpenId = undefined;
    await this.store.prune(this.settings.maxCheckpoints);
    return checkpoint;
  }

  /**
   * 열린 체크포인트의 재지 못한 후 상태를 지금 채운다 (종합 QA 2026-10-17, r5 HIGH). `commit` 도 부르므로 따로 부를 필요는 없다 —
   * 결과 카드를 `commit` 보다 먼저 만드는 호스트(데스크톱)가 카드에 자리표시("삭제됨")를 싣지 않게 하려고 둔다. 한 번 채운 경로는
   * 다시 재지 않는다.
   */
  async settleActive(): Promise<void> {
    if (this.active) await settleTrackers(this.active);
  }

  /** Discard the open checkpoint without persisting (e.g. host abort before any work). */
  discardActive(): void {
    const id = this.active?.checkpoint.id;
    this.active = undefined;
    // 증분 기록도 거둔다 (C-BUG-005). 차례 고리에 붙여 기다릴 수 있게 하고, 실패는 삼킨다(남으면 다음 실행이 "중단됨" 으로 본다).
    if (id) this.persistChain = this.dropPersistedOpen(id).catch(() => undefined);
  }

  async list(): Promise<UndoCheckpoint[]> {
    const all = await this.store.list();
    return all
      .filter((c) => c.status !== "discarded")
      .sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  }

  async show(id: string): Promise<UndoCheckpoint | undefined> {
    return (await this.store.list()).find((c) => c.id === id);
  }

  async clear(): Promise<number> {
    const all = await this.store.list();
    const removable = all.filter((c) => c.status !== "discarded");
    await this.store.replaceAll([]);
    await this.store.prune(this.settings.maxCheckpoints);
    return removable.length;
  }

  /** Compute (but do not apply) the restore plan for an undo/redo. */
  async planRestore(action: "undo" | "redo", checkpointId?: string, sessionId?: string, phaseId?: string): Promise<RestorePlan | undefined> {
    if (phaseId !== undefined) return this.planPhaseRestore(action, checkpointId, phaseId);
    const checkpoint = await this.selectTarget(action, checkpointId, sessionId);
    if (!checkpoint) return undefined;
    return this.buildRestorePlan(checkpoint, action, checkpoint.files, action === "undo" ? shapeAfterPhaseUndos(checkpoint) : undefined);
  }

  /**
   * 단계 하나를 되돌리거나 다시 적용하는 계획 (종합 QA 2026-10-17, P3-13).
   *
   * 실행 전체가 적용된 상태(`committed` · `redone`)일 때만 된다 — 전체를 되돌린 뒤에는 단계가 이미 모두 되돌려져 있다.
   * 순서 제약: 같은 파일을 건드린 뒤의 적용된 단계가 있으면 막힌다(`phaseOrderBlockers`, M-8) — 뒤 단계부터 되돌리면 풀린다.
   * 그 위에 기존 충돌 규칙도 그대로다: 지금 파일이 그 단계 **후**(다시 적용이면 **전**)와 같아야 한다. 대화는 되돌리지 않는다 — 뒤
   * 단계의 대화가 그대로 남아 있고, 실행 전 대화로 돌리는 것은 전체 되돌리기의 몫이다.
   */
  private async planPhaseRestore(action: "undo" | "redo", checkpointId: string | undefined, phaseId: string): Promise<RestorePlan | undefined> {
    if (!checkpointId) return undefined;
    const checkpoint = (await this.store.list()).find((c) => c.id === checkpointId);
    if (!checkpoint || (checkpoint.status !== "committed" && checkpoint.status !== "redone")) return undefined;
    const phases = checkpoint.phases ?? [];
    const index = phases.findIndex((phase) => phase.phaseId === phaseId);
    const segment = phases[index];
    if (!segment || (segment.status === "undone") !== (action === "redo")) return undefined;
    /*
     * 순서는 해시가 아니라 단계 표시로 강제한다 (종합 QA 2026-10-17, M-8). 해시 비교만으로는 A→B, B→C, C→B 처럼 되돌아온 파일에서
     * 1 단계 되돌리기가 통과해, 파일은 A 인데 2 · 3 단계는 적용됨으로 남아 그 뒤 전체 되돌리기가 충돌로 막혔다. 같은 경로를 건드린
     * 뒤의 적용된 단계(다시 적용이면 앞의 되돌린 단계)가 있으면 그것부터다.
     */
    const paths = new Set(segment.files.map((file) => file.path));
    const others = action === "undo"
      ? phases.slice(index + 1).filter((phase) => phase.status !== "undone")
      : phases.slice(0, index).filter((phase) => phase.status === "undone");
    const phaseOrderBlockers = others.filter((phase) => phase.files.some((file) => paths.has(file.path))).map((phase) => phase.phaseId);
    const plan = await this.buildRestorePlan(checkpoint, action, segment.files, undefined);
    return {
      ...plan,
      phaseId,
      sessionWillRestore: false,
      phaseOrderBlockers,
      restorable: plan.restorable && phaseOrderBlockers.length === 0,
    };
  }

  private async buildRestorePlan(
    checkpoint: UndoCheckpoint,
    action: "undo" | "redo",
    entries: readonly UndoFileEntry[],
    expectedNow: Map<string, UndoFileState> | undefined,
  ): Promise<RestorePlan> {
    const files: RestoreFileAction[] = [];
    const conflicts: string[] = [];
    const uncapturedTargets: string[] = [];
    const warnings = [...checkpoint.warnings];
    for (const entry of entries) {
      // 이미 저장된 옛 기록에 실행 로그가 담겨 있어도 되돌림 대상이 아니다 — 쓰지도, 충돌로 막지도 않는다 (2026-11-04 QA BUG-003).
      // 생성 캐시(`__pycache__` …)도 같다 — 1.7.7 이 담은 pyc 가 사용자의 시험 실행 뒤 `/undo` 를 막았다 (2026-11-08 N-1).
      if (isProductRuntimePath(entry.path, this.workspaceRoot) || isGeneratedCachePath(entry.path)) continue;
      const expected = expectedNow?.get(entry.path) ?? (action === "undo" ? entry.after : entry.before);
      const target = action === "undo" ? entry.before : entry.after;
      const currentSha = await this.currentSha(entry.path);
      const unreadable = currentSha === UNREADABLE_FILE;
      /*
       * 이미 목표와 같은 파일은 충돌이 아니라 할 일이 없는 것이다 (종합 QA 2026-10-17, M-5). 복원은 파일을 쓰고 나서 상태를 적으므로
       * 그 사이에 멈추면(또는 기록을 잃으면) 다시 누를 때 반쯤 돌아간 파일이 "실행 뒤에 고친 파일" 로 읽혀 영영 막혔다. 목표
       * 해시와 같다는 것은 증명된 사실이라, 사용자의 변경을 덮을 일이 없다 — 덮을 것 자체가 없다.
       */
      const atTarget = target.exists ? target.sha256 !== undefined && currentSha === target.sha256 : currentSha === undefined;
      if (atTarget) {
        files.push({ path: entry.path, op: "noop", conflict: false });
        continue;
      }
      /*
       * 실행이 끝났을 때 이 경로가 "없었다" 는 것이 증명되지 않았다 — 마감 때 재 보니 전 상태와 달랐다(`settlePendingAfters`, r6 H3).
       * 그 차이를 누가 만들었는지 모르므로 어느 쪽으로도 쓰거나 지우지 않는다. `force` 로도 같다. "있음 · 담지 못함" 쪽은 아래의
       * 기존 규칙(담지 못한 목표 · 검증할 수 없는 기대)이 이미 막는다.
       */
      if (!entry.after.exists && entry.after.uncaptured === true) {
        files.push({ path: entry.path, op: "skip-uncaptured", conflict: false, reason: uncapturedReasonText(checkpoint, entry.path, entry.after) });
        uncapturedTargets.push(entry.path);
        warnings.push(`Cannot ${action} (the run's final state of this file was never recorded): ${entry.path}`);
        continue;
      }
      // 옛 기록의 자리표시 "없음" 은 실행이 남긴 모양이 아니다 — 지우지도 덮지도 않고 이유와 함께 건너뛴다. `force` 로도 같다 (r5 HIGH).
      if (action === "redo" && redoTargetUnproven(checkpoint, entry)) {
        files.push({ path: entry.path, op: "skip-unknown", conflict: false });
        warnings.push(`Not reapplied (the run's final state of this file was never recorded): ${entry.path}`);
        continue;
      }
      const conflict = this.isConflict(expected, currentSha);
      let op: RestoreFileAction["op"];
      if (!target.exists) {
        op = currentSha === undefined ? "noop" : "delete";
      } else if (target.blob) {
        op = "write";
      } else {
        op = "skip-uncaptured";
        warnings.push(`Cannot restore (content was not captured): ${entry.path}`);
      }
      // A file we cannot actually restore (content was never captured) must make the plan
      // non-restorable, otherwise applyRestore silently skips it yet reports "completed". `noop`
      // (target absent and already absent) is genuinely nothing to do, so it does not block.
      /*
       * 담지 못한 내용은 **손댔다는 증거가 아니다** (31회차 R31-1 후속).
       *
       * `isConflict` 는 기대 상태에 해시가 없으면 참을 돌려준다 — 안전하게 검증할 수 없기
       * 때문이고 그 판단은 옳다. 그런데 그것이 `conflicts` 로 들어가면 화면은 "이 실행 뒤에
       * 직접 고친 파일이 있어 멈췄습니다" 라고 말한다. 실측(2026-09-01): `excel_create` 가
       * 만든 `.xlsx` 는 이진이라 추적기가 내용을 담지 않고, 아무도 손대지 않았는데 그
       * 문장이 나왔다. 멈추는 것은 맞고 이유가 틀렸다.
       *
       * 되돌릴 수 없다는 결론은 그대로다(`restorable` 은 여전히 false). 바뀌는 것은
       * 사용자가 무엇을 해야 하는지뿐이다 — 내 변경을 확인하는 일과, 애초에 되돌릴 수
       * 없다는 사실은 다른 일이다.
       */
      // 읽지 못한 파일(다른 프로그램이 잠금)도 같은 부류다 — 그대로라는 증거가 없다. 전에는 읽기 실패를 "없음" 으로 보아 할 일이 없다고 넘어갔다 (독립 검토 B LOW-5).
      const unverifiable = unreadable || (conflict && expected.exists && currentSha !== undefined && !expected.sha256);
      if (op === "skip-uncaptured" || unverifiable) uncapturedTargets.push(entry.path);
      if (conflict && !unverifiable) conflicts.push(entry.path);
      // 왜 복원하지 못하는지(또는 `force` 없이는 하지 않는지)를 파일마다 남긴다 — 화면이 이름과 이유를 함께 말한다 (C-BUG-002).
      const reason = op === "skip-uncaptured"
        ? uncapturedReasonText(checkpoint, entry.path, target)
        : unreadable
          ? "it could not be read (another program may have it locked), so it cannot be verified as unchanged; close that program and try again, or --force overwrites it"
        : unverifiable
          ? `cannot verify it is unchanged since the run (${uncapturedReasonText(checkpoint, entry.path, expected)}); --force overwrites it`
          : undefined;
      files.push({ path: entry.path, op, conflict, ...(unverifiable && op !== "skip-uncaptured" ? { unverifiable: true as const } : {}), ...(reason ? { reason } : {}) });
    }
    const sessionBlob = action === "undo" ? checkpoint.beforeSessionBlob : checkpoint.afterSessionBlob;
    return {
      checkpoint,
      action,
      files,
      conflicts,
      // Uncaptured targets cannot be restored even with --force (no bytes to write back), so they
      // make the plan non-restorable independent of conflicts.
      restorable: conflicts.length === 0 && uncapturedTargets.length === 0,
      uncaptured: uncapturedTargets,
      /*
       * 끝나지 못한 실행(`open` 기록)의 대화는 되돌리지 않는다 (2026-10-22 QA 후속, C-BUG-005). 그 실행의 턴은 세션에 저장된 적이 없고,
       * 그 뒤에 이어진 대화가 있을 수 있다 — 실행 전 스냅숏으로 덮으면 그 대화가 사라진다.
       */
      sessionWillRestore: Boolean(sessionBlob) && checkpoint.status !== "open",
      warnings,
      nonReversible: checkpoint.nonReversibleEffects,
    };
  }

  /**
   * Apply a restore plan: write/delete files, restore the session, update checkpoint status.
   *
   * `partial` (2026-10-22 QA 후속, C-BUG-002): 담지 못한 파일이 있어도 실행 전체를 막지 않는다 — 복원할 수 있는 파일은 복원하고, 못 한
   * 파일은 이름과 이유(`UndoResult.notRestored`)로 남긴다. 종전에는 상한을 넘은 파일 하나가 `/undo` 를 통째로 막았고 `--force` 로도
   * 풀리지 않았다. `force` 의 뜻은 그대로다 — 충돌(실행 뒤에 바뀐 파일)과 검증할 수 없는 파일을 덮는 것만 허락한다. 담지 못한 내용은
   * 어떤 경우에도 쓰지 않는다. 복원할 것이 하나도 없으면 종전처럼 막힌다(H-01). 없으면 종전과 같다 — 데스크톱은 넘기지 않는다.
   */
  async applyRestore(plan: RestorePlan, session: SessionRecord, force: boolean, options: { partial?: boolean } = {}): Promise<UndoResult> {
    const blocked = (message: string, notRestored: UndoResult["notRestored"] = []): UndoResult => ({
      checkpointId: plan.checkpoint.id,
      action: plan.action,
      status: "blocked",
      filesRestored: 0,
      filesDeleted: 0,
      conflicts: plan.conflicts,
      untrackedEffects: untrackedOf(plan),
      sessionRestored: false,
      notRestored,
      message,
    });
    // 단계 순서는 `force` 로 넘지 못한다 — 덮어쓸 사용자 변경의 문제가 아니라 기록과 파일이 갈라지는 문제다 (종합 QA 2026-10-17, M-8).
    const blockers = plan.phaseOrderBlockers ?? [];
    if (blockers.length > 0) {
      return blocked(`Blocked: ${plan.action === "undo" ? "undo the later phase(s)" : "redo the earlier phase(s)"} that touched the same files first (${blockers.join(", ")}).`);
    }
    // H-01: --force only authorizes overwriting CONFLICTING current changes. It can NEVER restore
    // uncaptured targets (their original bytes were never saved). If the only blockers are conflicts,
    // --force proceeds; if any target is uncaptured, the restore is blocked regardless of --force so
    // we never report a green "completed" against work we cannot actually restore. A `partial` restore
    // instead skips them by name (C-BUG-002) — still never writing content it does not have.
    if (plan.uncaptured.length > 0 && !options.partial) {
      return blocked(`Blocked: ${plan.uncaptured.length} target(s) were never captured and cannot be restored even with --force (${plan.uncaptured.slice(0, 5).join(", ")}${plan.uncaptured.length > 5 ? ", …" : ""}). Use /${plan.action} dry-run to inspect.`);
    }
    if ((options.partial ? plan.conflicts.length > 0 : !plan.restorable) && !force) {
      const blockerCount = plan.conflicts.length + plan.uncaptured.length;
      return blocked(`Blocked by ${blockerCount} issue(s) (${plan.conflicts.length} conflict(s), ${plan.uncaptured.length} uncaptured). Use /${plan.action} dry-run to inspect or --force to overwrite.`);
    }
    // Preflight: resolve and validate every write/delete target BEFORE mutating anything. A target
    // (or any parent dir) that is a symlink escaping the workspace is rejected outright — even with
    // --force, which only authorizes overwriting conflicting changes, never symlink escape. Missing
    // blobs are also caught here so a partial restore cannot start and then silently stop midway.
    // 내용은 바이트로 쓴다 (C-BUG-001) — 문자열로 쓰면 CP949 · 이진 원본이 U+FFFD 로 깨진 채 "복원" 된다.
    const plannedWrites: Array<{ abs: string; relPath: string; content: Uint8Array }> = [];
    const plannedDeletes: Array<{ abs: string; relPath: string }> = [];
    const notRestored: UndoResult["notRestored"] = [];
    // 단계 계획이면 그 단계의 파일만 쓴다 (P3-13).
    const segment = phaseOf(plan);
    // 이미 목표인 파일은 건드리지 않는다 (M-5). 내용을 담지 못한 목표라도 지금이 그것과 같으면 막을 이유가 없다.
    const settled = new Set(plan.files.filter((file) => file.op === "noop").map((file) => file.path));
    // 목표가 기록되지 않은 파일도 건드리지 않는다 — `force` 여도 (r5 HIGH).
    const unproven = plan.files.filter((file) => file.op === "skip-unknown").map((file) => file.path);
    for (const relPath of unproven) settled.add(relPath);
    const actions = new Map(plan.files.map((file) => [file.path, file]));
    for (const entry of segment ? segment.files : plan.checkpoint.files) {
      // 계획(`buildRestorePlan`)이 뺀 제품 파일이다. 항목이 없으면 아래 `planned` 가 비어 복원 쪽으로 가서, 옛 기록의 실행 로그를 잘라 내고 사용자 변경을 충돌 없이 덮었다 (독립 검토 B HIGH-1).
      if (settled.has(entry.path) || isProductRuntimePath(entry.path, this.workspaceRoot) || isGeneratedCachePath(entry.path)) continue;
      // 부분 복원에서 건너뛰는 파일 (C-BUG-002): 담지 못한 목표는 언제나, 검증할 수 없는 파일은 `force` 가 아니면.
      const planned = actions.get(entry.path);
      if (planned && (planned.op === "skip-uncaptured" || (planned.unverifiable === true && !force))) {
        notRestored.push({ path: entry.path, reason: planned.reason ?? "its content was not captured" });
        continue;
      }
      const target = plan.action === "undo" ? entry.before : entry.after;
      const abs = path.join(this.workspaceRoot, entry.path);
      if (!this.insideWorkspace(abs)) { notRestored.push({ path: entry.path, reason: "outside the workspace" }); continue; } // lexical guard
      if (!this.resolvesInsideWorkspace(abs)) { // realpath guard: file or parent dir symlink escape
        return this.blockedBySymlink(plan, entry.path);
      }
      if (!target.exists) {
        if (existsSync(abs)) plannedDeletes.push({ abs, relPath: entry.path });
        continue;
      }
      if (!target.blob) { notRestored.push({ path: entry.path, reason: uncapturedReasonText(plan.checkpoint, entry.path, target) }); continue; } // uncaptured — cannot restore
      const content = await this.store.readBlobBytes(target.blob.sha256);
      if (content === undefined) { notRestored.push({ path: entry.path, reason: "its saved content is missing from the undo store" }); continue; } // missing blob
      plannedWrites.push({ abs, relPath: entry.path, content });
    }
    const notRestoredList = notRestored.map((item) => `${item.path} — ${item.reason}`);
    // H-01: if preflight could not resolve any planned mutation (every target was skipped because it
    // was uncaptured or had a missing blob), do NOT report a clean "completed". Block so the user
    // knows nothing was restored rather than seeing a misleading 0-restored success.
    if (notRestored.length > 0 && plannedWrites.length === 0 && plannedDeletes.length === 0) {
      return blocked(
        `Blocked: ${notRestored.length} target(s) could not be restored, so nothing was changed and the checkpoint was left as it is: ${notRestoredList.slice(0, 5).join("; ")}${notRestoredList.length > 5 ? "; …" : ""}.`,
        notRestored,
      );
    }
    let restored = 0;
    let deleted = 0;
    let sessionRestored = false;
    /*
     * 지우지 · 쓰지 못한 파일은 "되돌렸다" 고 하지 않는다 (독립 검토 B LOW-5). 전에는 잠긴 파일의 `unlink` 실패를 삼키고 "1 deleted" 로 세어 체크포인트가 `undone` 이 됐고, 그 파일을
     * 되돌릴 길이 사라졌다. `writeFile` 실패는 예외로 빠져 나머지 파일과 기록이 어중간하게 남았다. 이제 할 수 있는 파일은 끝내고, 못 한 파일이 있으면 대화와 체크포인트를 그대로 둔다 —
     * 다시 시도하면 이미 돌아간 파일은 `noop` 이라 남은 파일만 처리한다.
     */
    const failedIo: UndoResult["notRestored"] = [];
    // 오류 글에는 절대 경로(계정 이름)가 들어 있다. 파일 이름은 이미 상대 경로로 함께 나가니 코드만 쓴다 (묶음 D 재검토 L-2).
    const ioReason = (error: unknown) => `could not be changed: ${(error as NodeJS.ErrnoException)?.code ?? "unknown error"}`;
    for (const { abs, relPath } of plannedDeletes) {
      try {
        await unlink(abs);
        deleted += 1;
      } catch (error) {
        failedIo.push({ path: relPath, reason: ioReason(error) });
      }
    }
    for (const { abs, relPath, content } of plannedWrites) {
      try {
        await mkdir(path.dirname(abs), { recursive: true }).catch(() => undefined);
        await writeFile(abs, content);
        restored += 1;
      } catch (error) {
        failedIo.push({ path: relPath, reason: ioReason(error) });
      }
    }
    if (failedIo.length > 0) {
      const all = [...notRestored, ...failedIo];
      const names = all.map((item) => `${item.path} — ${item.reason}`);
      return {
        checkpointId: plan.checkpoint.id,
        action: plan.action,
        status: "failed",
        filesRestored: restored,
        filesDeleted: deleted,
        conflicts: plan.conflicts,
        untrackedEffects: untrackedOf(plan),
        sessionRestored: false,
        notRestored: all,
        message: `${plan.action === "undo" ? "Undo" : "Redo"} incomplete: ${restored} restored, ${deleted} deleted, ${all.length} not done (${names.slice(0, 5).join("; ")}${names.length > 5 ? "; …" : ""}). The conversation and the checkpoint were left as they are, so you can try again.`,
      };
    }
    if (segment) {
      // 단계만 바꿨다 — 대화와 실행 전체의 상태는 그대로 두고 그 단계의 표시만 바꾼다 (P3-13).
      // 단계 목록은 잠금 안의 최신 기록으로 만든다 — 계획의 스냅숏으로 만들면 동시에 끝난 다른 단계의 표시를 지운다 (H-1).
      await this.store.mutateCheckpoint(plan.checkpoint.id, (current) => ({
        phases: (current.phases ?? []).map((phase) => (phase.phaseId === segment.phaseId ? withPhaseStatus(phase, plan.action) : phase)),
      }));
    } else {
      const sessionBlob = plan.action === "undo" ? plan.checkpoint.beforeSessionBlob : plan.checkpoint.afterSessionBlob;
      // 계획이 대화를 되돌린다고 한 때만 (C-BUG-005 — 끝나지 못한 실행의 대화는 되돌리지 않는다).
      if (sessionBlob && plan.sessionWillRestore) sessionRestored = await this.restoreSession(session, sessionBlob);
      /*
       * 대화를 되감았으면 쓰기 신선도 기억("이 파일을 읽었다")도 잊는다 (2026-10-22 QA 후속, 엔진 · CLI 레인 검토). 기억은 되감긴 턴에서
       * 생긴 것일 수 있다 — 오래 사는 호스트(VS Code)의 메모리에 남으면 그 기억이 짧아진 메시지 수로 다시 저장돼 되살릴 때의 길이 검사를
       * 통과했고, 되돌린 턴에서 읽기만 한 파일의 통째 덮어쓰기가 재시작 뒤에도 통과했다. 데스크톱 되감기(L-3)와 같은 규칙이다: 메모리를
       * 잊고(`forgetWriteFreshness`), 세션에 저장된 사본도 지운다. 잊으면 다음 쓰기가 한 번 "먼저 읽으라" 로 막힐 뿐이다.
       */
      if (sessionRestored) {
        forgetWriteFreshness(session.id);
        delete (session as { writeFreshness?: unknown }).writeFreshness;
      }
      /*
       * 전체를 되돌리면 모든 단계가 실행 전이고, 다시 적용하면 모두 적용된 상태다 — 단계 표시를 지운다 (P3-13). 그래야 전체를 다시
       * 적용한 뒤 단계 단추가 실제 파일과 같은 말을 한다. 단계 목록은 최신 기록에서 만든다 (H-1).
       */
      await this.store.mutateCheckpoint(plan.checkpoint.id, (current) => {
        const phases = current.phases?.map((phase) => withPhaseStatus(phase, "redo"));
        return {
          ...(plan.action === "undo"
            ? { status: "undone" as const, undoneAt: new Date().toISOString() }
            : { status: "redone" as const, redoneAt: new Date().toISOString() }),
          ...(phases ? { phases } : {}),
        };
      });
    }
    // H-01: surface any skipped (uncaptured/missing-blob) targets in the message so a partial
    // restore is not presented as fully complete — by name and reason (C-BUG-002).
    const skippedNote = (notRestored.length > 0 ? ` (${notRestored.length} not ${plan.action === "undo" ? "restored" : "reapplied"}: ${notRestoredList.slice(0, 5).join("; ")}${notRestoredList.length > 5 ? "; …" : ""})` : "")
      + (unproven.length > 0 ? ` (${unproven.length} not reapplied: the run's final state was never recorded — ${unproven.slice(0, 5).join(", ")}${unproven.length > 5 ? ", …" : ""})` : "");
    // 잡지 못한 변경은 되돌리지 않았다 — "completed" 만 말하면 거짓 "되돌렸습니다" 가 된다 (종합 QA 2026-10-17, A1).
    const untracked = untrackedOf(plan);
    const untrackedNote = untracked > 0
      ? ` ${untracked} action(s) in this run may have changed files that were not tracked; such changes were NOT ${plan.action === "undo" ? "reverted" : "reapplied"}.`
      : "";
    /*
     * 부분 복원은 대화와 파일이 어긋난 채 끝난다 (독립 검토 review18-data 9). 대화는 실행 전(되돌리기) · 실행 후(다시 적용)로 갔는데 위에
     * 적은 파일은 그대로다 — 그 사실을 한 문장으로 말한다. 대화만 따로 남겨 두는 선택지는 두지 않았다(되돌린 실행의 체크포인트 상태와
     * 대화가 어긋나는 또 다른 비일관이 된다). 현 동작은 `explan/06-engine-runtime/01-conversation-core.md` 에 적었다.
     */
    const partialSessionNote = notRestored.length > 0 && sessionRestored
      ? plan.action === "undo"
        ? " The conversation was rewound to before the run, but the file(s) listed above still have the run's changes."
        : " The conversation was restored to after the run, but the file(s) listed above were not reapplied."
      : "";
    return {
      checkpointId: plan.checkpoint.id,
      action: plan.action,
      status: "completed",
      filesRestored: restored,
      filesDeleted: deleted,
      conflicts: plan.conflicts,
      untrackedEffects: untrackedOf(plan),
      sessionRestored,
      notRestored,
      message: `${plan.action === "undo" ? "Undo" : "Redo"} completed: ${restored} restored, ${deleted} deleted${skippedNote}.${untrackedNote}${partialSessionNote}`,
    };
  }

  private async selectTarget(action: "undo" | "redo", checkpointId?: string, sessionId?: string): Promise<UndoCheckpoint | undefined> {
    const all = await this.store.list();
    if (checkpointId) {
      const cp = all.find((c) => c.id === checkpointId);
      if (!cp) return undefined;
      // 끝나지 못한 실행(쓴 프로세스가 없는 `open` 기록)도 되돌린다 (2026-10-22 QA 후속, C-BUG-005).
      if (action === "undo" && (cp.status === "committed" || cp.status === "redone" || isInterruptedCheckpoint(cp))) return cp;
      if (action === "redo" && cp.status === "undone") return cp;
      return undefined;
    }
    const candidates = all.filter((c) => {
      // Scope to the current session so a multi-session workspace never restores another
      // session's conversation snapshot onto this one. When sessionId is omitted, fall back to
      // any checkpoint (single-session callers / tests).
      if (sessionId && c.sessionId !== sessionId) return false;
      return action === "undo" ? c.status === "committed" || c.status === "redone" || isInterruptedCheckpoint(c) : c.status === "undone";
    });
    candidates.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
    return candidates[0];
  }

  private isConflict(expected: { exists: boolean; sha256?: string; uncaptured?: boolean }, currentSha: string | undefined): boolean {
    if (!expected.exists) return currentSha !== undefined; // expected absent but a file is present
    if (currentSha === undefined) return true; // expected present but missing now
    if (!expected.sha256) return true; // content was never captured — cannot verify safely
    return currentSha !== expected.sha256;
  }

  /** 지금 내용의 해시. 파일이 없으면 undefined, 있는데 읽지 못하면 `UNREADABLE_FILE`(어떤 해시와도 같지 않아 "목표와 같음" 으로 빠지지 않는다). */
  private async currentSha(relPosix: string): Promise<string | undefined> {
    const abs = path.join(this.workspaceRoot, relPosix);
    if (!existsSync(abs)) return undefined;
    // 바이트의 해시다 (C-BUG-001) — 추적기와 같은 기준. 유효한 UTF-8 파일은 종전 문자열 해시와 값이 같아 옛 기록과도 맞는다.
    const content = await readFile(abs).catch(() => undefined);
    if (content === undefined) return UNREADABLE_FILE;
    return createHash("sha256").update(content).digest("hex");
  }

  private insideWorkspace(abs: string): boolean {
    const rel = path.relative(this.workspaceRoot, abs);
    return rel === "" || (!rel.startsWith("..") && !isAbsolutePath(rel));
  }

  /** True only if the target resolves (following symlinks on it and every existing parent dir) to a
   * path still inside the workspace. Guards against a checkpoint file — or a directory above it —
   * being swapped for a symlink that points outside between snapshot and restore (TOCTOU). */
  private resolvesInsideWorkspace(abs: string): boolean {
    let rootReal: string;
    try { rootReal = realpathSync(this.workspaceRoot); } catch { rootReal = path.resolve(this.workspaceRoot); }
    // Walk down from the workspace root: the nearest existing ancestor must realpath inside the root.
    let probe = abs;
    while (!existsSync(probe)) {
      const parent = path.dirname(probe);
      if (parent === probe) break;
      probe = parent;
    }
    let real: string;
    try { real = realpathSync(probe); } catch { return false; }
    const rel = path.relative(rootReal, real);
    return rel === "" || (!rel.startsWith("..") && !isAbsolutePath(rel));
  }

  private blockedBySymlink(plan: RestorePlan, offending: string): UndoResult {
    return {
      checkpointId: plan.checkpoint.id,
      action: plan.action,
      status: "blocked",
      filesRestored: 0,
      filesDeleted: 0,
      conflicts: plan.conflicts,
      untrackedEffects: untrackedOf(plan),
      sessionRestored: false,
      notRestored: [],
      message: `Blocked: "${offending}" (or a parent directory) is now a symlink escaping the workspace. Restore aborted to avoid writing outside the workspace.`,
    };
  }

  private async writeSessionBlob(session: SessionRecord): Promise<UndoBlobRef> {
    return this.store.writeBlob(JSON.stringify(session));
  }

  /** 대화를 스냅숏으로 되돌린다. 되돌렸는지를 돌려준다 — 블롭이 없거나 깨졌으면 거짓이다 (C-BUG-002, "session restored" 의 근거). */
  private async restoreSession(session: SessionRecord, blob: UndoBlobRef): Promise<boolean> {
    const content = await this.store.readBlob(blob.sha256);
    if (content === undefined) return false;
    let snapshot: Partial<SessionRecord>;
    try {
      snapshot = JSON.parse(content) as Partial<SessionRecord>;
    } catch {
      return false;
    }
    const live = session as unknown as Record<string, unknown>;
    const snap = snapshot as unknown as Record<string, unknown>;
    for (const field of RESTORABLE_SESSION_FIELDS) {
      if (field in snap) live[field] = snap[field];
      else delete live[field];
    }
    return true;
  }
}
