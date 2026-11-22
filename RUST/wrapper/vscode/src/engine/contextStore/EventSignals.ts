/**
 * 도구 결과에서 저널 신호를 뽑는 순수 함수 — Plan 171 §4.1 · §4.7.
 *
 * - 오류 서명(§4.7)의 우선순위: `test:<러너>:<식별자>` > `compile:<도구>:<대상>:<코드>` > `cmd:<정규 명령>` > `tool:<이름>:<안정 JSON 해시>`.
 * - `cmd:` 키: 명령을 `redactSecretValues` 로 처리한 뒤 **따옴표 밖의 연속 공백만** 하나로 접는다(대소문자 · 인자 순서 · 따옴표 안은 그대로).
 *   `npm test -- a.spec` 과 `npm test` 는 다른 키다 — 부분 실행의 통과로 전체 실패를 닫지 않는다(§4.6).
 * - 테스트 · 컴파일 판정은 Plan 169 의 선택기 규칙을 그대로 쓴다(`failedTestIdentifiers` · `compileErrorKeys` · `parseStructuredTestSummary`).
 *   게이트가 꺼져 있어도 저널이 켜져 있으면 `OutputClassifier` 를 직접 부른다(166 §7 규칙 13, V-33).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 함수다.
 */
import { createHash } from "node:crypto";
import { parseStructuredTestSummary } from "../runtime/CompletionVerifier.js";
import { redactSecretValues } from "../runtime/LogRedaction.js";
import { stableStringify } from "../runtime/StableStringify.js";
import { classifyBashCommand } from "../tools/impls/Bash/BashValidation.js";
import { classifyOutput, type OutputClassification } from "../tools/output/OutputClassifier.js";
import { compileErrorKeys } from "../tools/output/selectors/compileLog.js";
import { failedTestIdentifiers } from "../tools/output/selectors/testLog.js";
import { ENV_INSTALL_COMMANDS, GIT_STATE_SUBCOMMANDS } from "./eventSchemas.js";

/** 분석에 쓰는 글의 상한(앞 · 뒤) — 저널 판정은 게이트처럼 큰 출력 전체를 훑지 않는다. */
const SIGNAL_TEXT_HEAD = 256 * 1024;
const SIGNAL_TEXT_TAIL = 256 * 1024;

export function sha256Hex(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

/** 따옴표 밖 연속 공백만 하나로 접는다(§4.7). */
export function collapseUnquotedWhitespace(command: string): string {
  let out = "";
  let quote: string | undefined;
  let pendingSpace = false;
  for (const ch of command.trim()) {
    if (quote) {
      out += ch;
      if (ch === quote) quote = undefined;
      continue;
    }
    if (/\s/.test(ch)) {
      pendingSpace = true;
      continue;
    }
    if (pendingSpace && out.length > 0) out += " ";
    pendingSpace = false;
    if (ch === "\"" || ch === "'" || ch === "`") quote = ch;
    out += ch;
  }
  return out;
}

/** `cmd:<정규 명령>` — 비밀 값은 가린다(저장 · 화면에 원문 명령의 비밀이 남지 않게). 512자 상한. */
export function commandKey(command: string): string {
  return `cmd:${collapseUnquotedWhitespace(redactSecretValues(command)).slice(0, 512)}`;
}

/** `tool:<이름>:<안정 JSON 입력 해시 16 hex>`. */
export function toolKey(toolName: string, input: unknown): string {
  let serialized: string;
  try {
    serialized = stableStringify(input ?? null);
  } catch {
    serialized = String(input);
  }
  return `tool:${toolName.slice(0, 64)}:${sha256Hex(serialized).slice(0, 16)}`;
}

function analysisText(text: string): string {
  if (text.length <= SIGNAL_TEXT_HEAD + SIGNAL_TEXT_TAIL) return text;
  return `${text.slice(0, SIGNAL_TEXT_HEAD)}\n${text.slice(text.length - SIGNAL_TEXT_TAIL)}`;
}

export interface BashSignal {
  classification: OutputClassification;
  commandKey: string;
  exitCode?: number;
  /** 분류가 test 일 때. */
  test?: { runner: string; passed?: number; failed?: number; failedTests: string[] };
  /** 분류가 compile 일 때 오류 키(경고 제외). */
  compile?: Array<{ tool: string; target: string; code: string }>;
}

/**
 * bash 결과 하나의 신호. `gateClassification` 이 있으면(게이트가 이미 분류했다) 그것을 쓰고, 없으면 `OutputClassifier` 를 직접 부른다.
 * 출력이 아주 크면 앞 · 뒤 256 KiB 만 본다.
 */
export function bashSignal(input: { command: string; stdout: string; stderr: string; exitCode?: number; gateClassification?: string; workspaceRoot?: string }): BashSignal {
  const text = analysisText([input.stdout, input.stderr].filter((part) => part.length > 0).join("\n"));
  const lane = classifyBashCommand(input.command, input.workspaceRoot ? { workspaceRoot: input.workspaceRoot } : {}).lane;
  const known: readonly string[] = ["test", "compile", "stack", "json", "csv", "markdown", "html", "plain", "mcp-text", "file", "match-list"];
  const classification: OutputClassification = input.gateClassification && known.includes(input.gateClassification)
    ? input.gateClassification as OutputClassification
    : classifyOutput({ toolName: "bash", text, bashLane: lane });
  const signal: BashSignal = { classification, commandKey: commandKey(input.command), ...(input.exitCode !== undefined ? { exitCode: input.exitCode } : {}) };
  if (classification === "test") {
    const summary = parseStructuredTestSummary(text, input.command);
    signal.test = {
      runner: summary.runner,
      ...(summary.passed !== undefined ? { passed: summary.passed } : {}),
      ...(summary.failed !== undefined ? { failed: summary.failed } : {}),
      failedTests: failedTestIdentifiers(text),
    };
  } else if (classification === "compile") {
    signal.compile = compileErrorKeys(text);
  }
  return signal;
}

export function testSignature(runner: string, identifier: string): string {
  return `test:${runner || "unknown"}:${identifier}`;
}

export function compileSignature(entry: { tool: string; target: string; code: string }): string {
  return `compile:${entry.tool}:${entry.target}:${entry.code}`;
}

/** 명령 연쇄(`&&` · `;` · `||`)의 단위들. 따옴표는 따지지 않는다(판정용 — 실행에 쓰지 않는다). */
function commandSegments(command: string): string[] {
  return command.split(/&&|\|\||;|\n/).map((segment) => segment.trim()).filter(Boolean);
}

/** 앞의 환경 변수 대입(`FOO=1 npm …`)을 걷은 낱말들. */
function words(segment: string): string[] {
  const tokens = segment.split(/\s+/).filter(Boolean);
  while (tokens.length > 0 && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[0]!)) tokens.shift();
  return tokens;
}

/** git 상태를 바꾸는 하위 명령(§4.1 `git_changed`) — 하위 명령과 브랜치/ref 이름만. 원격 URL 은 싣지 않는다. */
export function gitStateChange(command: string): { subcommand: string; ref?: string } | undefined {
  for (const segment of commandSegments(command)) {
    const tokens = words(segment);
    if (tokens[0]?.replace(/\.exe$/i, "").toLowerCase() !== "git") continue;
    let index = 1;
    while (index < tokens.length && tokens[index]!.startsWith("-")) index += tokens[index] === "-C" || tokens[index] === "-c" ? 2 : 1;
    const sub = tokens[index]?.toLowerCase();
    if (!sub || !GIT_STATE_SUBCOMMANDS.includes(sub)) continue;
    const ref = tokens.slice(index + 1).find((token) => !token.startsWith("-") && !/[:@]\/\/|^git@/.test(token) && /^[\w./-]{1,200}$/.test(token));
    return { subcommand: sub, ...(ref && (sub === "checkout" || sub === "switch" || sub === "merge" || sub === "rebase" || sub === "reset") ? { ref } : {}) };
  }
  return undefined;
}

/** 의존성 설치 명령인가(§4.1 `env_changed`) — 첫 두 낱말이 `ENV_INSTALL_COMMANDS` 의 하나. */
export function isEnvInstallCommand(command: string): boolean {
  for (const segment of commandSegments(command)) {
    const tokens = words(segment).map((token) => token.toLowerCase().replace(/\.(exe|cmd)$/i, ""));
    const head = tokens.slice(0, 2).join(" ");
    if (ENV_INSTALL_COMMANDS.includes(head)) {
      if (head === "python -m") return tokens[2] === "pip" && tokens[3] === "install";
      return true;
    }
  }
  return false;
}
