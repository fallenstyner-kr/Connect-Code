/**
 * 스택 선택기 — Plan 169 §5.6 `stack`: 예외 타입 · 메시지, 작업공간 안 프레임 우선 상위 5개, 원인(caused by) 체인.
 * Node · Python · Java · .NET.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { clipLine, splitLines, uniqueLimited, type SelectorLimits } from "./common.js";

const FRAME: readonly RegExp[] = [
  /^\s+at [^()]*\([^()]*:\d+:\d+\)/, // Node (이름 있음) — 괄호 안 · 밖을 겹치지 않게(긴 줄 역추적, 리뷰 H-2)
  /^\s+at .+:\d+:\d+$/,            // Node (익명)
  /^\s+File ".+", line \d+/,       // Python
  /^\s+at [\w.$]+\(.+\.java:\d+\)/, // Java
  /^\s+at .+ in .+:line \d+/,      // .NET
];

const EXCEPTION_LINE = /^(?:[\w.$]+\.)?[A-Z]\w*(?:Error|Exception|Exit|Interrupt|Failure|Fault)\b(?::.*)?$/;
const CAUSE_LINE = /^(Caused by:|The above exception was the direct cause|During handling of the above exception)/;
const EXTERNAL_FRAME = /node_modules|node:internal|site-packages|dist-packages|<frozen |internal\/|java\.base\/|System\.Private/;

function insideWorkspace(frame: string, workspaceRoot: string | undefined): boolean {
  if (EXTERNAL_FRAME.test(frame)) return false;
  if (!workspaceRoot) return true;
  const absolute = /(?:[A-Za-z]:[\\/]|\/)[^:()"]+/.exec(frame)?.[0];
  if (!absolute) return true;
  const norm = (value: string) => value.replace(/\\/g, "/").toLowerCase();
  return norm(absolute).startsWith(norm(workspaceRoot));
}

export function selectStackEvidence(text: string, limits: SelectorLimits): string[] {
  const lines = splitLines(text);
  const exceptions: string[] = [];
  const causes: string[] = [];
  const frames: Array<{ line: string; inside: boolean; index: number }> = [];
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    if (FRAME.some((pattern) => pattern.test(line))) {
      frames.push({ line: line.trim(), inside: insideWorkspace(line, limits.workspaceRoot), index: i });
      continue;
    }
    const trimmed = line.trim();
    if (EXCEPTION_LINE.test(trimmed) && exceptions.length < 5) exceptions.push(trimmed);
    else if (CAUSE_LINE.test(trimmed) && causes.length < 5) causes.push(trimmed);
  }
  const ranked = [...frames].sort((a, b) => Number(b.inside) - Number(a.inside) || a.index - b.index).slice(0, 5);
  return uniqueLimited([...exceptions, ...ranked.map((frame) => clipLine(frame.line)), ...causes], limits.maxLines);
}
