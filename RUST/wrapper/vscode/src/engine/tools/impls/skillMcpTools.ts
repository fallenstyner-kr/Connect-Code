/**
 * 스킬 내장 MCP 서버의 기동/정지 도구.
 *
 * ## 로그 계약 (GUI_Plan 46 §30 T3)
 *
 * `McpBridgeTools`가 계측하는 것은 **브리지를 지나는** MCP 서버뿐이다. 이 경로는 브리지를
 * 지나지 않고 `SkillMcpManager`가 자체 `McpLifecycle`을 직접 띄우므로, 그대로 두면 스킬이
 * 띄운 서버의 기동 실패가 실행 로그 어디에도 남지 않는다 — MCP 계측이 있다고 믿는 사람에게
 * 가장 나쁜 형태의 공백이다.
 *
 * - 남기는 것: 스킬 이름, 전송 방식(stdio/http), 결과 상태, 소요 시간, **거부 사유**.
 * - 남기지 않는 것: 명령줄·인자·URL. 스킬 MCP의 `command`/`args`/`url`은 사용자 파일에서
 *   오고 토큰이 박힌 URL이 흔하다.
 * - 영속화: `category: "mcp"` → `detail` 레벨(기본)에서 저장된다.
 * - 실패 시 무해: `traceStep()`은 `void`이고 예외를 삼킨다. 도구 결과는 바뀌지 않는다.
 */

import type { SkillMcpManager } from "../../../features/SkillMcpManager.js";
import { traceStep } from "../../runtime/ExecutionTrace.js";
import type { ToolImplementation, ToolSpec } from "../specs.js";

const SKILL_MCP_LIST_SPEC: ToolSpec = {
  name: "skill_mcp_list",
  description: "List all skill-embedded MCP server configs and their current status (stopped/running). Does not start any servers.",
  inputSchema: { type: "object", properties: {} },
  permission: "read",
  hostSupport: { vsix: true, cli: true },
};

const SKILL_MCP_START_SPEC: ToolSpec = {
  name: "skill_mcp_start",
  description: "Start a skill-embedded MCP server. Requires explicit permission approval.",
  inputSchema: {
    type: "object",
    required: ["skillName"],
    properties: {
      skillName: { type: "string", description: "The skill name whose embedded MCP server to start." },
    },
  },
  permission: "write",
  hostSupport: { vsix: true, cli: true },
};

const SKILL_MCP_STOP_SPEC: ToolSpec = {
  name: "skill_mcp_stop",
  description: "Stop a running skill-embedded MCP server.",
  inputSchema: {
    type: "object",
    required: ["skillName"],
    properties: {
      skillName: { type: "string", description: "The skill name whose embedded MCP server to stop." },
    },
  },
  permission: "write-light",
  hostSupport: { vsix: true, cli: true },
};

function getStr(input: unknown, key: string): string {
  const args = (input && typeof input === "object" ? input : {}) as Record<string, unknown>;
  return typeof args[key] === "string" ? (args[key] as string) : "";
}

/**
 * 전송 방식만 — 명령줄도 URL도 아니다.
 *
 * `stdio`인지 `http`인지는 "무엇이 떴나"를 판단하는 데 필요하지만, 그 뒤의 `command`/`args`/
 * `url`은 사용자 파일에서 오고 토큰이 박힌 URL이 드물지 않다. 요약이 그 경계를 넘지 않게
 * 값을 하나만 뽑는다.
 */
function transportOf(manager: SkillMcpManager, skillName: string): string | undefined {
  try {
    const transport = manager.getConfig(skillName)?.transport;
    return transport ? `transport=${transport}` : undefined;
  } catch {
    return undefined;
  }
}

/**
 * 텍스트 안의 URL을 통째로 지운다.
 *
 * `SkillMcpManager.start`의 거부 사유는 `SSRF blocked: <url> resolves to ...` 형태로 **설정
 * 파일에서 온 URL을 그대로 담는다**. 스킬 MCP의 URL은 `?access_token=...`를 붙이고 다니는
 * 일이 흔하므로, 사유를 그대로 실으면 토큰이 로그로 간다.
 *
 * 남는 것은 `SSRF blocked: <url> resolves to private/blocked address 127.0.0.1` — 왜 막혔는지도,
 * 어디로 풀렸는지도 그대로다. 진단 가치를 잃지 않고 비밀만 뺀다.
 *
 * `ExecutionLogStore`의 마스킹이 뒤에 한 번 더 있지만 그것은 최후 방어선이지 허가가 아니다
 * (AGENTS.md §8.3.6).
 *
 * 두 수량자 모두 상한이 있고 중첩이 없다 — `LogRedaction`에서 17초를 만든 형태를 반복하지
 * 않는다(GUI_Plan 46 §27.3).
 */
const URL_IN_TEXT = /[a-zA-Z][a-zA-Z0-9+.-]{0,31}:\/\/\S{1,2048}/g;

function withoutUrls(text: string | undefined): string | undefined {
  if (!text) return text;
  return text.replace(URL_IN_TEXT, "<url>");
}

export function createSkillMcpTools(manager: SkillMcpManager): ToolImplementation[] {
  return [
    {
      spec: SKILL_MCP_LIST_SPEC,
      async execute(_input) {
        const entries = manager.listAll();
        return {
          ok: true,
          content: {
            servers: entries.map((e) => ({
              skillName: e.skillName,
              mcpName: e.config.name,
              transport: e.config.transport,
              status: e.status,
            })),
            total: entries.length,
          },
        };
      },
    },
    {
      spec: SKILL_MCP_START_SPEC,
      async execute(input, context) {
        const skillName = getStr(input, "skillName");
        if (!skillName) return { ok: false, content: { reason: "skillName is required" } };
        const startedAt = Date.now();
        const result = await manager.start(skillName, context.workspaceRoot);
        /*
         * 실패 사유는 남기되 URL은 뺀다.
         *
         * 사유가 없으면 "기동 실패" 한 줄만 남아 어느 단계에서 막혔는지 알 수 없다. 그런데
         * 사유 문자열은 설정에서 온 URL을 그대로 담고 있어 그대로 실으면 토큰이 새어 나간다
         * — `withoutUrls`가 그 경계다.
         */
        traceStep(context, `skill:${skillName}`, "startup", {
          category: "mcp",
          status: result.ok ? "ready" : "error",
          detail: result.ok ? transportOf(manager, skillName) : withoutUrls(result.reason),
          durationMs: Date.now() - startedAt,
        });
        return result.ok
          ? { ok: true, content: { serverId: result.serverId, message: `MCP server for '${skillName}' started.` } }
          : { ok: false, content: { reason: result.reason } };
      },
    },
    {
      spec: SKILL_MCP_STOP_SPEC,
      async execute(input, context) {
        const skillName = getStr(input, "skillName");
        if (!skillName) return { ok: false, content: { reason: "skillName is required" } };
        const startedAt = Date.now();
        const result = await manager.stop(skillName);
        // 정지도 남긴다. 살아 있다고 믿은 서버가 언제 사라졌는지가 "왜 도구가 없어졌나"의 답이다.
        traceStep(context, `skill:${skillName}`, "shutdown", {
          category: "mcp",
          status: result.ok ? "ok" : "error",
          detail: result.ok ? undefined : withoutUrls(result.reason),
          durationMs: Date.now() - startedAt,
        });
        return result.ok
          ? { ok: true, content: { message: `MCP server for '${skillName}' stopped.` } }
          : { ok: false, content: { reason: result.reason } };
      },
    },
  ];
}
