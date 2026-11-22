/**
 * `/storage` — 이 작업공간의 앱 데이터가 어디에 있고 무엇이 옮겨졌는지 본다 (1.8.0 중앙 데이터 폴더 후속).
 *
 *   /storage [status]   데이터 폴더 위치 · 준비 상태 · 폴더별 크기 · 이주 결과 · 작업공간에 남은 옛 데이터
 *   /storage migrate    옛 위치에서 다시 옮긴다(없는 파일만 채운다 — 이미 중앙에 있는 파일은 건드리지 않는다)
 *
 * 지우는 명령은 두지 않는다. 옛 데이터의 원본을 지우는 일은 사용자가 직접 한다 — status 가 어디에 남았는지 말해 준다.
 *
 * 로그 계약: 남기지 않는다(읽기 명령이고, migrate 의 결과는 화면에 그대로 돌려준다).
 */
import { lstat, readdir } from "node:fs/promises";
import * as path from "node:path";
import { displayDataPath, prepareWorkspaceData, skipReasonText, type PrepareResult } from "../../engine/runtime/WorkspaceDataMigration.js";
import { legacyLogsDir, legacyWorkspaceStateDir } from "../../engine/runtime/WorkspaceDataPaths.js";
import { resolveMemoryLogSetting } from "../../engine/runtime/MemoryLogPath.js";
import { FileSessionStore } from "../../engine/runtime/Session.js";
import { listManagedWorktrees, worktreeCleanupCandidate, type WorktreeEntry, type WorktreeTimedOut } from "../../engine/runtime/WorktreeReport.js";

/** 크기를 재는 훑기의 상한 — 큰 폴더에서 명령이 오래 멈추지 않게. 넘으면 "이상" 으로 표시한다. */
const SIZE_SCAN_MAX_ENTRIES = 20_000;

/** 작업공간의 `.connect-code` 에서 사용자가 쓰는 파일 — 옛 데이터로 세지 않는다. */
const USER_OWNED = new Set(["settings.json", "skills", "plan-template.md", "current-plan.md", "comfy-workflows"]);

export interface Measured { bytes: number; files: number; truncated: boolean }

async function measure(target: string, budget: { left: number }): Promise<Measured> {
  const result: Measured = { bytes: 0, files: 0, truncated: false };
  const pending = [target];
  while (pending.length > 0) {
    const current = pending.pop()!;
    const info = await lstat(current).catch(() => undefined);
    if (!info) continue;
    if (budget.left <= 0) {
      result.truncated = true;
      break;
    }
    budget.left -= 1;
    // 링크는 따라가지 않는다 — 데이터 폴더 밖을 재지 않는다.
    if (info.isSymbolicLink()) continue;
    if (info.isFile()) {
      result.bytes += info.size;
      result.files += 1;
    } else if (info.isDirectory()) {
      const names = await readdir(current).catch(() => [] as string[]);
      for (const name of names) pending.push(path.join(current, name));
    }
  }
  return result;
}

function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** 크기 한 줄 — 시험이 훑기 상한을 직접 본다(파일 2만 개를 만들지 않고). */
export function describeMeasured(measured: Measured, korean: boolean): string {
  // 4차 QA Q4-24: 훑기 상한에 닿은 뒤의 항목은 하나도 재지 못했다 — "≥ 0 B, 0 file(s)" 가 아니라 재지 않았다고 말한다.
  if (measured.truncated && measured.files === 0 && measured.bytes === 0) return korean ? "재지 않음(훑기 상한)" : "not measured (scan limit reached)";
  return `${measured.truncated ? "≥ " : ""}${size(measured.bytes)}, ${measured.files} file(s)`;
}

function stateLine(result: PrepareResult, korean: boolean): string {
  const text: Record<PrepareResult["state"], [string, string]> = {
    ready: ["ready", "준비됨"],
    migrated: ["earlier data was copied here", "이전 데이터를 여기로 복사했습니다"],
    "migrated-with-skips": ["earlier data was copied here, with some items skipped", "이전 데이터를 복사했고 일부 항목은 건너뛰었습니다"],
    "none-needed": ["ready (no earlier data to copy)", "준비됨 (옮길 이전 데이터 없음)"],
    // 4차 QA Q4-22: 원인(홈 / CONNECT_CODE_DATA_DIR)과 막힌 경로는 아래 `!` 줄(준비 알림)이 말한다 — 여기서 "홈" 으로 단정하지 않는다.
    volatile: ["TEMPORARY folder — the data folder cannot be written, data is not kept", "임시 폴더 — 데이터 폴더에 쓸 수 없어 데이터가 보존되지 않습니다"],
    unavailable: [`not available (${result.unavailableReason ?? "unknown"}) — this session is not saved`, `사용할 수 없음 (${result.unavailableReason ?? "unknown"}) — 이번 세션은 저장되지 않습니다`],
  };
  return text[result.state][korean ? 1 : 0];
}

async function legacyLeftovers(workspaceRoot: string, memoryLongTermPath: string | undefined): Promise<string[]> {
  const found: string[] = [];
  const legacy = legacyWorkspaceStateDir(workspaceRoot);
  const names = await readdir(legacy).catch(() => [] as string[]);
  for (const name of names.sort()) if (!USER_OWNED.has(name)) found.push(`.connect-code/${name}`);
  const logs = legacyLogsDir(workspaceRoot);
  const logNames = await readdir(logs).catch(() => [] as string[]);
  if (logNames.some((name) => /^exec-.*\.jsonl$/i.test(name) || name === "last-run.json")) found.push(path.basename(logs));
  // 4차 QA Q4-20: 이주가 옮기는 기억 로그(설정 경로 — 이주 · 실행 쪽과 같은 판정)의 원본이 작업공간에 남아 있으면 그것도 말한다.
  const memoryLog = resolveMemoryLogSetting(memoryLongTermPath);
  const memoryInfo = await lstat(path.join(workspaceRoot, ...memoryLog.segments)).catch(() => undefined);
  if (memoryInfo?.isFile()) found.push(memoryLog.relative);
  return found;
}

/**
 * 남은 worktree 목록 줄(Q4-33). git 저장소가 아니거나 `worktrees/` 가 없으면 빈 목록(줄 생략). 정리 명령은 안내만 한다 — `/storage` 에 삭제 명령을
 * 두지 않는다(사용자 결정).
 */
export function worktreeEntryLine(entry: WorktreeEntry, korean: boolean): { line: string; candidate: boolean } {
  const statusText: Record<string, [string, string]> = {
    completed: ["completed", "완료"], failed: ["failed", "실패"], cancelled: ["cancelled", "취소"], running: ["running", "진행 중"], unknown: ["status unknown", "상태 모름"],
  };
  // R183-03: 시간 초과로 못 읽은 칸은 "확인 못 함" 옆에 이유를 말한다(다른 이유로 못 읽은 칸은 예전 문구 그대로).
  const timedOut = (...cells: WorktreeTimedOut[]): string => (cells.some((cell) => entry.timedOut?.includes(cell)) ? (korean ? " (시간 초과)" : " (timed out)") : "");
  const merge = entry.merge.kind === "merged"
    ? (korean ? "작업공간 HEAD 에 병합됨" : "merged into the workspace HEAD")
    : entry.merge.kind === "unmerged"
      ? (korean ? `병합 안 된 커밋 ${entry.merge.commits}개` : `${entry.merge.commits} unmerged commit(s)`)
      : `${korean ? "병합 여부 확인 못 함" : "merge state unknown"}${timedOut("list", "merge")}`;
  const parts = [
    entry.branch ? (korean ? `브랜치 ${entry.branch}` : `branch ${entry.branch}`) : `${korean ? "브랜치 확인 못 함" : "branch unknown"}${timedOut("list")}`,
    statusText[entry.status]?.[korean ? 1 : 0] ?? entry.status,
    merge,
    ...(entry.dirty === true ? [korean ? "커밋 안 된 변경 있음" : "uncommitted changes"] : entry.dirty === undefined ? [`${korean ? "변경 여부 확인 못 함" : "changes unknown"}${timedOut("list", "changes")}`] : []),
    entry.locked === true ? (korean ? "잠김" : "locked") : entry.locked === false ? (korean ? "잠기지 않음" : "not locked") : `${korean ? "잠금 확인 못 함" : "lock unknown"}${timedOut("list")}`,
  ];
  const candidate = worktreeCleanupCandidate(entry);
  return { line: `  ${entry.name} — ${parts.join(" · ")}${candidate ? (korean ? " (정리해도 됨)" : " (can be cleaned up)") : ""}`, candidate };
}

async function worktreeLines(workspaceRoot: string, result: PrepareResult, korean: boolean): Promise<string[]> {
  const report = await listManagedWorktrees(workspaceRoot, result.paths.worktrees, result.paths.agents).catch(() => undefined);
  if (!report || report.entries.length === 0) return [];
  const lines = [korean ? `남은 하위 작업 worktree(여기서는 지우지 않습니다 — ${displayDataPath(result.paths.worktrees)}):` : `Sub-task worktrees left (nothing is deleted here — ${displayDataPath(result.paths.worktrees)}):`];
  let candidates = 0;
  for (const entry of report.entries) {
    const rendered = worktreeEntryLine(entry, korean);
    if (rendered.candidate) candidates += 1;
    lines.push(rendered.line);
  }
  if (report.more > 0) lines.push(korean ? `  … 외 ${report.more}개` : `  … and ${report.more} more`);
  if (candidates > 0) {
    lines.push(korean
      ? "정리하려면 직접: git worktree unlock \"<경로>\" → git worktree remove \"<경로>\" → git branch -d <브랜치> (병합 안 된 변경은 지우지 않도록 확인하세요)"
      : "To clean one up yourself: git worktree unlock \"<path>\" → git worktree remove \"<path>\" → git branch -d <branch> (check that nothing unmerged is lost)");
  }
  return lines;
}

function migrationLines(result: PrepareResult, korean: boolean): string[] {
  const migration = result.migration;
  if (!migration) return [];
  const lines: string[] = [];
  if (migration.copied.length > 0) {
    lines.push(korean ? "복사한 항목:" : "Copied:");
    for (const item of migration.copied) {
      const note = item.alreadyPresent
        ? (korean ? " (이미 있음)" : " (already present)")
        : item.addedFiles !== undefined ? (korean ? ` (이번에 ${item.addedFiles}개 더함)` : ` (${item.addedFiles} added this time)`) : "";
      lines.push(`  ${item.name} — ${size(item.bytes)}, ${item.files} file(s)${note}`);
    }
  }
  if (migration.skipped.length > 0) {
    lines.push(korean ? "건너뛴 항목(원본은 그대로):" : "Skipped (originals untouched):");
    // Q4-07: 원시 코드(`target-exists` …) 대신 사람이 읽을 사유.
    for (const item of migration.skipped) lines.push(`  ${item.name} — ${skipReasonText(item.reason, korean ? "ko" : "en")}`);
  }
  if (migration.retryOnStart.length > 0) lines.push(`${korean ? "다음 시작 때 다시 시도" : "Retried on the next start"}: ${migration.retryOnStart.join(", ")}`);
  return lines;
}

export interface StorageCommandInput {
  workspaceRoot: string;
  memoryLongTermPath?: string;
  /** 설정 `sessions.path`(있으면 그 자리 — 휘발성 판정 대상이 아니다). */
  sessionsPath?: string;
  korean: boolean;
}

/** 사용법 한 줄(오류 · 도움말 공용). `migrate --again` 은 `migrate` 와 같다 — 안내문(`legacy-changed`)이 그 꼴로 권한다. */
function usageLine(korean: boolean): string {
  return korean ? "사용법: /storage [status] | migrate [--again] | help" : "Usage: /storage [status] | migrate [--again] | help";
}

/** `/storage help` 와 `/storage --help` · `-h`(레지스트리 공통 처리가 이것을 부른다, 검토 L2)의 현지화된 사용법. */
export function storageHelpText(korean: boolean): string {
  return korean
    ? [
      usageLine(true),
      "  /storage [status]          이 작업공간의 앱 데이터 위치 · 상태 · 폴더별 크기 · 복사 기록 · 작업공간에 남은 이전 데이터",
      "  /storage migrate [--again] 이전 위치에서 다시 복사합니다(없는 파일과 지난 복사 뒤에 생긴 파일만 — 덮거나 지우지 않습니다)",
      "지우는 명령은 없습니다. 작업공간에 남은 이전 데이터는 확인한 뒤 직접 지우세요.",
    ].join("\n")
    : [
      usageLine(false),
      "  /storage [status]          where this workspace's app data is, its state, sizes, what was copied, earlier data left in the workspace",
      "  /storage migrate [--again] copy earlier data again (only missing files and files created since the last copy — nothing is overwritten or deleted)",
      "There is no delete command. Delete earlier data left in the workspace yourself once checked.",
    ].join("\n");
}

export async function storageCommand(args: string, input: StorageCommandInput): Promise<{ kind: "text"; text: string } | { kind: "error"; message: string }> {
  const { korean } = input;
  // 4차 QA Q4-21: 대소문자 무시, `help` 는 사용법(성공), 남는 인자는 조용히 버리지 않고 사용법 오류. `--help` · `-h` 는 레지스트리 공통 처리가
  // 이 명령의 `help`(같은 `storageHelpText`)로 답한다 — 여기까지 오지 않는다(검토 L2).
  const tokens = args.trim().split(/\s+/).filter(Boolean).map((token) => token.toLowerCase());
  if (tokens.length === 1 && tokens[0] === "help") return { kind: "text", text: storageHelpText(korean) };
  const sub = tokens[0] ?? "status";
  const rest = tokens.slice(1);
  const valid = (sub === "status" && rest.length === 0) || (sub === "migrate" && (rest.length === 0 || (rest.length === 1 && rest[0] === "--again")));
  if (!valid) return { kind: "error", message: usageLine(korean) };
  // 던지지 않는다 — 실패는 state 로 온다.
  const result = await prepareWorkspaceData(input.workspaceRoot, { memoryLongTermPath: input.memoryLongTermPath, again: sub === "migrate" });
  const lines: string[] = [];
  lines.push(`${korean ? "데이터 폴더" : "Data folder"}: ${displayDataPath(result.dataDir)}`);
  lines.push(`${korean ? "상태" : "State"}: ${stateLine(result, korean)}`);
  // Q4-07: 다시 옮겼는데 새로 복사한 것이 없다 — 이미 옮겨져 있다고 말한다.
  if (sub === "migrate" && result.again && !result.again.copiedNow && result.state !== "migrated-with-skips") {
    lines.push(korean ? "새로 복사할 것이 없습니다 — 이전 데이터는 이미 이 데이터 폴더로 옮겨져 있습니다." : "Nothing new to copy — earlier data was already moved to this data folder.");
  }

  if (sub === "status") {
    const budget = { left: SIZE_SCAN_MAX_ENTRIES };
    const names = (await readdir(result.dataDir).catch(() => [] as string[])).filter((name) => !name.startsWith(".migrat")).sort();
    if (names.length === 0) {
      lines.push(korean ? "내용: 아직 없음" : "Contents: nothing yet");
    } else {
      lines.push(korean ? "내용:" : "Contents:");
      let total = 0;
      for (const name of names) {
        const measured = await measure(path.join(result.dataDir, name), budget);
        total += measured.bytes;
        lines.push(`  ${name} — ${describeMeasured(measured, korean)}`);
      }
      lines.push(`${korean ? "합계" : "Total"}: ${budget.left <= 0 ? "≥ " : ""}${size(total)}`);
    }
    // 4차 QA Q4-33(사용자 결정): 남은 하위 작업 worktree 목록 — 읽기 전용, 아무것도 지우지 않는다.
    lines.push(...(await worktreeLines(input.workspaceRoot, result, korean)));
  }

  lines.push(...migrationLines(result, korean));

  const leftovers = await legacyLeftovers(input.workspaceRoot, input.memoryLongTermPath);
  if (leftovers.length > 0) {
    lines.push(korean
      ? `작업공간에 남은 이전 데이터(더 이상 쓰지 않습니다 — 확인 뒤 직접 지워도 됩니다): ${leftovers.join(", ")}`
      : `Earlier data still in the workspace (no longer used — safe to delete yourself once checked): ${leftovers.join(", ")}`);
  } else {
    lines.push(korean ? "작업공간에 남은 이전 데이터: 없음" : "Earlier data still in the workspace: none");
  }
  // Q4-15: "다음 시작 때 다시 시도" 는 안내(info)지만 풀 방법을 담고 있어 함께 보인다.
  for (const notice of result.notices) if (notice.level === "warn" || notice.code === "migration-retry-pending") lines.push(`! ${notice.message[korean ? "ko" : "en"]}`);
  // 통합 검토: 대화 폴더가 휘발성 자리면 여기서도 말한다(VS Code 는 창마다 한 번만 알린다).
  const conversations = await new FileSessionStore(input.sessionsPath, input.workspaceRoot).volatileLocationStatus().catch(() => undefined);
  if (conversations) lines.push(`! ${conversations.message[korean ? "ko" : "en"]} (${displayDataPath(path.dirname(conversations.path))})`);
  return { kind: "text", text: lines.join("\n") };
}
