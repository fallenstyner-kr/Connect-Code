// Log contract: settings reads add no logs or persistence; existing operation contracts remain.
import * as vscode from "vscode";
import { integrationCapabilities, integrationRoadmapMarkdown } from "../../integrations/IntegrationRoadmap.js";
import { currentUiLanguage, t } from "./locale.js";

export async function showIntegrationRoadmap(): Promise<void> {
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  const pick = await vscode.window.showQuickPick(
    integrationCapabilities().map((cap) => ({
      label: cap.label,
      description: `${cap.status.toUpperCase()} / ${cap.phase.toUpperCase()}`,
      detail: cap.summary,
      cap
    })),
    { placeHolder: t(ui, "CONNECT Code integration status", "CONNECT Code 통합 기능 상태") }
  );

  if (!pick) return;

  const doc = await vscode.workspace.openTextDocument({
    language: "markdown",
    content: [
      "# CONNECT Code Integration Roadmap",
      "",
      integrationRoadmapMarkdown()
    ].join("\n")
  });
  await vscode.window.showTextDocument(doc, { preview: true });
}
