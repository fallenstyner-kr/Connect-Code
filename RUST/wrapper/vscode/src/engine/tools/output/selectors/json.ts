/**
 * JSON 선택기 — Plan 169 §5.6 `json`: 최상위 형, 키 목록(최대 30), 배열 길이, 오류 객체(`error`/`errors`/`message`)의 값, 첫 원소 요약.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { clipLine, type SelectorLimits } from "./common.js";

/** 이보다 큰 JSON 은 파싱하지 않는다(메모리 · 시간 상한). */
const JSON_PARSE_MAX_CHARS = 8 * 1024 * 1024;

function describe(value: unknown): string {
  if (Array.isArray(value)) return `array(${value.length})`;
  if (value === null) return "null";
  if (typeof value === "object") return `object{${Object.keys(value as object).slice(0, 10).join(",")}}`;
  return typeof value;
}

export function selectJsonEvidence(text: string, limits: SelectorLimits): string[] {
  if (text.length > JSON_PARSE_MAX_CHARS) return [`json (${text.length} chars, too large to inspect)`];
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return ["json (could not be parsed — possibly truncated)"];
  }
  const out: string[] = [];
  if (Array.isArray(parsed)) {
    out.push(`top-level: array, length ${parsed.length}`);
    if (parsed.length > 0) out.push(`first element: ${clipLine(describe(parsed[0]))}`);
  } else if (parsed && typeof parsed === "object") {
    const record = parsed as Record<string, unknown>;
    const keys = Object.keys(record);
    out.push(`top-level: object, keys (${keys.length}): ${clipLine(keys.slice(0, 30).join(", "))}`);
    for (const key of ["error", "errors", "message"]) {
      if (record[key] === undefined) continue;
      let rendered: string;
      try {
        rendered = typeof record[key] === "string" ? (record[key] as string) : JSON.stringify(record[key]);
      } catch {
        rendered = String(record[key]);
      }
      out.push(`${key}: ${clipLine(rendered)}`);
    }
    for (const key of keys) {
      if (Array.isArray(record[key]) && out.length < limits.maxLines) out.push(`${key}: array, length ${(record[key] as unknown[]).length}`);
    }
  } else {
    out.push(`top-level: ${describe(parsed)}`);
  }
  return out.slice(0, limits.maxLines);
}
