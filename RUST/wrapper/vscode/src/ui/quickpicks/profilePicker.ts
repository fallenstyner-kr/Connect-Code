// Log contract: settings reads add no logs or persistence; existing operation contracts remain.
import * as vscode from "vscode";
import type { ApiKeyStore } from "../../config/SecretStore.js";
import { normalizeBaseUrl, normalizeEngine, type EngineId, type ServerProfile } from "../../config/schema.js";
import { Settings } from "../../config/Settings.js";
import { guardWorkspaceEscalation } from "../../config/workspaceGuardedConfiguration.js";
import { currentUiLanguage, t } from "./locale.js";
import { updateConnectCodeConfig, updateVsCodeConfig } from "../VsCodeConfigWriter.js";

// ─── Select active profile ───────────────────────────────────────────────────

export async function selectProfile(): Promise<ServerProfile | undefined> {
  const settings = loadVsCodeSettings();
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  const pick = await vscode.window.showQuickPick(
    settings.profiles.map((profile) => ({
      label: profile.label,
      description: `${profile.engine} · ${profile.baseUrl}`,
      detail: profile.model ? `model: ${profile.model}` : t(ui, "No model set", "모델 미설정"),
      picked: profile.id === settings.activeProfileId,
      profile
    })),
    { placeHolder: t(ui, "Select active profile", "활성 프로필 선택") }
  );
  if (!pick) return undefined;
  if (!await updateConnectCodeConfig("activeProfileId", pick.profile.id)) return undefined;
  vscode.window.showInformationMessage(
    t(ui, `Active profile: ${pick.profile.label}`, `활성 프로필: ${pick.profile.label}`)
  );
  return pick.profile;
}

// ─── Add new profile ─────────────────────────────────────────────────────────

export async function addProfile(secrets?: ApiKeyStore): Promise<ServerProfile | undefined> {
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));

  const enginePick = await vscode.window.showQuickPick([
    { label: "openai-compat", description: t(ui, "OpenAI-compatible /v1 endpoint (Ollama, LM Studio, OpenRouter, etc.)", "OpenAI 호환 /v1 엔드포인트"), engine: "openai-compat" as EngineId },
    { label: "anthropic",     description: t(ui, "Anthropic Messages API", "Anthropic Messages API"), engine: "anthropic" as EngineId }
  ], { placeHolder: t(ui, "Select protocol engine", "프로토콜 엔진 선택") });
  if (!enginePick) return undefined;

  const defaultUrl = enginePick.engine === "anthropic" ? "https://api.anthropic.com" : "http://127.0.0.1:8000/v1";
  const label = await vscode.window.showInputBox({
    prompt: t(ui, "Profile name", "프로필 이름"),
    value: enginePick.engine === "anthropic" ? "Anthropic" : "Local Ollama",
    ignoreFocusOut: true
  });
  if (!label?.trim()) return undefined;

  const baseUrl = await vscode.window.showInputBox({
    prompt: t(ui, "Base URL", "기본 URL"),
    value: defaultUrl,
    ignoreFocusOut: true,
    validateInput: (v) => validateUrl(v, ui)
  });
  if (!baseUrl?.trim()) return undefined;

  const model = await vscode.window.showInputBox({
    prompt: t(ui, "Default model ID (leave blank to pick later)", "기본 모델 ID (나중에 선택하려면 빈칸)"),
    value: enginePick.engine === "anthropic" ? "claude-sonnet-4-6" : "",
    ignoreFocusOut: true
  });

  const profile: ServerProfile = {
    id: makeId(label.trim()),
    label: label.trim(),
    engine: normalizeEngine(enginePick.engine),
    baseUrl: normalizeBaseUrl(baseUrl.trim()),
    model: model?.trim() ?? ""
  };

  if (secrets && (enginePick.engine === "anthropic" || enginePick.engine === "openai-compat")) {
    const key = await vscode.window.showInputBox({
      prompt: t(ui, `API key for ${label} (leave blank to skip)`, `${label} API 키 (건너뛰려면 빈칸)`),
      password: true,
      ignoreFocusOut: true
    });
    if (key?.trim()) {
      const ref = profile.apiKeyRef ?? `connectCode.${profile.engine}.${profile.id}.apiKey`;
      await secrets.setApiKey(ref, key.trim());
      profile.apiKeyRef = ref;
    }
  }

  const cfg = vscode.workspace.getConfiguration("connectCode");
  const existing = loadVsCodeSettings().profiles;
  if (!await updateVsCodeConfig(cfg, "profiles", [...existing.filter((p) => p.id !== profile.id), profile])) return undefined;
  if (!await updateVsCodeConfig(cfg, "activeProfileId", profile.id)) return undefined;

  vscode.window.showInformationMessage(
    t(ui, `Profile "${profile.label}" added and activated.`, `"${profile.label}" 프로필이 추가되고 활성화됐습니다.`)
  );
  return profile;
}

// ─── Edit a profile ─────────────────────────────────────────────────────────

export async function editProfile(secrets?: ApiKeyStore): Promise<ServerProfile | undefined> {
  const settings = loadVsCodeSettings();
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  const pick = await vscode.window.showQuickPick(
    settings.profiles.map((p) => ({ label: p.label, description: `${p.engine} · ${p.baseUrl}`, detail: p.model ? `model: ${p.model}` : undefined, profile: p })),
    { placeHolder: t(ui, "Select profile to edit", "수정할 프로필 선택") }
  );
  if (!pick) return undefined;

  const original = pick.profile;
  const label = await vscode.window.showInputBox({
    prompt: t(ui, "Profile name", "프로필 이름"),
    value: original.label,
    ignoreFocusOut: true
  });
  if (!label?.trim()) return undefined;

  const baseUrl = await vscode.window.showInputBox({
    prompt: t(ui, "Base URL", "기본 URL"),
    value: original.baseUrl || (original.engine === "anthropic" ? "https://api.anthropic.com" : "http://127.0.0.1:8000/v1"),
    ignoreFocusOut: true,
    validateInput: (v) => validateUrl(v, ui)
  });
  if (!baseUrl?.trim()) return undefined;

  const model = await vscode.window.showInputBox({
    prompt: t(ui, "Default model ID", "기본 모델 ID"),
    value: original.model,
    ignoreFocusOut: true
  });
  if (model === undefined) return undefined;

  const updated: ServerProfile = {
    ...original,
    label: label.trim(),
    baseUrl: normalizeBaseUrl(baseUrl.trim()),
    model: model.trim()
  };

  if (secrets) {
    const key = await vscode.window.showInputBox({
      prompt: t(ui, `New API key for ${updated.label} (leave blank to keep current)`, `${updated.label} 새 API 키 (현재 값 유지하려면 빈칸)`),
      password: true,
      ignoreFocusOut: true
    });
    if (key?.trim()) {
      const ref = updated.apiKeyRef ?? `connectCode.${updated.engine}.${updated.id}.apiKey`;
      await secrets.setApiKey(ref, key.trim());
      updated.apiKeyRef = ref;
    }
  }

  const cfg = vscode.workspace.getConfiguration("connectCode");
  const profiles = loadVsCodeSettings().profiles.map((p) => p.id === updated.id ? updated : p);
  if (!await updateVsCodeConfig(cfg, "profiles", profiles)) return undefined;
  vscode.window.showInformationMessage(
    t(ui, `Profile "${updated.label}" updated.`, `"${updated.label}" 프로필이 수정됐습니다.`)
  );
  return updated;
}

// ─── Remove a profile ────────────────────────────────────────────────────────

export async function removeProfile(): Promise<void> {
  const settings = loadVsCodeSettings();
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  if (settings.profiles.length <= 1) {
    vscode.window.showInformationMessage(t(ui, "Keep at least one profile.", "프로필은 최소 1개 이상 유지해야 합니다."));
    return;
  }
  const pick = await vscode.window.showQuickPick(
    settings.profiles.map((p) => ({ label: p.label, description: `${p.engine} · ${p.baseUrl}`, profile: p })),
    { placeHolder: t(ui, "Select profile to remove", "삭제할 프로필 선택") }
  );
  if (!pick) return;
  const cfg = vscode.workspace.getConfiguration("connectCode");
  const updated = settings.profiles.filter((p) => p.id !== pick.profile.id);
  if (!await updateVsCodeConfig(cfg, "profiles", updated)) return;
  if (settings.activeProfileId === pick.profile.id) {
    if (!await updateVsCodeConfig(cfg, "activeProfileId", updated[0]?.id ?? "")) return;
  }
  vscode.window.showInformationMessage(
    t(ui, `Profile "${pick.profile.label}" removed.`, `"${pick.profile.label}" 프로필이 삭제됐습니다.`)
  );
}

// ─── Manage profiles (loop menu) ─────────────────────────────────────────────

export async function manageProfiles(secrets?: ApiKeyStore): Promise<void> {
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  while (true) {
    const settings = loadVsCodeSettings();
    const active = settings.profiles.find((p) => p.id === settings.activeProfileId);
    const pick = await vscode.window.showQuickPick([
      {
        label: t(ui, "$(check) Select active profile", "$(check) 활성 프로필 선택"),
        description: active ? `${active.label} · ${active.engine}` : t(ui, "None", "없음"),
        action: "select"
      },
      {
        label: t(ui, "$(add) Add profile", "$(add) 프로필 추가"),
        description: t(ui, "Register a new openai-compat or anthropic profile", "새 openai-compat 또는 anthropic 프로필 등록"),
        action: "add"
      },
      {
        label: t(ui, "$(edit) Edit profile", "$(edit) 프로필 수정"),
        description: t(ui, "Update endpoint, model, label, or API key", "엔드포인트, 모델, 이름, API 키 수정"),
        action: "edit"
      },
      {
        label: t(ui, "$(trash) Remove profile", "$(trash) 프로필 삭제"),
        description: t(ui, "Delete a saved profile", "저장된 프로필 삭제"),
        action: "remove"
      }
    ], { placeHolder: t(ui, "Connect Code profile management", "Connect Code 프로필 관리") });

    if (!pick) return;
    if (pick.action === "select") { await selectProfile(); return; }
    if (pick.action === "add")    { await addProfile(secrets); }
    if (pick.action === "edit")   { await editProfile(secrets); }
    if (pick.action === "remove") { await removeProfile(); }
  }
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

function makeId(label: string): string {
  const slug = label.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
  return `${slug || "profile"}-${Date.now().toString(36)}`;
}

function validateUrl(value: string, ui: ReturnType<typeof currentUiLanguage>): string | undefined {
  try {
    const url = new URL(value);
    if (url.protocol !== "http:" && url.protocol !== "https:") {
      return t(ui, "Use http:// or https://", "http:// 또는 https://를 사용하세요.");
    }
    return undefined;
  } catch {
    return t(ui, "Enter a valid URL.", "올바른 URL을 입력하세요.");
  }
}

function loadVsCodeSettings() {
  return Settings.loadInstallation(guardWorkspaceEscalation(vscode.workspace.getConfiguration("connectCode")));
}
