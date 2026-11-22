// Log contract: settings reads add no logs or persistence; existing operation contracts remain.
import * as vscode from "vscode";
import { activeProfile, type ServerProfile } from "../../config/schema.js";
import { Settings } from "../../config/Settings.js";
import { guardWorkspaceEscalation } from "../../config/workspaceGuardedConfiguration.js";
import { ProviderFactory } from "../../providers/ProviderFactory.js";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import { currentUiLanguage, t } from "./locale.js";
import { updateVsCodeConfig } from "../VsCodeConfigWriter.js";

export async function pickModel(secrets: ApiKeyStore): Promise<string | undefined> {
  const settings = Settings.loadInstallation(guardWorkspaceEscalation(vscode.workspace.getConfiguration("connectCode")));
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  const profile = activeProfile(settings);

  let models: string[] = [];
  try {
    const provider = await ProviderFactory.create(settings, secrets);
    models = await provider.listModels();
  } catch (error) {
    const msg = error instanceof Error ? error.message : String(error);
    vscode.window.showWarningMessage(t(ui, `Could not list models: ${msg}`, `모델 목록을 불러올 수 없습니다: ${msg}`));
  }

  if (models.length === 0) {
    const typed = await vscode.window.showInputBox({
      prompt: t(ui, `Model ID for profile "${profile.label}"`, `"${profile.label}" 프로필의 모델 ID`),
      value: profile.model,
      ignoreFocusOut: true
    });
    if (typed?.trim()) {
      await saveModel(profile, typed.trim());
      return typed.trim();
    }
    return undefined;
  }

  const selected = models.includes(profile.model) ? profile.model : models[0];
  const pick = await vscode.window.showQuickPick(
    models.map((id) => ({ label: id, picked: id === selected })),
    { placeHolder: t(ui, `Select model for "${profile.label}"`, `"${profile.label}" 프로필 모델 선택`) }
  );
  if (!pick) return undefined;

  await saveModel(profile, pick.label);
  return pick.label;
}

async function saveModel(profile: ServerProfile, model: string): Promise<void> {
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  const cfg = vscode.workspace.getConfiguration("connectCode");
  const profiles = Settings.loadInstallation(guardWorkspaceEscalation(cfg)).profiles;
  const updated = profiles.map((p) => p.id === profile.id ? { ...p, model } : p);
  if (!await updateVsCodeConfig(cfg, "profiles", updated)) return;
  vscode.window.showInformationMessage(
    t(ui, `Model set to "${model}" for profile "${profile.label}".`, `"${profile.label}" 프로필 모델을 "${model}"(으)로 설정했습니다.`)
  );
}
