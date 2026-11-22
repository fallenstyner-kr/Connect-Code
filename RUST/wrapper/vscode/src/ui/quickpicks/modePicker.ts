// Log contract: settings reads add no logs or persistence; existing operation contracts remain.
import * as vscode from "vscode";
import type { OperationMode } from "../../config/schema.js";
import { currentUiLanguage, t } from "./locale.js";

export async function pickMode(current: OperationMode): Promise<OperationMode | undefined> {
  const ui = currentUiLanguage(vscode.workspace.getConfiguration("connectCode"));
  const pick = await vscode.window.showQuickPick([
    {
      label: "PLAN",
      description: t(ui, "Analyze and write plans with read-only tools.", "읽기 전용 도구로 분석하고 계획을 작성합니다."),
      mode: "plan" as const
    },
    {
      label: "EDIT",
      description: t(ui, "Modify files and run approved commands.", "파일을 수정하고 승인된 명령을 실행합니다."),
      mode: "edit" as const
    },
    {
      label: "MULTI-EDIT",
      description: t(ui, "Orchestrate parallel sub-agents for multi-scope edits.", "멀티 에이전트를 병렬 오케스트레이션하여 다중 영역을 동시에 편집합니다."),
      mode: "multi-edit" as const
    },
    {
      label: "RUN",
      description: t(ui, "Execute approved work and validation steps.", "승인된 작업과 검증 단계를 실행합니다."),
      mode: "run" as const
    },
    {
      // 경고 기호는 목록에서 이 항목만 다르게 보이게 한다. 고르면 modal 확인이 뜨지만,
      // 그 전에 무엇을 고르는지 알아볼 수 있어야 한다 (Plan 133).
      label: "$(warning) AUTO",
      description: t(ui, "Full autonomy: every action runs without asking. Confirmation required.", "전권 자율: 모든 작업을 묻지 않고 실행합니다. 전환 시 확인이 필요합니다."),
      mode: "auto" as const
    }
  ], { placeHolder: t(ui, `Current mode: ${current.toUpperCase()}`, `현재 모드: ${current.toUpperCase()}`) });

  return pick?.mode;
}
