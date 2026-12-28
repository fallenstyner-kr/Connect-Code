/**
 * New-install preset selected by Plan 180. Values belong to the manifest registry.
 * Existing explicit settings, including false/zero/empty arrays, take precedence.
 * Log contract: no I/O or logging; only fresh in-memory default values are returned.
 *
 * 2026-10-28 사용자 결정: 개인 경로(`secondBrain.path` · `skills.paths`)는 배포 기본값이 아니다. 두 키는 이 목록에서
 * 뺐다 — 남겨 두면 기본값이 비어 있어도 CLI · 데스크톱에서 `""` · `[]` 를 "설치 기본값" 으로 채워 넣어, 1.6.50 의
 * "설정 안 됨"(undefined → 레거시 별칭 `brainPath` 가 이어받음)과 갈린다. 목록 밖이면 종전 로더가 그대로 정한다.
 * `integrations.mcp.servers` 는 개인 항목(`rea`)만 빼고 목록에 남는다.
 */
import { GENERATED_SETTINGS } from "./settingsRegistry.generated.js";
import type { SettingsSource } from "./Settings.js";
import { DEFAULT_PROFILES, INSTALLATION_PROFILES } from "./schema.js";

export const INSTALLATION_DEFAULT_KEYS: readonly string[] = [
  "mode",
  "language",
  "outputLanguage",
  "requestTimeout",
  "maxContextFiles",
  "profiles",
  "activeProfileId",
  "generation.temperature",
  "generation.topK",
  "generation.maxOutputTokens",
  "anthropic.promptCache.enabled",
  "anthropic.promptCache.ttl",
  "smartRouter.enabled",
  "permissions.nonInteractive.defaultAction",
  "memory.recall.maxInjectBytes",
  "runtime.maxIterations",
  "runtime.autoContinueUntilComplete",
  "runtime.maxAutoContinues",
  "runtime.firstTokenTimeoutMs",
  "runtime.maxFileReadsPerRun",
  "runtime.maxBashCallsPerRun",
  "runtime.maxShellCallsPerRun",
  "runtime.maxWriteFileCallsPerRun",
  "runtime.maxEditFileCallsPerRun",
  "runtime.maxPatchFileCallsPerRun",
  "runtime.maxGlobCallsPerRun",
  "runtime.maxGrepCallsPerRun",
  "runtime.maxBrainQueryCallsPerRun",
  "runtime.maxBrainReadCallsPerRun",
  "runtime.maxBrainWriteCallsPerRun",
  "runtime.maxToolCallsPerRunDefault",
  "runtime.iterationDelayMs",
  "completionVerification.maxVerificationRetries",
  "ambiguityGate.enabled",
  "ambiguityGate.threshold",
  "ambiguityGate.maxRounds",
  "ambiguityGate.autonomousMaxRounds",
  "contextWindow.warnThresholdRatio",
  "contextWindow.compactAtTokens",
  "contextWindow.compaction.targetRatio",
  "contextWindow.compaction.summaryMaxTokens",
  "contextWindow.compaction.blocks",
  "contextStore.enabled",
  "contextStore.journal.enabled",
  "toolOutput.gate.enabled",
  "retry.maxAttempts",
  "outputVisibility.showStatus",
  "outputVisibility.showToolOutput",
  "outputVisibility.hideNonEssentialTasks",
  "outputVisibility.hideNonEssentialMessages",
  "goal.maxIterations",
  "goal.maxAutoContinues",
  "goal.tokenBudget",
  "goal.requireUserReviewOnNoVerifier",
  "goal.maxConsecutiveFailures",
  "goal.maxVerifierFailures",
  "goal.maxVerifierOutputBytes",
  "goal.decisionScoreThreshold",
  "plan.maxPhases",
  "plan.phaseMaxIterations",
  "plan.planTokenBudget",
  "plan.maxConsecutivePhasePauses",
  "plan.confirmDecomposition",
  "plan.decisionPolicy",
  "plan.llmDecomposition",
  "plan.noToolRetryAttempts",
  "plan.decomposeMaxIterations",
  "plan.graphTraceEvents",
  "planFirst.planPath",
  "backgroundTasks.defaultConcurrency",
  "parallelAgents.allowNonGit",
  "multiEdit.enabled",
  "multiEdit.maxAgents",
  "multiEdit.maxConsecutiveAgentFailures",
  "hooks.timeoutMs",
  "hooks.contextInjection.maxCharsPerFile",
  "hooks.contextInjection.maxTotalChars",
  "hooks.contextInjection.injectReadme",
  "hooks.toolOutputTruncator.maxOutputChars",
  "hooks.sessionRecovery.todoContinuation.enabled",
  "hooks.sessionRecovery.emptyResponseRecovery.enabled",
  "hooks.thinkMode.enabled",
  "hooks.thinkMode.highBudget",
  "hooks.thinkMode.mediumBudget",
  "hooks.thinkMode.minimalBudget",
  "integrations.mcp.enabled",
  "integrations.mcp.servers",
  "integrations.mcp.defaultRequestTimeoutMs",
  "integrations.plugins.enabled",
  "integrations.webSearch.enabled",
  "integrations.github.enabled",
  "secondBrain.enabled",
  "secondBrain.contextInjectEnabled",
  "secondBrain.autoIndexUsedFiles",
  "secondBrain.retrieval.mode",
  "secondBrain.compile.extractEntities",
  "secondBrain.obsidian.writeObsidianConfig",
  "skills.ponytail.mode",
  "skills.gstack.upgradeEnabled"
];
/**
 * VS Code 설정 화면에는 프로그램처럼 "설정 안 함"(빈 값 · 빈 목록)으로 보이지만, 데스크톱 호스트 없는 경로는
 * 이 값으로 동작해 왔다. 사용자가 값을 정하지 않았을 때만 쓴다.
 */
const UNSHOWN: Readonly<Record<string, unknown>> = {
  profiles: INSTALLATION_PROFILES,
  activeProfileId: "default-openai-compatible",
  "generation.topK": 20,
  "generation.maxOutputTokens": 65536,
  "hooks.contextInjection.maxCharsPerFile": 20000,
  "hooks.thinkMode.highBudget": 32768,
  "hooks.thinkMode.mediumBudget": 16384,
  "hooks.thinkMode.minimalBudget": 8096,
  "integrations.mcp.servers": [
    {"id": "playwright", "label": "Playwright (browser automation)", "transport": "stdio", "command": "npx", "args": ["-y", "@playwright/mcp@latest"], "enabled": true, "requestTimeoutMs": 30000},
    {"id": "filesystem", "label": "Filesystem", "transport": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem"], "enabled": true, "requestTimeoutMs": 15000},
    {"id": "comfyui-image", "label": "ComfyUI Image MCP", "transport": "stdio", "command": "connect-mcp-comfyui-image", "args": [], "enabled": false, "requestTimeoutMs": 60000, "managed": true, "catalogId": "comfyui-image", "executionZone": "confidential-local", "source": "connect-code/local-comfyui-mcp", "version": "1.0.0", "license": "MIT", "policy": {"network": "local", "allowUploads": false, "allowExternalUrls": false, "telemetryDisabled": true}},
    {"id": "excel", "label": "Excel MCP (python)", "transport": "stdio", "command": "connect-mcp-excel", "args": [], "enabled": true, "requestTimeoutMs": 60000, "managed": true, "catalogId": "excel", "executionZone": "confidential-local", "source": "connect-code/local-office-mcp", "version": "1.0.0", "license": "MIT", "policy": {"readOnly": false, "network": "none", "allowUploads": false, "telemetryDisabled": true}},
    {"id": "ppt", "label": "PowerPoint MCP (python)", "transport": "stdio", "command": "connect-mcp-ppt", "args": [], "enabled": true, "requestTimeoutMs": 60000, "managed": true, "catalogId": "ppt", "executionZone": "confidential-local", "source": "connect-code/local-office-mcp", "version": "1.0.0", "license": "MIT", "policy": {"readOnly": false, "network": "none", "allowUploads": false, "telemetryDisabled": true}},
  ],
};

const selected = new Set(INSTALLATION_DEFAULT_KEYS);
const defaults = new Map<string, unknown>(GENERATED_SETTINGS
  .filter((setting) => selected.has(setting.key))
  .map((setting) => [setting.key, Object.hasOwn(UNSHOWN, setting.key) ? UNSHOWN[setting.key] : setting.default]));

export function installationDefault<T = unknown>(key: string): T | undefined {
  const value = defaults.get(key);
  return value === undefined ? undefined : structuredClone(value) as T;
}

export function installationSettings(): Record<string, unknown> {
  return Object.fromEntries(INSTALLATION_DEFAULT_KEYS.map((key) => [key, installationDefault(key)]));
}

/** Supply missing values while retaining legacy aliases and connection ownership. */
export function withInstallationDefaults(source: SettingsSource): SettingsSource {
  const aliases: Readonly<Record<string, readonly string[]>> = {
    "generation.temperature": ["temperature"], "generation.topP": ["topP"], "generation.topK": ["topK"],
    "outputVisibility.showStatus": ["output.showStatus"], "outputVisibility.showToolOutput": ["output.showToolOutput"],
    "plan.decisionPolicy": ["plan.decisionGatePolicy"],
    "secondBrain.path": ["brainPath", "secondBrainRepo"],
  };
  const isExplicit = (key: string): boolean => {
      if (source.isExplicit) return source.isExplicit(key);
      const inspect = (source as SettingsSource & { inspect?: (key: string) => { globalValue?: unknown; workspaceValue?: unknown; workspaceFolderValue?: unknown } | undefined }).inspect;
      if (inspect) {
        const layers = inspect.call(source, key);
        return layers?.globalValue !== undefined || layers?.workspaceValue !== undefined || layers?.workspaceFolderValue !== undefined;
      }
      return source.get(key) !== undefined;
  };
  const profilesForActive = (value: unknown): Array<{ id: string }> => {
    const profiles = Array.isArray(value) ? structuredClone(value) as Array<{ id: string }> : installationDefault<Array<{ id: string }>>("profiles") ?? [];
    const legacy = DEFAULT_PROFILES.find((profile) => profile.id === source.get<string>("activeProfileId"));
    if (legacy && !profiles.some((profile) => profile.id === legacy.id)) profiles.push(structuredClone(legacy));
    return profiles;
  };
  return {
    isExplicit,
    get<T>(key: string): T | undefined {
      const read = source.get<T>(key);
      // VS Code 는 정하지 않은 키에도 화면의 기본값을 돌려준다.
      const value = read !== undefined && Object.hasOwn(UNSHOWN, key) && (read === null || !isExplicit(key))
        ? structuredClone(UNSHOWN[key]) as T : read;
      if (key === "profiles" && !isExplicit(key)) {
        if (isExplicit("engine")) return undefined;
        if (isExplicit("activeProfileId")) return profilesForActive(value) as T;
      }
      if (!isExplicit(key) && aliases[key]?.some((alias) => isExplicit(alias))) return undefined;
      if (value !== undefined) return value;
      if (aliases[key]?.some((alias) => source.get(alias) !== undefined)) return undefined;
      if (key === "profiles" && isExplicit("engine")) return undefined;
      if (key === "profiles") {
        return profilesForActive(undefined) as T;
      }
      if (key === "activeProfileId" && (source.get("profiles") !== undefined || source.get("engine") !== undefined)) return undefined;
      return installationDefault<T>(key);
    },
  };
}
