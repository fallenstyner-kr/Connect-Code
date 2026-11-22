/**
 * 이 앱이 사용자 폴더에 **남기는 것**을 사람 말로 보고한다.
 *
 * ## 왜 두 doctor가 아니라 여기인가
 *
 * 두 줄 다 처음에는 `CliHarness`의 doctor 안에 있었고, 그것이 결함이었다. 세션 안
 * `/doctor`(`SlashCommandRegistry.doctorText`)는 자기 줄 목록을 따로 갖고 있어서 이 둘이
 * 없었고, **데스크톱 앱과 VS Code 확장 사용자는 영영 못 봤다.** 그런데 `.gitignore`가
 * 조용히 편집되고 `memory.md`가 생기는 것을 겪는 사람이 바로 그 둘이다 —
 * `node out/cli.js doctor`를 치는 사람이 아니라.
 *
 * `OptionalFeatureStatus`가 이미 그 형태다(두 doctor가 같은 모듈을 부른다). 같은 자리에
 * 두면 세 번째 호스트가 생겨도 한 곳만 부르면 된다.
 *
 * ## `memory.md`도 이제 관리 대상이다 (2026-08-24 사용자 결정 D)
 *
 * 9회차 C-6은 "사용자 대신 결정하지 않는다"며 경고만 하기로 했다. 사용자가 그 결정을
 * 뒤집었고, `ensureRootGitignoreEntry`가 이제 세 번째 줄로 이 파일도 넣는다. 경로는 여전히
 * 설정 가능하므로(`memory.longTerm.path`) 하드코딩이 아니라 호출부가 넘긴 값을 쓴다.
 *
 * 아래 `memoryLogLine`은 **그대로 남는다.** 관리 줄이 닿지 않는 경우가 여전히 있기 때문이다:
 * git 저장소가 아닌 작업공간, 첫 실행 전, 그리고 **이미 추적 중인 `memory.md`** — git은
 * tracked 파일에 `.gitignore`를 적용하지 않으므로 이 저장소처럼 일부러 커밋해 온 곳에서는
 * 여전히 커밋된다. 그 사실을 말하는 것이 이 줄의 일이다.
 *
 * Log contract: none. 읽기만 하고, 실패는 전부 "모른다"로 접힌다 — 진단 한 줄이 진단
 * 전체를 실패시키면 안 된다.
 */

import * as path from "node:path";
import { readFile } from "node:fs/promises";
import type { ConnectSettings } from "../../config/schema.js";
import { isGitRepository } from "./WorktreeManager.js";
import { LOGS_DIR_NAME } from "./ExecutionLogStore.js";
import { resolveWorkspaceData, workspaceDataDir } from "./WorkspaceDataPaths.js";
import { dataPathWarningNotices, displayDataPath } from "./WorkspaceDataMigration.js";
import { memoryLogFile, memoryLogRejectionText, resolveMemoryLogSetting } from "./MemoryLogPath.js";
import { FileSessionStore } from "./Session.js";

/**
 * 이 앱이 작업공간의 `.gitignore`에 관리하는 줄 (9회차 C-6 · 2026-08-24 결정 D로 셋이 됐다).
 *
 * git 저장소에서의 첫 실행에 추가된다 — `createRuntimeEnvironment`가
 * `ensureRootGitignoreEntry`를 부른다. `.connect-code/` 아래의 모든 store와 `LOG/` 아래의
 * 모든 실행 로그가 평범한 실행 중에 쓰이고, 그것들이 커밋되는 것이 이 줄들이 막는 실패다.
 *
 * 그래도 **사용자가 소유한 파일을 말없이 고치는 것**이고, 그 사실을 말할 정직한 자리는
 * 사용자가 "이 앱이 뭘 하고 있나"를 묻는 명령이다. 쓰는 시점에 알리지 않고 보고만 하는
 * 것은 의도다: 그 쓰기는 세션 부팅에 지연을 더하지 않으려고 일부러 fire-and-forget이고
 * (그쪽 주석에 실측이 적혀 있다), 알림 경로로 바꾸면 급하지 않은 사실 하나 때문에 그 비용을
 * 매 실행에 되돌려준다.
 *
 * 읽기만 한다. 두 줄 중 어느 것이 있는지 말하고, git 저장소가 아니면 조용하다 — 거기서는
 * 관리하는 것이 없다.
 */
export async function managedGitignoreLine(workspaceRoot: string, memoryLogPath?: string): Promise<string> {
  if (!(await isGitRepository(workspaceRoot).catch(() => false))) return "gitignore: not a git repository";
  const raw = await readFile(path.join(workspaceRoot, ".gitignore"), "utf8").catch(() => undefined);
  if (raw === undefined) return "gitignore: no .gitignore in this workspace";
  const lines = raw.split(/\r?\n/).map((line) => line.trim());
  const candidates = [".connect-code/", `${LOGS_DIR_NAME}/`, ...(memoryLogPath ? [memoryLogPath] : [])];
  const managed = candidates.filter((entry) =>
    lines.some((line) => line === entry || line === entry.replace(/\/$/, "")));
  return managed.length === 0
    ? "gitignore: no CONNECT Code entries (CONNECT Code no longer edits .gitignore)"
    : `gitignore: left by an earlier version, no longer needed — ${managed.join(" ")}`;
}

/**
 * `memory.md`가 이 작업공간에 생긴다는 사실과, 그것이 커밋될 수 있다는 사실.
 *
 * 앱이 프로젝트 루트에 만드는 파일은 셋인데 관리 `.gitignore`는 둘만 덮는다. 셋째인
 * 이 파일에는 실행마다의 프로필과 **프롬프트 원문 발췌**, 실패 사유가 들어간다 —
 * `git add .` 한 번이면 사용자 저장소로 들어간다.
 */
export async function memoryLogLine(workspaceRoot: string, settings: ConnectSettings): Promise<string> {
  if (!settings.memory.enabled || !settings.memory.longTerm.enabled) {
    return "memory log: disabled (memory.enabled / memory.longTerm.enabled)";
  }
  // 1.8.0: 기억 로그는 중앙 데이터 폴더에 쓴다(사용자 결정 6). 작업공간에 남아 있는 옛 파일은 더 이상 갱신되지 않는다 — 그 사실을 말한다.
  // 4차 QA Q4-03~05: 실행 쪽과 같은 판정(`memoryLogFile`)으로 **실제로 쓰는** 경로를 보이고, 설정값을 쓰지 않았으면 그 이유를 말한다.
  const memoryLog = memoryLogFile(workspaceRoot, settings.memory.longTerm.path);
  const central = memoryLog.file;
  const relative = memoryLog.relative;
  const exists = await readFile(central, "utf8").then(() => true, () => false);
  const legacy = await readFile(path.join(workspaceRoot, ...memoryLog.segments), "utf8").then(() => true, () => false);
  const where = `${displayDataPath(central)} (${exists ? "exists" : "created on the next run"})`;
  const rejected = memoryLog.rejected
    ? ` — the memory.longTerm.path setting is not used because ${memoryLogRejectionText(memoryLog.rejected, "en")}; using ${relative}`
    : "";
  return legacy ? `memory log: ${where}${rejected} — the old ${relative} in this workspace is no longer updated` : `memory log: ${where}${rejected}`;
}

/** 이 작업공간의 앱 데이터(상태 · 되돌리기 · 실행 로그 · 첨부)가 어디에 있는가 (1.8.0). */
export function dataFolderLine(workspaceRoot: string): string {
  return `data folder: ${displayDataPath(workspaceDataDir(workspaceRoot))} — nothing is written into the workspace`;
}

/**
 * 데이터 경로 설정의 경고 — 무시된 `CONNECT_CODE_DATA_DIR` · 모르는 홈 (4차 QA Q4-06). 실행 시작 알림과 같은 문구(`dataPathWarningNotices`)다.
 * 없으면 빈 목록. 판별 실패는 "모른다" 로 접는다(진단 한 줄이 진단 전체를 실패시키지 않게).
 */
export function dataFolderWarningLines(workspaceRoot: string): string[] {
  try {
    const resolution = resolveWorkspaceData(workspaceRoot);
    return dataPathWarningNotices(resolution.warnings, resolution.dataRoot).map((item) => `data folder warning: ${item.message.en}`);
  } catch {
    return [];
  }
}

/**
 * 두 줄을 한 번에. 호스트마다 순서를 다시 정하지 않게 하려는 것이다.
 *
 * 이 함수가 있는 이유가 이 모듈의 존재 이유와 같다 — 한 호스트만 한 줄을 빠뜨리는 일이
 * 다시 생기지 않게 한다.
 */
export async function workspaceFootprintLines(workspaceRoot: string, settings: ConnectSettings): Promise<string[]> {
  const memoryLogPath = settings.memory.enabled && settings.memory.longTerm.enabled
    ? resolveMemoryLogSetting(settings.memory.longTerm.path).relative // 검토 L8: 설정값 원문이 아니라 판정한 상대 경로
    : undefined;
  return [
    dataFolderLine(workspaceRoot),
    ...dataFolderWarningLines(workspaceRoot),
    await managedGitignoreLine(workspaceRoot, memoryLogPath),
    await memoryLogLine(workspaceRoot, settings),
    ...(await conversationFolderLines(workspaceRoot, settings)),
  ];
}

/**
 * 대화 폴더가 휘발성 자리면 그 사실(통합 검토 — VS Code 는 창마다 한 번만 알리고, 그 뒤로는 doctor · `/storage` 가 보인다). 아니면 빈 목록.
 * 읽기 판정만 한다(폴더를 만들지 않는다). 판별 실패는 "모른다" 로 접는다.
 */
export async function conversationFolderLines(workspaceRoot: string, settings: ConnectSettings): Promise<string[]> {
  try {
    const status = await new FileSessionStore(settings.sessions?.path, workspaceRoot).volatileLocationStatus();
    return status ? [`conversation folder: ${displayDataPath(path.dirname(status.path))} — ${status.message.en}`] : [];
  } catch {
    return [];
  }
}
