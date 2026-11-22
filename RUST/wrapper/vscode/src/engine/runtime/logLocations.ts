/**
 * Where each feature's log files live.
 *
 * Plan 65 (RB-1) put every log-bearing store under one root, but "under one
 * root" is only useful if you can find out *where* that root resolved to. It
 * moves: `CONNECT_CODE_LOG_DIR` overrides it for sub-agent workers, and the
 * pre-Plan-65 evidence ledger still lives somewhere else entirely. Asking a
 * user to reconstruct that from documentation is asking them to guess.
 *
 * This module answers the question once, from the same resolver the writers
 * use, so the paths shown in diagnostics cannot drift from the paths written
 * to. It reports directories rather than files because the interesting
 * question is "which folder do I open", and the file names inside are
 * day-rotated.
 *
 * MUST NOT import vscode, electron, or DOM APIs — the desktop host adds its
 * own entries (the app's rotating logs) to what this returns.
 */

import path from "node:path";
import { resolveLogsDir } from "./ExecutionLogStore.js";

export interface LogLocation {
  /** Stable identifier; the UI keys rows on this, not on the label. */
  id: string;
  /** Which feature writes here, in the user's terms. */
  feature: string;
  /** Absolute directory path. */
  directory: string;
  /** What is in there, and what rotates it. */
  detail: string;
}

/**
 * Every log directory the core writes to for one workspace.
 *
 * Directories are returned whether or not they exist yet — "this is where it
 * would be" is the answer when nothing has been written, and it is a more
 * useful answer than an empty list. Callers that want existence should stat
 * them; that is an I/O decision belonging to the host, not to this resolver.
 */
export function coreLogLocations(workspaceRoot: string): LogLocation[] {
  const logs = resolveLogsDir(workspaceRoot);
  return [
    {
      id: "execution",
      feature: "실행 로그",
      directory: logs,
      detail: "런·도구 호출·권한 결정을 일자별 JSONL로 기록합니다 (exec-YYYY-MM-DD.jsonl). 16 MiB마다 .001 segment로 회전하고, logging.execution.maxTotalMiB가 총량을 제한합니다.",
    },
    {
      id: "agents",
      feature: "서브에이전트 로그",
      directory: path.join(logs, "agents"),
      detail: "delegate_task로 띄운 워커가 taskId별 하위 폴더에 자기 실행 로그를 남깁니다. 크기 상한이 아니라 logging.execution.retentionDays가 정리합니다 — 실행 중인 워커의 파일을 크기 때문에 지우는 것은 안전하지 않습니다.",
    },
    {
      id: "evidence",
      feature: "워크플로 증거",
      directory: path.join(logs, "evidence"),
      detail: "workflowId별 증거 원장(ledger)입니다. 실행 로그 보존·용량 정책의 대상이 아니며 워크플로가 스스로 관리합니다.",
    },
  ];
}

/*
 * The pre-Plan-65 evidence path (`.connect-code/omc/evidence`) used to be listed
 * here as "워크플로 증거 (구버전)". It was removed: nothing writes there, the
 * row was almost always "아직 만들어지지 않음", and a permanent line describing
 * a path the product no longer uses is noise in a screen people open when
 * something is already wrong. Readers of old ledgers are unaffected — this
 * module only reports locations, it never routed any read.
 */
