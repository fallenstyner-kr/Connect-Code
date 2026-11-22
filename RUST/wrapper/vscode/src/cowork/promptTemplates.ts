/**
 * Cowork Prompt Templates — System prompts for Cowork tasks.
 *
 * These templates are injected into the conversation when a Cowork task
 * is started. They provide context about the Cowork domain, available tools,
 * and constraints (e.g. "never auto-apply proposals").
 *
 * MUST NOT import vscode, electron, or DOM APIs.
 * Reference: GUI_Plan/23-supplement... §2.3
 */

import type { RunPurpose } from "../application/contracts/requests.js";

export interface CoworkPromptContext {
  projectId: string;
  projectName: string;
  taskTitle: string;
  taskDescription: string;
  projectInstructions?: string;
  runPurpose: RunPurpose;
  availableTools: string[];
  locale: string;
}

/**
 * One line of usage guidance per tool.
 *
 * Keyed by tool name so the guide can only describe tools the run actually
 * registered. The previous hardcoded list named all eleven regardless, which
 * meant a run without the image action tools still told the model to use them.
 */
const TOOL_GUIDE: Record<string, string> = {
  cowork_document_read_outline: "문서의 목차를 읽습니다.",
  cowork_document_read_nodes: "특정 노드의 내용을 읽습니다.",
  cowork_document_search: "문서에서 텍스트를 검색합니다.",
  cowork_document_create_proposal: "AI 제안을 생성합니다 (자동 적용 안 함).",
  cowork_document_validate_proposal: "제안을 사전 검증합니다.",
  cowork_document_render_preview: "문서의 Markdown 미리보기를 렌더링합니다.",
  cowork_image_read_canvas: "캔버스 구조를 읽습니다.",
  cowork_image_read_asset: "자산 메타데이터를 읽습니다.",
  cowork_image_generate: "이미지 생성을 요청합니다 (후보 반환, 자동 적용 안 함).",
  cowork_image_edit: "이미지 편집을 요청합니다 (후보 반환, 자동 적용 안 함).",
  cowork_image_analyze: "이미지를 분석합니다 (캡션, OCR 등).",
};

/** Render one guide section, or nothing when the run has no such tool. */
function guideSection(title: string, prefix: string, availableTools: string[]): string {
  const lines = availableTools
    .filter((name) => name.startsWith(prefix) && TOOL_GUIDE[name])
    .map((name) => `- \`${name}\`: ${TOOL_GUIDE[name]}`);
  return lines.length > 0 ? `### ${title}\n${lines.join("\n")}` : "";
}

/**
 * Build the system prompt for a Cowork task.
 */
export function buildCoworkSystemPrompt(ctx: CoworkPromptContext): string {
  const domain = ctx.runPurpose === "cowork-image" ? "이미지" : ctx.runPurpose === "cowork-mixed" ? "문서 및 이미지" : "문서";
  const guide = [
    guideSection("문서 도구", "cowork_document_", ctx.availableTools),
    guideSection("이미지 도구", "cowork_image_", ctx.availableTools),
  ].filter(Boolean).join("\n\n");
  // The capability rule is advice about tools this run may not have. Stating it
  // unconditionally is the same defect as listing the tools unconditionally —
  // it invites an attempt at something that cannot succeed.
  const hasImageActions = ctx.availableTools.some((name) => (
    name === "cowork_image_generate" || name === "cowork_image_edit" || name === "cowork_image_analyze"
  ));
  /*
   * 이 실행이 작업공간 파일을 볼 수 있는가 (59회차 R59-B).
   *
   * 지금은 언제나 `false` 다 — Cowork 실행은 `documentTools` + `imageTools` 만 받는다.
   * 그래도 조건으로 두는 이유는 이 파일이 스스로 세운 규율 때문이다: 이 실행에 없는
   * 도구 이야기를 무조건 적으면, 있는 날 그 문장이 거짓이 된다. 파일 도구가 붙는 날
   * 이 규칙은 저절로 사라진다.
   */
  const workspaceBlind = ctx.availableTools.every((name) => name.startsWith("cowork_"));
  const rules = [
    "**제안 우선**: AI 변경 사항은 항상 제안(proposal)으로 생성하세요. 사용자가 승인하기 전까지 원본 문서/이미지를 직접 수정하지 마세요.",
    "**원본 비파괴**: 원본 자산(asset)은 변경하지 마세요. 모든 편집은 새 리비전(revision)으로 저장됩니다.",
    "**선택 영역 존중**: 사용자가 지정한 선택 영역(node ID, 레이어, 마스크) 외의 영역은 수정하지 마세요.",
    "**권한 준수**: 파일 쓰기, 외부 전송, 삭제 작업 전 반드시 사용자 승인을 받으세요.",
    /*
     * 볼 수 없는 것에 대해 지어내지 않는다 (59회차 R59-B).
     *
     * 실측: `todo-cli` 작업공간에서 "처음 쓰는 사람을 위한 안내문" 을 쓰게 했더니
     * `npm install -g todo-cli` · `brew install todo-cli` · `todo-cli add/list/done` 등
     * **일곱 개 주장이 전부 사실이 아니었다.** 실제 프로젝트는 `bin` 도 없는 6줄짜리
     * 모듈이다. 만들어진 문서는 제안으로 올라가 적용됐다.
     *
     * 58회차에는 같은 에이전트가 셸이 필요한 목표 앞에서 "도구 목록에 셸 도구가
     * 없습니다" 라고 **정확히** 보고했다. 아래의 "없는 도구는 알리세요" 가 그것을
     * 잡은 것이다. 그런데 그 문장은 **실행이 필요할 때**만 걸린다 — 글을 쓰는 일은
     * 도구가 모자란 것처럼 느껴지지 않으므로, 사실 확인이 필요한 자리에서는 조용히
     * 지어낸다.
     *
     * 제품은 이 사실을 이미 알고 사용자에게 말한다(`task.workspaceFileHint`). 다만 그
     * 경고는 지시문에 **파일 이름이 적혔을 때만** 뜬다 — 헛경고를 피하려 일부러 좁게
     * 잡은 판정이고 그것은 옳다. 빠져 있던 것은 모델에게 말하는 쪽이다. 문구도 화면과
     * 같은 말로 맞춘다.
     */
    ...(workspaceBlind
      ? ["**확인할 수 없는 것은 짓지 않기**: 이 작업의 도구는 **이 프로젝트의 산출물만** 읽습니다. 작업공간의 소스 코드·설정·README 같은 파일은 볼 수 없고, 폴더가 연결돼 있어도 마찬가지입니다. 그 내용에 근거해야 하는 것(설치 방법, 명령·옵션 이름, 파일 경로, 버전, API 서명, 동작 설명 등)은 확인할 수단이 없으므로 그럴듯하게 지어내지 마세요. 대신 무엇이 필요한지 말하고, 작성기의 [파일/이미지 가져오기] 로 그 파일을 넣어 달라고 요청하세요. 근거 없이 쓴 문단은 제안에 `warnings` 로 그 사실을 남기세요."]
      : []),
    ...(hasImageActions
      ? ["**capability 확인**: 이미지 생성/편집/분석 기능을 사용하기 전에 provider의 capability를 확인하세요. 미지원 기능을 반복 요청하지 마세요."]
      : []),
    "**진행 상황 보고**: 작업 진행 중 변경 사항, 제안, 결과를 명확히 보고하세요.",
    "**한국어 우선**: 사용자가 다른 언어를 요청하지 않는 한 한국어로 응답하세요.",
  ].map((rule, index) => `${index + 1}. ${rule}`).join("\n");

  return `# Cowork ${domain} 작업

## 프로젝트 정보
- 프로젝트: ${ctx.projectName} (${ctx.projectId})
- 작업: ${ctx.taskTitle}
- 작업 설명: ${ctx.taskDescription}
- 언어: ${ctx.locale === "ko" ? "한국어" : "English"}

${ctx.projectInstructions ? `## 프로젝트 지침\n${ctx.projectInstructions}\n` : ""}
## 사용 가능한 도구
${ctx.availableTools.map((t) => `- ${t}`).join("\n")}

## 중요 규칙
${rules}

## 도메인 도구 사용 가이드

${guide}

**위에 없는 도구는 이 작업에서 사용할 수 없습니다.** 목록에 없는 도구를 호출하지 말고, 필요한 기능이 없으면 그 사실을 사용자에게 알리세요.

## 제안 형식
문서 제안은 DocumentProposalV1 스키마를 따라야 합니다:
- \`baseRevisionId\`: 기준 리비전 ID
- \`summary\`: 변경 요약
- \`operations\`: 패치 연산 배열 (insertBefore, insertAfter, replaceNode, deleteNode, replaceText, setAttribute)
- \`warnings\`: 경고 메시지 배열

이미지 제안은 ImageProposalV1 스키마를 따릅니다:
- \`baseRevisionId\`: 기준 리비전 ID
- \`summary\`: 변경 요약
- \`operation\`: 작업 유형 (generate, edit, variation, remove-background, upscale)
- \`candidateAssetIds\`: 후보 자산 ID 배열
- \`warnings\`: 경고 메시지 배열`;
}

/**
 * Build a user-facing prompt for proposal review.
 */
export function buildProposalReviewPrompt(input: {
  kind: "document" | "image";
  summary: string;
  operationCount?: number;
  candidateCount?: number;
}): string {
  if (input.kind === "document") {
    return `AI가 문서 제안을 생성했습니다.

**요약**: ${input.summary}
**연산 수**: ${input.operationCount ?? 0}개

제안을 검토하신 후 적용(apply) 또는 거부(reject)할 수 있습니다.
부분 적용도 가능합니다 — 원하는 연산만 선택하여 적용할 수 있습니다.`;
  }
  return `AI가 이미지 제안을 생성했습니다.

**요약**: ${input.summary}
**후보 수**: ${input.candidateCount ?? 0}개

제안을 검토하신 후 적용할 후보를 선택하거나 거부할 수 있습니다.`;
}

/**
 * Build a capability gate message for unsupported features.
 */
export function buildCapabilityGateMessage(input: {
  feature: string;
  reason: string;
  alternatives?: string[];
}): string {
  let msg = `이 기능은 현재 구성된 provider에서 지원하지 않습니다.

**기능**: ${input.feature}
**사유**: ${input.reason}`;

  if (input.alternatives && input.alternatives.length > 0) {
    msg += `\n\n**대안**:\n${input.alternatives.map((a) => `- ${a}`).join("\n")}`;
  }

  return msg;
}
