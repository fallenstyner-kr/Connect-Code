import type { ConnectSettings } from "../config/schema.js";

export type OptionalUiFeatureState = "disabled" | "ui_only" | "input_only" | "degraded" | "enabled";
export type OptionalUiFeatureId = "voice" | "vimMode" | "imagePaste";

export interface OptionalUiFeatureEntry {
  id: OptionalUiFeatureId;
  enabled: boolean;
  state: OptionalUiFeatureState;
  message: string;
}

export interface OptionalUiFeatureStatus {
  voice: OptionalUiFeatureEntry;
  vimMode: OptionalUiFeatureEntry;
  imagePaste: OptionalUiFeatureEntry;
}

export function optionalUiFeatureStatus(settings: ConnectSettings): OptionalUiFeatureStatus {
  return {
    voice: settings.optional.voice.enabled
      ? {
          id: "voice",
          enabled: true,
          state: "ui_only",
          message: "Voice input must be transcribed by the host UI and reaches the shared runtime as plain text.",
        }
      : disabledEntry("voice"),
    vimMode: settings.optional.vimMode.enabled
      ? {
          id: "vimMode",
          enabled: true,
          state: "input_only",
          message: "Vim mode affects editor/input handling only; runtime messages remain plain text.",
        }
      : disabledEntry("vimMode"),
    imagePaste: settings.optional.imagePaste.enabled
      ? {
          id: "imagePaste",
          enabled: true,
          state: "enabled",
          message: "Pasted images are saved in the app's data folder (not the workspace) as connect-data:attachments/…, sent to the provider as image content blocks when the active profile allows it (visionInput), and always named by path in the prompt so the model can re-read them with read_media_file.",
        }
      : disabledEntry("imagePaste"),
  };
}

export function optionalUiFeatureStatusLines(settings: ConnectSettings): string[] {
  const status = optionalUiFeatureStatus(settings);
  return [formatLine(status.voice), formatLine(status.vimMode), formatLine(status.imagePaste)];
}

export function optionalUiFeatureStatusText(settings: ConnectSettings): string {
  return optionalUiFeatureStatusLines(settings).join("\n");
}

function disabledEntry(id: OptionalUiFeatureId): OptionalUiFeatureEntry {
  return {
    id,
    enabled: false,
    state: "disabled",
    message: "Text chat continues normally.",
  };
}

function formatLine(entry: OptionalUiFeatureEntry): string {
  return `${entry.id}: ${entry.state} - ${entry.message}`;
}
