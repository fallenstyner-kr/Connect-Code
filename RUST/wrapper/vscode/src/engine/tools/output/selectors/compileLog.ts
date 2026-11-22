/**
 * 컴파일 로그 선택기 — Plan 169 §5.6 `compile`: 오류 코드 · 파일 · 줄 · 열 · 메시지(최대 30, 중복 제거 후 반복 횟수), 경고 수, 첫 오류와
 * 마지막 오류. tsc · gcc/clang · MSVC · rustc · dotnet · CMake.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { clipLine, splitLines, type SelectorLimits } from "./common.js";

const MAX_DIAGNOSTICS = 30;

interface Diagnostic {
  key: string;
  line: string;
  severity: "error" | "warning";
}

const DIAGNOSTIC_PATTERNS: ReadonlyArray<{ pattern: RegExp; severity: (match: RegExpExecArray) => "error" | "warning" }> = [
  // tsc: src/a.ts(10,5): error TS2353: …
  { pattern: /^([^\s(][^(\n]*)\((\d+),(\d+)\): (error|warning) (TS\d+): (.*)$/, severity: (m) => (m[4] === "warning" ? "warning" : "error") },
  // gcc/clang: src/a.c:10:5: error: …
  { pattern: /^(\S[^:\n]*):(\d+):(\d+): (fatal error|error|warning): (.*)$/, severity: (m) => (m[4] === "warning" ? "warning" : "error") },
  // MSVC: a.cpp(10): error C2065: … / a.cpp(10,5): error C2065: …
  { pattern: /^(.+?)\((\d+)(?:,(\d+))?\)\s*: (fatal error|error|warning) (C\d{4}|LNK\d{4}): (.*)$/, severity: (m) => (m[4] === "warning" ? "warning" : "error") },
  // dotnet: a.cs(10,5): error CS0103: … [proj]
  { pattern: /^(.+?)\((\d+),(\d+)\): (error|warning) (CS\d{4}): (.*)$/, severity: (m) => (m[4] === "warning" ? "warning" : "error") },
  // rustc: error[E0425]: …
  { pattern: /^(error|warning)(\[E\d{4}\])?: (.*)$/, severity: (m) => (m[1] === "warning" ? "warning" : "error") },
  // CMake Error at CMakeLists.txt:3 (…):
  { pattern: /^CMake (Error|Warning)( .*)?$/, severity: (m) => (m[1] === "Warning" ? "warning" : "error") },
];

/** rustc 의 다음 줄 위치(` --> src/main.rs:3:5`). */
const RUST_LOCATION = /^\s*--> (.+):(\d+):(\d+)/;

/** 컴파일 오류의 키(Plan 171 §4.7 `compile:<도구>:<대상>:<오류 코드>` 재료) — 도구 · 대상 파일 · 코드. 경고는 뺀다. 같은 키는 한 번만. */
export interface CompileErrorKey {
  tool: "tsc" | "cc" | "msvc" | "dotnet" | "rustc" | "cmake";
  target: string;
  code: string;
}

const KEY_TOOLS: readonly CompileErrorKey["tool"][] = ["tsc", "cc", "msvc", "dotnet", "rustc", "cmake"];

export function compileErrorKeys(text: string, max = MAX_DIAGNOSTICS): CompileErrorKey[] {
  const lines = splitLines(text);
  const out: CompileErrorKey[] = [];
  const seen = new Set<string>();
  for (let i = 0; i < lines.length && out.length < max; i += 1) {
    const raw = lines[i]!;
    for (let p = 0; p < DIAGNOSTIC_PATTERNS.length; p += 1) {
      const { pattern, severity } = DIAGNOSTIC_PATTERNS[p]!;
      const match = pattern.exec(raw);
      if (!match) continue;
      if (severity(match) !== "error") break;
      const tool = KEY_TOOLS[p]!;
      let target = "";
      let code = "error";
      if (tool === "tsc" || tool === "msvc" || tool === "dotnet") { target = match[1]!.trim(); code = match[5]!; }
      else if (tool === "cc") { target = match[1]!.trim(); }
      else if (tool === "rustc") {
        const rust = lines[i + 1] ? RUST_LOCATION.exec(lines[i + 1]!) : null;
        target = rust ? rust[1]!.trim() : "";
        code = match[2] ? match[2].slice(1, -1) : "error";
      } else { target = "CMakeLists.txt"; }
      const key = `${tool}:${target}:${code}`;
      if (!seen.has(key)) {
        seen.add(key);
        out.push({ tool, target: target.replace(/\\/g, "/").slice(0, 300), code: code.slice(0, 32) });
      }
      break;
    }
  }
  return out;
}

export function selectCompileEvidence(text: string, limits: SelectorLimits): string[] {
  const lines = splitLines(text);
  const counts = new Map<string, { line: string; count: number; severity: "error" | "warning" }>();
  const order: string[] = [];
  let warnings = 0;
  let firstError: string | undefined;
  let lastError: string | undefined;
  for (let i = 0; i < lines.length; i += 1) {
    const raw = lines[i]!;
    let diagnostic: Diagnostic | undefined;
    for (const { pattern, severity } of DIAGNOSTIC_PATTERNS) {
      const match = pattern.exec(raw);
      if (!match) continue;
      let line = raw.trim();
      const next = lines[i + 1];
      const rust = next ? RUST_LOCATION.exec(next) : null;
      if (rust && /^(error|warning)/.test(line)) line = `${line} (${rust[1]}:${rust[2]}:${rust[3]})`;
      diagnostic = { key: line.replace(/\s+\[[^\]]*\]$/, ""), line, severity: severity(match) };
      break;
    }
    if (!diagnostic) continue;
    if (diagnostic.severity === "warning") {
      warnings += 1;
      continue;
    }
    firstError ??= diagnostic.line;
    lastError = diagnostic.line;
    const existing = counts.get(diagnostic.key);
    if (existing) existing.count += 1;
    else {
      counts.set(diagnostic.key, { line: diagnostic.line, count: 1, severity: diagnostic.severity });
      order.push(diagnostic.key);
    }
  }
  const out: string[] = [];
  const max = Math.min(MAX_DIAGNOSTICS, Math.max(1, limits.maxLines - 3));
  for (const key of order.slice(0, max)) {
    const entry = counts.get(key)!;
    out.push(entry.count > 1 ? `${clipLine(entry.line)} (×${entry.count})` : clipLine(entry.line));
  }
  const totalErrors = [...counts.values()].reduce((sum, entry) => sum + entry.count, 0);
  if (order.length > max) out.push(`… ${order.length - max} more distinct errors`);
  if (totalErrors > 0 || warnings > 0) out.push(`errors: ${totalErrors} (${order.length} distinct), warnings: ${warnings}`);
  if (firstError && lastError && firstError !== lastError) {
    out.push(`first error: ${clipLine(firstError)}`);
    out.push(`last error: ${clipLine(lastError)}`);
  }
  return out.slice(0, limits.maxLines);
}
