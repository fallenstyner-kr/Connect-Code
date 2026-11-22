/**
 * 종류별 증거 추출의 진입점 — Plan 169 §5.6.
 *
 * 분류(`OutputClassifier`)를 받아 해당 선택기를 부른다. 증거는 원본의 발췌뿐이고 줄 수는 프로파일의 증거 줄 상한을 넘지 않는다.
 * 분류가 `plain` 이고 종료 코드가 0 이 아니면 `unclassified-failure` 로 정직하게 표시한다(추측 요약 금지 — §5.6).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import type { OutputClassification } from "./OutputClassifier.js";
import { selectCompileEvidence } from "./selectors/compileLog.js";
import { selectCsvEvidence } from "./selectors/csv.js";
import { selectHtmlEvidence } from "./selectors/html.js";
import { selectJsonEvidence } from "./selectors/json.js";
import { selectMarkdownEvidence } from "./selectors/markdown.js";
import { selectPlainEvidence } from "./selectors/plain.js";
import { selectStackEvidence } from "./selectors/stackTrace.js";
import { selectTestEvidence } from "./selectors/testLog.js";

export type EnvelopeClassification = OutputClassification | "unclassified-failure";

export interface EvidenceInput {
  classification: OutputClassification;
  text: string;
  maxLines: number;
  workspaceRoot?: string;
  /** bash 의 종료 코드(있으면). */
  exitCode?: number;
  /** 도구가 실패했는가. */
  failed: boolean;
  /** bash 명령(테스트 러너 판정 보조). */
  command?: string;
  /** 분석 창의 조각 경계(줄 번호, 169 재검토 Low-2) — 창을 쓰지 않은 작은 글에는 없다. */
  segmentStarts?: readonly number[];
}

export interface EvidenceResult {
  classification: EnvelopeClassification;
  evidence: string[];
}

export function extractEvidence(input: EvidenceInput): EvidenceResult {
  const limits = { maxLines: Math.max(1, input.maxLines), workspaceRoot: input.workspaceRoot, ...(input.segmentStarts ? { segmentStarts: input.segmentStarts } : {}) };
  const failedExit = input.exitCode !== undefined && input.exitCode !== 0;
  switch (input.classification) {
    case "test": return { classification: "test", evidence: selectTestEvidence(input.text, limits, input.command, input.exitCode) };
    case "compile": return { classification: "compile", evidence: selectCompileEvidence(input.text, limits) };
    case "stack": return { classification: "stack", evidence: selectStackEvidence(input.text, limits) };
    case "json": return { classification: "json", evidence: selectJsonEvidence(input.text, limits) };
    case "csv": return { classification: "csv", evidence: selectCsvEvidence(input.text, limits) };
    case "markdown": return { classification: "markdown", evidence: selectMarkdownEvidence(input.text, limits) };
    case "html": return { classification: "html", evidence: selectHtmlEvidence(input.text, limits) };
    case "plain": {
      const evidence = selectPlainEvidence(input.text, limits);
      return { classification: failedExit ? "unclassified-failure" : "plain", evidence };
    }
    default:
      // mcp-text · file · match-list — 내용으로 한 번 더 본다(오류 줄만).
      return { classification: input.classification, evidence: input.failed ? selectPlainEvidence(input.text, limits) : [] };
  }
}
