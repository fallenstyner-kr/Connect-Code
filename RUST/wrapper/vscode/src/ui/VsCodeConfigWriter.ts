import * as vscode from "vscode";
import { resolveConfigWriteScope, workspacePinnedNotice, workspaceWriteIgnored, type ConfigWriteScope } from "./ConfigWriteScope.js";

type ConfigurationScope = boolean | vscode.ConfigurationTarget;

/**
 * Plan 128 (M-01): pick the scope a write must target so it actually takes effect. Callers pass no
 * target at all (none of them ever did), and the old default of ConfigurationTarget.Global meant any
 * key the workspace also defined could never be changed from the UI — VS Code resolves
 * workspaceFolder > workspace > user, so the write went to a shadowed scope and nothing moved.
 * `inspect` is wrapped because it throws for a section the host does not know.
 */
function autoWriteTarget(
  config: ReturnType<typeof vscode.workspace.getConfiguration>,
  key: string,
  value: unknown,
): vscode.ConfigurationTarget {
  let scope: ConfigWriteScope = "global";
  try {
    // 2026-10-28 리뷰 M2 · R1: 값과 무관하게 버리는 키만 사용자 설정으로 (`resolveConfigWriteScope` 머리말).
    scope = resolveConfigWriteScope(config.inspect(key), { key, value, userValueOf: (name) => userValue(config, name) });
  } catch {
    // Unknown key or a host without inspect(): user settings is the pre-Plan-128 behavior.
  }
  if (scope === "workspaceFolder") return vscode.ConfigurationTarget.WorkspaceFolder;
  if (scope === "workspace") return vscode.ConfigurationTarget.Workspace;
  return vscode.ConfigurationTarget.Global;
}

function writesWorkspaceLayer(target: ConfigurationScope): boolean {
  return target === vscode.ConfigurationTarget.Workspace || target === vscode.ConfigurationTarget.WorkspaceFolder || target === false;
}

/** 사용자(전역) 층의 값. `inspect` 가 던지는 호스트에서는 모른다고 읽는다. */
function userValue(config: ReturnType<typeof vscode.workspace.getConfiguration>, key: string): unknown {
  try {
    return config.inspect(key)?.globalValue;
  } catch {
    return undefined;
  }
}

const OPEN_SETTINGS_JSON = "Open settings.json";
const OPEN_SETTINGS_UI = "Open Connect Code Settings";
const SAVE_WORKSPACE_SETTINGS = "Save to Workspace Settings";

export async function updateConnectCodeConfig(
  key: string,
  value: unknown,
  target?: ConfigurationScope,
): Promise<boolean> {
  return updateVsCodeConfig(vscode.workspace.getConfiguration("connectCode"), key, value, target);
}

/**
 * Plan 128 (M-01): `target` is now optional and defaults to the scope that currently supplies the
 * effective value (see autoWriteTarget), instead of always ConfigurationTarget.Global. An explicit
 * target still wins, so a caller that means "user settings" can say so.
 */
export async function updateVsCodeConfig(
  config: ReturnType<typeof vscode.workspace.getConfiguration>,
  key: string,
  value: unknown,
  target?: ConfigurationScope,
): Promise<boolean> {
  const writeTarget: ConfigurationScope = target ?? autoWriteTarget(config, key, value);
  // 리뷰 R1: 작업공간 층에 쓸 값이 가드에 버려질 것이면 쓰지 않고 알린다 — 써 봐야 효과가 없고, 저장소가 고정한 엄격한 값을
  // 다른(무시될) 값으로 바꿔 효력이 사용자 값으로 넘어가는 제3의 결과가 된다. 사용자 설정으로 돌리지도 않는다(다른 작업공간이 바뀐다).
  if (target === undefined && writesWorkspaceLayer(writeTarget) && workspaceWriteIgnored(key, value, (name) => userValue(config, name))) {
    void vscode.window.showWarningMessage(workspacePinnedNotice(key));
    return false;
  }
  // 작업공간으로 물러나 쓰는 길도 같은 판정을 받는다 — 거기 쓴 값이 무시될 키면 그 길을 내놓지 않는다.
  const workspaceFallback = canOfferWorkspaceFallback(writeTarget) && !workspaceWriteIgnored(key, value, (name) => userValue(config, name));
  try {
    await config.update(key, value, writeTarget);
    return true;
  } catch (error) {
    if (workspaceFallback && shouldAutoWorkspaceFallback(error)) {
      try {
        await config.update(key, value, vscode.ConfigurationTarget.Workspace);
        void vscode.window.showInformationMessage(`Connect Code saved "connectCode.${key}" to Workspace settings because User settings could not be written.`);
        return true;
      } catch {
        // Fall through to the interactive recovery prompt with the original, user-facing error.
      }
    }
    const fallback = await showConfigurationWriteError(key, error, workspaceFallback);
    if (fallback === "workspace") {
      try {
        await config.update(key, value, vscode.ConfigurationTarget.Workspace);
        void vscode.window.showInformationMessage(`Connect Code saved "connectCode.${key}" to this workspace's settings.`);
        return true;
      } catch (workspaceError) {
        await showConfigurationWriteError(key, workspaceError, false);
      }
    }
    return false;
  }
}

export function configurationWriteErrorMessage(key: string, error: unknown): string {
  const reason = error instanceof Error ? error.message : String(error);
  return [
    `Connect Code could not save setting "connectCode.${key}".`,
    configurationWriteAdvice(reason),
    `Reason: ${reason}`,
  ].join(" ");
}

function configurationWriteAdvice(reason: string): string {
  const normalized = reason.toLowerCase();
  if (reason.includes("\uC0AC\uC6A9\uC790 \uC124\uC815") || reason.includes("\uC624\uB958/\uACBD\uACE0")) {
    return "VS Code refused to write User settings. The usual cause is an invalid or warning-blocked User settings.json; open it, fix the reported diagnostics, then try again. You can also save this value to Workspace settings instead.";
  }
  if (
    normalized.includes("user settings") ||
    reason.includes("사용자 설정") ||
    reason.includes("오류/경고")
  ) {
    return "VS Code refused to write User settings. The usual cause is an invalid or warning-blocked User settings.json; open it, fix the reported diagnostics, then try again. You can also save this value to Workspace settings instead.";
  }
  if (reason.includes("\uAD8C\uD55C")) {
    return "VS Code could not write the settings file because it appears to be read-only or blocked by permissions. Check file permissions or save to Workspace settings instead.";
  }
  if (
    normalized.includes("eacces") ||
    normalized.includes("eperm") ||
    normalized.includes("permission denied") ||
    normalized.includes("read-only") ||
    reason.includes("권한")
  ) {
    return "VS Code could not write the settings file because it appears to be read-only or blocked by permissions. Check file permissions or save to Workspace settings instead.";
  }
  return "VS Code refused to write settings. Open settings.json, fix any JSON errors or warnings, then try again. You can also save this value to Workspace settings instead.";
}

function shouldAutoWorkspaceFallback(error: unknown): boolean {
  const reason = error instanceof Error ? error.message : String(error);
  const normalized = reason.toLowerCase();
  return (
    reason.includes("\uC0AC\uC6A9\uC790 \uC124\uC815") ||
    reason.includes("\uC624\uB958/\uACBD\uACE0") ||
    reason.includes("사용자 설정") ||
    reason.includes("오류/경고") ||
    normalized.includes("user settings") ||
    normalized.includes("eacces") ||
    normalized.includes("eperm") ||
    normalized.includes("permission denied") ||
    normalized.includes("read-only") ||
    reason.includes("\uAD8C\uD55C") ||
    reason.includes("권한")
  );
}

async function showConfigurationWriteError(
  key: string,
  error: unknown,
  offerWorkspaceFallback: boolean,
): Promise<"workspace" | undefined> {
  const items = offerWorkspaceFallback
    ? [SAVE_WORKSPACE_SETTINGS, OPEN_SETTINGS_JSON, OPEN_SETTINGS_UI]
    : [OPEN_SETTINGS_JSON, OPEN_SETTINGS_UI];
  const choice = await vscode.window.showErrorMessage(configurationWriteErrorMessage(key, error), ...items);
  if (choice === SAVE_WORKSPACE_SETTINGS) return "workspace";
  if (choice === OPEN_SETTINGS_JSON) {
    await vscode.commands.executeCommand("workbench.action.openSettingsJson").then(() => undefined, () => undefined);
  } else if (choice === OPEN_SETTINGS_UI) {
    await vscode.commands.executeCommand("workbench.action.openSettings", "connectCode").then(() => undefined, () => undefined);
  }
  return undefined;
}

function canOfferWorkspaceFallback(target: ConfigurationScope): boolean {
  return target === true || target === vscode.ConfigurationTarget.Global;
}
