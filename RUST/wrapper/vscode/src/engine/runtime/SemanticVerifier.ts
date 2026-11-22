export interface SemanticVerifierInput {
  exitOk: boolean;
  output: string;
}

export interface SemanticVerifierResult {
  ok: boolean;
  confidence: number;
  reason: string;
}

const FAILURE_PATTERN_SOURCE = "\\b(fail(?:ed|ure)?|error|exception|traceback|assertion|timed out|refused)\\b";
const SUCCESS_PATTERN_SOURCE = "\\b(pass(?:ed)?|success|ok|completed|all tests passed)\\b";

export function evaluateVerifierOutput(input: SemanticVerifierInput): SemanticVerifierResult {
  const output = input.output.trim();
  if (!input.exitOk) return { ok: false, confidence: 0.95, reason: output || "Verifier exited with failure." };

  const verdict = explicitVerdict(output);
  if (verdict !== undefined) return { ok: verdict, confidence: 0.95, reason: output.slice(0, 500) };

  const failureHits = countMatches(output, FAILURE_PATTERN_SOURCE);
  const successHits = countMatches(output, SUCCESS_PATTERN_SOURCE);

  if (failureHits > 0 && successHits === 0) {
    return { ok: false, confidence: scaleConfidence(0.65, failureHits, 0.95), reason: output.slice(0, 500) };
  }
  if (successHits > 0 && failureHits === 0) {
    return { ok: true, confidence: scaleConfidence(0.75, successHits, 0.95), reason: output.slice(0, 500) || "Verifier passed." };
  }
  if (successHits > 0 && failureHits > 0) {
    const dominant = successHits >= failureHits;
    const margin = Math.abs(successHits - failureHits) / (successHits + failureHits);
    return {
      ok: dominant,
      confidence: clamp(0.55 + margin * 0.2, 0.5, 0.8),
      reason: output.slice(0, 500),
    };
  }
  return { ok: true, confidence: 0.6, reason: output.slice(0, 500) || "Verifier exited successfully." };
}

/**
 * 검증기가 스스로 밝힌 판정 (2026-11-06 QA 수정 묶음 H). `{"pass":false}` 를 찍고 exit 0 이면 낱말 판정이 `pass` 를 성공으로 세어 목표가 완료됐다.
 *
 * 출력 전체 또는 마지막 줄이 JSON 객체이고 `pass` 가 boolean 일 때만 읽는다. 일반 출력 속의 같은 글자나 중첩된 값은 판정이 아니다.
 */
function explicitVerdict(output: string): boolean | undefined {
  for (const candidate of [output, output.slice(output.lastIndexOf("\n") + 1).trim()]) {
    if (!candidate.startsWith("{") || !candidate.endsWith("}")) continue;
    try {
      const parsed = JSON.parse(candidate) as { pass?: unknown };
      if (typeof parsed.pass === "boolean") return parsed.pass;
    } catch {
      // JSON 이 아니면 판정이 없는 것이다.
    }
  }
  return undefined;
}

function countMatches(text: string, patternSource: string): number {
  const pattern = new RegExp(patternSource, "gi");
  let count = 0;
  while (pattern.exec(text)) count += 1;
  return count;
}

function scaleConfidence(base: number, hits: number, ceiling: number): number {
  return clamp(base + Math.min(hits, 4) * 0.05, base, ceiling);
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}
