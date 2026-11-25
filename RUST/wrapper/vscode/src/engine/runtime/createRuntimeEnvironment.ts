/** Log contract: existing shared execution/trace stores retain their masking policy; Ponytail adds no independent log writer. */
import { readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { defaultSecretRef, type ApiKeyStore } from "../../config/SecretStore.js";
import { ServerCapabilityProbe, ServerCapabilityStore } from "../../providers/ServerCapabilityProbe.js";
import type { ConnectSettings, McpServerConfig, EngineId } from "../../config/schema.js";
import { effectiveContextWindow } from "../../config/schema.js";
import type { CandidateDescriptor } from "../../providers/SmartRoutingProvider.js";
import { ProviderFactory } from "../../providers/ProviderFactory.js";
import { ContextWindowRegistry } from "./ContextWindowRegistry.js";
import { TokenCalibrationStore } from "./TokenCalibrationStore.js";
import { OtelWrapper } from "../../telemetry/otel/OtelWrapper.js";
import { createMcpBridgeTools } from "../mcp/McpBridgeTools.js";
import { PluginLoader } from "../plugins/PluginLoader.js";
import { createPluginTools } from "../plugins/PluginTools.js";
import { AutoPermissionPrompter, type PermissionPrompter } from "../permissions/PermissionPrompter.js";
import { PermissionPolicy } from "../permissions/PermissionPolicy.js";
import { TrustStore } from "../permissions/TrustStore.js";
import { ToolExecutor } from "../tools/ToolExecutor.js";
import { ToolRegistry, assertBaseSpecsRegistered } from "../tools/ToolRegistry.js";
import { normalizeToolName } from "../tools/ToolName.js";
import type { ToolImplementation, ToolRunPurpose } from "../tools/specs.js";
import type { UserQuestionHandler } from "../tools/UserQuestion.js";
import type { LspAdapter } from "../tools/impls/Lsp/LspAdapter.js";
import { createBaseTools } from "../tools/impls/baseTools.js";
import { createFilesystemExtraTools } from "../tools/impls/filesystemExtras.js";
import { managedServerReadiness, shouldRegisterNativeTools } from "../tools/NativeToolProvider.js";
import { createOfficeTools } from "../tools/impls/office/officeTools.js";
import { createExtraTools } from "../tools/impls/extraTools.js";
import { createRegistryTools } from "../tools/impls/RegistryTools.js";
import { ContextToolRunState, createContextStoreTools } from "../tools/impls/contextStoreTools.js";
import { createDefaultHookRegistry, HookExecutor } from "../hooks/index.js";
import { AgentCatalog, AGENT_CATALOG } from "../agents/AgentCatalog.js";
import { loadClaudeAgents } from "../../features/ClaudeAgentLoader.js";
import { ConversationRuntime, type RuntimeSurface } from "./ConversationRuntime.js";
import { PlanFirstGuard } from "./PlanFirstGuard.js";
import { PlanStore } from "./PlanStore.js";
import type { SessionRecord } from "./Session.js";
import type { SkillIndex } from "../../skills/SkillIndex.js";
import { effectivePonytailMode, isPonytailCodingRun } from "../../skills/PonytailAddon.js";
import { loadRuntimeSkillCatalog, type AppliedSkill } from "../../skills/RuntimeSkillCatalog.js";
import { detectClaudeCompatPaths } from "../../features/ClaudeCompatDetector.js";
import { pruneAttachmentsWithGrace } from "../../application/AttachmentRetention.js";
import { setConfiguredLogsDir } from "./ExecutionLogStore.js";
import { prepareWorkspaceData } from "./WorkspaceDataMigration.js";
import type { MutationCheckpointEvent } from "./ExecutionJournal.js";
import { primeWriteFreshness } from "../tools/WriteFreshnessMemory.js";
import { ContextStoreHandle, type ContextStoreHostInfo } from "../contextStore/ContextStoreHost.js";

export interface RuntimeHostOptions {
  settings: ConnectSettings;
  secrets: ApiKeyStore;
  workspaceRoot: string;
  session?: SessionRecord;
  prompter?: PermissionPrompter;
  trustStore?: TrustStore;
  autoApprove?: boolean;
  questionHandler?: UserQuestionHandler;
  planStore?: PlanStore;
  /** Limits workflow-specific tools so lifecycle tools are only visible in their owning runtime. */
  runPurpose?: ToolRunPurpose;
  /**
   * Which room a Desktop message came from (GUI_Plan 48 §4.4).
   *
   * Passed straight through to `ConversationRuntime`, which uses it to pick the
   * turn's behaviour contract. Nothing else here branches on it: the tool
   * registry, provider and permission model must be identical for both rooms.
   */
  surface?: RuntimeSurface;
  /**
   * RUN · AUTO 프롬프트가 "되돌리는 길" 로 말할 이름 (종합 QA 2026-10-17, X2). `ConversationRuntime` 으로 그대로 간다.
   * 없으면 `/undo` 이고 프롬프트가 예전과 같다. 데스크톱만 넘긴다 — 그 호스트는 `/undo` 를 실행하지 않는다.
   */
  undoAffordance?: string;
  /**
   * 호스트 화면 언어 (종합 QA 2026-10-17, P2-8 후속). `ConversationRuntime` 으로 그대로 간다 — `outputLanguage` · `language` 가 둘 다
   * auto 일 때 응답 언어로 쓴다. 데스크톱만 넘긴다(화면 언어가 `locale` 이다). 없으면 예전과 같다(CLI · VS Code).
   */
  hostLanguage?: "ko" | "en";
  /**
   * 멈춘 실행의 부분 답을 "중단됨" assistant 로 기록에 남긴다 (종합 QA 2026-10-17, P2-6). `ConversationRuntime` 으로 그대로 간다.
   * 데스크톱만 넘긴다 — 그 화면은 다시 연 대화에서 그 답을 보여 준다. 없으면 예전과 같다(CLI · VS Code).
   */
  keepInterruptedReply?: boolean;
  /**
   * Host가 opaque ID를 현재 카탈로그에서 해석해 만든 immutable run snapshot
   * (GUI_Plan 51 §4.3.1).
   *
   * 여기서는 아무것도 해석하지 않는다. 카탈로그를 가진 호스트가 런이 **시작되기 전에**
   * 한 번 풀고, 사라진 스킬은 사용자의 입력이 아직 화면에 남아 있는 동안 거부한다.
   */
  appliedSkill?: AppliedSkill;
  /** 같은 카탈로그가 만든 색인. 있으면 `skill_lookup` 조립에 재사용해 두 번 읽지 않는다. */
  skillIndex?: SkillIndex;
  /**
   * Capability snapshot for this run (GUI_Plan 39 §4.2).
   *
   * Passed straight to `ToolExecutor`, which refuses any tool outside it. The
   * host builds it because only the host knows workspace trust and the current
   * project; assembling it here from defaults would produce a snapshot that
   * agreed with nothing.
   */
  capabilitySnapshot?: { revision: number; executableToolNames: ReadonlySet<string> };
  /** Explicit path to cli.js for subagent workers. Required in VSIX where argv[1] is not cli.js. */
  cliPath?: string;
  /** VSIX host only: real VS Code LSP adapter for lsp_* tools. CLI omits this (tools stay degraded). */
  lspAdapter?: LspAdapter;
  /** Durable execution checkpoint for orchestration runs. */
  mutationCheckpoint?: (event: MutationCheckpointEvent) => Promise<void>;
  /**
   * 쓰기 신선도 가드의 기억을 이 환경의 실행기 하나에 둔다 — 같은 id 에 빈 기록을 단 분리 사본용 (독립 검토 MEDIUM-1).
   * `ToolExecutor` 로 그대로 간다. 없으면 대화(sessionId) 범위다.
   */
  isolatedWriteFreshness?: boolean;
  /** Optional host-injected tools (e.g., Multi-Agent Management Mode `call_sub_agent`). */
  extraTools?: ToolImplementation[];
  /**
   * 호스트가 판정한 "명시된 작업공간" 인가 (Plan 168 §5.1 · Plan 166 D-05). `false` 면 컨텍스트 저장소는 `no-workspace` 로 꺼진다 —
   * VSIX 의 `workspaceFolders` 가 비어 `process.cwd()` 로 물러난 루트, 데스크톱의 열린 작업공간 없음. 없으면 CLI 규칙(루트가 홈 ·
   * 파일시스템 루트일 때만 `no-workspace`). 저장소 밖의 기능에는 영향이 없다.
   */
  workspaceExplicit?: boolean;
  /** 컨텍스트 저장소의 호스트 정보(Plan 168 §15) — 상태 문구의 호스트 · 작업자 run 의 `--context-store-disabled`. */
  contextStoreHost?: ContextStoreHostInfo;
}

/**
 * 이 환경의 컨텍스트 저장소 손잡이 (Plan 168 §15). 설정이 꺼져 있거나(기본) 작업자 플래그로 껐으면 `undefined` — 그러면 런타임은
 * 원장에 아무것도 쓰지 않고 수정 전과 같다(Plan 166 D-14). 켜져 있으면 손잡이만 만들고, 저장소는 첫 sync 에서 연다.
 */
export function contextStoreHandleFor(options: Pick<RuntimeHostOptions, "settings" | "workspaceRoot" | "workspaceExplicit" | "contextStoreHost">): ContextStoreHandle | undefined {
  const settings = options.settings.contextStore;
  if (!settings?.enabled || options.contextStoreHost?.disabledByCliFlag) return undefined;
  return new ContextStoreHandle({
    settings,
    workspaceRoot: options.workspaceRoot,
    ...(options.workspaceExplicit !== undefined ? { workspaceExplicit: options.workspaceExplicit } : {}),
    ...options.contextStoreHost,
  });
}

export async function createRuntimeEnvironment(options: RuntimeHostOptions) {
  // The immutable run snapshot also reaches child CLI workers through effective settings.
  options = { ...options, settings: { ...options.settings, skills: { ...options.settings.skills,
    ponytail: { mode: isPonytailCodingRun(options.runPurpose, options.surface) ? effectivePonytailMode(options.settings, options.session) : "off", showBand: options.settings.skills.ponytail?.showBand ?? true },
  } } };
  /*
   * 1.8.0 S3b (DESIGN §3-1) — 안전망: 작업공간 데이터 준비(레거시 이주)를 이 함수가 만드는 어떤 store 보다 먼저 기다린다.
   * 호스트(CLI · VS Code)는 이미 자기 store 를 만들기 전에 불렀으므로 여기서는 메모된 결과를 받는다. 호스트를 거치지 않는 진입점
   * (시험 · 작업자 · 새 호스트)이 빈 중앙 파일을 먼저 만들어 기존 기록을 가리는 일을 막는다. 던지지 않는다(S2 계약).
   */
  if (options.workspaceRoot) {
    await prepareWorkspaceData(options.workspaceRoot, { memoryLongTermPath: options.settings.memory?.longTerm?.path });
  }
  /*
   * Publish the configured log directory before anything can write a log.
   *
   * This is the one bootstrap every host shares (CLI, extension host, desktop
   * agent), which is what makes it the right place: a host that had to remember
   * to call this itself would be a host whose logs silently went to the default
   * directory until someone noticed.
   */
  setConfiguredLogsDir(options.settings.logging?.execution?.directory);
  // 1.8.0: 앱이 만드는 상태 · 로그 · 기억 로그는 중앙 데이터 폴더(`~/.connect-code/workspaces/…`)에 쓴다.
  // 작업공간에 생기는 것이 없으므로 작업공간의 `.gitignore` 는 더 이상 편집하지 않는다(사용자 결정 4).
  if (options.workspaceRoot) {
    /*
     * GUI_Plan 52 D-7: 붙여넣기로 쌓인 체부를 정리한다.
     *
     * 여기에 둔 이유는 위 gitignore 쓰기와 같다 — 세 호스트가 모두 지나는 **하나의
     * 부트스트랩**이다. 호스트마다 붙이면 어느 하나가 빠지고, 그러면 "정리된다고
     * 믿는 사람에게 가장 나쁜 형태의 공백"이 된다.
     *
     * await 하지 않는다. 이것은 정리이지 실행의 전제가 아니고, 부팅 경로에 파일
     * 순회를 더하면 모든 세션이 그만큼 느려진다. 실패는 삼킨다 — 첫 패스는 지우지
     * 않고 계획만 남기므로(§D-7 유예) 놓친 한 번은 다음 세션이 다시 잡는다.
     */
    void pruneAttachmentsWithGrace(
      options.workspaceRoot,
      options.settings.optional?.imagePaste?.retentionDays ?? 0,
    ).catch(() => undefined);
  }
  // Plan 121 §3.5: adaptive context-window registry, loaded per environment so a bound learned from a
  // context_overflow error persists across runs. Built BEFORE the provider (Plan 122 §5.9) so the Smart
  // Router can be given a registry-backed known-good predicate for candidate ordering. Requires a
  // workspace to key the persisted file.
  let contextWindowRegistry: ContextWindowRegistry | undefined;
  if (options.workspaceRoot) {
    contextWindowRegistry = new ContextWindowRegistry(options.workspaceRoot);
    await contextWindowRegistry.load().catch(() => undefined);
  }
  // Plan 122 §5.9: caller-owned known-good predicate — a candidate with a learned window bound for its
  // descriptor digest is tried first. The router itself never touches the registry (§3.4).
  const knownGoodCandidate = contextWindowRegistry
    ? (descriptor: CandidateDescriptor): boolean =>
        contextWindowRegistry!.lookup({
          profileId: descriptor.profileId,
          engine: descriptor.engine as EngineId,
          effectiveModel: descriptor.effectiveModel,
          providerConfigDigest: descriptor.providerConfigDigest,
        }) !== undefined
    : undefined;
  /*
   * Plan 167 F-05/F-06: the workspace's persistent server-measurement cache. One store serves both the provider
   * (`stream_options` rejection memory) and the run-start probe, so a CLI turn or a VS2022 prompt — each a new
   * process — does not probe or retry again. The probe itself exists only when `contextWindow.serverProbe` is on
   * (a workspace may only turn it off); with it off no probe request is ever made.
   */
  const serverCapabilityStore = options.workspaceRoot ? new ServerCapabilityStore(options.workspaceRoot) : undefined;
  const serverCapabilityProbe = serverCapabilityStore && options.settings.contextWindow.serverProbe !== false
    ? new ServerCapabilityProbe({ store: serverCapabilityStore, apiKeyFor: (profile) => options.secrets.getApiKey(defaultSecretRef(profile)) })
    : undefined;
  // Plan 167 F-04: token calibration samples (`.connect-code/token-calibration.json`). Read once per environment — a CLI turn or
  // VS2022 prompt is a new process, so the file is the only memory. A missing/corrupt file is "no calibration".
  let tokenCalibrationStore: TokenCalibrationStore | undefined;
  if (options.workspaceRoot) {
    tokenCalibrationStore = new TokenCalibrationStore(options.workspaceRoot);
    await tokenCalibrationStore.load().catch(() => undefined);
  }
  const provider = await ProviderFactory.create(options.settings, options.secrets, knownGoodCandidate ? { knownGood: knownGoodCandidate } : undefined, { serverCapabilityStore });
  const tools = new ToolRegistry();
  const runPurpose = options.runPurpose ?? "normal";
  const registerTool = (tool: ToolImplementation): void => {
    if (runPurpose === "plan-phase" && normalizeToolName(tool.spec.name) === "plan_decompose") return;
    tools.register(tool);
  };
  // Plan 169 §5.4: 게이트가 켜졌을 때만 read_file 스키마에 `byteOffset` 이 생긴다 — 꺼짐이면 스키마가 수정 전과 바이트 동일(V-29).
  for (const tool of createBaseTools({ readFileByteOffset: options.settings.toolOutput?.gate.enabled === true })) registerTool(tool);
  if (options.extraTools?.length) {
    for (const tool of options.extraTools) registerTool(tool);
  }
  const claudeCompat = options.settings.compatibility.claudeCompat;
  const compatPaths = claudeCompat.enabled ? detectClaudeCompatPaths(options.workspaceRoot) : {};
  /*
   * 스킬 색인 (GUI_Plan 51 §4.2.1).
   *
   * 조립 규칙은 `RuntimeSkillCatalog` 하나뿐이다 — 데스크톱의 스킬 목록과 이 색인이 서로
   * 다른 폴더를 보면, 고를 수는 있는데 적용이 안 되는 스킬이 생긴다. 호스트가 이미
   * 카탈로그를 만들었다면 그 색인을 그대로 받아 같은 파일을 두 번 읽지 않는다.
   *
   * `undefined`로 남는 것에 의미가 있다: 그 값이 스킬 MCP 도구의 등록을 막는다
   * (`extraTools.ts`). 스킬이 0개인 설치에서 그 도구들이 등록되면 동작 변경이다.
   */
  const skillIndex = options.skillIndex
    ?? (await loadRuntimeSkillCatalog({ settings: options.settings, workspaceRoot: options.workspaceRoot })).index;

  // Load .claude/agents/*.md descriptors (and Claude plugin agentPaths) into the catalog so delegate_task
  // can find them by id/category.
  let agentCatalog: AgentCatalog | undefined;
  const loadedPlugins = options.settings.integrations.plugins.enabled
    ? await new PluginLoader().load(options.settings.integrations.plugins.paths)
    : undefined;
  const agentDirsToLoad: string[] = [];
  if (claudeCompat.enabled && claudeCompat.loadAgents) {
    const agentsDir = claudeCompat.agentsPath ?? compatPaths.agentsDir;
    if (agentsDir) agentDirsToLoad.push(agentsDir);
  }
  if (loadedPlugins) {
    for (const plugin of loadedPlugins.loaded) {
      for (const ap of plugin.agentPaths ?? []) {
        if (!agentDirsToLoad.includes(ap)) agentDirsToLoad.push(ap);
      }
    }
  }
  if (agentDirsToLoad.length > 0) {
    const existingIds = new Set(AGENT_CATALOG.map((a) => a.id));
    const mergedAgents = [...AGENT_CATALOG];
    for (const dir of agentDirsToLoad) {
      const { loaded } = await loadClaudeAgents(dir, existingIds);
      for (const agent of loaded) {
        existingIds.add(agent.id);
        mergedAgents.push(agent);
      }
    }
    if (mergedAgents.length > AGENT_CATALOG.length) {
      agentCatalog = new AgentCatalog(mergedAgents);
    }
  }

  // F-08 (Plan 119): thread runPurpose through so plan_decompose's schema tightens (phases required,
  // typed items) only for the dedicated decomposition turn; normal chat keeps the loose fallback schema.
  for (const tool of createExtraTools(options.settings, options.secrets, skillIndex, agentCatalog, options.lspAdapter, runPurpose)) registerTool(tool);

  // Build effective MCP settings, optionally merging .claude/.mcp.json and Claude plugin MCP entries.
  let effectiveSettings = options.settings;
  const extraMcpConfigs: McpServerConfig[] = [];
  if (claudeCompat.enabled && claudeCompat.loadMcp) {
    const mcpJsonPath = compatPaths.mcpJson ?? path.join(options.workspaceRoot, ".claude", ".mcp.json");
    if (existsSync(mcpJsonPath)) {
      extraMcpConfigs.push(...await parseMcpJson(mcpJsonPath, undefined, options.workspaceRoot));
    }
  }
  if (loadedPlugins) {
    for (const plugin of loadedPlugins.loaded) {
      for (const mcpPath of plugin.mcpConfigPaths ?? []) {
        if (existsSync(mcpPath)) {
          extraMcpConfigs.push(...await parseMcpJson(mcpPath, plugin.rootDirectory, options.workspaceRoot));
        }
      }
    }
  }
  if (extraMcpConfigs.length > 0) {
    const existingIds = new Set(options.settings.integrations.mcp.servers.map((s) => s.id));
    const uniqueExtra: McpServerConfig[] = [];
    for (const srv of extraMcpConfigs) {
      if (existingIds.has(srv.id)) continue;
      existingIds.add(srv.id);
      uniqueExtra.push(srv);
    }
    if (uniqueExtra.length > 0) {
      effectiveSettings = {
        ...options.settings,
        integrations: {
          ...options.settings.integrations,
          mcp: {
            ...options.settings.integrations.mcp,
            enabled: true,
            servers: [...options.settings.integrations.mcp.servers, ...uniqueExtra],
          },
        },
      };
    }
  }

  if (runPurpose === "plan-phase") {
    effectiveSettings = {
      ...effectiveSettings,
      runtime: {
        ...effectiveSettings.runtime,
        maxIterations: Math.min(effectiveSettings.runtime.maxIterations, effectiveSettings.plan.phaseMaxIterations),
      },
    };
  }
  // Plan 114 (R-2): the plan_decompose turn exists solely to obtain one tool call (phases[]), but it
  // ran under the general runtime.maxIterations cap (default 8) — a model that ignores "call it once,
  // then STOP" could loop many iterations, resending the whole accumulated context each time, before
  // any phase started. Cap it the same way plan-phase already caps program-phase turns above.
  if (runPurpose === "plan-decomposition") {
    effectiveSettings = {
      ...effectiveSettings,
      runtime: {
        ...effectiveSettings.runtime,
        maxIterations: Math.min(effectiveSettings.runtime.maxIterations, effectiveSettings.plan.decomposeMaxIterations),
      },
    };
  }

  /*
   * 모호성 게이트 런의 반복 상한 (QA1029 1.7.4 재검증 CLI-R-008). 게이트 한 라운드는 "몇 번 읽어 보고 JSON 한 줄" 이면 된다. 일반
   * 반복 상한 아래서 느린 모델이 읽기 도구를 거듭 불러 한 라운드가 10 분을 썼다(실모델 7 요청 · 요청당 45~135 초). 읽기 세 번 +
   * 답 한 번으로 묶는다. 넘으면 런이 max_iterations 로 끝나 점수를 못 읽고 게이트는 열린 채(fail open) 계획으로 간다.
   */
  if (runPurpose === "ambiguity-gate") {
    effectiveSettings = {
      ...effectiveSettings,
      runtime: { ...effectiveSettings.runtime, maxIterations: Math.min(effectiveSettings.runtime.maxIterations, AMBIGUITY_GATE_MAX_ITERATIONS) },
    };
  }

  // Plan 67: size auto-compaction to the active profile's model context window when declared
  // (profile.contextTokens), so small local models compact proactively instead of relying only on
  // reactive overflow-400 recovery. No-op when the profile does not declare contextTokens.
  effectiveSettings = { ...effectiveSettings, contextWindow: effectiveContextWindow(effectiveSettings) };

  // GUI_Plan 43 §1.7: the two provider choke points sit next to each other, reading the SAME
  // settings object, because the failure they exist to prevent is the two disagreeing. The native
  // side registers the six filesystem gap-fill tools (file_info, list_dir, dir_tree, move_path,
  // read_media_file, create_dir) unless a ready managed MCP server has been chosen for that domain;
  // the MCP side drops the bridge for a server the built-in tools replace. Base tools are not part
  // of this decision and are never suppressed — see NativeToolProvider.
  if (shouldRegisterNativeTools({
    domain: "filesystem",
    preferNative: effectiveSettings.tools.preferNative,
    mcpParentEnabled: effectiveSettings.integrations.mcp.enabled,
    servers: effectiveSettings.integrations.mcp.servers,
    readiness: managedServerReadiness(effectiveSettings.integrations.mcp.servers),
  })) {
    for (const tool of createFilesystemExtraTools()) registerTool(tool);
  }
  /*
   * Excel/PowerPoint tools (Phase 2/3). Gated on `tools.office.enabled` AND on the
   * same provider decision — a domain with no managed MCP server always resolves
   * to native, which is why these are on by default.
   *
   * Asked **per domain**, not once. `excel` and `ppt` are separate `ToolDomain`s
   * with separate catalog entries, and gating both halves of the factory on the
   * Excel answer meant choosing the Excel MCP server also deleted the PowerPoint
   * tools — with no PowerPoint server configured, nothing served that domain at
   * all. Unreachable until GUI_Plan 45 S5 gave `excel` a catalog entry; real from
   * that moment.
   */
  const officeProviderInput = {
    preferNative: effectiveSettings.tools.preferNative,
    mcpParentEnabled: effectiveSettings.integrations.mcp.enabled,
    servers: effectiveSettings.integrations.mcp.servers,
    readiness: managedServerReadiness(effectiveSettings.integrations.mcp.servers),
  };
  const officeDomains = {
    excel: shouldRegisterNativeTools({ domain: "excel", ...officeProviderInput }),
    ppt: shouldRegisterNativeTools({ domain: "ppt", ...officeProviderInput }),
  };
  if (officeDomains.excel || officeDomains.ppt) {
    for (const tool of createOfficeTools(effectiveSettings, officeDomains)) registerTool(tool);
  }
  for (const tool of createMcpBridgeTools(effectiveSettings, options.workspaceRoot)) registerTool(tool);
  if (loadedPlugins) {
    for (const diagnostic of loadedPlugins.diagnostics) {
      void diagnostic;
    }
    for (const tool of createPluginTools(loadedPlugins)) registerTool(tool);
  }
  // Plan 168 §15: 분리 사본(분해 턴 · 모호성 게이트)은 세션 원장을 쓰지 않는다 — 대화 범위의 기록이 아니다.
  const contextStore = options.isolatedWriteFreshness ? undefined : contextStoreHandleFor(options);
  /*
   * Plan 170 §8.4: 저장소 도구 셋 — `createRegistryTools` 앞에. 저장소가 켜져 있고(`contextStore` 손잡이는 그때만 온다) 열 수 있을 때만
   * 등록한다 — 등록하지 않으면 레지스트리 · 실행기 어디에도 없고 요청 본문이 수정 전과 같다(D-14, V-22).
   */
  const contextToolRunState = contextStore && contextStore.availability().state === "available" ? new ContextToolRunState() : undefined;
  if (contextStore && contextToolRunState) {
    // Plan 172 독립 리뷰 F11: 블록 모드가 아니면 블록 쪽 스키마를 싣지 않는다(저장소 켜짐 · blocks=off 의 도구 목록 바이트를 블록 기능이 바꾸지 않게).
    const blocks = effectiveSettings.contextWindow.compaction.blocks === "auto";
    for (const tool of createContextStoreTools(contextStore, contextToolRunState, options.workspaceRoot, { blocks })) registerTool(tool);
  }
  for (const tool of createRegistryTools(tools, effectiveSettings)) registerTool(tool);
  assertBaseSpecsRegistered(tools);
  const permissions = new PermissionPolicy(
    effectiveSettings.permissions,
    options.workspaceRoot,
    options.session?.skillControls,
    effectiveSettings.mode,
    effectiveSettings.mode === "multi-edit" && effectiveSettings.multiEdit.enabled && effectiveSettings.multiEdit.autoDelegate,
    effectiveSettings.planFirst.planPath,
    {
      autoApprove: effectiveSettings.run.autoApprove,
      confirmCritical: effectiveSettings.run.confirmCritical,
      // 종합 QA 2026-10-17, P2-7 — 엄격 모드(스크립트 파일 실행도 확인).
      confirmScriptExecution: effectiveSettings.run.confirmScriptExecution === true,
    },
    // 86회차: [계획만] 이 이름대로 계획만 내놓게 한다. 기본 false — 켜는 것은 데스크톱뿐이다.
    effectiveSettings.planFirst.planModeOnly === true,
  );
  const planFirstGuard = new PlanFirstGuard(
    effectiveSettings.planFirst,
    options.workspaceRoot,
    // A structurally valid plan auto-satisfies the gate in ALL modes — the run does not wait for a
    // manual `/plan-first approve` click. Plan First still requires the plan file to exist and to
    // contain every required section before mutations are allowed; only the human approval is removed.
    true,
  );
  const prompter = options.prompter ?? new AutoPermissionPrompter(options.autoApprove ?? false);
  const telemetry = new OtelWrapper(effectiveSettings);
  // F-1 (Plan 105) + R-1 (Plan 106): secondBrain.enabled must be a TRUE master switch even if a user
  // explicitly turns the generic hooks.enabled pipeline switch off — Second Brain capture/context
  // hooks would otherwise be registered but never run. hooks.enabled itself now defaults to true
  // (Plan 106 R-1: it used to default false, which silently disabled always-on recovery hooks —
  // IncompleteResponseRecoveryHook, editErrorRecoveryHook, ToolOutputTruncatorHook — for every default
  // install, defeating Plan 100/104's stall fixes). Individual hooks still self-gate on their own
  // settings, so constructing the executor whenever either switch is on is safe.
  const hookExecutor = effectiveSettings.hooks.enabled || effectiveSettings.secondBrain.enabled
    ? new HookExecutor(createDefaultHookRegistry(effectiveSettings, options.workspaceRoot))
    : undefined;
  // 앞 프로세스가 세션 기록에 남긴 쓰기 신선도 기억을 되살린다 — 대화마다 프로세스에서 한 번 (2026-10-22 QA 후속, C-BUG-004).
  // 분리 사본(분해 턴 · 모호성 게이트)은 대화 범위를 쓰지 않으므로 건드리지 않는다.
  if (options.session && !options.isolatedWriteFreshness) primeWriteFreshness(options.session);
  const toolExecutor = new ToolExecutor({
    registry: tools,
    runPurpose,
    permissions,
    prompter,
    workspaceRoot: options.workspaceRoot,
    sessionId: options.session?.id,
    activeProfileId: options.session?.activeProfileId ?? effectiveSettings.activeProfileId,
    planStore: options.planStore,
    trustStore: options.trustStore,
    planFirstGuard,
    questionHandler: options.questionHandler,
    retry: effectiveSettings.retry,
    settings: effectiveSettings,
    secrets: options.secrets,
    cliPath: options.cliPath,
    hookExecutor,
    capabilitySnapshot: options.capabilitySnapshot,
    emit: () => undefined,
    mutationCheckpoint: options.mutationCheckpoint,
    ...(options.isolatedWriteFreshness ? { isolatedWriteFreshness: true } : {}),
    // Plan 169: 게이트가 켜져 있을 때만 저장소를 넘긴다 — 꺼져 있으면 옵션 객체가 예전과 같다.
    ...(contextStore && effectiveSettings.toolOutput?.gate.enabled === true ? { contextStore } : {}),
    // Plan 170: 저장소 도구가 있을 때만 — 없으면 옵션 객체가 예전과 같다.
    ...(contextToolRunState ? { contextToolRunState } : {}),
  });
  const runtime = new ConversationRuntime({
    provider,
    tools,
    toolExecutor,
    settings: effectiveSettings,
    session: options.session,
    telemetry,
    hookExecutor,
    runPurpose,
    surface: options.surface,
    // 없으면 넘기지 않는다 — CLI · VS Code 의 옵션 객체가 예전과 같다(종합 QA 2026-10-17, X2).
    ...(options.undoAffordance ? { undoAffordance: options.undoAffordance } : {}),
    // 없으면 넘기지 않는다 — 같은 이유 (P2-8 후속).
    ...(options.hostLanguage ? { hostLanguage: options.hostLanguage } : {}),
    // 없으면 넘기지 않는다 — 같은 이유 (P2-6).
    ...(options.keepInterruptedReply ? { keepInterruptedReply: true } : {}),
    appliedSkill: options.appliedSkill,
    contextWindowRegistry,
    serverCapabilityProbe,
    tokenCalibrationStore,
    // 단계 상한으로 줄이기 전의 값 — 반복 예산 연장의 총량 상한이다 (종합 QA 2026-10-17, 1.6.48 회귀). plan-phase 만 싣는다.
    ...(runPurpose === "plan-phase" ? { phaseIterationCeiling: options.settings.runtime.maxIterations } : {}),
    // Plan 168: 저장소가 꺼져 있으면(기본) 넘기지 않는다 — 옵션 객체가 예전과 같다.
    ...(contextStore ? { contextStore } : {}),
  });
  // C-6 전환 스위치 — CONNECT_CODE_RUST_ENGINE 가 있으면 실행 루프만 Rust 엔진으로 넘긴다 (vsix_plan/03 §2).
  // 변수가 없으면 아래 그대로 = 원본과 동작 동일 (계획 §2, 설정 키 317개 유지).
  const rustEngine = process.env.CONNECT_CODE_RUST_ENGINE;
  const runtimeOut = rustEngine
    ? ((await import("./RustRuntimeProxy.js")).createRustRuntimeProxy(options) as unknown as ConversationRuntime)
    : runtime;
  return { runtime: runtimeOut, provider, tools, permissions, toolExecutor, trustStore: options.trustStore, telemetry, skillIndex, planFirstGuard, contextStore };
}

function expandPluginPlaceholders(input: string, pluginRoot?: string, workspaceRoot?: string): string {
  return input.replace(/\$\{([^}]+)\}/g, (match, expr: string) => {
    const [rawKey, defaultVal] = expr.split(":-", 2);
    const key = rawKey.trim();
    if (key === "CLAUDE_PLUGIN_ROOT") return pluginRoot ?? defaultVal ?? match;
    if (key === "WORKSPACE_ROOT" || key === "workspaceFolder") return workspaceRoot ?? defaultVal ?? match;
    const envVal = process.env[key];
    return envVal && envVal.length > 0 ? envVal : (defaultVal ?? match);
  });
}

async function parseMcpJson(filePath: string, pluginRoot?: string, workspaceRoot?: string): Promise<McpServerConfig[]> {
  try {
    const raw = await readFile(filePath, "utf8");
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    const servers = (parsed.mcpServers ?? parsed.servers ?? parsed) as Record<string, unknown> | undefined;
    if (!servers || typeof servers !== "object") return [];
    const results: McpServerConfig[] = [];
    for (const [name, cfg] of Object.entries(servers)) {
      if (!cfg || typeof cfg !== "object") continue;
      const c = cfg as Record<string, unknown>;
      const command = typeof c.command === "string" ? expandPluginPlaceholders(c.command, pluginRoot, workspaceRoot) : undefined;
      const url = typeof c.url === "string" ? expandPluginPlaceholders(c.url, pluginRoot, workspaceRoot) : undefined;
      if (!command && !url) continue;
      const rawType = typeof c.type === "string" ? c.type.toLowerCase() : "";
      const isHttp = rawType === "http" || rawType === "sse" || rawType === "streamable-http" || (!command && Boolean(url));
      const env: Record<string, string> = {};
      if (c.env && typeof c.env === "object") {
        for (const [k, v] of Object.entries(c.env as Record<string, unknown>)) {
          if (typeof v === "string") env[k] = expandPluginPlaceholders(v, pluginRoot, workspaceRoot);
          else if (typeof v === "number" || typeof v === "boolean") env[k] = String(v);
        }
      }
      if (pluginRoot && !env.CLAUDE_PLUGIN_ROOT) {
        env.CLAUDE_PLUGIN_ROOT = pluginRoot;
      }
      results.push({
        id: `claude-compat:${name}`,
        label: name,
        transport: isHttp ? "http" : "stdio",
        command,
        args: Array.isArray(c.args) ? (c.args as unknown[]).filter((a): a is string => typeof a === "string").map((a) => expandPluginPlaceholders(a, pluginRoot, workspaceRoot)) : [],
        url,
        env: Object.keys(env).length > 0 ? env : undefined,
        enabled: c.disabled === true ? false : c.enabled !== false,
        // The repository wrote this, not the user (감사 P0-5). `McpLifecycle`
        // reads this to decide whether the definition has earned a child
        // process; without it, a file dropped in a clone was indistinguishable
        // from a server the user configured.
        origin: "workspace" as const,
      });
    }
    return results;
  } catch {
    return [];
  }
}

/** 모호성 게이트 한 라운드의 반복 상한 — 읽기 3 번 + 답 1 번 (QA1029 1.7.4 재검증 CLI-R-008). */
export const AMBIGUITY_GATE_MAX_ITERATIONS = 4;
