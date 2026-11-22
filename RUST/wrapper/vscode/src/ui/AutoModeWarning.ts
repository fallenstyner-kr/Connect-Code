/**
 * AUTO 모드로 바꾸기 전에 보여 줄 경고 문구 — Plan 133 §4 D-4.
 *
 * `vscode` 를 import 하지 않는다. Plan 128 이 `ConfigWriteScope.ts` 를 분리한 것과 같은
 * 이유다 — 이 글은 사용자가 되돌릴 수 없는 결정을 내리기 전에 읽는 **유일한** 설명이므로
 * 단위 테스트로 고정할 수 있어야 하고, `vscode` 를 끌고 오면 그럴 수 없다.
 *
 * 문구는 겁을 주려는 것이 아니라 **사실을 빠짐없이 적는 것**이 목적이다. AUTO 가 실제로
 * 여는 것(파괴적 셸 명령·네트워크 요청·`.git`/비밀 파일 쓰기·워크스페이스 밖 명령)과,
 * 열지 않는 것(`/undo` 로 되돌릴 수 없는 것이 무엇인지)을 모두 말한다.
 */

import type { UiLanguage } from "./quickpicks/locale.js";

export interface AutoModeWarning {
  /** modal 대화상자의 본문. */
  message: string;
  /** modal 대화상자의 detail — VS Code 는 이것을 본문 아래 작은 글씨로 보여 준다. */
  detail: string;
  /** 확인 버튼 라벨. 이 라벨을 그대로 돌려받아야 확인으로 친다. */
  confirmLabel: string;
}

/**
 * @param readOnly `permissions.defaultMode` 가 `readOnly` 인가.
 *   그렇다면 AUTO 로 바꿔도 도구는 계속 차단된다(`PermissionPolicy` 의 AUTO 분기가 readOnly 를
 *   넘지 않는다). 그 사실을 **맨 앞에** 말한다 — 켜 놓고 왜 안 되는지 찾게 두지 않는다.
 */
export function autoModeWarning(ui: UiLanguage, readOnly: boolean): AutoModeWarning {
  const ko = ui === "ko";

  const readOnlyNote = readOnly
    ? (ko
      ? "지금 권한 모드가 readOnly 라서 AUTO 로 바꿔도 파일 쓰기와 명령 실행은 계속 차단됩니다. AUTO 를 실제로 쓰려면 permissions.defaultMode 를 workspaceWrite 로 바꿔야 합니다.\n\n"
      : "Your permission mode is readOnly, so file writes and command execution stay blocked even in AUTO. Set permissions.defaultMode to workspaceWrite for AUTO to take effect.\n\n")
    : "";

  const message = readOnlyNote + (ko
    ? "AUTO 모드로 바꿉니다. 에이전트가 확인을 묻지 않고 모든 작업을 실행합니다."
    : "Switch to AUTO mode? The agent will perform every action without asking you first.");

  const detail = ko
    ? [
      "AUTO 모드에서는 다음을 확인 없이 실행합니다.",
      "• 파일 생성·수정·삭제",
      "• 셸 명령 — 파일을 지우는 명령을 포함합니다",
      "• 네트워크 요청 (web_fetch / web_search)",
      "• .git/ · .env · 개인키 파일 쓰기",
      "• 작업공간 바깥에서의 명령 실행",
      "",
      "파일 변경은 /undo 로 되돌릴 수 있지만, 이미 실행된 명령과 네트워크 요청은 되돌릴 수 없습니다.",
      "신뢰하는 작업공간에서만 사용하세요.",
      "",
      "설정에서 금지한 도구(toolAccess.disabledTools), /guard 로 얼린 경로, /careful 은 AUTO 에서도 그대로 적용됩니다.",
      "언제든 모드를 바꾸면 원래 확인 절차로 돌아옵니다.",
    ].join("\n")
    : [
      "In AUTO mode the agent runs the following without confirmation:",
      "• Creating, modifying, and deleting files",
      "• Shell commands — including commands that delete files",
      "• Network requests (web_fetch / web_search)",
      "• Writes to .git/, .env, and private key files",
      "• Commands that run outside the workspace",
      "",
      "File changes are revertible with /undo, but commands and network requests that already ran are not.",
      "Use this only in a workspace you trust.",
      "",
      "Tools you disabled (toolAccess.disabledTools), paths frozen with /guard, and /careful still apply in AUTO.",
      "Switching to any other mode restores the normal confirmation prompts.",
    ].join("\n");

  return {
    message,
    detail,
    confirmLabel: ko ? "AUTO 모드로 전환" : "Switch to AUTO",
  };
}
