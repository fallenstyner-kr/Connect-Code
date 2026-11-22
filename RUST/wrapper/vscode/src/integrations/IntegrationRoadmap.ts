export type IntegrationStatus = "available" | "planned";

export interface IntegrationCapability {
  id: string;
  label: string;
  phase: string;
  status: IntegrationStatus;
  summary: string;
  entryPoints: string[];
  guardrail: string;
}

export function integrationCapabilities(): IntegrationCapability[] {
  return [
    {
      id: "profile-based-provider",
      label: "Profile-based Provider",
      phase: "phase1",
      status: "available",
      summary: "openai-compat and anthropic engines with profile-based configuration. Profiles can be added/switched without reloading.",
      entryPoints: ["src/providers/ProviderFactory.ts", "src/config/schema.ts", "src/config/Settings.ts"],
      guardrail: "Only two engine values (openai-compat, anthropic) are allowed. Legacy engine names are migrated to profiles on load."
    },
    {
      id: "anthropic-prompt-cache",
      label: "Anthropic Prompt Cache",
      phase: "phase1",
      status: "available",
      summary: "Anthropic system prompt requests are sent as cache_control text blocks to reduce repeated context cost.",
      entryPoints: ["src/providers/AnthropicProvider.ts", "src/config/Settings.ts"],
      guardrail: "Only Anthropic requests receive cache_control. OpenAI-compatible providers are left unchanged."
    },
    {
      id: "mcp-bridge",
      label: "MCP Bridge (stdio / HTTP)",
      phase: "phase2",
      status: "available",
      summary: "A guarded MCP bridge foundation is available through mcp_bridge status, tool, and resource operations. Unconfigured servers degrade visibly instead of freezing.",
      entryPoints: ["src/engine/mcp/McpManager.ts", "src/engine/mcp/McpBridgeTools.ts"],
      guardrail: "MCP access is routed through the permission policy and reports task-state events for user-visible progress."
    },
    {
      id: "plugin-host",
      label: "Plugin Loader and Registry",
      phase: "phase2",
      status: "available",
      summary: "Plugin manifest parsing, registry persistence, and install/list/enable/disable lifecycle tools are available.",
      entryPoints: ["src/engine/plugins/PluginLoader.ts", "src/engine/plugins/PluginTools.ts"],
      guardrail: "Plugin manifests are validated before state changes. Unsupported permissions are rejected."
    },
    {
      id: "smart-router",
      label: "Smart Router",
      phase: "phase2",
      status: "available",
      summary: "Routes requests across multiple candidate profiles by latency and error rate. Falls back to the active profile when all candidates fail.",
      entryPoints: ["src/providers/SmartRoutingProvider.ts"],
      guardrail: "Only profiles already present in ConnectSettings.profiles are candidates. External URLs are validated by the permission policy."
    },
    {
      id: "second-brain",
      label: "Second Brain",
      phase: "phase2",
      status: "available",
      summary: "Workspace memory file persistence for AI-readable project context. Supports read, write, and topology views.",
      entryPoints: ["src/context/SecondBrain.ts"],
      guardrail: "Brain writes require permission approval. Sensitive patterns (API keys, tokens) are redacted before storage."
    },
    {
      id: "parallel-agents",
      label: "Parallel Worktree Agents",
      phase: "phase2",
      status: "available",
      summary: "Multiple agents can work in isolated git worktrees concurrently. Merge conflicts pause rather than overwrite.",
      entryPoints: ["src/engine/runtime/ParallelAgentCoordinator.ts", "src/engine/runtime/WorktreeManager.ts"],
      guardrail: "Each agent has a bounded write scope. Worktree paths are verified before cleanup."
    },
    {
      id: "goal-ralph-loop",
      label: "Goal / Ralph Loop",
      phase: "phase2",
      status: "available",
      summary: "Persistent goal loop that iterates until verified, paused, or failed. Supports verifier commands and auto-complete.",
      entryPoints: ["src/engine/runtime/GoalRuntime.ts", "src/engine/runtime/GoalStore.ts"],
      guardrail: "Verifier commands run shell-free. Injection and destructive commands are rejected."
    },
    {
      id: "plan-execute",
      label: "Plan-Execute Orchestrator",
      phase: "phase2",
      status: "available",
      summary: "Large tasks decompose into ordered phases. Each phase runs with its own runtime and verifier.",
      entryPoints: ["src/engine/runtime/PlanOrchestrator.ts", "src/engine/runtime/PlanStore.ts", "src/engine/runtime/PlanGraph.ts"],
      guardrail: "Phase transitions follow decision gate policy. Failed verifier halts the plan."
    },
    {
      id: "web-search",
      label: "Web Search (DuckDuckGo / Firecrawl)",
      phase: "phase3",
      status: "available",
      summary: "web_search tool supports DuckDuckGo (default, no key) and Firecrawl (optional, requires API key).",
      entryPoints: ["src/engine/tools/impls/WebSearch.ts"],
      guardrail: "Network requests go through the SSRF-safe fetch wrapper. Private/loopback targets are blocked."
    },
    {
      id: "telegram-bridge",
      label: "Telegram Bot Bridge",
      phase: "phase3",
      status: "planned",
      summary: "Telegram bot receives messages and dispatches them to the runtime. Allowed chat IDs are enforced.",
      entryPoints: ["src/integrations/TelegramBotBridge.ts", "src/integrations/TelegramBotStatus.ts"],
      guardrail: "Only allowedChatIds receive responses. Bot token is stored in SecretStore, never logged."
    },
    {
      id: "oauth",
      label: "OAuth (Anthropic / GitHub)",
      phase: "phase3",
      status: "planned",
      summary: "OAuth PKCE flow for Anthropic and GitHub. Access tokens are stored in SecretStore and refreshed automatically.",
      entryPoints: ["src/auth/OAuthStatus.ts"],
      guardrail: "Tokens are never logged or written to disk in plain text. Expired tokens trigger silent refresh."
    }
  ];
}

export function integrationRoadmapMarkdown(): string {
  return integrationCapabilities()
    .map((item) => [
      `## ${item.label}`,
      "",
      `- **Status**: ${item.status.toUpperCase()}`,
      `- **Phase**: ${item.phase.toUpperCase()}`,
      `- **Summary**: ${item.summary}`,
      `- **Guardrail**: ${item.guardrail}`,
      `- **Entry points**: ${item.entryPoints.join(", ")}`
    ].join("\n"))
    .join("\n\n");
}
