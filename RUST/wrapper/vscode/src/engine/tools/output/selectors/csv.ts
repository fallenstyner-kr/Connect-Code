/**
 * CSV/TSV 선택기 — Plan 169 §5.6 `csv`: 열 이름, 행 수, 빈 값 비율 상위 열, 처음 5행.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다(따옴표 안의 구분자는 다루지 않는 단순 분할 — 증거용 발췌다).
 */
import { clipLine, splitLines, type SelectorLimits } from "./common.js";

export function selectCsvEvidence(text: string, limits: SelectorLimits): string[] {
  const lines = splitLines(text).filter((line) => line.length > 0);
  if (lines.length === 0) return [];
  const delimiter = (lines[0]!.split("\t").length > lines[0]!.split(",").length) ? "\t" : ",";
  const header = lines[0]!.split(delimiter);
  const rows = lines.slice(1);
  const empty = new Array<number>(header.length).fill(0);
  for (const row of rows) {
    const cells = row.split(delimiter);
    for (let i = 0; i < header.length; i += 1) if (!cells[i] || !cells[i]!.trim()) empty[i]! += 1;
  }
  const out = [`columns (${header.length}): ${clipLine(header.join(", "))}`, `rows: ${rows.length}`];
  if (rows.length > 0) {
    const ranked = header.map((name, i) => ({ name, ratio: empty[i]! / rows.length })).filter((entry) => entry.ratio > 0)
      .sort((a, b) => b.ratio - a.ratio).slice(0, 3);
    if (ranked.length > 0) out.push(`empty values: ${ranked.map((entry) => `${entry.name} ${Math.round(entry.ratio * 100)}%`).join(", ")}`);
  }
  for (const row of rows.slice(0, 5)) out.push(clipLine(row));
  return out.slice(0, limits.maxLines);
}
