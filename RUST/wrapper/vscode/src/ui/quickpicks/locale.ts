// Log contract: preset reads add no logging or persistence; existing host operation contracts remain.
import { Settings, type SettingsSource } from "../../config/Settings.js";

export type UiLanguage = "ko" | "en";

export function currentUiLanguage(source?: SettingsSource): UiLanguage {
  const lang = Settings.loadInstallation(source).language;
  if (lang === "ko") return "ko";
  if (lang === "en") return "en";
  // "auto" → use VS Code display language
  const vscLang = typeof process !== "undefined" ? (process.env.VSCODE_NLS_CONFIG ? (() => {
    try { return JSON.parse(process.env.VSCODE_NLS_CONFIG!).locale as string; } catch { return "en"; }
  })() : "en") : "en";
  return vscLang.startsWith("ko") ? "ko" : "en";
}

export function t(ui: UiLanguage, en: string, ko: string): string {
  return ui === "ko" ? ko : en;
}

export function enabledText(ui: UiLanguage, enabled: boolean): string {
  return enabled ? t(ui, "enabled", "활성화") : t(ui, "disabled", "비활성화");
}
