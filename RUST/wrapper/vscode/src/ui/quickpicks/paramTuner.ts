// Log contract: preset reads add no logging or persistence; existing host operation contracts remain.
import * as vscode from "vscode";
import { Settings } from "../../config/Settings.js";
import { currentUiLanguage, t } from "./locale.js";
import { updateConnectCodeConfig } from "../VsCodeConfigWriter.js";

export async function tuneParams(): Promise<void> {
  const settings = Settings.loadInstallation(vscode.workspace.getConfiguration("connectCode"));
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  const gen = settings.generation;

  const pick = await vscode.window.showQuickPick([
    { label: `Temperature  (${gen.temperature})`, key: "generation.temperature" as const, min: 0, max: 2 },
    { label: `Top P        (${gen.topP})`,         key: "generation.topP" as const,         min: 0, max: 1 },
    { label: `Top K        (${gen.topK})`,         key: "generation.topK" as const,         min: 1, max: 200 }
  ], { placeHolder: t(ui, "Choose a parameter to tune", "조정할 파라미터 선택") });

  if (!pick) return;

  const current = pick.key === "generation.temperature" ? gen.temperature
    : pick.key === "generation.topP" ? gen.topP
    : gen.topK;

  const value = await vscode.window.showInputBox({
    prompt: t(ui, `${pick.key} (${pick.min} – ${pick.max})`, `${pick.key} 값 (${pick.min}–${pick.max})`),
    value: String(current),
    ignoreFocusOut: true,
    validateInput: (input) => {
      const n = Number(input);
      if (!Number.isFinite(n)) return t(ui, "Enter a number.", "숫자를 입력하세요.");
      if (n < pick.min || n > pick.max) return t(ui, `Must be ${pick.min}–${pick.max}.`, `${pick.min}–${pick.max} 사이여야 합니다.`);
      return undefined;
    }
  });

  if (value !== undefined) {
    await updateConnectCodeConfig(pick.key, Number(value));
  }
}
