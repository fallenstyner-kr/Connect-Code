// Log contract: settings normalization emits no logs; no persistence or logging failure path.
import {
  createDefaultSettings,
  clampNumber,
  CONTEXT_STORE_INLINE_MESSAGE_MAX_KIB,
  CONTEXT_STORE_MAX_TOTAL_MIB,
  CONTEXT_STORE_RESTORE_MAX_BYTES,
  CONTEXT_STORE_RESUME_MAX_BYTES,
  CONTEXT_STORE_RECALL_MAX_BYTES,
  CONTEXT_STORE_RETENTION_DAYS,
  CONTEXT_STORE_SEARCH_MAX_QUERIES,
  CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS,
  CONTEXT_STORE_SEARCH_TOP_K,
  normalizeStalePolicy,
  TOOL_OUTPUT_MAX_RAW_ARTIFACT_MIB,
  TOOLS_GREP_MAX_MATCHES,
  TOOLS_READ_FILE_MAX_BYTES,
  normalizeToolOutputProfile,
  DEFAULT_RUNTIME_ITERATION_DELAY_MS,
  MAX_RUNTIME_ITERATION_DELAY_MS,
  migrateLegacySettings,
  normalizeActiveProfileId,
  normalizeAnthropicPromptCacheTtl,
  normalizeInlineThinkSplitMode,
  normalizeLanguage,
  normalizeNonInteractiveAction,
  normalizeOperationMode,
  normalizeOutputLanguage,
  normalizeParallelAgentsLiveness,
  normalizePermissionMode,
  normalizeProfiles,
  normalizeShellOs,
  normalizeStringArray,
  PROTECT_LAST_MESSAGES_DEFAULT,
  PROTECT_LAST_MESSAGES_MAX,
  PROTECT_LAST_MESSAGES_MIN,
  COMPACTION_MAX_SUMMARY_RETRIES,
  COMPACTION_MAX_TIER,
  COMPACTION_MIN_QUALITY_SCORE,
  COMPACTION_MIN_RANGE_TOKENS,
  COMPACTION_PROMOTE_AFTER_BLOCKS,
  type ConnectSettings,
} from "./schema.js";
import path from "node:path";
import { migrateLegacyMcpDefaults } from "../engine/mcp/McpLegacyMigration.js";
import { DEFAULT_COMFYUI_ENDPOINT } from "../engine/mcp/ComfyUiEndpoint.js";
import { coerceIntegerRead } from "./settingsRegistry.js";
import { withInstallationDefaults } from "./InstallationDefaults.js";
import { withBundledSkillsPath } from "../skills/BundledSkills.js";

export interface SettingsSource {
  get<T>(key: string): T | undefined;
  /**
   * Did the user (or a workspace) actually set this key, as opposed to it reading back its default?
   * Only sources whose `get` returns defaults need it — VS Code's merged configuration does
   * (`guardWorkspaceEscalation` answers from `inspect`). Without it, "set" means `get` is not `undefined`,
   * which is right for the desktop's flat layers and the CLI's settings file (Plan 167 F-05).
   */
  isExplicit?(key: string): boolean;
}

function isExplicitSetting(source: SettingsSource, key: string): boolean {
  if (source.isExplicit) return source.isExplicit(key);
  // 가드를 거치지 않고 VS Code 설정을 그대로 넘긴 호출자도 기본값을 "정함" 으로 읽지 않게 한다.
  const inspect = (source as { inspect?: (key: string) => { globalValue?: unknown; workspaceValue?: unknown; workspaceFolderValue?: unknown } | undefined }).inspect;
  if (typeof inspect === "function") {
    const layers = inspect.call(source, key);
    return layers?.globalValue !== undefined || layers?.workspaceValue !== undefined || layers?.workspaceFolderValue !== undefined;
  }
  return source.get<unknown>(key) !== undefined;
}

/**
 * Pin the execution log on regardless of stored settings.
 *
 * Requested 2026-08-09 for a debugging period: the default was already `true`,
 * but a settings file that had turned it off would still win, and during
 * debugging the log has to be there. Only `enabled` is pinned — level,
 * retention and the size cap stay under the user's control, because pinning
 * those would take away the knobs that keep the log a manageable size.
 *
 * **To go back to honouring the setting, set this to `false`.** That single
 * line is the whole switch; nothing else reads it.
 */
export const LOGGING_ALWAYS_ON = true;

export class Settings {
  /** Host entry point: missing saved values inherit the manifest installation preset. */
  static loadInstallation(source: SettingsSource = { get: () => undefined }): ConnectSettings {
    return Settings.load(withInstallationDefaults(source));
  }

  static load(rawSource?: SettingsSource): ConnectSettings {
    if (!rawSource) return createDefaultSettings();
    // 정수로 선언된 키에 소수가 저장돼 있어도 소비처에는 정수가 간다 (2026-10-01, 종합 QA BUG-008). 읽기 한 곳에서
    // 감싸므로 아래 `source.get` 호출들과 `clampNumber` 는 그대로다 — 정수가 아닌 값·모르는 키는 건드리지 않는다.
    const source: SettingsSource = { get: <T>(key: string) => coerceIntegerRead(key, rawSource.get<unknown>(key)) as T | undefined };
    const profilesInput = source.get<unknown>("profiles");
    const legacyEngine = source.get<string>("engine");
    const legacyInput = {
      profiles: profilesInput,
      activeProfileId: source.get<string>("activeProfileId"),
      engine: legacyEngine,
      model: source.get<unknown>("model"),
      endpoint: source.get<unknown>("endpoint"),
    };
    const configuredProfiles = normalizeProfiles(profilesInput, []);
    const migrated = legacyEngine && configuredProfiles.length === 0 ? migrateLegacySettings(legacyInput) : undefined;
    const profiles = configuredProfiles.length > 0 ? configuredProfiles : migrated?.profiles ?? normalizeProfiles(profilesInput);
    // VS Code returns a group object for the legacy parent key when only its
    // modern children are registered. Accept a legacy value only if boolean.
    const legacyPromptCache = source.get<unknown>("anthropic.promptCache");
    const promptCache = typeof legacyPromptCache === "boolean" ? legacyPromptCache : source.get<unknown>("anthropic.promptCache.enabled");
    const defaults = createDefaultSettings();
    return createDefaultSettings({
      profiles,
      activeProfileId: migrated?.activeProfileId ?? normalizeActiveProfileId(profiles, source.get<string>("activeProfileId")),
      mode: normalizeOperationMode(source.get<unknown>("mode")),
      language: normalizeLanguage(source.get<unknown>("language")),
      outputLanguage: normalizeOutputLanguage(source.get<unknown>("outputLanguage")),
      permissions: {
        defaultMode: normalizePermissionMode(source.get<unknown>("permissions.defaultMode")),
        toolAccess: {
          disabledTools: normalizeStringArray(source.get<unknown>("permissions.toolAccess.disabledTools")),
          protectedTools: normalizeStringArray(source.get<unknown>("permissions.toolAccess.protectedTools")),
        },
        nonInteractive: {
          defaultAction: normalizeNonInteractiveAction(source.get<unknown>("permissions.nonInteractive.defaultAction")),
        },
      },
      generation: {
        temperature: numberValue(source.get<unknown>("generation.temperature") ?? source.get<unknown>("temperature"), 0.2) ?? 0.2,
        topP: numberValue(source.get<unknown>("generation.topP") ?? source.get<unknown>("topP"), 1) ?? 1,
        topK: numberValue(source.get<unknown>("generation.topK") ?? source.get<unknown>("topK"), 40) ?? 40,
        maxOutputTokens: clampNumber(source.get<unknown>("generation.maxOutputTokens"), 0, 1_000_000, 32768),
        splitInlineThink: normalizeInlineThinkSplitMode(source.get<unknown>("generation.splitInlineThink")),
      },
      requestTimeoutMs: resolveTimeoutMs(source.get<unknown>("requestTimeoutMs"), source.get<unknown>("requestTimeout")),
      maxContextFiles: numberValue(source.get<unknown>("maxContextFiles"), 32) ?? 32,
      runtime: {
        maxIterations: clampNumber(source.get<unknown>("runtime.maxIterations"), 1, 999, 198),
        autoContinueUntilComplete: source.get<boolean>("runtime.autoContinueUntilComplete") ?? false,
        maxAutoContinues: numberValue(source.get<unknown>("runtime.maxAutoContinues"), 2) ?? 2,
        stallWarnMs: clampNumber(source.get<unknown>("runtime.stallWarnMs"), 0, 600000, 15000),
        streamIdleTimeoutMs: clampNumber(source.get<unknown>("runtime.streamIdleTimeoutMs"), 0, 3600000, 0),
        firstTokenTimeoutMs: clampNumber(source.get<unknown>("runtime.firstTokenTimeoutMs"), 0, 3600000, 300000),
        absoluteProviderAttemptTimeoutMs: clampNumber(source.get<unknown>("runtime.absoluteProviderAttemptTimeoutMs"), 60000, 7200000, 1800000),
        maxRunDurationMs: clampNumber(source.get<unknown>("runtime.maxRunDurationMs"), 300000, 86400000, 14400000),
        maxFileReadsPerRun: clampNumber(source.get<unknown>("runtime.maxFileReadsPerRun"), 5, 999, 100),
        // 도구별 이름 단위 호출 캡. 기본값은 ConversationRuntime의 TOOL_CALL_LIMITS와 같아야 한다.
        maxBashCallsPerRun: clampNumber(source.get<unknown>("runtime.maxBashCallsPerRun"), 5, 999, 100),
        maxShellCallsPerRun: clampNumber(source.get<unknown>("runtime.maxShellCallsPerRun"), 5, 999, 100),
        maxWriteFileCallsPerRun: clampNumber(source.get<unknown>("runtime.maxWriteFileCallsPerRun"), 5, 999, 120),
        maxEditFileCallsPerRun: clampNumber(source.get<unknown>("runtime.maxEditFileCallsPerRun"), 5, 999, 120),
        maxPatchFileCallsPerRun: clampNumber(source.get<unknown>("runtime.maxPatchFileCallsPerRun"), 5, 999, 120),
        maxGlobCallsPerRun: clampNumber(source.get<unknown>("runtime.maxGlobCallsPerRun"), 5, 999, 60),
        maxGrepCallsPerRun: clampNumber(source.get<unknown>("runtime.maxGrepCallsPerRun"), 5, 999, 60),
        maxBrainQueryCallsPerRun: clampNumber(source.get<unknown>("runtime.maxBrainQueryCallsPerRun"), 1, 999, 16),
        maxBrainReadCallsPerRun: clampNumber(source.get<unknown>("runtime.maxBrainReadCallsPerRun"), 1, 999, 16),
        maxBrainWriteCallsPerRun: clampNumber(source.get<unknown>("runtime.maxBrainWriteCallsPerRun"), 1, 999, 20),
        maxToolCallsPerRunDefault: clampNumber(source.get<unknown>("runtime.maxToolCallsPerRunDefault"), 1, 999, 40),
        iterationDelayMs: clampNumber(source.get<unknown>("runtime.iterationDelayMs"), 0, MAX_RUNTIME_ITERATION_DELAY_MS, DEFAULT_RUNTIME_ITERATION_DELAY_MS),
      },
      completionVerification: {
        enabled: source.get<boolean>("completionVerification.enabled") ?? false,
        command: source.get<string>("completionVerification.command")?.trim() || undefined,
        // Plan 153 §4-D: 비어 있으면 `undefined` — "설정하지 않았다" 와 "빈 명령" 을 가른다.
        lightCommand: source.get<string>("completionVerification.lightCommand")?.trim() || undefined,
        thoroughCommand: source.get<string>("completionVerification.thoroughCommand")?.trim() || undefined,
        scope: enumValue(source.get<unknown>("completionVerification.scope"), ["full", "touched"], "full"),
        mode: enumValue(source.get<unknown>("completionVerification.mode"), ["absolute", "no-regression"], "no-regression"),
        maxVerificationRetries: clampNumber(source.get<unknown>("completionVerification.maxVerificationRetries"), 0, 99, 2),
        timeoutMs: clampNumber(source.get<unknown>("completionVerification.timeoutMs"), 1000, 1800000, 180000),
      },
      ambiguityGate: {
        enabled: source.get<boolean>("ambiguityGate.enabled") ?? false,
        threshold: clampNumber(source.get<unknown>("ambiguityGate.threshold"), 0, 1, 0.35),
        maxRounds: clampNumber(source.get<unknown>("ambiguityGate.maxRounds"), 1, 99, 3),
        scope: enumValue(source.get<unknown>("ambiguityGate.scope"), ["plan", "goal", "both"], "both"),
        skipOnNonInteractive: source.get<boolean>("ambiguityGate.skipOnNonInteractive") ?? true,
        autonomousInterview: source.get<boolean>("ambiguityGate.autonomousInterview") ?? true,
        inferOnTimeout: source.get<boolean>("ambiguityGate.inferOnTimeout") ?? true,
        autonomousMaxRounds: clampNumber(source.get<unknown>("ambiguityGate.autonomousMaxRounds"), 1, 99, 1),
      },
      contextWindow: {
        maxTokens: clampNumber(source.get<unknown>("contextWindow.maxTokens"), 8000, 2000000, 200000),
        warnThresholdRatio: clampNumber(source.get<unknown>("contextWindow.warnThresholdRatio"), 0.1, 1, 0.85),
        // Plan 120 §11: contextWindow.* is the resolved source of truth; sessions.autoCompact is a
        // deprecated read-only alias consulted only when neither contextWindow key is set explicitly.
        autoCompact: source.get<boolean>("contextWindow.autoCompact") ?? source.get<boolean>("contextWindow.autoCompactOnOverflow") ?? source.get<boolean>("sessions.autoCompact") ?? true,
        autoCompactOnOverflow: source.get<boolean>("contextWindow.autoCompactOnOverflow") ?? source.get<boolean>("contextWindow.autoCompact") ?? source.get<boolean>("sessions.autoCompact") ?? true,
        compactAtTokens: clampNumber(source.get<unknown>("contextWindow.compactAtTokens"), 0, 2000000, 128000),
        compaction: {
          mode: enumValue(source.get<unknown>("contextWindow.compaction.mode"), ["semantic", "extractive"], "semantic"),
          targetRatio: clampNumber(source.get<unknown>("contextWindow.compaction.targetRatio"), 0.1, 0.9, 0.5),
          summaryMaxTokens: clampNumber(source.get<unknown>("contextWindow.compaction.summaryMaxTokens"), 500, 100000, 12000),
          timeoutMs: clampNumber(source.get<unknown>("contextWindow.compaction.timeoutMs"), 5000, 600000, 60000),
          // Plan 167 F-07 · §5: 압축 꼬리의 최근 메시지 하한(0~16, 기본 4). 정수 반올림은 `coerceIntegerRead` 가 레지스트리로 한다.
          protectLastMessages: clampNumber(source.get<unknown>("contextWindow.compaction.protectLastMessages"), PROTECT_LAST_MESSAGES_MIN, PROTECT_LAST_MESSAGES_MAX, PROTECT_LAST_MESSAGES_DEFAULT),
          // Plan 172 §13: 블록 모드(기본 off — D-14). 모르는 값은 기본. 작업공간이 켜는 값은 이 읽기 전에 가드가 버린다(workspaceForbidden).
          blocks: enumValue(source.get<unknown>("contextWindow.compaction.blocks"), ["off", "auto"], "off"),
          qualityGate: enumValue(source.get<unknown>("contextWindow.compaction.qualityGate"), ["shadow", "enforce"], "shadow"),
          minQualityScore: clampNumber(source.get<unknown>("contextWindow.compaction.minQualityScore"), COMPACTION_MIN_QUALITY_SCORE.min, COMPACTION_MIN_QUALITY_SCORE.max, COMPACTION_MIN_QUALITY_SCORE.default),
          maxSummaryRetries: clampNumber(source.get<unknown>("contextWindow.compaction.maxSummaryRetries"), COMPACTION_MAX_SUMMARY_RETRIES.min, COMPACTION_MAX_SUMMARY_RETRIES.max, COMPACTION_MAX_SUMMARY_RETRIES.default),
          maxTier: clampNumber(source.get<unknown>("contextWindow.compaction.maxTier"), COMPACTION_MAX_TIER.min, COMPACTION_MAX_TIER.max, COMPACTION_MAX_TIER.default),
          promoteAfterBlocks: clampNumber(source.get<unknown>("contextWindow.compaction.promoteAfterBlocks"), COMPACTION_PROMOTE_AFTER_BLOCKS.min, COMPACTION_PROMOTE_AFTER_BLOCKS.max, COMPACTION_PROMOTE_AFTER_BLOCKS.default),
          minRangeTokens: clampNumber(source.get<unknown>("contextWindow.compaction.minRangeTokens"), COMPACTION_MIN_RANGE_TOKENS.min, COMPACTION_MIN_RANGE_TOKENS.max, COMPACTION_MIN_RANGE_TOKENS.default),
        },
        // Plan 167 F-05: 불리언이 아니면 기본(켬). 작업공간이 켜는 값은 이 읽기 전에 가드가 버린다(workspaceMayOnlyDisable).
        serverProbe: source.get<unknown>("contextWindow.serverProbe") !== false,
        // Plan 167 F-03: 송신 전 예산 게이트. 모르는 값은 기본(enforce).
        preSendGate: enumValue(source.get<unknown>("contextWindow.preSendGate"), ["enforce", "warn"], "enforce"),
        maxTokensExplicit: isExplicitSetting(rawSource, "contextWindow.maxTokens"),
      },
      retry: {
        maxAttempts: clampNumber(source.get<unknown>("retry.maxAttempts"), 1, 99, 2),
        baseDelayMs: clampNumber(source.get<unknown>("retry.baseDelayMs"), 50, 30000, 500),
        enabledForTools: source.get<boolean>("retry.enabledForTools") ?? true,
        enabledForLLM: source.get<boolean>("retry.enabledForLLM") ?? true,
      },
      outputVisibility: {
        showStatus: source.get<boolean>("outputVisibility.showStatus") ?? source.get<boolean>("output.showStatus") ?? true,
        showToolOutput: source.get<boolean>("outputVisibility.showToolOutput") ?? source.get<boolean>("output.showToolOutput") ?? true,
        hideNonEssentialTasks: source.get<boolean>("outputVisibility.hideNonEssentialTasks") ?? false,
        hideNonEssentialMessages: source.get<boolean>("outputVisibility.hideNonEssentialMessages") ?? false,
        showHiddenSummary: source.get<boolean>("outputVisibility.showHiddenSummary") ?? false,
      },
      anthropic: {
        promptCache: typeof promptCache === "boolean" ? promptCache : true,
        promptCacheTtl: normalizeAnthropicPromptCacheTtl(source.get<unknown>("anthropic.promptCache.ttl")),
        promptCacheStatsEnabled: source.get<boolean>("anthropic.promptCache.statsEnabled") ?? true,
      },
      goal: {
        enabled: source.get<boolean>("goal.enabled") ?? true,
        maxIterations: clampNumber(source.get<unknown>("goal.maxIterations"), 1, 999, 12),
        maxAutoContinues: clampNumber(source.get<unknown>("goal.maxAutoContinues"), 1, 999, 100),
        tokenBudget: tokenBudgetSetting(source.get<unknown>("goal.tokenBudget"), 2000000, 262144),
        verifierCommand: source.get<string>("goal.verifierCommand") ?? "",
        verifierTimeoutMs: clampNumber(source.get<unknown>("goal.verifierTimeoutMs"), 5000, 600000, 120000),
        autoCompleteWithoutVerifier: source.get<boolean>("goal.autoCompleteWithoutVerifier") ?? true,
        requireVerifierForComplete: source.get<boolean>("goal.requireVerifierForComplete") ?? false,
        requireUserReviewOnNoVerifier: source.get<boolean>("goal.requireUserReviewOnNoVerifier") ?? true,
        autoResumeOnStartup: source.get<boolean>("goal.autoResumeOnStartup") ?? false,
        maxConsecutiveFailures: clampNumber(source.get<unknown>("goal.maxConsecutiveFailures"), 1, 999, 3),
        maxVerifierFailures: clampNumber(source.get<unknown>("goal.maxVerifierFailures") ?? source.get<unknown>("goal.maxConsecutiveFailures"), 1, 99, 2),
        maxVerifierOutputBytes: clampNumber(source.get<unknown>("goal.maxVerifierOutputBytes"), 1000, 100000, 12000),
        decisionScoreThreshold: clampNumber(source.get<unknown>("goal.decisionScoreThreshold"), 0, 1, 0.65),
        /*
         * Plan 153 §4-C. 알 수 없는 값은 `pass_only` 로 떨어진다 — 오타 하나로 사용자의
         * 작업물을 되돌리는 정책이 켜지면 안 된다. 되돌리기는 켜는 쪽이 명시적이어야 한다.
         */
        keepPolicy: source.get<string>("goal.keepPolicy") === "score_improvement" ? "score_improvement" : "pass_only",
      },
      plan: {
        enabled: source.get<boolean>("plan.enabled") ?? true,
        defaultMode: enumValue(source.get<unknown>("plan.defaultMode"), ["program", "decision", "mixed"], "mixed"),
        maxPhases: clampNumber(source.get<unknown>("plan.maxPhases"), 1, 99, 8),
        phaseMaxIterations: clampNumber(source.get<unknown>("plan.phaseMaxIterations"), 1, 999, 40),
        planTokenBudget: tokenBudgetSetting(source.get<unknown>("plan.planTokenBudget"), 10000000, 262144),
        maxConsecutivePhasePauses: clampNumber(source.get<unknown>("plan.maxConsecutivePhasePauses"), 1, 99, 3),
        confirmDecomposition: source.get<boolean>("plan.confirmDecomposition") ?? false,
        requireUserReviewBeforeNextPhase: source.get<boolean>("plan.requireUserReviewBeforeNextPhase") ?? false,
        decisionPolicy: enumValue(source.get<unknown>("plan.decisionPolicy") ?? source.get<unknown>("plan.decisionGatePolicy"), ["auto", "ask", "always"], "auto"),
        decisionScoreThreshold: clampNumber(source.get<unknown>("plan.decisionScoreThreshold"), 0, 1, 0.65),
        inheritGoalDefaults: source.get<boolean>("plan.inheritGoalDefaults") ?? true,
        autoCompleteWithoutVerifier: source.get<boolean>("plan.autoCompleteWithoutVerifier") ?? true,
        // Prefer plan.phaseModel (canonical); fall back to plan.decompositionModel
        // (deprecated alias) for back-compat with existing user settings.
        phaseModel: source.get<string>("plan.phaseModel") ?? source.get<string>("plan.decompositionModel"),
        llmDecomposition: source.get<boolean>("plan.llmDecomposition") ?? true,
        forceToolChoice: source.get<boolean>("plan.forceToolChoice") ?? true,
        noToolRetryAttempts: clampNumber(source.get<unknown>("plan.noToolRetryAttempts"), 0, 99, 1),
        salvageDecomposition: source.get<boolean>("plan.salvageDecomposition") ?? true,
        decomposeMaxIterations: clampNumber(source.get<unknown>("plan.decomposeMaxIterations"), 1, 99, 3),
        graphBackend: enumValue(source.get<unknown>("plan.graphBackend"), ["native", "langgraph"], "native"),
        // Coalesce an empty/blank configured path to undefined so the store's default path applies.
        // An empty string would otherwise produce a ".lock" lock path (empty base) → lock contention.
        graphCheckpointPath: source.get<string>("plan.graphCheckpointPath")?.trim() || undefined,
        graphTraceEvents: source.get<boolean>("plan.graphTraceEvents") ?? false,
        autoResumeOnStartup: source.get<boolean>("plan.autoResumeOnStartup") ?? false,
      },
      sessions: {
        // Blank → undefined so FileSessionStore uses its default path (an empty string would yield a
        // ".lock" lock path with an empty base).
        path: source.get<string>("sessions.path")?.trim() || undefined,
        autoCompact: source.get<boolean>("sessions.autoCompact") ?? true,
      },
      integrations: {
        ...defaults.integrations,
        // 105회차: GitHub 접근은 기본 꺼짐. 위 mcp 주석의 교훈대로 리터럴을 박지 않고
        // `createDefaultSettings` 의 기본값을 따른다 — 그래야 기본값을 바꿀 때 한 곳만 고친다.
        github: { enabled: source.get<boolean>("integrations.github.enabled") ?? defaults.integrations.github.enabled },
        mcp: {
          /*
           * 값이 없으면 **기본값을 따른다** — 여기에 리터럴을 박지 않는다 (2026-08-31).
           *
           * 종전에는 `?? false` 였다. 기본값이 false 이던 동안에는 같은 뜻이었지만, 사용자
           * 지시로 `createDefaultSettings` 와 설정 레지스트리의 기본값을 true 로 바꾸자
           * **이 한 줄이 그것을 되돌려 놓았다** — 새 설치는 키를 저장하지 않으므로 항상 이
           * 갈래를 타고, 켜기로 한 기본값이 앱에는 도달하지 못한다.
           *
           * `desktop/test/unit/settings-registry-wiring.test.ts` 가 이것을 잡았다: 레지스트리
           * 기본값과 여기 리터럴이 갈리는 순간 그 키는 "써도 아무것도 바뀌지 않는" 키가 된다.
           */
          enabled: source.get<boolean>("integrations.mcp.enabled") ?? defaults.integrations.mcp.enabled,
          // GUI_Plan 43 G-08: promote untouched `npx` defaults to the bundled local
          // sidecar so MCP runs in-process over stdio — no network, no Node install.
          // Applied at load, so every reader (bridge, status, inventory, resolver)
          // sees one server list and none of them re-derives it.
          /*
           * 키가 **없으면** 기본 목록, **있으면** 그 값 (2026-08-31).
           *
           * 종전에는 `mcpServers(undefined)` 가 `[]` 를 돌려주는 것을 그대로 썼다. 그래서
           * 저장된 설정에 이 키가 없는 설치 — 즉 **모든 새 설치** — 는 서버가 하나도 없는
           * 상태로 시작했다. 실측: 실제 프로필(`desktop-settings.json`)에는 키가 다섯 개뿐이고
           * MCP 관련 키는 하나도 없다. `createDefaultSettings` 가 넷을 미리 채워 두는 것이
           * 앱에는 닿지 않고 있었다.
           *
           * `undefined`(손대지 않음)와 `[]`(사용자가 전부 지움)를 구분한다. 뒤엣것을 기본값으로
           * 되살리면 사용자가 지운 서버가 재시작마다 돌아온다.
           */
          servers: migrateLegacyMcpDefaults(
            source.get<unknown>("integrations.mcp.servers") === undefined
              ? defaults.integrations.mcp.servers
              : mcpServers(source.get<unknown>("integrations.mcp.servers")),
          ).servers,
          defaultRequestTimeoutMs: clampNumber(source.get<unknown>("integrations.mcp.defaultRequestTimeoutMs"), 1000, 600000, 15000),
          maxResultBytes: clampNumber(source.get<unknown>("integrations.mcp.maxResultBytes"), 1024, 16 * 1024 * 1024, 262144),
        },
        plugins: {
          enabled: source.get<boolean>("integrations.plugins.enabled") ?? false,
          paths: normalizeStringArray(source.get<unknown>("integrations.plugins.paths")),
        },
        webSearch: {
          enabled: source.get<boolean>("integrations.webSearch.enabled") ?? false,
          provider: source.get<"duckduckgo" | "firecrawl">("integrations.webSearch.provider") === "firecrawl" ? "firecrawl" : "duckduckgo",
          maxResults: numberValue(source.get<unknown>("integrations.webSearch.maxResults"), 5) ?? 5,
        },
        calendar: {
          enabled: source.get<boolean>("integrations.calendar.enabled") ?? false,
          credentialRef: source.get<string>("integrations.calendar.credentialRef"),
          calendarId: source.get<string>("integrations.calendar.calendarId"),
        },
        // Stored as written. `resolveComfyUiEndpoint` inside the sidecar is the
        // one place that decides whether an endpoint is acceptable, so
        // normalising here would put a second copy of that rule on the read path
        // where it could drift from the one that gates the socket.
        comfyui: {
          endpoint: source.get<string>("integrations.comfyui.endpoint")?.trim() || DEFAULT_COMFYUI_ENDPOINT,
        },
        // Plan 177 §9: 엄격한 참만 켠다 — 문자열 "true" 같은 값은 꺼짐. 정책은 알려진 두 값만 받는다.
        claudeAddons: {
          enabled: source.get<unknown>("integrations.claudeAddons.enabled") === true,
          executionPolicy: source.get<unknown>("integrations.claudeAddons.executionPolicy") === "approved-components" ? "approved-components" : "instructions-only",
        },
      },
      secondBrain: {
        enabled: source.get<boolean>("secondBrain.enabled") ?? false,
        path: source.get<string>("secondBrain.path") ?? source.get<string>("brainPath") ?? source.get<string>("secondBrainRepo"),
        captureTaskData: source.get<boolean>("secondBrain.captureTaskData") ?? true,
        maxCaptureChars: clampNumber(source.get<unknown>("secondBrain.maxCaptureChars"), 1000, 100000, 12000),
        contextInjectEnabled: source.get<boolean>("secondBrain.contextInjectEnabled") ?? true,
        embedding: {
          enabled: source.get<boolean>("secondBrain.embedding.enabled") ?? true,
          mode: enumValue(source.get<unknown>("secondBrain.embedding.mode"), ["local", "remote"], "local"),
          dim: clampNumber(source.get<unknown>("secondBrain.embedding.dim"), 64, 4096, 256),
          model: source.get<string>("secondBrain.embedding.model")?.trim() || undefined,
          endpoint: source.get<string>("secondBrain.embedding.endpoint")?.trim() || undefined,
          apiKeyRef: source.get<string>("secondBrain.embedding.apiKeyRef")?.trim() || undefined,
        },
        autoIndexUsedFiles: source.get<boolean>("secondBrain.autoIndexUsedFiles") ?? false,
        format: "okf",
        retrieval: {
          mode: enumValue(source.get<unknown>("secondBrain.retrieval.mode"), ["vectorless", "vector", "hybrid"], "vectorless"),
          injectFloor: clampNumber(source.get<unknown>("secondBrain.retrieval.injectFloor"), 0, 100, 4),
          maxNotes: clampNumber(source.get<unknown>("secondBrain.retrieval.maxNotes"), 1, 99, 3),
        },
        compile: {
          enabled: source.get<boolean>("secondBrain.compile.enabled") ?? true,
          extractEntities: source.get<boolean>("secondBrain.compile.extractEntities") ?? true,
          detectContradictions: source.get<boolean>("secondBrain.compile.detectContradictions") ?? true,
          model: source.get<string>("secondBrain.compile.model")?.trim() || undefined,
        },
        obsidian: {
          emitWikilinks: source.get<boolean>("secondBrain.obsidian.emitWikilinks") ?? true,
          writeObsidianConfig: source.get<boolean>("secondBrain.obsidian.writeObsidianConfig") ?? false,
        },
      },
      smartRouter: {
        enabled: source.get<boolean>("smartRouter.enabled") ?? false,
        candidateProfileIds: normalizeStringArray(source.get<unknown>("smartRouter.candidateProfileIds")),
      },
      optional: {
        ...defaults.optional,
        grpc: {
          enabled: source.get<boolean>("optional.grpc.enabled") ?? false,
          host: source.get<string>("optional.grpc.host"),
          port: numberValue(source.get<unknown>("optional.grpc.port"), undefined),
        },
        otel: {
          enabled: source.get<boolean>("optional.otel.enabled") ?? false,
          endpoint: source.get<string>("optional.otel.endpoint"),
        },
        oauth: {
          enabled: source.get<boolean>("optional.oauth.enabled") ?? false,
          accessTokenRef: source.get<string>("optional.oauth.accessTokenRef"),
          refreshTokenRef: source.get<string>("optional.oauth.refreshTokenRef"),
          profileId: source.get<string>("optional.oauth.profileId"),
          expiresAt: source.get<string>("optional.oauth.expiresAt"),
          lastRefreshError: source.get<string>("optional.oauth.lastRefreshError"),
        },
        voice: { enabled: source.get<boolean>("optional.voice.enabled") ?? false },
        vimMode: { enabled: source.get<boolean>("optional.vimMode.enabled") ?? false },
        imagePaste: {
          enabled: source.get<boolean>("optional.imagePaste.enabled") ?? true,
          retentionDays: source.get<number>("optional.imagePaste.retentionDays") ?? 30,
        },
        telegram: {
          enabled: source.get<boolean>("optional.telegram.enabled") ?? false,
          tokenRef: source.get<string>("optional.telegram.tokenRef"),
          allowedChatIds: normalizeStringArray(source.get<unknown>("optional.telegram.allowedChatIds")),
          profileId: source.get<string>("optional.telegram.profileId"),
        },
        // Agent University bridge retired from the settings surface (user request, 2026-07-09):
        // permanently disabled — no VS Code setting or env var can activate it. Bridge/tool code
        // remains and reports "disabled".
        agentUniversity: { enabled: false },
        termux: { enabled: source.get<boolean>("optional.termux.enabled") ?? false },
        firecrawl: {
          enabled: source.get<boolean>("optional.firecrawl.enabled") ?? false,
          apiKeyRef: source.get<string>("optional.firecrawl.apiKeyRef"),
        },
        pythonRepl: {
          enabled: source.get<boolean>("optional.pythonRepl.enabled") ?? false,
          timeoutMs: numberValue(source.get<unknown>("optional.pythonRepl.timeoutMs"), undefined),
          maxOutputChars: numberValue(source.get<unknown>("optional.pythonRepl.maxOutputChars"), undefined),
        },
        advisor: { enabled: source.get<boolean>("optional.advisor.enabled") ?? false },
        notifications: {
          discord: {
            enabled: source.get<boolean>("optional.notifications.discord.enabled") ?? false,
            webhookRef: source.get<string>("optional.notifications.discord.webhookRef"),
          },
          slack: {
            enabled: source.get<boolean>("optional.notifications.slack.enabled") ?? false,
            webhookRef: source.get<string>("optional.notifications.slack.webhookRef"),
          },
        },
      },
      tools: {
        lsp: {
          enabled: source.get<boolean>("tools.lsp.enabled") ?? true,
        },
        astGrep: {
          enabled: source.get<boolean>("tools.astGrep.enabled") ?? true,
          binaryPath: stringValue(source.get<unknown>("tools.astGrep.binaryPath")),
        },
        glob: {
          // Configurable page size for the glob tool. Clamped to [1, 100000]; default 1000.
          maxResults: clampNumber(source.get<unknown>("tools.glob.maxResults"), 1, 100000, 1000),
        },
        // Plan 169 §8: grep 일치 수 상한(게이트와 독립 — 기본 500)과 read_file 바이트 상한(0 = 프로파일, 게이트 켜짐 때만 소비).
        grep: {
          maxMatches: clampNumber(source.get<unknown>("tools.grep.maxMatches"), TOOLS_GREP_MAX_MATCHES.min, TOOLS_GREP_MAX_MATCHES.max, TOOLS_GREP_MAX_MATCHES.default),
        },
        readFile: {
          maxBytes: readFileMaxBytes(source.get<unknown>("tools.readFile.maxBytes")),
        },
        shell: {
          os: normalizeShellOs(source.get<unknown>("tools.shell.os")),
        },
        bash: {
          timeoutMs: clampNumber(source.get<unknown>("tools.bash.timeoutMs"), 10000, 600000, 120000),
        },
        watchdogTimeoutMs: clampNumber(source.get<unknown>("tools.watchdogTimeoutMs"), 0, 21600000, 1800000),
        // GUI_Plan 43 §1.3 step 5. A key that is validated and persisted but read by nobody is a
        // documented recurring defect in this repo, so every one of the six is read here.
        preferNative: source.get<boolean>("tools.preferNative") ?? true,
        office: {
          enabled: source.get<boolean>("tools.office.enabled") ?? true,
        },
        browser: {
          // 같은 함정을 여기서도 막는다 — 기본값은 한 곳에서만 정한다 (2026-08-31).
          enabled: source.get<boolean>("tools.browser.enabled") ?? defaults.tools.browser.enabled,
          executablePath: stringValue(source.get<unknown>("tools.browser.executablePath")) ?? "",
          allowLoopback: source.get<boolean>("tools.browser.allowLoopback") ?? false,
          headless: source.get<boolean>("tools.browser.headless") ?? true,
        },
      },
      hooks: {
        /*
         * 형식이 틀린 값(`"true"` · `1`)은 기본값(켜짐)으로 읽는다 (종합 QA 2026-10-17, r6 L2). 작업공간 레이어의 틀린 값은 가드가 이미
         * 버리므로(`workspaceMayOnlyDisable`) 여기 닿는 것은 사용자 레이어다 — 끄는 쪽으로 읽으면 사용자 자신의 PreToolUse 거부 훅이
         * 조용히 꺼졌다. 끄려면 boolean `false` 여야 한다.
         */
        enabled: guardedFlag(source.get<unknown>("hooks.enabled"), true, true),
        disabled: normalizeStringArray(source.get<unknown>("hooks.disabled")),
        timeoutMs: clampNumber(source.get<unknown>("hooks.timeoutMs"), 100, 60000, 5000),
        contextInjection: {
          enabled: source.get<boolean>("hooks.contextInjection.enabled") ?? false,
          maxCharsPerFile: clampNumber(source.get<unknown>("hooks.contextInjection.maxCharsPerFile"), 500, 20000, 2000),
          maxTotalChars: clampNumber(source.get<unknown>("hooks.contextInjection.maxTotalChars"), 1000, 80000, 8000),
          injectReadme: source.get<boolean>("hooks.contextInjection.injectReadme") ?? true,
          injectAgentsMd: source.get<boolean>("hooks.contextInjection.injectAgentsMd") ?? true,
        },
        toolOutputTruncator: {
          enabled: source.get<boolean>("hooks.toolOutputTruncator.enabled") ?? true,
          maxOutputChars: clampNumber(source.get<unknown>("hooks.toolOutputTruncator.maxOutputChars"), 1000, 2000000, 20000),
          protectedTools: source.get<unknown>("hooks.toolOutputTruncator.protectedTools") != null
            ? normalizeStringArray(source.get<unknown>("hooks.toolOutputTruncator.protectedTools"))
            : [...defaults.hooks.toolOutputTruncator.protectedTools],
        },
        sessionRecovery: {
          todoContinuation: { enabled: source.get<boolean>("hooks.sessionRecovery.todoContinuation.enabled") ?? false },
          emptyResponseRecovery: { enabled: source.get<boolean>("hooks.sessionRecovery.emptyResponseRecovery.enabled") ?? false },
          incompleteResponseRecovery: { enabled: source.get<boolean>("hooks.sessionRecovery.incompleteResponseRecovery.enabled") ?? true },
        },
        thinkMode: {
          // 105회차 사용자 지시: 기본은 Auto — 즉 켜져 있고 전략은 auto 다.
          enabled: source.get<boolean>("hooks.thinkMode.enabled") ?? true,
          /*
           * 105회차: 화면이 다섯 값을 저장한다(off 는 `enabled:false` 로 표현하므로 여기 넷).
           * 모르는 값은 `auto` 로 접는다 — Plan 130 의 이유가 그대로 유효하다: 저장된 값이
           * 없는 설치가 화면에서 빈칸을 보면 안 된다.
           *
           * 이 목록을 넓히지 않아서 화면에서 고른 Middle/Low 가 저장 직후 `auto` 로 되돌아왔다
           * (실앱 실측). 설정의 단일 출처는 `package.json` 이고 이 로더가 그 짝이다.
           */
          strategy: (() => {
            const stored = source.get<unknown>("hooks.thinkMode.strategy");
            // 105회차: 저장된 옛 이름 `mid` 를 `medium` 으로 접는다. 지우면 Middle 을 고른
            // 설치가 모르는 값이 되어 `auto`(최고 단계)로 돌아간다.
            if (stored === "mid") return "medium";
            return stored === "always" || stored === "xhigh" || stored === "medium" || stored === "low" ? stored : "auto";
          })(),
          /*
           * 105회차: 상한을 1,000,000 으로 넓혔다.
           *
           * 종전 상한(10만, minimal 은 **1만**)이 새 기본값보다 낮았다. 그대로 두었으면
           * 기본값을 262144 로 올려도 여기서 100000 으로, minimal 은 65536 → **10000** 으로
           * 깎여 나갔다 — 설정 화면과 실제 동작이 갈리는 전형적인 자리다.
           */
          alwaysBudget: clampNumber(source.get<unknown>("hooks.thinkMode.alwaysBudget"), 1000, 1000000, 262144),
          highBudget: clampNumber(source.get<unknown>("hooks.thinkMode.highBudget"), 1000, 1000000, 262144),
          mediumBudget: clampNumber(source.get<unknown>("hooks.thinkMode.mediumBudget"), 1000, 1000000, 131072),
          minimalBudget: clampNumber(source.get<unknown>("hooks.thinkMode.minimalBudget"), 100, 1000000, 65536),
        },
      },
      skills: {
        paths: withBundledSkillsPath(normalizeStringArray(source.get<unknown>("skills.paths"))),
        ponytail: {
          mode: enumValue(source.get<unknown>("skills.ponytail.mode"), ["off", "lite", "full", "ultra"], "off"),
          showBand: source.get<boolean>("skills.ponytail.showBand") ?? true,
        },
        gstack: {
          deployEnabled: source.get<boolean>("skills.gstack.deployEnabled") ?? false,
          upgradeEnabled: source.get<boolean>("skills.gstack.upgradeEnabled") ?? false,
          managedDependency: source.get<boolean>("skills.gstack.managedDependency") ?? false,
          browseCommand: stringValue(source.get<unknown>("skills.gstack.browseCommand")) ?? "gstack",
        },
        embeddedMcp: {
          enabled: source.get<boolean>("skills.embeddedMcp.enabled") ?? true,
        },
      },
      agents: {
        catalog: {
          enabled: source.get<boolean>("agents.catalog.enabled") ?? true,
          disabledAgentIds: normalizeStringArray(source.get<unknown>("agents.catalog.disabledAgentIds")),
          overrides: agentOverrides(source.get<unknown>("agents.catalog.overrides")),
        },
      },
      backgroundTasks: {
        staleTimeoutMs: clampNumber(source.get<unknown>("backgroundTasks.staleTimeoutMs"), 60000, 86400000, 1800000),
        defaultConcurrency: clampNumber(source.get<unknown>("backgroundTasks.defaultConcurrency"), 1, 99, 3),
      },
      parallelAgents: normalizeParallelAgentsLiveness({
        allowNonGit: source.get<boolean>("parallelAgents.allowNonGit") ?? false,
        workerStartTimeoutMs: source.get<unknown>("parallelAgents.workerStartTimeoutMs"),
        heartbeatIntervalMs: source.get<unknown>("parallelAgents.heartbeatIntervalMs"),
        heartbeatTimeoutMs: source.get<unknown>("parallelAgents.heartbeatTimeoutMs"),
        workerIdleTimeoutMs: source.get<unknown>("parallelAgents.workerIdleTimeoutMs"),
        workerTimeoutMs: source.get<unknown>("parallelAgents.workerTimeoutMs"),
        supervisedTotalTimeoutMs: source.get<unknown>("parallelAgents.supervisedTotalTimeoutMs"),
        killGraceMs: source.get<unknown>("parallelAgents.killGraceMs"),
      }),
      multiEdit: {
        enabled: source.get<boolean>("multiEdit.enabled") ?? true,
        autoDelegate: source.get<boolean>("multiEdit.autoDelegate") ?? true,
        maxAgents: clampNumber(source.get<unknown>("multiEdit.maxAgents"), 1, 99, 4),
        defaultAgentCategory: enumValue(source.get<unknown>("multiEdit.defaultAgentCategory"), ["executor", "planner", "reviewer"], "executor"),
        requireNonOverlappingScopes: source.get<boolean>("multiEdit.requireNonOverlappingScopes") ?? true,
        verifierCommand: source.get<string>("multiEdit.verifierCommand") ?? "",
        maxConsecutiveAgentFailures: clampNumber(source.get<unknown>("multiEdit.maxConsecutiveAgentFailures"), 1, 99, 2),
        orchestrationMode: enumValue(source.get<unknown>("multiEdit.orchestrationMode"), ["supervised", "parallel"], "supervised"),
        maxReviewRounds: clampNumber(source.get<unknown>("multiEdit.maxReviewRounds"), 0, 99, 3),
        applyMergeOnAccept: source.get<boolean>("multiEdit.applyMergeOnAccept") ?? true,
      },
      planFirst: {
        enabled: source.get<boolean>("planFirst.enabled") ?? false,
        // 5차 독립 검토 H2 — `0` · `""` 가 승인 요구를 끄지 못한다.
        requireApproval: guardedFlag(source.get<unknown>("planFirst.requireApproval"), true, true),
        planPath: stringValue(source.get<unknown>("planFirst.planPath")) ?? ".connect-code/current-plan.md",
        templatePath: stringValue(source.get<unknown>("planFirst.templatePath")) ?? ".connect-code/plan-template.md",
        guardWriteLight: source.get<boolean>("planFirst.guardWriteLight") ?? false,
      },
      undo: {
        enabled: source.get<boolean>("undo.enabled") ?? true,
        maxCheckpoints: clampNumber(source.get<unknown>("undo.maxCheckpoints"), 1, 999, 20),
        maxFileBytes: clampNumber(source.get<unknown>("undo.maxFileBytes"), 1024, 104857600, 1048576),
        maxTotalBytes: clampNumber(source.get<unknown>("undo.maxTotalBytes"), 1024, 1073741824, 52428800),
        includeBashWorkspaceWrites: source.get<boolean>("undo.includeBashWorkspaceWrites") ?? true,
        requireConfirmationForForce: source.get<boolean>("undo.requireConfirmationForForce") ?? true,
        excludeGlobs: undoExcludeGlobs(source.get<unknown>("undo.excludeGlobs")),
        bashScanMaxFiles: clampNumber(source.get<unknown>("undo.bashScanMaxFiles"), 50, 200000, 2000),
        bashScanMaxMs: clampNumber(source.get<unknown>("undo.bashScanMaxMs"), 200, 60000, 3000),
      },
      run: {
        // 보안 스위치는 boolean 만 그대로 읽는다 (종합 QA 2026-10-17, 5차 독립 검토 H2) — `?? true` 는 `0` · `""` 를 그대로 넘겨
        // `critical && 0` 이 거짓이 됐다. 형식이 틀린 값은 안전한 쪽(묻는 쪽)으로 읽는다.
        autoApprove: guardedFlag(source.get<unknown>("run.autoApprove"), true, false),
        confirmCritical: guardedFlag(source.get<unknown>("run.confirmCritical"), true, true),
        // 종합 QA 2026-10-17, P2-7 — 엄격 모드. 기본 꺼짐.
        confirmScriptExecution: guardedFlag(source.get<unknown>("run.confirmScriptExecution"), false, true),
      },
      compatibility: {
        claudeCompat: {
          enabled: source.get<boolean>("compatibility.claudeCompat.enabled") ?? false,
          loadAgents: source.get<boolean>("compatibility.claudeCompat.loadAgents") ?? true,
          loadCommands: source.get<boolean>("compatibility.claudeCompat.loadCommands") ?? true,
          loadSkills: source.get<boolean>("compatibility.claudeCompat.loadSkills") ?? true,
          loadMcp: source.get<boolean>("compatibility.claudeCompat.loadMcp") ?? true,
          agentsPath: stringValue(source.get<unknown>("compatibility.claudeCompat.agentsPath")),
          commandsPath: stringValue(source.get<unknown>("compatibility.claudeCompat.commandsPath")),
          skillsPath: stringValue(source.get<unknown>("compatibility.claudeCompat.skillsPath")),
        },
      },
      logging: {
        execution: {
          // 상시 온으로 고정 (2026-08-09 사용자 지시, 디버깅 기간 한정).
          //
          // 기본값은 원래도 켜짐이었지만 그것만으로는 부족하다 — 이미 꺼 둔 설정 파일이
          // 있으면 그 값이 이긴다. 디버깅이 끝날 때까지는 저장된 값과 무관하게 켜져 있어야
          // 하므로 여기서 고정한다.
          //
          // **되돌리는 법**: `LOGGING_ALWAYS_ON`을 `false`로 바꾸면 저장된 설정을 다시
          // 존중한다. 그 한 줄이 전부이며, 다른 로깅 설정(level·retentionDays·용량)은
          // 고정하지 않으므로 사용자가 계속 조절할 수 있다.
          enabled: LOGGING_ALWAYS_ON || (source.get<boolean>("logging.execution.enabled") ?? true),
          retentionDays: clampNumber(source.get<unknown>("logging.execution.retentionDays"), 1, 999, 30),
          maxEntryBytes: clampNumber(source.get<unknown>("logging.execution.maxEntryBytes"), 200, 20000, 2000),
          // 하한 16은 회전 크기와 같다 — 이보다 낮추면 active segment 하나가 상한을 넘길 수
          // 있고, 그러면 quota가 지울 수 있는 것이 없는 상태가 만들어진다(GUI_Plan 46 §8.4).
          maxTotalMiB: clampNumber(source.get<unknown>("logging.execution.maxTotalMiB"), 16, 4096, 256),
          // GUI_Plan 46 S1. `enumValue` falls back to `detail` for an unknown string, so a hand-edited
          // settings file cannot switch logging into a level this build does not implement.
          level: enumValue(source.get<unknown>("logging.execution.level"), ["action", "detail", "trace"], "detail"),
          /*
           * Only an absolute path is honoured; anything else reads as "unset".
           *
           * A relative path here would resolve against whatever the current
           * working directory happens to be at the moment a log is written —
           * different for the CLI, the extension host and a worker spawned
           * inside a worktree — so the same setting would scatter logs across
           * several directories and none of them would be the one the user
           * meant. Refusing it leaves the default (beside the workspace), which
           * is a location they can actually find.
           */
          directory: absolutePathOrEmpty(source.get<unknown>("logging.execution.directory")),
        },
      },
      memory: {
        enabled: source.get<boolean>("memory.enabled") ?? true,
        longTerm: {
          enabled: source.get<boolean>("memory.longTerm.enabled") ?? true,
          path: stringValue(source.get<unknown>("memory.longTerm.path")) ?? "memory.md",
        },
        recall: {
          autoInjectEnabled: source.get<boolean>("memory.recall.autoInjectEnabled") ?? true,
          toolEnabled: source.get<boolean>("memory.recall.toolEnabled") ?? true,
          maxInjectBytes: clampNumber(source.get<unknown>("memory.recall.maxInjectBytes"), 500, 20000, 4000),
        },
      },
      /*
       * Plan 168 §11: 컨텍스트 저장소. `true` 만 켠다(형식이 틀리면 꺼짐 — 원문 영속화는 명시적으로만). 작업공간 값은 이 읽기 전에
       * 가드가 버린다(`enabled` · `directory` · `maxTotalMiB` 는 workspaceForbidden). 디렉터리는 문자열만, 앞뒤 공백을 걷는다.
       */
      contextStore: {
        enabled: source.get<unknown>("contextStore.enabled") === true,
        directory: stringValue(source.get<unknown>("contextStore.directory"))?.trim() ?? "",
        maxTotalMiB: clampNumber(source.get<unknown>("contextStore.maxTotalMiB"), CONTEXT_STORE_MAX_TOTAL_MIB.min, CONTEXT_STORE_MAX_TOTAL_MIB.max, CONTEXT_STORE_MAX_TOTAL_MIB.default),
        inlineMessageMaxKiB: clampNumber(source.get<unknown>("contextStore.inlineMessageMaxKiB"), CONTEXT_STORE_INLINE_MESSAGE_MAX_KIB.min, CONTEXT_STORE_INLINE_MESSAGE_MAX_KIB.max, CONTEXT_STORE_INLINE_MESSAGE_MAX_KIB.default),
        // Plan 170 §10: 검색 · 색인 · 복원(권한 · 보안 설정이 아니다 — 가드 없음). 형식이 틀리면 기본값.
        search: {
          maxTotalTokens: clampNumber(source.get<unknown>("contextStore.search.maxTotalTokens"), CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS.min, CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS.max, CONTEXT_STORE_SEARCH_MAX_TOTAL_TOKENS.default),
          topK: clampNumber(source.get<unknown>("contextStore.search.topK"), CONTEXT_STORE_SEARCH_TOP_K.min, CONTEXT_STORE_SEARCH_TOP_K.max, CONTEXT_STORE_SEARCH_TOP_K.default),
          maxQueries: clampNumber(source.get<unknown>("contextStore.search.maxQueries"), CONTEXT_STORE_SEARCH_MAX_QUERIES.min, CONTEXT_STORE_SEARCH_MAX_QUERIES.max, CONTEXT_STORE_SEARCH_MAX_QUERIES.default),
          stalePolicy: normalizeStalePolicy(source.get<unknown>("contextStore.search.stalePolicy")),
        },
        index: {
          readFiles: source.get<unknown>("contextStore.index.readFiles") !== false,
          messages: source.get<unknown>("contextStore.index.messages") !== false,
        },
        restore: {
          maxBytes: clampNumber(source.get<unknown>("contextStore.restore.maxBytes"), CONTEXT_STORE_RESTORE_MAX_BYTES.min, CONTEXT_STORE_RESTORE_MAX_BYTES.max, CONTEXT_STORE_RESTORE_MAX_BYTES.default),
        },
        // Plan 171 §8: 저널은 `true` 만 켠다(작업공간 값은 가드가 버린다 — workspaceForbidden). 나머지는 형식이 틀리면 기본값.
        journal: {
          enabled: source.get<unknown>("contextStore.journal.enabled") === true,
          extractRules: source.get<unknown>("contextStore.journal.extractRules") !== false,
        },
        resume: {
          inject: source.get<unknown>("contextStore.resume.inject") !== false,
          maxBytes: clampNumber(source.get<unknown>("contextStore.resume.maxBytes"), CONTEXT_STORE_RESUME_MAX_BYTES.min, CONTEXT_STORE_RESUME_MAX_BYTES.max, CONTEXT_STORE_RESUME_MAX_BYTES.default),
        },
        // Plan 170 §8.7: 회상은 `true` 만 켠다(기본 꺼짐).
        recall: {
          onTurn: source.get<unknown>("contextStore.recall.onTurn") === true,
          maxBytes: clampNumber(source.get<unknown>("contextStore.recall.maxBytes"), CONTEXT_STORE_RECALL_MAX_BYTES.min, CONTEXT_STORE_RECALL_MAX_BYTES.max, CONTEXT_STORE_RECALL_MAX_BYTES.default),
        },
        // Plan 173 §11: 보존 일수(0 = 무기한) · 사이드카의 색인 도구. 둘 다 workspaceForbidden — 작업공간 값은 이 읽기 전에 가드가 버린다.
        retentionDays: clampNumber(source.get<unknown>("contextStore.retentionDays"), CONTEXT_STORE_RETENTION_DAYS.min, CONTEXT_STORE_RETENTION_DAYS.max, CONTEXT_STORE_RETENTION_DAYS.default),
        mcp: { allowIndex: source.get<unknown>("contextStore.mcp.allowIndex") === true },
      },
      /*
       * Plan 169 §8: 도구 출력 게이트. `true` 만 켠다. `maxRawArtifactMiB` · `storeSmallSuccess` 의 작업공간 값은 이 읽기 전에 가드가
       * 버린다(workspaceForbidden).
       */
      toolOutput: {
        gate: { enabled: source.get<unknown>("toolOutput.gate.enabled") === true },
        profile: normalizeToolOutputProfile(source.get<unknown>("toolOutput.profile")),
        maxRawArtifactMiB: clampNumber(source.get<unknown>("toolOutput.maxRawArtifactMiB"), TOOL_OUTPUT_MAX_RAW_ARTIFACT_MIB.min, TOOL_OUTPUT_MAX_RAW_ARTIFACT_MIB.max, TOOL_OUTPUT_MAX_RAW_ARTIFACT_MIB.default),
        storeSmallSuccess: source.get<unknown>("toolOutput.storeSmallSuccess") === true,
      },
      warnings: migrated?.warnings ?? [],
    });
  }
}

/** `tools.readFile.maxBytes` — 0(프로파일) 또는 4,096~1,048,576. 그 밖의 값은 0. */
function readFileMaxBytes(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return TOOLS_READ_FILE_MAX_BYTES.default;
  return Math.min(TOOLS_READ_FILE_MAX_BYTES.max, Math.max(TOOLS_READ_FILE_MAX_BYTES.min, Math.floor(value)));
}

/**
 * 보안 스위치 읽기 (종합 QA 2026-10-17, 5차 독립 검토 H2): boolean 은 그대로, 없으면 `fallback`, 형식이 틀리면 `safe`.
 * 무엇이 안전한 쪽인지는 키마다 다르다 — `confirmCritical` 은 켜짐, `autoApprove` 는 꺼짐.
 */
function guardedFlag(value: unknown, fallback: boolean, safe: boolean): boolean {
  if (typeof value === "boolean") return value;
  return value === undefined || value === null ? fallback : safe;
}

/**
 * goal · plan 토큰 예산 (2026-10-23 사용자 요청: `0` = 무제한).
 *
 * `0` 은 0 그대로 둔다 — 런타임(`GoalRuntime` · `PlanOrchestrator`)은 예산이 0 이하이면 소진 판정을 하지 않는다. 양수는 종전처럼
 * `[10000, max]` 로 자른다 — 1~9,999 같은 예산은 첫 턴에 다 써서 쓸모가 없다. 음수 · 숫자가 아닌 값은 기본값이다. 예전에는 음수가
 * 하한 10000 이 됐다 — "-1 = 무제한" 으로 적은 사람에게 가장 작은 예산을 주던 셈이다. 소수는 이 함수 앞에서 `coerceIntegerRead`
 * 가 정수로 읽는다(BUG-008, 0 과 1 사이 양수는 1 — 무제한이 되지 않는다).
 */
function tokenBudgetSetting(value: unknown, max: number, fallback: number): number {
  if (value === 0) return 0;
  if (typeof value === "number" && value < 0) return fallback;
  return clampNumber(value, 10000, max, fallback);
}

function enumValue<const T extends readonly string[]>(value: unknown, allowed: T, fallback: T[number]): T[number] {
  return typeof value === "string" && allowed.includes(value) ? value : fallback;
}

/**
 * An absolute directory path, or `""` for "not configured".
 *
 * Returning `""` rather than throwing is deliberate: a bad value here must fall
 * back to the default location, not stop the app from loading its settings. The
 * caller documents why relative paths are rejected instead of resolved.
 */
function absolutePathOrEmpty(value: unknown): string {
  if (typeof value !== "string") return "";
  const trimmed = value.trim();
  return trimmed.length > 0 && path.isAbsolute(trimmed) ? trimmed : "";
}

/*
 * 실행 로그는 이 목록이 아니라 `isProductRuntimePath` 가 뺀다(설정과 무관한 바닥이고 제품 파일 이름만 본다). 여기 `LOG/**` 를 두면 이 대체
 * 기본값을 타는 실행에서만 사용자의 `LOG/` 파일이 되돌림에서 빠진다 — 2026-11-05 독립 검토 B MEDIUM-1 · LOW-1 에서 뺐다.
 */
const DEFAULT_UNDO_EXCLUDE_GLOBS = [".git/**", ".connect-code/**", "node_modules/**", ".venv/**", "out/**", "*.vsix"];

function undoExcludeGlobs(value: unknown): string[] {
  // An explicitly-configured array wins; otherwise fall back to the safe defaults.
  return Array.isArray(value) ? normalizeStringArray(value) : DEFAULT_UNDO_EXCLUDE_GLOBS;
}

/**
 * Resolve timeout to ms. `requestTimeoutMs` is already in ms; `requestTimeout` is in seconds
 * (as documented — "Provider request timeout in seconds", default 120). Never mix them with a
 * threshold heuristic: a value like 1200 would be misread as 1200 ms instead of 1200 s.
 */
function resolveTimeoutMs(rawMs: unknown, rawSeconds: unknown): number {
  const ms = numberValue(rawMs, undefined);
  if (ms !== undefined && ms > 0) return Math.min(Math.floor(ms), 3600000);
  const sec = numberValue(rawSeconds, undefined);
  if (sec !== undefined && sec > 0) return Math.min(Math.floor(sec) * 1000, 3600000);
  return 120000;
}

function numberValue(value: unknown, fallback: number | undefined): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function stringValue(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
}

function mcpServers(value: unknown): ConnectSettings["integrations"]["mcp"]["servers"] {
  if (!Array.isArray(value)) return [];
  const servers: ConnectSettings["integrations"]["mcp"]["servers"] = [];
  const ids = new Set<string>();
  for (const item of value) {
    if (!item || typeof item !== "object") continue;
    const record = item as Record<string, unknown>;
    if (typeof record.id !== "string" || !/^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(record.id) || ids.has(record.id) || typeof record.label !== "string" || record.label.trim().length === 0 || record.label.length > 256) continue;
    const transport = record.transport === "http" ? "http" : record.transport === "stdio" ? "stdio" : undefined;
    if (!transport) continue;
    servers.push({
      id: record.id,
      label: record.label,
      transport,
      command: typeof record.command === "string" && record.command.length <= 4096 ? record.command : undefined,
      args: normalizeStringArray(record.args).filter((arg) => arg.length <= 4096).slice(0, 64),
      url: typeof record.url === "string" && /^https?:\/\//i.test(record.url) && record.url.length <= 2048 ? record.url : undefined,
      enabled: record.enabled !== false,
      requestTimeoutMs: typeof record.requestTimeoutMs === "number" && record.requestTimeoutMs > 0 ? Math.min(600000, Math.floor(record.requestTimeoutMs)) : undefined,
      ...managedMetadata(record),
    });
    ids.add(record.id);
  }
  return servers;
}

/**
 * Carry the managed-catalog metadata `McpServerConfig` declares.
 *
 * This parser used to build its result field by field and simply never listed
 * these, so a managed server survived validation and came back **custom**:
 * `McpLifecycle` picks the in-process transport on `server.managed`,
 * `BuiltinMcpCatalog.isManaged` needs `catalogId`, and `McpZonePolicy` reads
 * `executionZone`. Ten call sites read fields the loader guaranteed would be
 * undefined. Nothing broke yet only because the shipped defaults carry no
 * managed entry — the shape of a defect that appears the day one is written
 * (Plan 43 §11.1 P-1, GUI_Plan 44 감사 G-2).
 *
 * Validated rather than copied: these values select a transport, so a hand-
 * edited settings file must not be able to smuggle an arbitrary one through.
 * `catalogId` is checked for shape here and for existence by
 * `McpLifecycle.validate`, which refuses an unknown entry.
 */
function managedMetadata(record: Record<string, unknown>): Partial<ConnectSettings["integrations"]["mcp"]["servers"][number]> {
  const zones = ["confidential-local", "internet-isolated", "host-structured"] as const;
  const zone = zones.find((candidate) => candidate === record.executionZone);
  const bounded = (value: unknown, max: number): string | undefined =>
    typeof value === "string" && value.trim().length > 0 && value.length <= max ? value : undefined;
  const policy = record.policy && typeof record.policy === "object" && !Array.isArray(record.policy)
    ? record.policy as Record<string, unknown>
    : undefined;
  const networks = ["none", "local", "remote"] as const;
  return {
    managed: record.managed === true ? true : undefined,
    catalogId: typeof record.catalogId === "string" && /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(record.catalogId) ? record.catalogId : undefined,
    executionZone: zone,
    source: bounded(record.source, 2048),
    version: bounded(record.version, 64),
    sourceSha256: typeof record.sourceSha256 === "string" && /^[a-f0-9]{64}$/i.test(record.sourceSha256) ? record.sourceSha256.toLowerCase() : undefined,
    license: bounded(record.license, 256),
    policy: policy
      ? {
        readOnly: typeof policy.readOnly === "boolean" ? policy.readOnly : undefined,
        network: networks.find((candidate) => candidate === policy.network),
        allowUploads: typeof policy.allowUploads === "boolean" ? policy.allowUploads : undefined,
        allowExternalUrls: typeof policy.allowExternalUrls === "boolean" ? policy.allowExternalUrls : undefined,
        telemetryDisabled: typeof policy.telemetryDisabled === "boolean" ? policy.telemetryDisabled : undefined,
      }
      : undefined,
  };
}

function agentOverrides(value: unknown): ConnectSettings["agents"]["catalog"]["overrides"] {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  const overrides: ConnectSettings["agents"]["catalog"]["overrides"] = {};
  for (const [id, raw] of Object.entries(value as Record<string, unknown>)) {
    if (!id.trim() || !raw || typeof raw !== "object" || Array.isArray(raw)) continue;
    const preferredModel = stringValue((raw as Record<string, unknown>).preferredModel);
    overrides[id.trim()] = preferredModel ? { preferredModel } : {};
  }
  return overrides;
}
