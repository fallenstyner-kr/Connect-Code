import { mkdir, realpath, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { githubBlockedMessage, urlReachesGithub } from "../../net/GithubAccess.js";
import type { ApiKeyStore } from "../../../config/SecretStore.js";
import type { ConnectSettings } from "../../../config/schema.js";
import { agentUniversityStatus } from "../../../integrations/AgentUniversityBridge.js";
import { calendarStatus } from "../../../integrations/CalendarStatus.js";
import { GoogleCalendarClient, googleCalendarId, resolveGoogleCalendarAccessToken } from "../../../integrations/GoogleCalendarClient.js";
import { telegramStatus } from "../../../integrations/TelegramBotStatus.js";
import { otelStatus } from "../../../telemetry/otel/OtelWrapper.js";
import { oauthStatus } from "../../../auth/OAuthStatus.js";
import { readBodyWithTimeout, safeFetch } from "../../net/SafeFetch.js";
import { looksLikeHtml } from "../output/OutputClassifier.js";
import { extractHtmlDocument } from "../output/selectors/html.js";
import { describeFetchFailure } from "../../net/FetchFailure.js";
import { ParallelAgentTaskStore } from "../../runtime/ParallelAgentCoordinator.js";
import { MultiEditStore, normalizeOrchestrationMode, type MultiEditPlan } from "../../runtime/MultiEditStore.js";
import { MultiEditOrchestrator } from "../../runtime/MultiEditOrchestrator.js";
import { SubagentRunner, applyAgentBranchMerges, cliWorkerLifecycle, previewAgentBranchMerges, worktreeBackedLifecycle, type AgentMergeResult } from "../../runtime/SubagentRunner.js";
import { resolveLanguageSetting } from "../../../i18n/index.js";
import { formatLivenessSummary, type WorkerLivenessSnapshot } from "../../runtime/WorkerHeartbeat.js";
import { lookupRun, redactDigest } from "../../runtime/RunHistoryService.js";
import { MergeCoordinator } from "../../runtime/MergeCoordinator.js";
import { checkWorktreeSourcePreflight } from "../../runtime/WorktreeManager.js";
import { decomposePlan, normalizePhaseDependsOn, normalizePhaseId, pushPlanEvent, sanitizePhaseDependencies, type PhaseRecord } from "../../runtime/PlanStore.js";
import { WorkerTaskStore } from "../../runtime/WorkerTaskStore.js";
import { workspaceStatePaths } from "../../runtime/WorkspaceDataPaths.js";
import { memoryLogFile } from "../../runtime/MemoryLogPath.js";
import { displayDataPath } from "../../runtime/WorkspaceDataMigration.js";
import { OkfVaultStore } from "../../runtime/OkfVaultStore.js";
import { AGENT_MERGE_NOT_APPROVED, type ToolExecutionContext, type ToolImplementation, type ToolRunPurpose, type ToolSpec } from "../specs.js";
import { runWebSearch } from "./WebSearch.js";
import { SkillIndex } from "../../../skills/SkillIndex.js";
import { createLspTools } from "./Lsp/lspTools.js";
import type { LspAdapter } from "./Lsp/LspAdapter.js";
import { createAstGrepTools } from "./AstGrep/astGrepTools.js";
import { AgentCatalog } from "../../agents/AgentCatalog.js";
import { createDelegateTaskTool } from "./delegateTaskTool.js";
import { createBackgroundDelegationTools } from "./backgroundDelegationTools.js";
import { createSkillMcpTools } from "./skillMcpTools.js";
import { SkillMcpManager } from "../../../features/SkillMcpManager.js";
// Plan 131 CR-01/CR-02: the launch cap and its projection live in MultiAgentLaunchGuard so the policy
// has ONE implementation (a local copy of the constant here is how two divergent thresholds start).
// Max multi_agent(start=true) launches per session within a 10-minute window before the loop guard
// forces a terminal stop-and-report (defends against the orchestrator re-launching sub-agents whose
// worktree changes are never merged into the working tree).
import { evaluateMultiAgentLaunchGuard } from "../../runtime/MultiAgentLaunchGuard.js";

export const EXTRA_TOOL_SPECS: ToolSpec[] = [
  {
    name: "web_fetch",
    description: "Fetch a URL when network tools are enabled.",
    inputSchema: { type: "object", required: ["url"], properties: { url: { type: "string" } } },
    permission: "network",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "web_search",
    description: "Search the configured web search provider.",
    inputSchema: { type: "object", required: ["query"], properties: { query: { type: "string" } } },
    permission: "network",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "agent_university_status",
    description: "Probe the optional Agent University bridge endpoint.",
    inputSchema: { type: "object", properties: {} },
    permission: "network",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "calendar_status",
    description: "Report Google Calendar integration state before calendar network access.",
    inputSchema: { type: "object", properties: {} },
    permission: "network",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "calendar_list_events",
    description: "List upcoming Google Calendar events when calendar integration is configured.",
    inputSchema: {
      type: "object",
      properties: {
        maxResults: { type: "number" },
        timeMin: { type: "string" },
        timeMax: { type: "string" },
      },
    },
    permission: "network",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "telegram_status",
    description: "Report Telegram bot integration state without exposing the bot token.",
    inputSchema: { type: "object", properties: {} },
    permission: "network",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "otel_status",
    description: "Report OpenTelemetry status without emitting prompts, file content, messages, or secrets.",
    inputSchema: { type: "object", properties: {} },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "oauth_status",
    description: "Report OAuth credential status without exposing token values.",
    inputSchema: { type: "object", properties: {} },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "lsp_query",
    description: "Query language-server style project facts.",
    inputSchema: { type: "object", required: ["query"], properties: { query: { type: "string" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "sandbox_probe",
    description: "Inspect runtime sandbox capabilities.",
    inputSchema: { type: "object", properties: {} },
    permission: "execute-light",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "doctor_report",
    description: "Save a diagnostics report. Without `path` it goes to this workspace's app data folder; a given `path` must be inside the workspace.",
    inputSchema: { type: "object", properties: { path: { type: "string" } } },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "plan_decompose",
    description: "Create a new ordered phase plan from an objective. Use only during plan decomposition; this does not run or complete an existing phase.",
    inputSchema: { type: "object", required: ["objective"], properties: { objective: { type: "string" }, maxPhases: { type: "number" }, phases: { type: "array", description: "Optional LLM-generated phase list; falls back to built-in template when absent." } } },
    permission: "internal",
    hostSupport: { vsix: true, cli: true },
  },
  // Plan 124 (F-03): goal-iteration progress signal. Registered ONLY for runPurpose="goal-iteration"
  // (see createExtraTools), so it never appears in normal chat/plan runs. Lets the model tell the goal
  // loop whether it made progress with more to do ("continue" → another bounded iteration, no user
  // gate), is stuck ("blocked" → pause for the user), or believes the work is done ("ready_to_verify"
  // → run the verifier/user-review gate). Absent/other → the loop keeps its pre-F-03 gate behavior.
  {
    name: "goal_progress",
    description: "Report your progress on the CURRENT goal at the end of this turn. decision='continue' when you made progress but have more work to do (you get another iteration, no user approval needed); decision='blocked' when you cannot proceed without user input; decision='ready_to_verify' when you believe the goal's work is complete and ready for verification. Call this at most once per turn.",
    inputSchema: { type: "object", required: ["decision"], properties: { decision: { type: "string", enum: ["continue", "blocked", "ready_to_verify"] }, note: { type: "string", description: "Optional one-line status note." } } },
    permission: "internal",
    hostSupport: { vsix: true, cli: true },
  },
  // Plan 124 (R-04/V-03): plan-phase terminal signal. Registered ONLY for runPurpose="plan-phase" (see
  // createExtraTools), so it never appears in goal/normal/decomposition runs. Lets the model tell the
  // orchestrator that the phase's acceptance is ALREADY satisfied (no new edit needed — e.g. the target
  // already exists) instead of being forced by the no-op guard to make a spurious/damaging write, or
  // that it is blocked. Absent → the orchestrator keeps its exact pre-R-04 no-op-guard behavior.
  {
    name: "phase_status",
    description: "Report the terminal status of the CURRENT plan phase. state='already_satisfied' ONLY when you have READ/searched/tested and confirmed every acceptance criterion is ALREADY met so no new edit is needed (do NOT make a spurious edit just to look busy — say already_satisfied instead); state='blocked' when you cannot proceed without user input. Provide a one-line rationale citing the evidence. Call at most once, only when you did not need to change files.",
    inputSchema: { type: "object", required: ["state"], properties: { state: { type: "string", enum: ["already_satisfied", "blocked"] }, rationale: { type: "string", description: "One line citing the read/search/test evidence for this state." } } },
    permission: "internal",
    hostSupport: { vsix: true, cli: true },
  },
  // Plan 90 (OKF/OpenKB vault): Second Brain runtime tools. Registered only when secondBrain.enabled
  // (createExtraTools gates them), so spec discovery (tools/list, /tools status) advertises them only
  // while the feature is on. read = query/read concepts; write = save a concept (secrets redacted).
  {
    name: "brain_query",
    description: "Search the Second Brain vault for concepts/entities relevant to a query. Returns scored notes with title, tags, and content (as citations: id + path) so you can reuse prior knowledge. Use before solving a task to recall earlier decisions.",
    inputSchema: { type: "object", required: ["query"], properties: { query: { type: "string" }, limit: { type: "number", description: "Max notes to return (default 5)." } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "brain_read",
    description: "List recent Second Brain vault notes, or read one by OKF concept id/title. Omit 'id' to list recent notes; pass 'id' (concept id, e.g. 'concepts/foo', or exact title) to read a full note body.",
    inputSchema: { type: "object", properties: { id: { type: "string", description: "OKF concept id or exact title to read in full." }, limit: { type: "number", description: "When listing, max notes to return (default 10)." } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "brain_write",
    description: "Save a concept into the Second Brain vault (OKF markdown + frontmatter) for later recall. Secrets are redacted automatically. Use to persist durable knowledge (decisions, conventions, gotchas), not transient chatter.",
    inputSchema: { type: "object", required: ["content"], properties: { content: { type: "string" }, title: { type: "string" }, description: { type: "string", description: "One-sentence OKF description." }, tags: { type: "array", items: { type: "string" } }, question: { type: "string", description: "Optional originating question/prompt stored with the answer." } } },
    // write-light: CONNECT-managed memory persistence (like the capture hook), not arbitrary workspace
    // file writing. Allowed in workspaceWrite, blocked in readOnly.
    permission: "write-light",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "agent",
    description: "Create, list, or cancel a parallel agent task record.",
    inputSchema: { type: "object", required: ["action"], properties: { action: { type: "string" }, id: { type: "string" }, title: { type: "string" }, objective: { type: "string" }, writeScope: { type: "array" } } },
    permission: "write-light",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "multi_agent",
    description: "Create multiple non-overlapping parallel agent task records. When 'start' is true, also launches them and returns the merge plan. The orchestration form is chosen by 'orchestration': 'supervised' (focused — the main agent reviews each sub-agent's report and re-runs it with fix notes up to the review-round budget) or 'parallel' (run all once concurrently with no review loop). Omit to use the multiEdit.orchestrationMode setting.",
    inputSchema: {
      type: "object",
      required: ["tasks"],
      properties: {
        tasks: {
          type: "array",
          items: {
            type: "object",
            properties: {
              id: { type: "string", description: "User-defined task ID for dependency references. Auto-assigned as task-N if omitted." },
              title: { type: "string" },
              objective: { type: "string" },
              category: { type: "string", description: "Agent category for the task." },
              agent_id: { type: "string", description: "Specific agent ID (overrides category)." },
              write_scope: { type: "array", items: { type: "string" } },
              depends_on: { type: "array", items: { type: "string" }, description: "IDs (or titles) of tasks that must complete before this task runs." },
              acceptance: { type: "array", items: { type: "string" }, description: "Acceptance criteria commands." },
              verify_command: { type: "string", description: "Shell command to verify task output." },
            },
          },
        },
        start: { type: "boolean", description: "When true, run all created tasks after adding them." },
        orchestration: { type: "string", enum: ["supervised", "parallel"], description: "Orchestration form: 'supervised' (focused, main agent reviews each sub-agent) or 'parallel' (one-shot concurrent, no review). Overrides the multiEdit.orchestrationMode setting for this launch." },
      },
    },
    permission: "write-light",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "apply_agent_merge",
    description: "Main-agent mode: integrate completed sub-agent work into the working tree. After reviewing per-task reports from multi_agent (supervised/main-agent orchestration), call this with the task IDs you approve to merge their agent branches into the workspace. Safety-gated: only merges when the working tree is clean and the merge is conflict-free; otherwise it reports the branches for manual merge and changes nothing. Use { all: true } to merge every completed task.",
    inputSchema: {
      type: "object",
      properties: {
        task_ids: { type: "array", items: { type: "string" }, description: "IDs of completed agent tasks to merge (from the multi_agent result)." },
        all: { type: "boolean", description: "When true, merge every completed agent task instead of a specific list." },
      },
    },
    permission: "write-light",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "skill_lookup",
    description: "Search loaded SKILL.md files (user-configured workflow knowledge) by name, trigger phrase, or body content. Returns matching skill records with name, description, and body excerpt.",
    inputSchema: { type: "object", properties: { name: { type: "string" }, query: { type: "string" }, limit: { type: "number" } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "run_log_lookup",
    description: "Look up what happened in a past run: the original request, timeline of tool calls, stop reason, and final response. Pass 'runId' (e.g. 'run-a1b2c3d4') to look up a specific run, or 'last' to get the most recent prior run instead (never returns the run currently executing). Check the returned 'completeness' field before assuming a run fully succeeded, failed, or was interrupted — 'summary-only'/'partial' means part of the picture is missing, not that nothing happened.",
    inputSchema: { type: "object", properties: { runId: { type: "string", description: "Run ID (e.g. 'run-a1b2c3d4') or the literal string 'last' for the most recent prior run." }, maxEntries: { type: "number", description: "Max timeline entries to return (default 30)." } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "worker_task",
    description: "Create or list lightweight teammate worker task RECORDS. Note: no background executor is attached — the record stays in 'pending' status until worker_task_output is appended or worker_task_stop is called by another agent.",
    inputSchema: { type: "object", properties: { title: { type: "string" }, prompt: { type: "string" }, action: { type: "string" } } },
    permission: "write-light",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "worker_task_output",
    description: "Append output to a teammate worker task record. Calling this transitions the task from 'pending' to 'running'.",
    inputSchema: { type: "object", required: ["id", "text"], properties: { id: { type: "string" }, text: { type: "string" } } },
    permission: "write-light",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "worker_task_stop",
    description: "Stop a teammate worker task record (sets status='stopped'). Does not interrupt any external process.",
    inputSchema: { type: "object", required: ["id"], properties: { id: { type: "string" } } },
    permission: "write-light",
    hostSupport: { vsix: true, cli: true },
  },
];

export function createExtraTools(settings: ConnectSettings, secrets?: ApiKeyStore, skillIndex?: SkillIndex, agentCatalog?: AgentCatalog, lspAdapter?: LspAdapter, runPurpose?: ToolRunPurpose): ToolImplementation[] {
  const spec = (name: string) => {
    const found = EXTRA_TOOL_SPECS.find((item) => item.name === name);
    if (!found) throw new Error(`Missing extra tool spec: ${name}`);
    return found;
  };
  // F-08 (Plan 119): the dedicated decomposition turn (runPurpose="plan-decomposition") exists ONLY to
  // obtain model-authored phases[] — a phases-less or malformed call defeats the whole turn (RC-08/09).
  // Expose a STRICTER schema (phases required, each item's shape typed) only for that run purpose so
  // the schema layer itself rejects a malformed call before it ever reaches this tool's execute() body
  // (see ToolExecutor.execute()'s validateToolInput() gate). Normal chat's template-fallback path keeps
  // the loose, phases-optional schema unchanged.
  const planDecomposeSpec: ToolSpec =
    runPurpose === "plan-decomposition"
      ? {
          ...spec("plan_decompose"),
          inputSchema: {
            type: "object",
            required: ["objective", "phases"],
            properties: {
              objective: { type: "string" },
              maxPhases: { type: "number" },
              phases: {
                type: "array",
                description: "Ordered LLM-generated phase list — required on the dedicated decomposition turn.",
                items: {
                  type: "object",
                  required: ["title", "objective"],
                  properties: {
                    id: { type: "string" },
                    title: { type: "string" },
                    kind: { type: "string", enum: ["program", "decision", "verification", "documentation"] },
                    objective: { type: "string" },
                    acceptance: { type: "array", items: { type: "string" } },
                    dependsOn: { type: "array", items: { type: "string" } },
                    // Plan 153 (§4-A): ask for a LOOP when one pass will not be enough — the phase
                    // re-enters itself while its verifier keeps failing, up to this many passes.
                    // Needs a verifier (that is the exit condition); 1 or omitted means no loop.
                    maxPasses: { type: "number", description: "Re-run this phase up to N times while its verifier fails (1-20). Needs a verifier command; omit for a single pass." },
                    // Plan 153 (§4-B): declare when re-running is unsafe or provably safe.
                    effect: { type: "string", enum: ["read-only", "idempotent", "mutating"], description: "'mutating' asks for confirmation before any retry (use for deploys/pushes whose side effect is not a file edit); 'idempotent' skips it." },
                  },
                },
              },
            },
          },
        }
      : spec("plan_decompose");
  // Plan 81 §5: objectives already rejected once as underspecified in this run. Scoped to this
  // createExtraTools() call (one per runtime environment) so a model that ignores the hint and
  // retries with the SAME objective text is let through on the second attempt instead of being
  // stuck in a permanent refusal loop (Plan 79 block-repeat philosophy).
  const rejectedUnderspecifiedObjectives = new Set<string>();
  // Plan 87 (W-2): objectives whose dedicated decomposition turn already got one "provide phases[]"
  // nudge. The plan-decomposition run exists solely to obtain model-authored phases; a phases-less
  // call used to fall back to the generic static template silently, wasting the whole LLM turn.
  // Nudged at most once per objective — a repeat without phases passes through to the fallback.
  const phasesMissingOnDecomposeTurn = new Set<string>();
  return [
    {
      spec: spec("web_fetch"),
      async execute(input, context) {
        const url = readString(input, "url");
        /*
         * GitHub 접근은 기본 꺼짐 (105회차 사용자 지시).
         *
         * `safeFetch` 가 아니라 여기서 막는다 — 그 함수는 설정을 모르는 저수준 유틸이고,
         * 전역 상태를 심으면 호스트·테스트마다 다르게 동작한다. 게이트는 설정을 아는 층에 둔다.
         */
        if (!settings.integrations.github.enabled && urlReachesGithub(url)) {
          return { ok: false, content: { status: 0, url, error: githubBlockedMessage("this fetch") } };
        }
        try {
          const response = await safeFetch(url);
          const text = await readBodyWithTimeout(response);
          /*
           * Plan 169 §5.4: 도구 출력 게이트가 켜져 있으면(`artifactSink`) 본문 전체(최대 8 MB — 현 상한)를 원본으로 흘리고, HTML 이면 원시
           * HTML 앞 20,000자 대신 추출 텍스트 · 제목 · 표 수를 돌려준다(게이트가 증거 · 발췌 · 앞뒤로 줄인다). 꺼져 있으면 지금과 바이트 동일.
           */
          if (context?.artifactSink) {
            const writer = context.artifactSink.open("body", { mime: response.headers.get("content-type") ?? "text/plain" });
            await writer.write(new TextEncoder().encode(text));
            await writer.close();
            if (looksLikeHtml(text.slice(0, 64 * 1024))) {
              const extracted = extractHtmlDocument(text);
              return { ok: response.ok, content: { status: response.status, url, title: extracted.title, tables: extracted.tables, text: extracted.text } };
            }
            return { ok: response.ok, content: { status: response.status, url, text } };
          }
          return { ok: response.ok, content: { status: response.status, url, text: text.slice(0, 20000) } };
        } catch (error) {
          // 48회차 QA: `error.message` 만 담으면 모든 전송 실패가 `fetch failed` 한 줄로 끝난다.
          return { ok: false, content: { status: 0, url, error: describeFetchFailure(error) } };
        }
      },
    },
    {
      spec: spec("web_search"),
      async execute(input) {
        const query = readString(input, "query");
        return runWebSearch(settings, secrets, query);
      },
    },
    {
      spec: spec("agent_university_status"),
      async execute() {
        const status = await agentUniversityStatus(settings);
        return { ok: status.state === "available", content: status };
      },
    },
    {
      spec: spec("calendar_status"),
      async execute() {
        const status = await calendarStatus(settings, secrets);
        return { ok: status.state === "configured", content: status };
      },
    },
    {
      spec: spec("calendar_list_events"),
      async execute(input) {
        if (!settings.integrations.calendar.enabled) {
          return { ok: false, content: { state: "disabled", events: [], message: "Google Calendar integration is disabled." } };
        }
        const credential = await resolveGoogleCalendarAccessToken(settings, secrets);
        if (!credential.value) {
          return { ok: false, content: { state: "missing_auth", events: [], message: `Google Calendar credentials are missing. Configure secret ref "${credential.ref}".` } };
        }
        const args = objectInput(input);
        try {
          const events = await new GoogleCalendarClient().listEvents(googleCalendarId(settings), credential.value, {
            maxResults: typeof args.maxResults === "number" ? args.maxResults : undefined,
            timeMin: typeof args.timeMin === "string" ? args.timeMin : undefined,
            timeMax: typeof args.timeMax === "string" ? args.timeMax : undefined,
          });
          return { ok: true, content: { state: "configured", calendarId: googleCalendarId(settings), events } };
        } catch (error) {
          return { ok: false, content: { state: "configured", calendarId: googleCalendarId(settings), events: [], message: error instanceof Error ? error.message : String(error) } };
        }
      },
    },
    {
      spec: spec("telegram_status"),
      async execute() {
        const status = await telegramStatus(settings, secrets);
        return { ok: status.state === "configured", content: status };
      },
    },
    {
      spec: spec("otel_status"),
      async execute() {
        const status = otelStatus(settings);
        return { ok: status.state === "configured", content: status };
      },
    },
    {
      spec: spec("oauth_status"),
      async execute() {
        const status = await oauthStatus(settings, secrets);
        return { ok: status.state === "configured" || status.state === "refresh_required", content: status };
      },
    },
    {
      spec: spec("lsp_query"),
      async execute(input) {
        return { ok: false, content: { query: readString(input, "query"), message: "No language server is attached in this harness." } };
      },
    },
    {
      spec: spec("sandbox_probe"),
      async execute(_input, context) {
        return {
          ok: true,
          content: {
            workspaceRoot: context.workspaceRoot,
            node: process.env.npm_execpath ? "npm" : "node",
            networkToolsEnabled: settings.integrations.webSearch.enabled,
          },
        };
      },
    },
    {
      spec: spec("doctor_report"),
      async execute(input, context) {
        /*
         * 1.8.0 S3b: 경로를 주지 않으면 이 작업공간의 중앙 데이터 폴더(`doctor-report.json`)에 쓴다 — 실행만으로 작업공간에 앱 파일이
         * 생기지 않게(결정 2). 경로를 주면 예전처럼 작업공간 가드를 지난 경로에 쓴다(모델이 정할 수 있는 것은 작업공간 안뿐이다).
         * 돌려주는 경로: 작업공간이면 상대 경로, 중앙이면 홈을 `~` 로 줄인 표시용 경로(계정명을 싣지 않는다).
         */
        const requested = stringField(input, "path");
        const target = requested === undefined
          ? path.join(workspaceStatePaths(context.workspaceRoot).dir, "doctor-report.json")
          : await safeWorkspacePath(context.workspaceRoot, requested);
        const report = {
          createdAt: new Date().toISOString(),
          activeProfileId: settings.activeProfileId,
          profiles: settings.profiles.map((profile) => ({ id: profile.id, engine: profile.engine, model: profile.model, baseUrlConfigured: !!profile.baseUrl })),
          optional: {
            grpc: { enabled: settings.optional.grpc.enabled },
            otel: { enabled: settings.optional.otel.enabled, endpointConfigured: !!settings.optional.otel.endpoint },
            oauth: { enabled: settings.optional.oauth.enabled, profileId: settings.optional.oauth.profileId, accessTokenConfigured: !!settings.optional.oauth.accessTokenRef, refreshTokenConfigured: !!settings.optional.oauth.refreshTokenRef },
            telegram: { enabled: settings.optional.telegram.enabled, profileId: settings.optional.telegram.profileId, allowedChatIds: settings.optional.telegram.allowedChatIds.length, tokenConfigured: !!settings.optional.telegram.tokenRef },
            firecrawl: { enabled: settings.optional.firecrawl.enabled, apiKeyConfigured: !!settings.optional.firecrawl.apiKeyRef },
            calendar: { enabled: settings.integrations.calendar.enabled },
            agentUniversity: { enabled: settings.optional.agentUniversity.enabled, endpointConfigured: !!settings.optional.agentUniversity.endpoint },
          },
        };
        await mkdir(path.dirname(target), { recursive: true });
        await writeFile(target, JSON.stringify(report, null, 2), "utf8");
        return { ok: true, content: { path: requested === undefined ? displayDataPath(target) : path.relative(context.workspaceRoot, target) } };
      },
    },
    {
      spec: planDecomposeSpec,
      async execute(input, context) {
        if (context.runPurpose === "plan-phase") {
          return {
            ok: false,
            content: {
              message: "plan_decompose is unavailable during phase execution. Complete the current phase work and return a final text response; the orchestrator updates phase status.",
            },
          };
        }
        // Plan 124 (R-08/V-10): hard boundary — a goal iteration must not create an un-driven child plan.
        // F-04 already hides plan_decompose from the goal provider schema; this also rejects a tool_search
        // or direct-executor bypass, so the deny is enforced at execution rather than only in the sent
        // schema (V-10: "tool-search/executor 우회").
        if (context.runPurpose === "goal-iteration") {
          return {
            ok: false,
            content: {
              message: "plan_decompose is unavailable inside a goal iteration — a goal drives its own work directly and would orphan a created plan. Edit files / run commands directly, or use multi_agent with start=true to actually run sub-workers.",
            },
          };
        }
        const objective = readString(input, "objective");
        const args = objectInput(input);
        const maxPhases = typeof args.maxPhases === "number" ? Math.max(1, Math.min(args.maxPhases, settings.plan.maxPhases)) : settings.plan.maxPhases;
        // F-3 (Plan 77): drop phantom phases (neither title nor objective) — a weak model sometimes
        // emits an id-only phases array ("Untitled phase" × N, objective ""), which would run as empty
        // phases. filter(null) leaves only real phases; if none survive, customPhases is undefined and
        // create() falls back to the static template (decomposePlan + isDocumentationObjective).
        const rawPhases = Array.isArray(args.phases)
          ? (args.phases as unknown[])
              .map((raw, i) => normalizePhase(raw, () => `phase-${i + 1}`))
              .filter((phase): phase is PhaseRecord => phase !== null)
          : undefined;
        // Clamp LLM-provided custom phases to maxPhases so the model cannot exceed the
        // configured ceiling by passing a longer array.
        const customPhases = rawPhases && rawPhases.length > 0 ? rawPhases.slice(0, maxPhases) : undefined;
        // Plan 81 §5: nudge the model to ask the user first when the objective is clearly
        // underspecified, instead of silently decomposing a near-empty objective into junk phases.
        // Heuristic-only — no LLM call, so the tool stays a single deterministic round-trip. Rejected
        // at most once per distinct objective text (see rejectedUnderspecifiedObjectives above) so a
        // model that ignores the hint and retries with the SAME objective is let through, not stuck.
        const objectiveKey = objective.trim().toLowerCase();
        if (
          settings.ambiguityGate.enabled &&
          settings.ambiguityGate.scope !== "goal" &&
          !customPhases &&
          looksUnderspecified(objective) &&
          !rejectedUnderspecifiedObjectives.has(objectiveKey)
        ) {
          rejectedUnderspecifiedObjectives.add(objectiveKey);
          return {
            ok: false,
            content: {
              message: "objective가 너무 짧거나 모호합니다. plan_decompose를 다시 호출하기 전에 ask_user_question으로 목표/제약/완료 기준을 먼저 확인하세요.",
            },
          };
        }
        // Plan 87 (W-2): on the dedicated decomposition turn, a call without a usable phases array
        // defeats the turn's purpose (the generic static template would run instead of model-authored
        // phases). Ask for the array once; a second phases-less call for the same objective is let
        // through so the pipeline never hard-blocks.
        if (context.runPurpose === "plan-decomposition" && !customPhases && !phasesMissingOnDecomposeTurn.has(objectiveKey)) {
          phasesMissingOnDecomposeTurn.add(objectiveKey);
          // Plan 114 (R-4): this nudge previously only reached the model as a rejected tool result —
          // invisible in the workflow card/CLI progress line, which still showed nothing for the whole
          // retry round-trip. Promote it to a "plan" event alongside the other decompose-turn markers.
          if (context.sessionId) {
            context.emit?.({
              type: "plan",
              timestamp: new Date().toISOString(),
              runId: `plan-decompose-${context.sessionId}`,
              status: "decompose-nudge",
              message: "Plan decomposition: plan_decompose called without phases[] — requesting a retry with phases.",
            });
          }
          return {
            ok: false,
            content: {
              message:
                "plan_decompose was called without a usable `phases` array. Call it again WITH `phases`: an ordered list of small single-focus phases, each { id, title, kind, objective, acceptance, dependsOn }. Without it the plan degrades to a generic template.",
            },
          };
        }
        if (context.planStore && context.sessionId) {
          // plan_decompose only creates a plan record; it does not drive execution (see the tool
          // description above) — something else (the /plan-execute slash command, or the model itself)
          // has to separately advance it. Nothing currently forces that to happen, so a model that calls
          // this tool, sees no visible progress, and calls it again leaves behind an orphaned
          // zero-progress "running" plan per call. Reuse an existing zero-progress plan for this session
          // instead of piling up duplicates that PlanStore never reconciles.
          const existing = await context.planStore.active(context.sessionId);
          const isZeroProgress = existing && !existing.stepCount && existing.phases.every((phase) => phase.status === "pending");
          // Plan 124 (R-03/V-02): only dedup against a plan that is still LIVE for this run (running or
          // draft) — never one that a startup reconciliation demoted to "paused". Reusing a paused
          // zero-progress zombie left the decompose result "success" while the plan was never driven (it
          // stayed paused, and the goal/autopilot flow issues no /plan-execute resume), i.e. "분해 성공만
          // 보이고 phase runtime이 한 번도 실행되지 않음". A new objective/run instead creates a fresh
          // running plan the caller actually drives; the paused record stays as a reviewable artifact.
          // Within a single live run a duplicate call still reuses the running plan (no orphan pileup).
          const isReusableLive = existing && existing.status !== "paused";
          if (existing && isZeroProgress && isReusableLive) {
            // Plan 81 §11-A: a bare reuse silently discards a BETTER objective/phases the model
            // obtained (e.g. after the user answered a clarifying question) if one was already
            // recorded. Update the existing record in place when the incoming call actually differs;
            // only a true duplicate call (identical objective, no new phases) returns as-is.
            const objectiveChanged = existing.objective !== objective;
            const phasesProvided = customPhases !== undefined && customPhases.length > 0;
            if (objectiveChanged || phasesProvided) {
              existing.objective = objective;
              if (phasesProvided) {
                const sanitized = sanitizePhaseDependencies(customPhases!);
                existing.phases = sanitized.phases;
                for (const note of sanitized.notes) pushPlanEvent(existing, note);
              }
              await context.planStore.save(existing);
              return {
                ok: true,
                content: {
                  planId: existing.id,
                  phases: existing.phases,
                  message: "An existing plan for this session has not been executed yet — updated it with the new objective/phases instead of creating a duplicate. Run /plan-execute resume to drive it.",
                },
              };
            }
            return {
              ok: true,
              content: {
                planId: existing.id,
                phases: existing.phases,
                message: "An existing plan for this session has not been executed yet — reusing it instead of creating a duplicate. Run /plan-execute resume to drive it.",
              },
            };
          }
          // RC-11 (Plan 119): pass the SAME cap planHandler's own planStore.create() calls use — without
          // it this plan record has no maxConsecutivePhasePauses, so PlanOrchestrator falls back to its
          // hardcoded DEFAULT_MAX_CONSECUTIVE_PHASE_PAUSES (5) instead of the user's configured value
          // (default 3), letting a dedicated-decomposition plan tolerate more pauses than a plan created
          // via /plan-execute.
          const plan = await context.planStore.create(context.sessionId, context.activeProfileId ?? settings.activeProfileId, objective, maxPhases, { phases: customPhases, maxConsecutivePhasePauses: settings.plan.maxConsecutivePhasePauses });
          return { ok: true, content: { planId: plan.id, phases: plan.phases } };
        }
        return { ok: true, content: { phases: customPhases ?? decomposePlan(objective, maxPhases, settings.plan.defaultMode) } };
      },
    },
    {
      spec: spec("agent"),
      async execute(input, context) {
        // Plan 124 (R-08/V-10): hard boundary — the create-only `agent` tool leaves a pending record that
        // requires an explicit /agents start, which a goal never issues (orphan record / false progress).
        // F-04 hides it from the goal provider schema; reject an executor/tool_search bypass too. Use
        // multi_agent with start=true inside a goal to actually spawn AND run workers.
        if (context.runPurpose === "goal-iteration") {
          return {
            ok: false,
            content: {
              message: "The `agent` tool is unavailable inside a goal iteration — it only creates a pending sub-agent record that needs /agents start (which a goal never runs). Do the work directly, or use multi_agent with start=true.",
            },
          };
        }
        const args = objectInput(input);
        const store = new ParallelAgentTaskStore(workspaceStatePaths(context.workspaceRoot).agents);
        const action = typeof args.action === "string" ? args.action : "list";
        if (action === "list" || action === "status") return { ok: true, content: await store.list() };
        if (action === "cancel") {
          const id = readString(input, "id");
          return { ok: true, content: await store.cancel(id) };
        }
        if (action === "start") {
          const id = readString(input, "id");
          const existing = (await store.list()).find((task) => task.id === id);
          if (!existing) return { ok: false, content: { id, message: "Agent task not found." } };
          // Use cliWorkerLifecycle when host secrets/settings are available so the agent
          // runs end-to-end (CLI worker in a worktree). Without that context fall back to
          // worktree staging only — same policy as the /agents start slash command.
          const allowNonGit = context.settings?.parallelAgents.allowNonGit ?? false;
          const lifecycle = context.secrets && context.settings
            ? cliWorkerLifecycle(context.workspaceRoot, context.settings, { secrets: context.secrets, cliPath: context.cliPath, allowNonGit })
            : worktreeBackedLifecycle(context.workspaceRoot, undefined, { allowNonGit });
          try {
            const outcome = await new SubagentRunner({ lifecycle }).run(existing, context.abortSignal);
            // Persist final status; tolerate store errors so we can still surface the result.
            await store.update(existing.id, { status: outcome.task.status, worktreePath: outcome.task.worktreePath }).catch(() => undefined);
            if (outcome.task.status === "failed") {
              return { ok: false, content: { id, status: outcome.task.status, message: outcome.error ?? "Agent task failed." } };
            }
            return {
              ok: true,
              content: {
                id,
                status: outcome.task.status,
                worktreePath: outcome.task.worktreePath,
                message: outcome.task.status === "completed" ? "Agent completed." : "Agent worktree ready.",
              },
            };
          } catch (error) {
            // Mark as failed in the store; best-effort — do not mask the original error.
            await store.update(existing.id, { status: "failed" }).catch(() => undefined);
            return { ok: false, content: { id, message: error instanceof Error ? error.message : String(error) } };
          }
        }
        if (action !== "create") throw new Error("action must be create, list, status, cancel, or start");
        const title = readString(input, "title");
        const objective = readString(input, "objective");
        const writeScope = stringListFromAny(args, ["writeScope", "write_scope"], ["src"]);
        const slug = uniqueSlug(title);
        const branchName = `connect-agent/${slug}`;
        const task = await store.add({
          title,
          objective,
          writeScope,
          branchName,
          worktreePath: path.join(workspaceStatePaths(context.workspaceRoot).worktrees, slug),
          parentSessionId: context.sessionId ?? "default",
        });
        return {
          ok: true,
          content: {
            ...task,
            hint: "Record created. Run '/agents start " + task.id + "' to spawn the worker.",
          },
        };
      },
    },
    {
      spec: spec("multi_agent"),
      async execute(input, context) {
        const args = objectInput(input);
        const tasks = args.tasks;
        if (!Array.isArray(tasks)) throw new Error("tasks must be an array");
        const start = args.start === true;
        // Plan 124 (R-08/V-10): inside a goal iteration a pending-only multi_agent (start!=true) just
        // creates records nothing drives — reject it so a goal cannot claim progress from un-run workers.
        // start=true is allowed (it actually spawns AND runs the workers).
        if (context.runPurpose === "goal-iteration" && !start) {
          return {
            ok: false,
            content: {
              reason: "goal_requires_start",
              message: "Inside a goal, multi_agent must be called with start=true so the workers actually run — a pending-only creation would orphan the tasks with nothing to drive them.",
            },
          };
        }
        const normalizedTasks = tasks.map((item, index) => normalizeMultiAgentTask(item, index));
        if (context.settings?.mode === "multi-edit" && normalizedTasks.length > context.settings.multiEdit.maxAgents) {
          return {
            ok: false,
            content: {
              reason: "max_agents_exceeded",
              requested: normalizedTasks.length,
              maxAgents: context.settings.multiEdit.maxAgents,
            },
          };
        }
        // Preflight (before creating any records): when launching, if the workspace has no committed
        // source, every worktree (branched from HEAD) would be empty and the sub-agents would flail.
        // Fail fast with an actionable message (commit first, or use EDIT mode) instead of launching N
        // agents that each waste 30 iterations. ok:true + blocked mirrors the loop-guard pattern so the
        // model reports to the user instead of retrying.
        if (start) {
          const preflight = await checkWorktreeSourcePreflight(context.workspaceRoot);
          if (!preflight.ok) {
            return { ok: true, content: { blocked: true, reason: preflight.reason, untrackedSample: preflight.untrackedSample, message: preflight.message } };
          }
        }
        // Overlapping write scopes are no longer rejected at creation: sub-agents run in isolated
        // worktrees, so overlap cannot corrupt the workspace at runtime, and MergeCoordinator
        // detects genuine conflicts at merge time (withholding conflicted tasks for user review).
        // We still surface a non-blocking note so the orchestrator knows a merge review is likely.
        const overlap = firstScopeOverlap(normalizedTasks);
        const inMultiEdit = context.settings?.mode === "multi-edit" && context.settings.multiEdit.enabled;
        const objective = normalizedTasks.map((t) => t.title).join(", ") || "Multi-edit orchestration";
        // Plan 131 CR-01/CR-02: evaluate the launch guard before either durable store is mutated.
        if (start && inMultiEdit) {
          const multiEditStore = new MultiEditStore(workspaceStatePaths(context.workspaceRoot).multiEdit);
          const decision = evaluateMultiAgentLaunchGuard({
            start,
            sessionId: context.sessionId ?? "default",
            objective,
            plans: await multiEditStore.list(),
          });
          if (decision.blocked) {
            // Plan 131 CR-02: no `tasks` field — nothing was created. Emitting `tasks: []` would read
            // as "0 agents were launched" rather than "the launch was refused before any record".
            return {
              ok: true,
              content: {
                stopped: true,
                launches: decision.launches,
                reason: decision.reason,
                message:
                  `Sub-agents have already been launched ${decision.launches} times this session. Their changes are committed on isolated agent branches and are NOT in your working tree (multi-edit does not auto-merge). STOP launching sub-agents now and report the merge plan to the user as your final answer. If the goal is to create/modify files directly in the workspace, tell the user to switch to EDIT mode — do not call multi_agent again.`,
              },
            };
          }
        }
        const store = new ParallelAgentTaskStore(workspaceStatePaths(context.workspaceRoot).agents);
        // Hygiene: release scopes held by abandoned agent records from a crashed/closed host so
        // /agents status and the merge plan reflect reality (records no longer block creation).
        await store.recoverStaleAgents(context.settings?.backgroundTasks.staleTimeoutMs ?? 1800000, new Date()).catch(() => undefined);
        // Each store.add() acquires and releases the file lock independently. A concurrent writer
        // could interleave between calls, but in practice this only runs from the main agent (single
        // host process), so the risk is very low. A future addMany() atomic API would eliminate this.
        const created: Awaited<ReturnType<ParallelAgentTaskStore["add"]>>[] = [];
        const inputIdToStoreId = new Map<string, string>();
        for (const task of normalizedTasks) {
          const branch = uniqueSlug(task.title);
          const added = await store.add({
            title: task.title,
            objective: buildParallelAgentObjective(task),
            writeScope: task.writeScope,
            branchName: `connect-agent/${branch}`,
            worktreePath: path.join(workspaceStatePaths(context.workspaceRoot).worktrees, branch),
            parentSessionId: context.sessionId ?? "default",
          });
          if (task.inputId) inputIdToStoreId.set(task.inputId, added.id);
          inputIdToStoreId.set(task.title, added.id);
          created.push(added);
        }
        // Remap dependsOn from user-provided input IDs/titles to actual store IDs.
        for (let i = 0; i < normalizedTasks.length; i++) {
          const deps = normalizedTasks[i].dependsOn;
          const createdTask = created[i];
          if (!createdTask || deps.length === 0) continue;
          const resolved = deps.map((dep) => inputIdToStoreId.get(dep) ?? dep);
          createdTask.dependsOn = resolved;
          await store.update(createdTask.id, { dependsOn: resolved });
        }
        // In multi-edit mode, mirror the launched tasks into the MultiEditStore so /multi-edit
        // status, the VSIX task cards, and autoResume reflect the natural-language orchestration
        // — not just explicit /multi-edit start invocations.
        let orchestrator: MultiEditOrchestrator | undefined;
        let mePlan: MultiEditPlan | undefined;
        if (context.settings?.mode === "multi-edit" && context.settings.multiEdit.enabled) {
          orchestrator = new MultiEditOrchestrator({
            settings: context.settings.multiEdit,
            store: new MultiEditStore(workspaceStatePaths(context.workspaceRoot).multiEdit),
            workspaceRoot: context.workspaceRoot,
            sessionId: context.sessionId ?? "default",
            emit: context.emit,
          });
          mePlan = await orchestrator.recordLaunch(objective, created.map((c, i) => ({
            id: c.id,
            title: c.title,
            objective: c.objective,
            writeScope: c.writeScope,
            dependsOn: c.dependsOn,
            category: normalizedTasks[i]?.category,
            agentId: normalizedTasks[i]?.agentId,
          })));
          // Loop guard against re-launch loops (the orchestrator "verifies" the working tree, sees
          // nothing because results sit on agent branches, and re-launches the SAME work). Two topologies:
          //  (a) a fresh plan per cycle (plan completes each time) → count recent plans for THIS
          //      objective only (a real loop re-runs the same objective; distinct objectives are
          //      legitimate rapid use and must not be blocked);
          //  (b) the SAME paused plan reused each cycle (getOrCreate returns it) → the per-plan
          //      launchCount accumulates even when the distinct-plan count stays 1.
          // Plan 131 CR-02: the guard that used to live HERE ran after store.add() and recordLaunch(),
          // so a blocked launch still left orphan agent/plan records behind. It now runs as a pure
          // pre-mutation check above (evaluateMultiAgentLaunchGuard); keeping a second copy here would
          // mean two divergent threshold implementations for the same cap.
        }
        const scopeOverlapNote = overlap
          ? `Write scopes overlap between "${overlap.left.title}" and "${overlap.right.title}" — both run in isolated worktrees; any real conflict will be flagged at merge for review.`
          : undefined;
        if (!start) return { ok: true, content: scopeOverlapNote ? { tasks: created, scopeOverlapNote } : created };
        // start=true: run all newly-created tasks in parallel through SubagentRunner.runMany
        // and surface the resulting merge plan. Falls back to worktree staging when no host
        // secrets/settings are present (matches /agents start-all behaviour).
        const allowNonGit = context.settings?.parallelAgents.allowNonGit ?? false;
        // Plan 116 F-4/F-7: live per-probe liveness pushed as it happens (independent of this tool
        // call's own await) — an `agentStatus` event per task plus a throttled ParallelAgentTaskStore
        // touch (only when heartbeat/activity/state actually advanced, never a bare probe) so
        // /agents status and staleness judgment (recoverStaleAgents) reflect real activity, not just
        // launch/settlement timestamps.
        const liveTaskById = new Map(created.map((t) => [t.id, t] as const));
        const lastPersistedLiveness = new Map<string, string>();
        const onProgress = (snapshot: WorkerLivenessSnapshot) => {
          const liveTask = liveTaskById.get(snapshot.taskId);
          context.emit?.({
            type: "agentStatus",
            timestamp: new Date().toISOString(),
            runId: context.runId ?? "",
            agentId: snapshot.taskId,
            status: snapshot.livenessState,
            detail: `${liveTask ? `"${liveTask.title}": ` : ""}${formatLivenessSummary(snapshot)}`,
          });
          const key = `${snapshot.lastHeartbeatAt ?? ""}|${snapshot.lastActivityAt ?? ""}|${snapshot.livenessState}`;
          if (lastPersistedLiveness.get(snapshot.taskId) === key) return;
          lastPersistedLiveness.set(snapshot.taskId, key);
          void store.update(snapshot.taskId, {
            pid: snapshot.pid,
            workerInstanceId: snapshot.workerInstanceId,
            startedAt: snapshot.startedAt,
            lastProbeAt: snapshot.lastProbeAt,
            lastHeartbeatAt: snapshot.lastHeartbeatAt,
            lastActivityAt: snapshot.lastActivityAt,
            livenessState: snapshot.livenessState,
            failureReason: snapshot.failureReason,
          }).catch(() => undefined);
        };
        const lifecycle = context.settings && context.secrets
          ? cliWorkerLifecycle(context.workspaceRoot, context.settings, { secrets: context.secrets, cliPath: context.cliPath, allowNonGit, onProgress })
          : worktreeBackedLifecycle(context.workspaceRoot, undefined, { allowNonGit });
        try {
          /*
           * Bound the fan-out with the limit the user already configured (감사 P1-2).
           *
           * `multiEdit.maxAgents` used to be checked only when the session was
           * in multi-edit mode, so the same `multi_agent` call was capped in one
           * mode and unbounded in the others. The number describes how many
           * workers this machine should host, which does not change with the
           * mode — so it is applied here for every caller, as a queue rather
           * than a rejection.
           */
          const runner = new SubagentRunner({ lifecycle, maxConcurrent: context.settings?.multiEdit.maxAgents });
          // Orchestration form resolution (priority): explicit tool param > active plan's stored mode
          // (set via /multi-edit mode) > multiEdit.orchestrationMode setting. Outside multi-edit mode
          // with no override, default to "parallel" so /agents and plain delegation keep one-shot
          // runMany behaviour. "supervised" (focused) runs each sub-agent under main-agent review:
          // it reports back and is re-run with fix notes up to maxReviewRounds before accept/fail.
          const inMultiEdit = context.settings?.mode === "multi-edit" && context.settings.multiEdit.enabled;
          const resolvedMode =
            normalizeOrchestrationMode(args.orchestration)
            ?? mePlan?.orchestrationMode
            ?? (inMultiEdit ? context.settings!.multiEdit.orchestrationMode : "parallel")
            ?? "parallel";
          // Supervised needs multiEdit settings (maxReviewRounds); without settings, fall to parallel.
          const supervised = resolvedMode === "supervised" && !!context.settings;
          // Merge policy differs by orchestration form:
          //  - PARALLEL ("완전 병렬"): auto-merge ready (non-conflicting) branches when safe
          //    (clean tree, conflict-free) so results land in the working tree without a separate step.
          //  - SUPERVISED ("메인 에이전트"): the MAIN AGENT decides — sub-agents leave results on their
          //    branches; the orchestrator reviews reports and explicitly calls apply_agent_merge to
          //    integrate the tasks it chooses (or skips). No auto-merge here.
          if (supervised) {
            const maxReviewRounds = context.settings!.multiEdit.maxReviewRounds;
            // Surface each fix round live (no store write — avoids races across parallel tasks). The
            // final reviewNotes/rounds are persisted once via recordSupervisedResults below.
            const { results, merge } = await runner.runManySupervised(created, {
              maxReviewRounds,
              workspaceRoot: context.workspaceRoot,
              supervisedTotalTimeoutMs: context.settings!.parallelAgents.supervisedTotalTimeoutMs,
              onReview: (task, round, _report, accepted) => {
                // round is the number of fix rounds already completed before this attempt; a non-accepted
                // attempt triggers the next fix round (round + 1), bounded by maxReviewRounds.
                if (accepted || round + 1 > maxReviewRounds) return;
                context.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: context.runId ?? "", message: `multi-edit: changes requested for "${task.title}" (review round ${round + 1}/${maxReviewRounds}).` });
              },
            }, context.abortSignal);
            for (const r of results) {
              await store.update(r.task.id, { status: r.task.status, worktreePath: r.task.worktreePath }).catch(() => undefined);
            }
            if (orchestrator && mePlan) {
              await orchestrator.recordSupervisedResults(mePlan, results.map((r) => ({ id: r.task.id, status: r.status, rounds: r.rounds, report: r.report, reviewNotes: r.reviewNotes }))).catch((err) => {
                context.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: context.runId ?? "", message: `warning: could not persist multi-edit supervised results: ${err instanceof Error ? err.message : String(err)}` });
              });
            }
            const readyTaskIds = results.filter((r) => r.status === "accepted" && merge.readyTaskIds.includes(r.task.id) && r.task.branchName).map((r) => r.task.id);
            const deliveryNote = readyTaskIds.length
              ? `Main-agent mode: ${readyTaskIds.length} task(s) completed on their own agent branches and are NOT yet in your working tree. Review the per-task reports, then DECIDE which to integrate: call apply_agent_merge with { task_ids: [...] } (or { all: true }) to merge the ones you approve, or skip merging. Do NOT re-launch sub-agents and do NOT verify the working tree before merging.`
              : "Main-agent mode: no ready (non-conflicting) tasks to merge. Review failed tasks and report — do NOT re-launch sub-agents.";
            return {
              ok: true,
              content: {
                /*
                 * 실패한 작업은 **왜** 실패했는지도 함께 돌려준다 (75회차 B).
                 *
                 * `SupervisedTaskResult.message` 는 실패마다 구체적으로 채워진다 —
                 * "Sub-agent worker unresponsive (worker_abandoned) — not retried: …",
                 * "Supervised review budget exhausted (842s elapsed, cap …)",
                 * "Not accepted after N review round(s)." — 그런데 이 자리에서 버려지고 있었다.
                 *
                 * 결과는 `{id, status, rounds, worktreePath, branchName}` 뿐이었고, 진짜 이유는
                 * 디스크의 `liveness-final.json`·`last-run.json` 에만 있었다. 그래서
                 * 오케스트레이터는 진단 없이 재시도했고(실측 2026-09-05: 위임 7회 실패,
                 * 11분), 사람도 로그를 직접 열어야 원인을 알 수 있었다.
                 *
                 * 성공한 작업에는 붙이지 않는다 — `report` 가 이미 말하고, 성공 경로의
                 * payload 를 넓히면 컨텍스트만 먹는다.
                 */
                tasks: results.map((r) => ({
                  id: r.task.id, status: r.status, rounds: r.rounds,
                  worktreePath: r.task.worktreePath, branchName: r.task.branchName, report: r.report,
                  ...(r.status === "failed" ? { failureMessage: r.message } : {}),
                  ...(r.status === "failed" && r.reviewNotes.length > 0 ? { reviewNotes: r.reviewNotes } : {}),
                })),
                merge,
                pendingMerge: readyTaskIds.length > 0,
                readyTaskIds,
                deliveryNote,
                ...(scopeOverlapNote ? { scopeOverlapNote } : {}),
              },
            };
          }
          const { results, merge } = await runner.runMany(created, context.abortSignal);
          for (const result of results) {
            await store.update(result.task.id, { status: result.task.status, worktreePath: result.task.worktreePath }).catch(() => undefined);
          }
          if (orchestrator && mePlan) {
            await orchestrator.recordResults(mePlan, results.map((result) => ({ id: result.task.id, status: result.task.status }))).catch((err) => {
              context.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: context.runId ?? "", message: `warning: could not persist multi-edit results: ${err instanceof Error ? err.message : String(err)}` });
            });
          }
          // PARALLEL auto-merge (when applyMergeOnAccept; safety-gated inside applyAgentBranchMerges).
          const readyBranchesParallel = results.filter((r) => r.task.status === "completed" && merge.readyTaskIds.includes(r.task.id) && r.task.branchName).map((r) => r.task.branchName);
          let deliveryP: AgentMergeResult | undefined;
          let deliveryNoteP: string;
          if (context.settings?.multiEdit.applyMergeOnAccept && readyBranchesParallel.length > 0) {
            const refused = await refuseAgentMerge(context, readyBranchesParallel);
            deliveryP = refused ? { merged: [], failed: [], skipped: refused } : await applyAgentBranchMerges(context.workspaceRoot, readyBranchesParallel);
            deliveryNoteP = deliveryP.skipped
              ? `Auto-merge skipped: ${deliveryP.skipped}. Changes remain on agent branches (${readyBranchesParallel.join(", ")}); report them and do NOT re-launch sub-agents.`
              : `Applied ${deliveryP.merged.length} agent branch(es) to the working tree${deliveryP.merged.length ? ` (${deliveryP.merged.join(", ")})` : ""}.${deliveryP.failed.length ? ` ${deliveryP.failed.length} branch(es) had merge conflicts and were left for manual merge (${deliveryP.failed.join(", ")}).` : ""}${deliveryP.missing?.length ? ` ${deliveryP.missing.length} branch(es) do not exist in this repository (the worktree used the non-git fallback, so nothing was committed to merge): ${deliveryP.missing.join(", ")}.` : ""} Verify and report — do NOT re-launch sub-agents.`;
          } else {
            deliveryNoteP = readyBranchesParallel.length
              ? `Completed work is committed on agent branches (${readyBranchesParallel.join(", ")}); auto-merge is off. Report the merge plan to the user — do NOT re-launch sub-agents.`
              : "No ready (non-conflicting) tasks to deliver.";
          }
          // Plan 116 F-6/RC-6: a "worktree_ready" task means the lifecycle only staged a worktree — no
          // AI worker actually ran (no settings/secrets were available at launch). Say so explicitly so
          // the model does not report those tasks as completed work.
          const stagedTitles = results.filter((r) => r.task.status === "worktree_ready").map((r) => r.task.title);
          if (stagedTitles.length > 0) {
            deliveryNoteP += ` NOTE: ${stagedTitles.length} task(s) (${stagedTitles.join(", ")}) only staged a worktree — no AI worker ran (missing settings/secrets), so there is NO actual work to report as completed for them.`;
          }
          return {
            ok: true,
            content: {
              tasks: results.map((result) => ({ id: result.task.id, status: result.task.status, worktreePath: result.task.worktreePath, branchName: result.task.branchName, error: result.error })),
              merge,
              ...(deliveryP ? { delivery: deliveryP } : {}),
              deliveryNote: deliveryNoteP,
              ...(scopeOverlapNote ? { scopeOverlapNote } : {}),
            },
          };
        } catch (error) {
          if (orchestrator && mePlan) {
            await orchestrator.pause(mePlan, error instanceof Error ? error.message : String(error)).catch((pauseErr) => {
              context.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: context.runId ?? "", message: `warning: could not mark multi-edit plan as paused: ${pauseErr instanceof Error ? pauseErr.message : String(pauseErr)}` });
            });
          }
          return { ok: false, content: { tasks: created, message: error instanceof Error ? error.message : String(error) } };
        }
      },
    },
    {
      spec: spec("apply_agent_merge"),
      async execute(input, context) {
        // Main-agent merge decision: integrate chosen completed sub-agent branches into the working
        // tree. Resolves task IDs to their committed agent branches via the agents store, then applies
        // them through the same safety-gated merge helper used by parallel auto-merge.
        const args = objectInput(input);
        // Tool inputs are normalized to snake_case (normalizeToolInput), so read task_ids.
        const taskIds = Array.isArray(args.task_ids) ? (args.task_ids as unknown[]).filter((x): x is string => typeof x === "string") : undefined;
        const all = args.all === true;
        if (!all && (!taskIds || taskIds.length === 0)) {
          return { ok: false, content: { message: "Provide task_ids (array) of completed agent tasks to merge, or all=true." } };
        }
        const store = new ParallelAgentTaskStore(workspaceStatePaths(context.workspaceRoot).agents);
        const tasks = await store.list();
        const selected = tasks.filter((t) => t.status === "completed" && t.branchName && (all || taskIds!.includes(t.id)));
        if (selected.length === 0) {
          return { ok: true, content: { merged: [], failed: [], message: "No matching completed agent tasks to merge." } };
        }
        // Apply branches in deterministic, dependency-respecting order so a dependent task's branch
        // lands on top of its prerequisite's. mergeOrder covers conflict-free tasks; any conflicted
        // tasks fall back to selection order (they will surface as manual-merge conflicts anyway).
        const mergeOrder = new MergeCoordinator().plan(selected).mergeOrder;
        const orderRank = new Map<string, number>(mergeOrder.map((id, i) => [id, i]));
        const ordered = [...selected].sort((a, b) => (orderRank.get(a.id) ?? Number.MAX_SAFE_INTEGER) - (orderRank.get(b.id) ?? Number.MAX_SAFE_INTEGER));
        const branches = ordered.map((t) => t.branchName);
        const refused = await refuseAgentMerge(context, branches);
        const result: AgentMergeResult = refused ? { merged: [], failed: [], skipped: refused } : await applyAgentBranchMerges(context.workspaceRoot, branches);
        const message = result.skipped
          ? `Merge skipped: ${result.skipped}`
          : `Merged ${result.merged.length} branch(es) into the working tree${result.failed.length ? `; ${result.failed.length} had conflicts and were left for manual merge` : ""}${result.missing?.length ? `; ${result.missing.length} branch(es) do not exist in this repository (worktree used the non-git fallback — nothing committed to merge): ${result.missing.join(", ")}` : ""}.`;
        const tasksMerged = selected.map((t) => ({ id: t.id, branchName: t.branchName }));
        // 거절은 성공이 아니다 (G 검토 LOW-2). `ToolExecutor` 가 이 이유를 사람의 거부로 돌려주고, 되풀이는 거부 횟수 상한이 멈춘다.
        if (refused) return { ok: false, content: { ...result, tasks: tasksMerged, message, blocked: true, reason: AGENT_MERGE_NOT_APPROVED } };
        return { ok: true, content: { ...result, tasks: tasksMerged, message } };
      },
    },
    {
      spec: spec("worker_task"),
      async execute(input, context) {
        const args = objectInput(input);
        const store = new WorkerTaskStore(workspaceStatePaths(context.workspaceRoot).workerTasks);
        const action = typeof args.action === "string" ? args.action : "create";
        if (action === "list" || action === "status") return { ok: true, content: await store.list() };
        if (action !== "create") throw new Error("action must be create, list, or status");
        const title = typeof args.title === "string" && args.title.length > 0 ? args.title : "Worker task";
        const prompt = typeof args.prompt === "string" && args.prompt.length > 0 ? args.prompt : title;
        return { ok: true, content: await store.create(title, prompt) };
      },
    },
    {
      spec: spec("worker_task_output"),
      async execute(input, context) {
        const task = await new WorkerTaskStore(workspaceStatePaths(context.workspaceRoot).workerTasks).appendOutput(readString(input, "id"), readString(input, "text"));
        return task ? { ok: true, content: task } : { ok: false, content: { message: "Worker task not found." } };
      },
    },
    {
      spec: spec("worker_task_stop"),
      async execute(input, context) {
        const task = await new WorkerTaskStore(workspaceStatePaths(context.workspaceRoot).workerTasks).stop(readString(input, "id"));
        return task ? { ok: true, content: task } : { ok: false, content: { message: "Worker task not found." } };
      },
    },
    {
      spec: spec("skill_lookup"),
      async execute(input) {
        const args = objectInput(input);
        if (!skillIndex) {
          return { ok: true, content: { skills: [], total: 0, truncated: false, message: "No skills loaded. Use the Skills button in the sidebar or set CONNECT_CODE_SKILL_PATHS to add a folder or file." } };
        }
        const name = typeof args.name === "string" ? args.name : undefined;
        const query = typeof args.query === "string" ? args.query : undefined;
        const limit = typeof args.limit === "number" ? args.limit : undefined;
        const result = skillIndex.search({ name, query, limit });
        return { ok: true, content: result };
      },
    },
    ...(settings.tools.lsp.enabled ? createLspTools(lspAdapter) : []),
    ...(settings.tools.astGrep.enabled ? createAstGrepTools(settings) : []),
    // Plan 13: Second Brain tools are registered only while the feature is enabled, so disabled
    // installs neither advertise nor expose them (matches the hook gating in the hook registry).
    ...(settings.secondBrain.enabled ? createBrainTools(settings) : []),
    // Plan 115 (R-2): read-only past-run lookup tool, gated the same way brain tools are.
    ...(settings.memory.enabled && settings.memory.recall.toolEnabled ? createRunHistoryTools(settings) : []),
    createDelegateTaskTool(agentCatalog),
    ...createBackgroundDelegationTools(settings),
    ...(skillIndex && settings.skills.embeddedMcp.enabled
      ? createSkillMcpTools(new SkillMcpManager(settings, skillIndex))
      : []),
    // Plan 124 (F-03): the goal-iteration progress signal tool — registered only for goal runs so the
    // model can distinguish "still working" from "ready to verify". Its result is a pure echo; the goal
    // loop reads the decision from the tool-result event.
    ...(runPurpose === "goal-iteration"
      ? [{
          spec: spec("goal_progress"),
          async execute(input: Record<string, unknown>) {
            const raw = readString(input, "decision");
            const note = typeof input.note === "string" ? input.note : undefined;
            // Only "continue"/"blocked" change the loop; anything unrecognized falls back to
            // "ready_to_verify", which runs the same gate the loop used before F-03 (safe default).
            const decision = raw === "continue" || raw === "blocked" ? raw : "ready_to_verify";
            return { ok: true, content: { decision, note } };
          },
        }]
      : []),
    // Plan 124 (R-04/V-03): plan-phase terminal signal, registered only for plan-phase runs (like
    // goal_progress is goal-only). Pure echo — PlanOrchestrator reads the state from the tool-result.
    ...(runPurpose === "plan-phase"
      ? [{
          spec: spec("phase_status"),
          async execute(input: Record<string, unknown>) {
            const raw = readString(input, "state");
            const rationale = typeof input.rationale === "string" ? input.rationale : undefined;
            // Only the two recognized states are actionable; anything else is ignored by the orchestrator
            // (falls back to the pre-R-04 no-op-guard behavior), so an unknown value never mis-completes.
            const state = raw === "already_satisfied" || raw === "blocked" ? raw : undefined;
            return { ok: true, content: { state, rationale } };
          },
        }]
      : []),
  ];
}

/** Plan 115 (R-2): read-only past-run lookup, backed by the same RunHistoryService the auto-inject
 * recall hook (RunHistoryContextHook) uses, so the model and the automatic injection never disagree
 * about what a run ID resolves to. */
function createRunHistoryTools(settings: ConnectSettings): ToolImplementation[] {
  const spec = (name: string) => {
    const found = EXTRA_TOOL_SPECS.find((item) => item.name === name);
    if (!found) throw new Error(`Missing extra tool spec: ${name}`);
    return found;
  };
  return [
    {
      spec: spec("run_log_lookup"),
      async execute(input, context) {
        const args = objectInput(input);
        const runIdInput = typeof args.runId === "string" ? args.runId.trim() : "";
        const maxEntries = typeof args.maxEntries === "number" && args.maxEntries > 0 ? Math.min(200, Math.floor(args.maxEntries)) : 30;
        if (!runIdInput) {
          return { ok: false, content: { message: "Provide runId (e.g. 'run-a1b2c3d4') or the literal string 'last'." } };
        }
        // Plan 115 (R-10): runId is only ever used to compare against parsed memory.md/JSONL entries
        // (never as a filesystem path segment), but validate its shape anyway so a malformed value
        // fails fast with a clear message instead of silently matching nothing.
        if (runIdInput !== "last" && !/^[A-Za-z0-9._-]{1,128}$/.test(runIdInput)) {
          return { ok: false, content: { message: "Invalid runId format." } };
        }
        const digest = await lookupRun({
          workspaceRoot: context.workspaceRoot,
          memoryPath: memoryLogFile(context.workspaceRoot, settings.memory.longTerm.path).file, // 4차 QA Q4-03~05: 기록 쪽과 같은 판정
          runId: runIdInput === "last" ? undefined : runIdInput,
          wantLast: runIdInput === "last",
          sessionId: context.sessionId,
          excludeRunId: context.runId,
          maxTimelineEntries: maxEntries,
        });
        return { ok: digest.source !== "not-found", content: redactDigest(digest) };
      },
    },
  ];
}

/** Plan 90 (OKF/OpenKB vault): Second Brain runtime tools (query/read = read permission, write = write-light). */
function createBrainTools(settings: ConnectSettings): ToolImplementation[] {
  const spec = (name: string) => {
    const found = EXTRA_TOOL_SPECS.find((item) => item.name === name);
    if (!found) throw new Error(`Missing extra tool spec: ${name}`);
    return found;
  };
  const store = () => new OkfVaultStore(settings.secondBrain);
  const MAX_BODY = 2000;
  return [
    {
      spec: spec("brain_query"),
      async execute(input) {
        const query = readString(input, "query");
        const args = objectInput(input);
        const limit = typeof args.limit === "number" ? Math.max(1, Math.min(20, args.limit)) : 5;
        // Vector-primary: blend semantic (vector) and lexical so the agent retrieves by meaning over
        // the vault, falling back to lexical only when no vectors exist.
        const hits = await store().hybridSearch(query, limit);
        return {
          ok: true,
          content: {
            query,
            count: hits.length,
            notes: hits.map((hit) => ({
              id: hit.note.id,
              title: hit.note.title,
              tags: hit.note.tags,
              score: hit.score,
              content: truncate(hit.note.body, MAX_BODY),
            })),
          },
        };
      },
    },
    {
      spec: spec("brain_read"),
      async execute(input) {
        const args = objectInput(input);
        const id = stringField(input, "id");
        if (id) {
          const notes = await store().list(10000);
          const note = notes.find((n) => n.id === id || n.title === id);
          if (!note) return { ok: false, content: { error: `No brain note found for "${id}".` } };
          return { ok: true, content: { id: note.id, title: note.title, tags: note.tags, updatedAt: note.updatedAt, content: truncate(note.body, MAX_BODY) } };
        }
        const limit = typeof args.limit === "number" ? Math.max(1, Math.min(50, args.limit)) : 10;
        const notes = await store().list(limit);
        return { ok: true, content: { count: notes.length, notes: notes.map((n) => ({ id: n.id, title: n.title, tags: n.tags, updatedAt: n.updatedAt })) } };
      },
    },
    {
      spec: spec("brain_write"),
      async execute(input) {
        const content = readString(input, "content");
        const args = objectInput(input);
        const tags = Array.isArray(args.tags) ? args.tags.filter((t): t is string => typeof t === "string") : undefined;
        const note = await store().capture({
          content,
          title: stringField(input, "title"),
          description: stringField(input, "description"),
          question: stringField(input, "question"),
          tags,
          source: "tool",
        });
        return { ok: true, content: { id: note.id, title: note.title, tags: note.tags, file: note.file } };
      },
    },
  ];
}

function truncate(value: string, max: number): string {
  return value.length > max ? `${value.slice(0, max)}…` : value;
}

function objectInput(input: unknown): Record<string, unknown> {
  return input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
}

/** Plan 81 §5: cheap heuristic (length/word-count only, no LLM call) for "this objective is too thin
 * to decompose meaningfully" — a signal to ask the user first, not a hard block. */
function looksUnderspecified(objective: string): boolean {
  const trimmed = objective.trim();
  if (trimmed.length < 12) return true;
  return trimmed.split(/\s+/).filter(Boolean).length < 3;
}

function readString(input: unknown, key: string): string {
  const value = stringField(input, key);
  if (!value) throw new Error(`${key} must be a non-empty string`);
  return value;
}

function stringField(input: unknown, key: string): string | undefined {
  if (!input || typeof input !== "object") return undefined;
  const value = (input as Record<string, unknown>)[key];
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

async function safeWorkspacePath(root: string, value: string): Promise<string> {
  const resolved = path.resolve(root, value);
  const relative = path.relative(root, resolved);
  if (relative.startsWith("..") || path.resolve(relative) === relative) throw new Error("path must stay inside the workspace");
  const rootReal = await realpath(root).catch(() => path.resolve(root));
  const normalizedRoot = rootReal.replace(/[\\/]$/, "");
  const rel = path.relative(root, path.dirname(resolved));
  let current = root;
  for (const part of rel.split(path.sep).filter(Boolean)) {
    current = path.join(current, part);
    const currentReal = await realpath(current).catch(() => null);
    if (currentReal === null) break;
    if (!(currentReal === normalizedRoot || currentReal.startsWith(normalizedRoot + path.sep))) {
      throw new Error("path escapes workspace via symlink");
    }
  }
  return resolved;
}

interface NormalizedMultiAgentTask {
  inputId?: string;
  title: string;
  objective: string;
  category?: string;
  agentId?: string;
  writeScope: string[];
  dependsOn: string[];
  acceptance: string[];
  verifyCommand?: string;
}

function normalizeMultiAgentTask(input: unknown, index: number): NormalizedMultiAgentTask {
  const task = objectInput(input);
  const title = typeof task.title === "string" && task.title.trim().length > 0 ? task.title.trim() : `Task ${index + 1}`;
  const objective = typeof task.objective === "string" && task.objective.trim().length > 0 ? task.objective.trim() : title;
  return {
    inputId: stringFromAny(task, ["id"]) ?? `task-${index}`,
    title,
    objective,
    category: stringFromAny(task, ["category"]),
    agentId: stringFromAny(task, ["agentId", "agent_id"]),
    writeScope: stringListFromAny(task, ["writeScope", "write_scope"], ["src"]),
    dependsOn: stringListFromAny(task, ["dependsOn", "depends_on"], []),
    acceptance: stringListFromAny(task, ["acceptance"], []),
    verifyCommand: stringFromAny(task, ["verifyCommand", "verify_command"]),
  };
}

function buildParallelAgentObjective(task: NormalizedMultiAgentTask): string {
  const metadata: string[] = [];
  if (task.agentId) metadata.push(`Agent ID: ${task.agentId}`);
  if (task.category) metadata.push(`Agent category: ${task.category}`);
  if (task.dependsOn.length > 0) metadata.push(`Depends on: ${task.dependsOn.join(", ")}`);
  if (task.acceptance.length > 0) metadata.push(`Acceptance:\n${task.acceptance.map((item) => `- ${item}`).join("\n")}`);
  if (task.verifyCommand) metadata.push(`Verify command: ${task.verifyCommand}`);
  if (metadata.length === 0) return task.objective;
  return [task.objective, "", "Multi-agent metadata:", ...metadata].join("\n");
}

function firstScopeOverlap(tasks: NormalizedMultiAgentTask[]): { left: NormalizedMultiAgentTask; right: NormalizedMultiAgentTask } | undefined {
  for (let i = 0; i < tasks.length; i += 1) {
    for (let j = i + 1; j < tasks.length; j += 1) {
      if (scopesOverlap(tasks[i].writeScope, tasks[j].writeScope)) return { left: tasks[i], right: tasks[j] };
    }
  }
  return undefined;
}

function scopesOverlap(a: string[], b: string[]): boolean {
  for (const sa of a.map(normalizeScope)) {
    for (const sb of b.map(normalizeScope)) {
      if (sa === "." || sb === "." || sa === sb || sa.startsWith(`${sb}/`) || sb.startsWith(`${sa}/`)) return true;
    }
  }
  return false;
}

function normalizeScope(scope: string): string {
  const cleaned = scope.trim().replace(/\\/g, "/").replace(/^\/+/, "").replace(/^\.\/+/, "");
  if (!cleaned) return ".";
  const parts: string[] = [];
  for (const part of cleaned.split("/")) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (parts.length === 0) return ".";
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  return parts.join("/") || ".";
}

function stringFromAny(record: Record<string, unknown>, keys: string[]): string | undefined {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "string" && value.trim().length > 0) return value.trim();
  }
  return undefined;
}

function stringListFromAny(record: Record<string, unknown>, keys: string[], fallback: string[]): string[] {
  for (const key of keys) {
    const value = record[key];
    const list = Array.isArray(value) ? value.filter((item): item is string => typeof item === "string" && item.trim().length > 0).map((item) => item.trim()) : [];
    if (list.length > 0) return list;
  }
  return fallback;
}

function safeBranch(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9._-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 48) || "task";
}

/**
 * A per-agent unique branch/worktree slug. safeBranch alone collides when titles are non-ASCII
 * (e.g. Korean) — they strip to the same fallback — and several agents created in the same batch
 * (same millisecond) then share a branch AND worktree path, which makes `git worktree add` fail
 * and lets parallel agents delete each other's worktrees. Appending a random suffix guarantees a
 * distinct path/branch per agent. Compute ONCE per agent and reuse for both branchName and path.
 */
function uniqueSlug(value: string): string {
  return `${safeBranch(value)}-${Math.random().toString(36).slice(2, 8)}`;
}

const VALID_PHASE_KINDS = ["program", "decision", "verification", "documentation"] as const;

export function normalizePhase(raw: unknown, fallbackId: () => string): PhaseRecord | null {
  const p = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const title = typeof p.title === "string" && p.title.trim() ? p.title.trim() : undefined;
  const objective = typeof p.objective === "string" && p.objective.trim() ? p.objective.trim() : undefined;
  // F-3 (Plan 77): a phase with NEITHER a title nor an objective is a phantom (the model emitted an
  // id-only shell). Returning null lets the caller drop it; mirrors salvagePhasesFromText's guard so
  // both decomposition paths reject empty phases consistently.
  if (!title && !objective) return null;
  return {
    // 모델이 지은 id 는 명령 · 버튼에 쓸 글자로 맞춘다 — dependsOn 도 같은 규칙 (종합 QA 2026-10-17, 검토 L-3).
    id: (typeof p.id === "string" ? normalizePhaseId(p.id) : undefined) ?? fallbackId(),
    title: title ?? "Untitled phase",
    kind: VALID_PHASE_KINDS.includes(p.kind as PhaseRecord["kind"]) ? (p.kind as PhaseRecord["kind"]) : "program",
    status: "pending",
    objective: objective ?? "",
    acceptance: Array.isArray(p.acceptance) ? (p.acceptance as string[]).filter((a) => typeof a === "string") : [],
    dependsOn: normalizePhaseDependsOn(p.dependsOn),
    /*
     * Plan 153 (§4-A/§4-B): 이 정규화가 목록에 없는 필드를 **버린다**. 그래서 `maxPasses` 와
     * `effect` 를 스키마에만 적어 두면 모델이 보내도 조용히 사라지고, 기능은 사용자가 JSON 을
     * 손으로 고쳐야만 닿는다 — 만들어 놓고 닿지 않는 그 상태가 이 저장소가 반복해서 고쳐 온
     * 모양이다.
     *
     * 상한을 넘는 값은 여기서 **막지 않는다.** `validatePlanGraph` 가 계획 단계에서 이유와 함께 거부한다 — 조용히 잘라 버리면 모델은 자기 요청이
     * 줄어든 것을 알 수 없다. 그러나 0 · 음수 · 비정수는 뜻이 "되돌아가지 않는다" 뿐이라 필드를 빼서 기본값(한 번)으로 둔다(2026-11-04 QA BUG-036).
     * 실측(실모델 1/3): 모델이 낸 `maxPasses: 0` 하나로 `Plan graph invalid` 와 함께 계획 전체가 exit 1 로 끝났다.
     */
    ...(typeof p.maxPasses === "number" && Number.isInteger(p.maxPasses) && p.maxPasses >= 1 ? { maxPasses: p.maxPasses } : {}),
    ...(p.effect === "read-only" || p.effect === "idempotent" || p.effect === "mutating"
      ? { effect: p.effect }
      : {}),
  };
}

/**
 * PLAN · EDIT · MULTI-EDIT 에서 위임 결과를 작업 폴더에 합치기 전에 바뀔 파일 이름을 카드 한 장으로 묻는다 (2026-11-06 사용자 결정 3). 합쳐도 되면 undefined, 아니면 모델에게 줄 이유.
 *
 * 전에는 `write-light` 라 묻지 않아 MULTI-EDIT 가 카드를 전부 거부해도 작업 폴더가 바뀌었다. 거절 · 시간 초과 · 비 TTY 면 합치지 않고 워크트리 · 분기를 그대로 둔다.
 * 승인 뒤에 실행이 중단됐으면(감시 시간 포함) 합치지 않는다.
 */
async function refuseAgentMerge(context: ToolExecutionContext, branches: string[]): Promise<string | undefined> {
  if (!context.confirmAgentMerge) return undefined;
  const language = resolveLanguageSetting(context.settings?.language, Intl.DateTimeFormat().resolvedOptions().locale) === "ko" ? "ko" : "en";
  const preview = await previewAgentBranchMerges(context.workspaceRoot, branches, language);
  if (!preview) return undefined;
  const answer = await context.confirmAgentMerge({ reason: preview.summary, input: { branches, files: preview.names, total: preview.total, written: preview.written, deleted: preview.deleted } });
  if (answer.approved && !context.abortSignal?.aborted) return undefined;
  const why = answer.approved ? "the run was stopped" : answer.reason;
  context.emit?.({ type: "status", timestamp: new Date().toISOString(), runId: context.runId ?? "", message: language === "ko" ? `위임 결과를 병합하지 않았습니다 (${why}). 결과는 분기에 그대로 있습니다.` : `The delegated work was not merged (${why}). The results are still on the agent branch.` });
  return `the merge was not approved (${why}), so nothing was merged and the results are kept on the agent branch`;
}
