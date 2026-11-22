// Log contract: preset reads add no logging or persistence; existing host operation contracts remain.
import * as vscode from "vscode";
import type { SidebarChatProvider } from "../SidebarChatProvider.js";
import { hostLanguage } from "../hostLanguage.js";
import { webviewI18nBundle } from "../../i18n/index.js";
import { Settings } from "../../config/Settings.js";

/**
 * 선택한 코드를 채팅으로 보낸다.
 *
 * 예전에는 두 갈래가 **완전한 무반응**이었다 (10회차 R10-7): 편집기가 없거나 선택이
 * 비어 있으면 `return` 한 줄로 끝났고, 메시지도 채팅 열림도 상태 표시줄 변화도 없었다.
 * 명령 팔레트에서 명령을 골랐는데 아무 일도 일어나지 않으면 사용자는 "이 확장이 고장
 * 났다"고 읽는다 — 실제로 그렇게 보였다(편집기 없이 실행 후 2.5초 관찰, 화면 변화 0).
 *
 * 문구는 하드코딩하지 않는다. 그것이 R10-8이 지적한 바로 그 형태이고, 아래 프롬프트를
 * 고치는 것과 같은 이유로 사전을 통과시킨다.
 */
export function explainSelection(provider: SidebarChatProvider): void {
  const language = hostLanguage(Settings.loadInstallation(vscode.workspace.getConfiguration("connectCode")).language);
  const t = webviewI18nBundle(language);

  const editor = vscode.window.activeTextEditor;
  if (!editor) {
    void vscode.window.showWarningMessage(t["command.explain.noEditor"]!);
    return;
  }
  const selection = editor.document.getText(editor.selection);
  if (!selection.trim()) {
    void vscode.window.showWarningMessage(t["command.explain.noSelection"]!);
    return;
  }
  const lang = editor.document.languageId;
  const fence = lang ? `\`\`\`${lang}` : "```";
  /*
   * 주입하는 지시도 화면 언어를 따른다 (10회차 R10-8).
   *
   * 예전에는 `이 코드를 분석하고 설명해줘:`가 한국어로 박혀 있었다. 영어 UI로 쓰는
   * 사용자가 자기가 보낸 적 없는 한국어 지시와 함께 자기 코드가 모델로 실려 가는 것을
   * 봤다 — R9-7(한국어 화면 속 영어 문장)의 정확한 거울상이다.
   */
  provider.sendPromptFromExtension(`${t["command.explain.prompt"]}\n\n${fence}\n${selection}\n\`\`\``);
}
