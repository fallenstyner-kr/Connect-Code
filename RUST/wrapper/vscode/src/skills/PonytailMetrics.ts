/** Log contract: run-local counters only. No command text, prompts, paths or credentials are persisted. */
import type { RuntimeEvent, RuntimeUsage } from "../engine/runtime/MessageTypes.js";
import type { PonytailMode } from "./PonytailAddon.js";
import { createHash } from "node:crypto";
import { BASE_TOOL_SPECS, isMutatingPermission } from "../engine/tools/specs.js";
import { normalizeToolName } from "../engine/tools/ToolName.js";
import { NO_WORKSPACE_FILE_EFFECT_TOOLS } from "../engine/tools/ToolExecutor.js";

export interface PonytailRunMetrics {
  mode: PonytailMode;
  elapsedMs: number;
  inputTokens: number | null;
  outputTokens: number | null;
  costUSD: null;
  tests: "unverified" | "passed" | "failed" | "stale";
  testRuns: number;
}

function count(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
}

/** 도구 이름 → 그 도구가 선언한 권한 등급(`ToolSpec.permission`). 모르면 `undefined`. */
export type ToolPermissionLookup = (toolName: string) => string | undefined;

/**
 * 쓰기 등급이지만 작업공간 파일에 닿지 않는 도구 — 시험 결과를 낡게 만들지 않는다. 되돌리기 추적기가 같은 이유로 세지 않는
 * `ToolExecutor` 의 목록을 그대로 쓴다(복제하면 한쪽에 도구를 더할 때 갈린다).
 */
const NO_WORKSPACE_EFFECT = NO_WORKSPACE_FILE_EFFECT_TOOLS;
/** MCP 브리지 도구(`mcpToolName`) — HTTP 서버는 `network` 등급이지만 무엇을 바꾸는지 호스트가 모른다. */
const MCP_BRIDGE_TOOL = /^mcp_\w+_call$/;
/**
 * 등급을 물을 레지스트리가 없을 때(계획 실행 경로 — 단계마다 런타임이 따로 만들어진다)의 출처. 여기 없는 이름은 아래 규칙대로
 * 낡았다고 본다 — 읽기 전용임을 아는 도구만 "passed" 를 지킨다 (독립 리뷰 M-2).
 *
 * **의도된 거짓 stale**: 이 목록 밖의 읽기 도구(`lsp_find_references` · `skill_lookup` · `brain_read` · `context_search` 등)도
 * 이 경로에서는 stale 로 표시된다. 등급을 모르면서 "passed" 를 지키면 쓰기 도구 하나를 놓쳐 거짓 "passed" 가 될 수 있고,
 * 그쪽이 더 해롭다. 레지스트리가 붙는 일반 런(`useToolPermissions`)에서는 실제 등급으로 판정하므로 해당하지 않는다.
 */
const BASE_PERMISSIONS: ReadonlyMap<string, string> = new Map(BASE_TOOL_SPECS.map((spec) => [spec.name, spec.permission]));

/**
 * 이 도구의 성공이 앞선 시험 결과를 낡게 만드는가 (gap G-09).
 *
 * 예전에는 이름 다섯 개만 봤다 — `lsp_rename`(write) · MCP 쓰기 도구 · 문서 생성 도구 뒤에도 "passed" 가 남았다.
 * 이제 도구가 스스로 선언한 등급을 `isMutatingPermission` 과 같은 기준(write · write-light · execute · execute-light)으로 본다.
 * 등급을 모르는 도구는 낡았다고 본다 — 거짓 "passed" 보다 거짓 "stale" 이 덜 해롭다.
 */
function invalidatesTests(rawName: string, permissionOf: ToolPermissionLookup | undefined): boolean {
  // 모델이 낸 별칭(`writeFile` · `editfile` · `todoWrite`)도 실행기와 같은 이름으로 본다 (독립 리뷰 L-3).
  const name = normalizeToolName(rawName);
  if (NO_WORKSPACE_EFFECT.has(name)) return false;
  if (MCP_BRIDGE_TOOL.test(name)) return true;
  // 미터는 관찰만 한다 — 등록소 조회가 던져도 런을 실패시키지 않고 "등급 모름"(stale)으로 본다.
  let permission: string | undefined;
  try { permission = permissionOf?.(name); } catch { permission = undefined; }
  permission ??= BASE_PERMISSIONS.get(name);
  return permission === undefined || isMutatingPermission(permission);
}

export class PonytailRunMeter {
  private readonly startedAt = Date.now();
  private tests: PonytailRunMetrics["tests"] = "unverified";
  private testRuns = 0;
  private calls = new Map<string, { test: boolean; key: string }>();
  private checks = new Map<string, PonytailRunMetrics["tests"]>();

  constructor(private readonly mode: PonytailMode, private permissionOf?: ToolPermissionLookup) {}

  /** 런타임의 도구 등록소가 만들어진 뒤 그 선언 등급을 보게 한다 — 호스트는 미터를 환경보다 먼저 만든다. */
  useToolPermissions(permissionOf: ToolPermissionLookup): void {
    this.permissionOf = permissionOf;
  }

  observe(event: RuntimeEvent): void {
    if (event.type === "tool-call" && event.name === "bash") {
      const input = event.input as { command?: unknown } | undefined;
      const command = typeof input?.command === "string" ? input.command.trim() : "";
      // Deliberately conservative: echo/compound commands cannot establish a successful test run.
      const isTest = !/[;&|\r\n]/.test(command) && /^(?:npm(?:\.cmd)?\s+(?:test\b|run\s+test(?::[\w-]+)?\b)|node\s+--test\b|npx\s+vitest\s+run\b|pytest\b|python\s+-m\s+pytest\b|dotnet\s+test\b)/.test(command);
      if (this.calls.size < 64) this.calls.set(event.toolCallId, { test: isTest, key: createHash("sha256").update(command).digest("hex") });
      else this.tests = "unverified";
    }
    if (event.type !== "tool-result" && event.type !== "tool-error") return;
    const call = this.calls.get(event.toolCallId);
    this.calls.delete(event.toolCallId);
    if (call?.test) {
      const result = event.result as { exitCode?: unknown; content?: { exitCode?: unknown } } | undefined;
      const exitCode = result?.exitCode ?? result?.content?.exitCode;
      if (typeof exitCode === "number" && Number.isInteger(exitCode)) {
        this.testRuns++;
        this.checks.set(call.key, event.type === "tool-error" || exitCode !== 0 ? "failed" : "passed");
      } else this.checks.set(call.key, "unverified");
      const states = [...this.checks.values()];
      this.tests = states.includes("failed") ? "failed" : states.includes("unverified") ? "unverified" : states.includes("stale") ? "stale" : "passed";
    } else if (event.type === "tool-result" && (call?.test === false || invalidatesTests(event.name, this.permissionOf))) {
      for (const key of this.checks.keys()) this.checks.set(key, "stale");
      if (this.checks.size > 0) this.tests = "stale";
    }
  }

  snapshot(usage?: RuntimeUsage): PonytailRunMetrics {
    return { mode: this.mode, elapsedMs: Math.max(0, Date.now() - this.startedAt),
      inputTokens: count(usage?.inputTokens), outputTokens: count(usage?.outputTokens), costUSD: null,
      tests: this.tests, testRuns: this.testRuns };
  }
}
