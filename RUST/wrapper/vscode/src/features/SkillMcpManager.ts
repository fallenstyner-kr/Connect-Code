import type { ConnectSettings, McpServerConfig } from "../config/schema.js";
import { McpLifecycle } from "../engine/mcp/McpLifecycle.js";
import { isBlockedNetworkAddress, resolveHostAddresses } from "../engine/net/SafeFetch.js";
import type { SkillIndex } from "../skills/SkillIndex.js";
import type { SkillMcpConfig } from "../skills/SkillLoader.js";

export interface SkillMcpEntry {
  skillName: string;
  config: SkillMcpConfig;
  status: "stopped" | "running";
}

export class SkillMcpManager {
  private readonly lifecycles = new Map<string, McpLifecycle>();

  constructor(
    private readonly settings: ConnectSettings,
    private readonly skillIndex: SkillIndex,
  ) {}

  getConfig(skillName: string): SkillMcpConfig | undefined {
    return this.skillIndex.list().find((r) => r.name === skillName)?.mcp;
  }

  listAll(): SkillMcpEntry[] {
    return this.skillIndex
      .list()
      .filter((r) => r.mcp)
      .map((r) => ({
        skillName: r.name,
        config: r.mcp!,
        status: this.lifecycles.has(r.name) ? ("running" as const) : ("stopped" as const),
      }));
  }

  async start(skillName: string, workspaceRoot: string): Promise<{ ok: boolean; serverId?: string; reason?: string }> {
    if (this.lifecycles.has(skillName)) {
      return { ok: true, serverId: skillName };
    }
    const config = this.getConfig(skillName);
    if (!config) return { ok: false, reason: `No MCP config found for skill '${skillName}'` };

    // SSRF check for HTTP transport
    if (config.transport === "http" && config.url) {
      try {
        const url = new URL(config.url);
        const addresses = await resolveHostAddresses(url.hostname);
        for (const addr of addresses) {
          if (isBlockedNetworkAddress(addr)) {
            return { ok: false, reason: `SSRF blocked: ${config.url} resolves to private/blocked address ${addr}` };
          }
        }
      } catch (err) {
        return { ok: false, reason: `Invalid MCP URL: ${err instanceof Error ? err.message : String(err)}` };
      }
    }

    const server: McpServerConfig = {
      id: skillName,
      label: config.name,
      transport: config.transport,
      command: config.command,
      args: config.args,
      url: config.url,
      enabled: true,
    };

    const lifecycle = new McpLifecycle(
      { ...this.settings, integrations: { ...this.settings.integrations, mcp: { enabled: true, servers: [server] } } },
      undefined,
      workspaceRoot,
    );

    try {
      const states = await lifecycle.start();
      const state = states[0];
      if (!state || state.status !== "ready") {
        await lifecycle.stop().catch(() => undefined);
        return { ok: false, reason: state?.message ?? "MCP server failed to start." };
      }
      this.lifecycles.set(skillName, lifecycle);
      return { ok: true, serverId: skillName };
    } catch (err) {
      await lifecycle.stop().catch(() => undefined);
      return { ok: false, reason: err instanceof Error ? err.message : String(err) };
    }
  }

  async stop(skillName: string): Promise<{ ok: boolean; reason?: string }> {
    const lifecycle = this.lifecycles.get(skillName);
    if (!lifecycle) return { ok: false, reason: "not_running" };
    await lifecycle.stop().catch(() => undefined);
    this.lifecycles.delete(skillName);
    return { ok: true };
  }
}
