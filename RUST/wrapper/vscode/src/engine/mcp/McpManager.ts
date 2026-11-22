import type { McpServerConfig, ConnectSettings } from "../../config/schema.js";
import { mcpToolName } from "./McpBridgeTools.js";
import { preflightMcpServer, type McpPreflightStatus } from "./McpPreflight.js";
import { isSupersededByNativeForSettings } from "../tools/NativeToolProvider.js";

export interface McpStatus {
  enabled: boolean;
  servers: Array<{
    id: string;
    label: string;
    enabled: boolean;
    /**
     * `unavailable` is new (GUI_Plan 42 L0-4).
     *
     * A managed server whose sidecar this build does not ship used to report
     * `configured`, because the check only asked whether the settings looked
     * complete. They did — the catalog fills them in — so the screen showed a
     * ready server and the failure arrived later as a timeout at the user's
     * first tool call, with nothing said about the cause.
     *
     * `superseded-by-native` (GUI_Plan 43 §1.7) is not an error: the server is
     * installed and would work, but `tools.preferNative` has the built-in tools
     * serving its domain, so it publishes no bridge tool. Without a state of its
     * own it would have shown as `configured` while being unreachable — the
     * screen saying yes and the model finding nothing.
     */
    status: "disabled" | "configured" | "invalid" | "unavailable" | "superseded-by-native";
    message: string;
    bridgeTool?: string;
    /** Machine-readable reason, for a UI that wants to branch rather than print. */
    preflight?: McpPreflightStatus;
  }>;
}

export class McpManager {
  constructor(private readonly settings: ConnectSettings) {}

  status(): McpStatus {
    if (!this.settings.integrations.mcp.enabled) {
      return { enabled: false, servers: [] };
    }
    return {
      enabled: true,
      servers: this.settings.integrations.mcp.servers.map((server) => statusForServer(server, this.settings)),
    };
  }
}

function statusForServer(server: McpServerConfig, settings: ConnectSettings): McpStatus["servers"][number] {
  if (!server.enabled) return { id: server.id, label: server.label, enabled: false, status: "disabled", message: "Server is disabled." };
  if (server.transport === "stdio" && !server.command) return { id: server.id, label: server.label, enabled: true, status: "invalid", message: "stdio MCP server requires a command." };
  if (server.transport === "http" && !server.url) return { id: server.id, label: server.label, enabled: true, status: "invalid", message: "HTTP MCP server requires a URL." };

  /*
   * Managed servers are checked against what this installation actually has.
   *
   * Only managed ones: preflight makes a provenance claim, and the app has none
   * to make about a server the user configured. A custom entry keeps reporting
   * `configured`, which is the honest answer — the settings are complete, and
   * whether the command exists is the user's business.
   */
  if (server.managed) {
    const preflight = preflightMcpServer(server);
    // Reported before the readiness branches on purpose: "the built-in tools are
    // handling this" is the whole answer, and a user who then turns
    // `tools.preferNative` off needs to see the real preflight state, not a
    // stale one recorded while the server was dormant.
    if (isSupersededByNativeForSettings(server, settings)) {
      return {
        id: server.id,
        label: server.label,
        enabled: true,
        status: "superseded-by-native",
        message: "내부 기능으로 대체됨 — 이 영역은 내장 도구가 처리합니다. MCP를 쓰려면 tools.preferNative를 끄세요.",
        preflight: preflight.status,
      };
    }
    if (preflight.status !== "ready") {
      return {
        id: server.id,
        label: server.label,
        enabled: true,
        status: "unavailable",
        message: preflight.reason,
        preflight: preflight.status,
      };
    }
    return {
      id: server.id,
      label: server.label,
      enabled: true,
      status: "configured",
      message: "Bundled server is present and ready.",
      bridgeTool: mcpToolName(server.id),
      preflight: preflight.status,
    };
  }

  return { id: server.id, label: server.label, enabled: true, status: "configured", message: "Server is configured and bridge tool is registered.", bridgeTool: mcpToolName(server.id) };
}
