import type { OperationMode, PermissionMode, ConnectSettings } from "../../config/schema.js";
import type { ToolSpec } from "../tools/specs.js";
import { classifyCommand } from "./CriticalActionClassifier.js";
import { SCRIPT_FILE_REASON } from "../tools/impls/Bash/BashValidation.js";
import { isSensitiveRelativePath } from "./SensitivePath.js";
import * as path from "node:path";

/** [계획만] 에서 막는 위임 도구 — 하위 작업이 파일을 바꾸거나 그 결과를 작업 폴더에 합친다. */
const PLAN_LOCKED_DELEGATION_TOOLS: ReadonlySet<string> = new Set(["agent", "multi_agent", "delegate_task", "worker_task", "apply_agent_merge"]);

export interface PermissionScope {
  tool: string;
  commandPrefix?: string;
  workspaceOnly?: boolean;
  pathPrefix?: string;
}

export interface PermissionDecision {
  state: "allow" | "deny" | "ask";
  reason: string;
  critical?: boolean;
  suggestedScope?: PermissionScope;
  /** Plan 52 §4-1 — structured policy metadata: which policy branches produced this decision
   * (e.g. "tool-access:disabled", "run-auto", "critical", "careful", "mode:plan"). For audit/UI. */
  policyTags?: string[];
}

export interface PermissionControlState {
  careful?: boolean;
  freezePaths?: string[];
}

export class PermissionPolicy {
  constructor(
    private readonly options: ConnectSettings["permissions"],
    private readonly workspaceRoot?: string,
    private readonly controls: PermissionControlState = {},
    /** Operation mode (PLAN/EDIT/MULTI-EDIT/RUN/AUTO) influences tool policy in addition to permission mode. */
    private readonly operationMode: OperationMode = "run",
    /**
     * When true (MULTI-EDIT mode with multiEdit.autoDelegate), the main agent must delegate
     * all implementation to sub-agents. Direct file-write tools are escalated to ask so the
     * model is steered toward multi_agent / delegate_task instead of editing files itself.
     */
    private readonly multiEditAutoDelegate: boolean = false,
    /**
     * Plan First plan path (workspace-relative or absolute). Writing the plan file is an
     * orchestration/planning action, not implementation, so it is exempt from the MULTI-EDIT
     * autoDelegate escalation — otherwise the orchestrator cannot author the plan it needs to
     * satisfy Plan First before launching sub-agents.
     */
    private readonly planFilePath?: string,
    /**
     * RUN (autonomous coding) mode policy. When operationMode==="run" and autoApprove is true,
     * write/execute/network actions are auto-approved without a permission prompt (Plan 52). Never
     * overrides readOnly. confirmCritical keeps destructive/secret-risk/outside-workspace actions gated.
     */
    private readonly runAutonomy: { autoApprove: boolean; confirmCritical: boolean; confirmScriptExecution?: boolean } = { autoApprove: false, confirmCritical: true },
    /**
     * PLAN 모드에서 쓸 수 있는 것은 계획 파일 하나뿐인가 (86회차 · `planFirst.planModeOnly`).
     *
     * 기본 `false` 다 — `mode` 의 기본값이 `plan` 이라 켜진 채로 두면 모드를 지정하지 않은
     * CLI·VSIX 실행이 전부 파일을 못 고친다. 데스크톱이 [계획만] 을 고른 실행에만 켠다.
     */
    private readonly planModeWritesPlanFileOnly: boolean = false,
  ) {}

  evaluate(spec: ToolSpec, input: unknown): PermissionDecision {
    const mode: PermissionMode = this.options.defaultMode;
    // Plan 52 §3.2 ToolAccessPolicy — evaluated before every other branch so the lists hold in all
    // modes: disabled tools are denied even in dangerFullAccess/RUN auto; protected tools always ask.
    const access = this.options.toolAccess;
    if (access?.disabledTools?.includes(spec.name)) {
      return { state: "deny", reason: `Tool "${spec.name}" is disabled by permissions.toolAccess.disabledTools.`, policyTags: ["tool-access:disabled"] };
    }
    // [계획만] 잠금은 "묻는" 갈래(protected · careful · dangerFullAccess)보다 먼저다 — 승인으로도 파일이 바뀌지 않아야 한다.
    const planLock = this.evaluatePlanLock(spec, input);
    if (planLock) return planLock;
    if (access?.protectedTools?.includes(spec.name)) {
      return { state: "ask", reason: `Tool "${spec.name}" is protected by permissions.toolAccess.protectedTools and always requires confirmation.`, policyTags: ["tool-access:protected"] };
    }
    if (spec.name === "ast_grep_replace" && input && typeof input === "object" && (input as { dryRun?: unknown }).dryRun === true) {
      return { state: "allow", reason: "ast_grep_replace dryRun is read-only." };
    }
    const freezeDecision = this.evaluateFreeze(spec, input);
    if (freezeDecision) return freezeDecision;
    if (spec.permission === "read" || spec.permission === "internal") {
      return { state: "allow", reason: `${spec.permission} tools are allowed.` };
    }
    if (spec.permission === "write-light") {
      // Include "permission" in the reason so the runtime classifies a refusal as awaiting_permission
      // (not an auto-continuable tool_error). In MULTI-EDIT a readOnly orchestrator can neither
      // delegate (multi_agent/delegate_task are write-light) nor write directly — without this it
      // would loop across auto-continues with no path forward. The clear message tells the user to
      // switch modes instead of silently retrying.
      if (mode === "readOnly") return { state: "deny", reason: "readOnly permission mode blocks write-light tools (including multi_agent/delegate_task). Switch to workspaceWrite to run multi-edit or delegate work.", policyTags: ["mode:readOnly"] };
      return { state: "allow", reason: "write-light tools are allowed." };
    }
    if (spec.permission === "execute-light") {
      // execute-light: light local probes (e.g. sandbox_probe). Treat as ask in readOnly
      // (consistent with mode boundary), and allow elsewhere since the probe is bounded.
      if (mode === "readOnly") return { state: "ask", reason: "readOnly mode requires confirmation for execute-light probes." };
      return { state: "allow", reason: "execute-light tools are allowed." };
    }
    // MULTI-EDIT autoDelegate enforcement: the orchestrator delegates ALL implementation to
    // sub-agents, so direct file-write AND command-execution tools are DENIED here — steering the
    // model toward multi_agent / delegate_task (write-light, allowed above). We use deny (not ask)
    // deliberately: an "ask" would block an autonomous run forever waiting for a human, or surface
    // a generic "Permission denied" that hard-stops the loop. A deny returns this delegation-
    // specific reason, which the runtime treats as a RECOVERABLE failure (the model re-routes
    // through multi_agent) — keeping autonomous orchestration unblocked. The plan file is exempt
    // so the orchestrator can author its Plan First plan. The orchestrator still has read/grep/glob
    // for analysis; running programs/tests belongs to sub-agents (separate processes with their own
    // permission policy, so their internal writes/commands are unaffected by this parent-side gate).
    if (this.operationMode === "multi-edit" && this.multiEditAutoDelegate && mode !== "readOnly") {
      if (spec.permission === "write") {
        // Authoring the Plan First plan file is orchestration, not implementation — allow it
        // outright (not "ask") so an autonomous orchestrator never freezes on a permission
        // prompt while writing the plan it needs before launching sub-agents.
        if (this.isPlanFileTarget(input)) {
          return { state: "allow", reason: "MULTI-EDIT: authoring the Plan First plan file is permitted for the orchestrator." };
        }
        return {
          state: "deny",
          reason: "MULTI-EDIT mode delegates implementation to sub-agents — use multi_agent or delegate_task instead of editing files directly. Direct file edits are not permitted in this mode.",
          suggestedScope: { tool: spec.name, workspaceOnly: true, pathPrefix: pathFromInput(input) },
        };
      }
      if (spec.permission === "execute") {
        // Bootstrap + diagnostics exemption: parallel-agent delegation requires a git-backed
        // workspace (sub-agents run in git worktrees). In a non-git workspace the orchestrator
        // cannot delegate AND cannot write/exec — a hard deadlock. Permit `git init` (bootstrap)
        // plus read-only git diagnostics (status/log/diff/...) so the orchestrator can make the
        // workspace git-ready and inspect state instead of looping. Everything else stays delegated.
        if (isOrchestratorAllowedGit(commandFromInput(input))) {
          return { state: "allow", reason: "MULTI-EDIT: `git init` and read-only git diagnostics are permitted so the orchestrator can bootstrap/inspect the workspace before delegating." };
        }
        return {
          state: "deny",
          reason: "MULTI-EDIT mode delegates implementation to sub-agents — run programs, tests, and shell commands inside a sub-agent via multi_agent or delegate_task instead of executing directly. Use read_file/grep/glob for analysis. (Exception: if delegation fails because the workspace is not a git repository, run `git init` directly first — that bootstrap command is permitted.)",
        };
      }
    }
    /*
     * 작업공간 경계는 **모드보다 먼저** 판정한다 (72회차).
     *
     * 이 검사는 원래 아래쪽 `write` 분기에 있었다. 그런데 RUN 의 auto-approve 분기와 AUTO
     * 분기가 그보다 앞에서 `allow` 로 반환해서, 같은 입력이 plan/edit/multi-edit 에서는
     * `deny`, run/auto 에서는 `allow` 였다 — 경계가 모드에 따라 달라졌다.
     *
     * `write_file`/`edit_file` 은 도구 계층(`workspacePathGuard`)이 어차피 막아 파일이
     * 상하지는 않았다. 그러나 `ast_grep_replace` 는 도구 계층에도 가드가 없어 RUN/AUTO
     * 에서는 아무것도 막지 않았다. 도구 계층은 같은 회차에 따로 고쳤고, 여기서는 경계
     * 판정이 모드에 기대지 않도록 순서를 바로잡는다 — 다음 모드가 생겨도 같은 구멍이
     * 나지 않게 한다.
     *
     * `readOnly` 만 비켜 간다. 거기서 사용자가 할 일은 "경로를 고쳐라" 가 아니라 "모드를
     * 바꿔라" 이고, 40회차가 그 우선순위를 이미 테스트로 고정해 두었다
     * (`permission-workspace-boundary`: "읽기 전용 모드의 판정이 먼저다").
     */
    if (spec.permission === "write" && mode !== "readOnly"
        && workspaceEscapingWriteTarget(this.workspaceRoot, input) !== undefined) {
      // 문구는 도구 계층과 **똑같이** 쓴다. 같은 규칙이 두 문장으로 갈리면 사용자는
      // 두 가지 일이 일어났다고 읽는다.
      return { state: "deny", reason: "path must stay inside the workspace", policyTags: ["workspace-boundary"] };
    }
    // PLAN/EDIT mode policy escalation. We let the standard permission-mode branches run first
    // (so lane classification metadata stays in the decision reason), then upgrade allow → ask
    // for write/execute in PLAN, or execute in EDIT. dangerFullAccess users in PLAN/EDIT still
    // see the escalation so the mode UI promise holds.
    const modeRestrictsWrite = this.operationMode === "plan" && spec.permission === "write";
    const modeRestrictsExecute = (this.operationMode === "plan" || this.operationMode === "edit" || this.operationMode === "multi-edit") && spec.permission === "execute";
    if (this.controls.careful && spec.permission === "execute") {
      const command = commandFromInput(input);
      const classified = classifyCommand(command, this.workspaceRoot);
      return {
        state: "ask",
        reason: `[careful:${classified.lane}] ${classified.reason}`,
        critical: classified.critical,
        suggestedScope: { tool: spec.name, commandPrefix: command.split(/\s+/).slice(0, 2).join(" "), workspaceOnly: true },
        policyTags: ["careful", `lane:${classified.lane}`],
      };
    }
    /*
     * AUTO (전권 자율) 모드 — Plan 133.
     *
     * RUN 과 무엇이 다른가. RUN 은 `run.autoApprove` 로 일반 write/execute/network 를 이미
     * 무프롬프트로 통과시키지만, `run.confirmCritical`(기본 켜짐)이 세 가지를 여전히 `ask` 로
     * 남긴다 — 파괴적/비밀노출/워크스페이스 밖 bash, **모든** network 도구, 그리고
     * `.git/`·`.env`·개인키로의 write. 사용자가 RUN 에서 겪는 "또 묻는다" 는 대부분 이 셋이다.
     * AUTO 가 여는 것은 **그 확인뿐이다.**
     *
     * 그리고 그것뿐이다. 사용자가 이름·경로·모드로 **직접 지정한** 금지는 AUTO 에서도 살아
     * 있고, 그 중 셋은 이 분기에 닿기도 전에 처리된다(`toolAccess.disabledTools` → deny,
     * `protectedTools` → ask, `evaluateFreeze` → 범위 밖 deny). 나머지 둘은 아래에서 본다.
     *
     * 모드는 목록을 지우는 수단이 아니다: 도구 이름을 하나하나 적어 금지한 사용자가 드롭다운
     * 하나로 그 목록을 잃으면 안 된다. 이것은 dangerFullAccess 도 그 목록을 못 뚫는다는 기존
     * 계약과 같은 규칙이다.
     *
     * 이 분기는 `operationMode === "auto"` 로만 들어오므로 기존 네 모드의 판정 경로에는 한 줄도
     * 닿지 않는다. dangerFullAccess/readOnly 분기보다 **앞**에 있어야 하는 이유는 뒤에 두면
     * dangerFullAccess 의 critical→ask 로 흘러 들어가 AUTO 가 무의미해지기 때문이다.
     */
    if (this.operationMode === "auto") {
      // readOnly 는 AUTO 도 넘지 않는다. RUN 의 기존 불변식과 같다 — 공유·운영 체크아웃을
      // readOnly 로 고정해 둔 워크스페이스가 드롭다운 한 번으로 전부 쓰기 가능해지면 안 된다.
      // 조용하지 않게 하려고 모드 전환 확인 대화상자가 이 사실을 먼저 알린다.
      if (mode === "readOnly") {
        return { state: "deny", reason: "AUTO mode does not override the readOnly permission mode — mutating, network, and shell actions stay blocked. Switch permissions.defaultMode to workspaceWrite to use AUTO.", policyTags: ["mode:auto", "mode:readOnly"] };
      }
      // `interactive` 는 권한이 아니라 **질문**이다 (ask_user_question). 자동 승인할 대상이
      // 아니며, 승인해도 물어볼 사람이 없으면 답이 없다.
      if (spec.permission === "interactive") {
        return { state: "ask", reason: "Interactive action requires user input.", policyTags: ["mode:auto"] };
      }
      const critical = this.isCritical(spec, input);
      const escaping = spec.permission === "write" ? workspaceEscapingWriteTarget(this.workspaceRoot, input) : undefined;
      if (this.controls.careful) {
        return { state: "ask", reason: `AUTO mode: careful is enabled — ${spec.permission} action requires confirmation. Run /careful off to restore full autonomy.`, critical, policyTags: ["mode:auto", "careful"] };
      }
      if (critical || escaping) {
        return {
          state: "ask",
          reason: escaping
            ? `AUTO mode: write outside workspace requires confirmation (${escaping}).`
            : `AUTO mode: destructive or critical ${spec.permission} action requires confirmation.`,
          critical: true,
          policyTags: ["mode:auto", escaping ? "outside-workspace" : "critical"],
        };
      }
      return { state: "allow", reason: "AUTO mode: normal tool action approved without a prompt.", critical, policyTags: ["mode:auto"] };
    }
    if (mode === "dangerFullAccess") {
      const critical = this.isCritical(spec, input);
      if (critical) return { state: "ask", reason: "Critical action requires confirmation even in dangerFullAccess.", critical, policyTags: ["mode:dangerFullAccess", "critical"] };
      if (modeRestrictsWrite || modeRestrictsExecute) {
        const cmd = commandFromInput(input);
        const suggestedScope: PermissionScope = modeRestrictsExecute
          ? { tool: spec.name, commandPrefix: cmd.split(/\s+/).slice(0, 2).join(" "), workspaceOnly: true }
          : { tool: spec.name, workspaceOnly: true, pathPrefix: pathFromInput(input) };
        return { state: "ask", reason: `${this.operationMode.toUpperCase()} mode requires approval for ${spec.permission} tools (dangerFullAccess overridden).`, critical, suggestedScope };
      }
      return { state: "allow", reason: "dangerFullAccess allows this action.", critical };
    }
    if (mode === "readOnly") {
      return { state: spec.permission === "interactive" ? "ask" : "deny", reason: "readOnly mode blocks mutating, network, and shell actions.", policyTags: ["mode:readOnly"] };
    }
    // RUN (autonomous) mode: auto-approve mutating/shell/network actions without a per-action prompt
    // so the agent codes on its own (Plan 52). Reached only for workspaceWrite (readOnly returned
    // above; dangerFullAccess returned earlier). freeze/plan-file are handled earlier and still apply.
    if (this.operationMode === "run" && this.runAutonomy.autoApprove
        && (spec.permission === "write" || spec.permission === "execute" || spec.permission === "network")) {
      // What counts as "critical" for RUN auto-approve (Plan 52 §3.1):
      //  - execute: destructive/secret-risk/outside-workspace bash (classifyCommand via isCritical).
      //  - network: web_fetch/web_search have external side effects (SSRF, data exfil via URL), so
      //    confirmCritical gates them. Non-interactive full autonomy uses confirmCritical=false.
      //  - write: tampering with `.git/` (hook RCE) or secret files (.env, keys) is critical — normal
      //    workspace writes are the whole point of RUN mode and stay auto-approved.
      /*
       * 분류 결과를 **한 번만** 구해 사유까지 들고 간다 (57회차 개선안 2).
       *
       * 종전에는 `isCritical()` 이 boolean 만 돌려주어 분류기가 만든 사유가 버려졌고,
       * 승인 카드에는 "위험한 execute 동작이라 확인이 필요합니다" 만 남았다. 실측에서 그
       * 문장 아래 놓인 명령은 `npm install uuid` 였다 — 왜 위험한지 없이 물으면 누르고
       * 지나가는 것이 정상 반응이고, 그러면 게이트가 있으나 마나가 된다.
       */
      const classified = spec.permission === "execute"
        ? classifyCommand(commandFromInput(input), this.workspaceRoot)
        : undefined;
      /*
       * 파일 영향 범위를 읽을 수 없는 명령(인라인 코드 · 변수 경로)도 여기서는 critical 이다 (종합 QA 2026-10-17, A2).
       * 이 모드가 "작업 폴더 밖 쓰기는 확인을 받는다" 고 약속하는데, 그 경로를 볼 수 없는 명령을 통과시키면 약속이
       * 깨진다(실측: `node -e …os.tmpdir()…` 가 승인 없이 %TEMP% 에 썼다). dangerFullAccess 분기는 `isCritical()` 만
       * 보므로 지금처럼 묻지 않는다.
       */
      const opaque = classified?.critical !== true && classified?.opaqueEffects === true;
      /*
       * 엄격 모드: 스크립트 파일 실행도 묻는다 (종합 QA 2026-10-17, P2-7). `node build.js` 는 파일 안에서 무엇을 하는지
       * 문자열로 볼 수 없다 — 작업 폴더 안 변경은 전·후 스캔이 잡지만, 밖으로 쓰는 것은 승인 전에 알 길이 없다. 기본은
       * 꺼짐이고, 켜도 confirmCritical 이 꺼져 있으면 이 자리는 종전과 같다(판정 메타데이터 `critical` 까지).
       * dangerFullAccess · AUTO 분기는 위에서 이미 반환했으므로 이 설정을 보지 않는다.
       */
      const scriptFile = this.runAutonomy.confirmScriptExecution === true && this.runAutonomy.confirmCritical
        && classified?.critical !== true && !opaque && classified?.scriptFile === true;
      const critical = (classified?.critical ?? false)
        || opaque
        || scriptFile
        || spec.permission === "network"
        || (spec.permission === "write" && isSensitiveWriteTarget(this.workspaceRoot, input));
      // `careful` is a deliberate session safety toggle ("ask me before risky actions"); it keeps
      // gating write/network in RUN mode too (execute+careful already returned "ask" above).
      if (this.controls.careful) {
        return { state: "ask", reason: `RUN(auto) mode: careful is enabled — ${spec.permission} action requires confirmation.`, critical, policyTags: ["run-auto", "careful"] };
      }
      if (critical && this.runAutonomy.confirmCritical) {
        // 사유가 있을 때만 덧붙인다. network·민감 파일 쓰기는 분류기를 거치지 않으므로
        // 꼬리가 없고, `runtimeMessages` 의 일반 규칙이 종전 그대로 받는다.
        const why = classified?.critical || opaque ? ` ${classified!.reason}` : scriptFile ? ` ${SCRIPT_FILE_REASON}` : "";
        return {
          state: "ask",
          reason: `RUN(auto) mode: critical ${spec.permission} action requires confirmation.${why}`,
          critical,
          policyTags: [
            "run-auto", "critical",
            ...(classified?.critical || opaque || scriptFile ? [`lane:${classified!.lane}`] : []),
            ...(opaque ? ["opaque-effects"] : []),
            ...(scriptFile ? ["script-file"] : []),
          ],
        };
      }
      return { state: "allow", reason: "RUN(auto) mode: autonomous action approved without prompt.", critical, policyTags: ["run-auto"] };
    }
    /*
     * 이행할 수 없는 허락을 구하지 않는다 (40회차 QA BUG-O).
     *
     * 실측(VS Code 확장 1.6.8): 모델이 작업공간 **밖** 경로에 쓰려 하자 확장이
     * "Workspace write requires approval." 로 승인을 물었다. 허락(Allow Once)을 눌러도
     * 실행이 재개되지 않았고, 135초가 지나도록 "waiting Ns for your approval" 이 올라갔다.
     * Deny 도 같았고 빠져나오는 길은 중지뿐이었다. 파일은 만들어지지 않았다 —
     * 경계 자체는 지켜졌다.
     *
     * 물어본 것이 잘못이다. 이 경로는 도구 계층(`workspacePathGuard`)이 **어차피
     * 거부한다.** 같은 일을 AUTO 모드로 시키면 승인을 건너뛰고 곧장
     * `path must stay inside the workspace` 로 실패하고, 데스크톱은 아예 묻지 않고
     * 거부한다("작업공간 밖의 경로는 사용할 수 없습니다"). 답이 무엇이든 이행할 수 없는
     * 질문을 사용자 앞에 놓았던 셈이다.
     *
     * `mode:` 태그를 달지 않는 이유: `policyDenied` 는 "도구를 갈아타도 소용없다" 는
     * 뜻이고, 여기서는 **경로를 고치면 된다.** 모델이 작업공간 안으로 다시 시도하는 것이
     * 옳은 다음 수순이라 루프 가드로 세지 않는다.
     */
    if (spec.permission === "write") {
      /*
       * 계획만(PLAN) 모드에서는 **모드가 무엇을 하지 않는지** 함께 말한다 (61회차 R61-A).
       *
       * 이 모드는 쓰기를 막지 않는다 — `ask` 로 올릴 뿐이고, 승인하면 파일이 바뀐다.
       * 그것은 의도된 동작이다(사용자가 원해서 승인하는 것이므로 남긴다). 문제는
       * **승인창이 그 사실을 말하지 않는다**는 것이었다.
       *
       * 실측(2026-09-04): 모드를 `계획만` 으로 두고 파일 수정을 시켰더니, RUN 모드와
       * **한 글자도 다르지 않은** "작업공간에 파일을 쓰려면 승인이 필요합니다" 가 떴다.
       * 허용하자 `Math.round` 가 `Math.floor` 로 바뀌었고, 모드 표시는 그대로 `계획만`
       * 이었다. 이 승인은 앱에서 가장 습관적으로 누르는 버튼이고, 그 순간 사용자가
       * 고른 모드의 약속이 조용히 깨진다.
       *
       * 옆의 `readOnly` 권한 모드는 같은 요청을 아예 **거부한다**(실측: 디스크 무변경).
       * 두 안전 장치의 세기가 다르다는 것도 이 자리에서만 드러난다.
       */
      const reason = this.operationMode === "plan"
        ? "Workspace write requires approval. Plan-only mode does not block writes: approving changes the file."
        : "Workspace write requires approval.";
      return { state: "ask", reason, suggestedScope: { tool: spec.name, workspaceOnly: true, pathPrefix: pathFromInput(input) } };
    }
    if (spec.permission === "execute") {
      const command = commandFromInput(input);
      const classified = classifyCommand(command, this.workspaceRoot);
      return {
        state: "ask",
        reason: `[${classified.lane}] ${classified.reason}`,
        critical: classified.critical,
        suggestedScope: { tool: spec.name, commandPrefix: command.split(/\s+/).slice(0, 2).join(" "), workspaceOnly: true },
        policyTags: [`lane:${classified.lane}`],
      };
    }
    if (spec.permission === "network") return { state: "ask", reason: "Network access requires approval." };
    return { state: "ask", reason: "Interactive action requires user input." };
  }

  /**
   * [계획만] 잠금 — 이 모드의 산출물은 **계획 파일 하나**다 (86회차 사용자 지시, 35차 BUG-023).
   *
   * `planModeWritesPlanFileOnly` 를 켠 호스트(VS Code 사이드바)에서만 동작한다. `mode` 의 설치 전 기본값이 `plan` 이라
   * 무조건 켜면 모드를 지정하지 않은 실행이 전부 파일을 못 고친다. `readOnly` 는 아래의 더 강한 판정이 먼저다.
   *
   *   계획 파일 쓰기        → `ask`
   *   그 밖의 쓰기          → `deny` (어디에 적을지 함께 말한다)
   *   읽기 전용이 아닌 실행 → `deny` (셸 · MCP · 이미지 생성처럼 파일을 바꿀 수 있는 것)
   *   쓰기 가능한 위임      → `deny` (하위 에이전트와 병합은 이 판정을 거치지 않고 파일을 바꾼다)
   *
   * `mode:` policyTag 를 달지 않는다 — 계획 파일이나 읽기 도구로 다시 시도하는 것이 옳은 다음 수순이라
   * 루프 가드가 그 재시도를 실패로 세면 안 된다. 돌려주는 값이 없으면 평소 판정을 따른다.
   */
  private evaluatePlanLock(spec: ToolSpec, input: unknown): PermissionDecision | undefined {
    if (this.operationMode !== "plan" || !this.planModeWritesPlanFileOnly || !this.planFilePath) return undefined;
    if (this.options.defaultMode === "readOnly") return undefined;
    if (spec.name === "ast_grep_replace" && input && typeof input === "object" && (input as { dryRun?: unknown }).dryRun === true) return undefined;
    if (spec.permission === "write") {
      if (this.isPlanFileTarget(input)) {
        return {
          state: "ask",
          reason: `PLAN mode: approving writes the plan to ${this.planFilePath}. Source files are not changed in this mode.`,
          suggestedScope: { tool: spec.name, workspaceOnly: true, pathPrefix: pathFromInput(input) },
        };
      }
      return {
        state: "deny",
        reason: `PLAN mode does not change files. Write what you would change to ${this.planFilePath} instead, then switch modes to apply it.`,
        suggestedScope: { tool: spec.name, workspaceOnly: true, pathPrefix: this.planFilePath },
      };
    }
    const delegation = PLAN_LOCKED_DELEGATION_TOOLS.has(spec.name);
    const mcp = spec.name.startsWith("mcp_") && spec.name.endsWith("_call");
    const mutatingExecute = spec.permission === "execute"
      && classifyCommand(commandFromInput(input), this.workspaceRoot).lane !== "read_only";
    if (delegation || mcp || mutatingExecute) {
      return { state: "deny", reason: `PLAN mode does not change files, so ${spec.name} is blocked. Switch to another mode to run it.` };
    }
    return undefined;
  }

  scopeFor(spec: ToolSpec, input: unknown): PermissionScope {
    if (spec.permission === "execute") {
      const command = commandFromInput(input);
      return { tool: spec.name, commandPrefix: command.split(/\s+/).slice(0, 2).join(" "), workspaceOnly: true };
    }
    const target = pathFromInput(input);
    return { tool: spec.name, workspaceOnly: true, pathPrefix: target };
  }

  /**
   * "이번 실행 동안 허용" 이 기억할 bash 범위 (2026-11-06 사용자 결정 1). 신뢰 규칙과 같은 `scopeFor` 다.
   *
   * 체인 · 파이프 · 리다이렉션 · 치환이 든 명령에는 범위가 없다 — 앞 두 단어만 보는 범위로는 `npm test && curl …` 이 `npm test` 로 읽히고 `npm test > .env` 도 그렇다. 묻는 쪽으로 닫는다.
   * 따옴표 안의 글자까지 함께 걸리지만 카드가 한 장 더 뜰 뿐이다. 문자 하나씩 보는 검사라 입력 길이에 선형이다.
   * 저장된 신뢰 규칙도 이 값이 없으면 적용하지 않는다(`ToolExecutor`).
   */
  runScopeFor(spec: ToolSpec, input: unknown): string | undefined {
    const command = commandFromInput(input).trim();
    if (!command || /[;&|<>`(\r\n]/.test(command)) return undefined;
    return this.scopeFor(spec, { command }).commandPrefix;
  }

  /** PLAN · EDIT · MULTI-EDIT 는 위임 결과를 작업 폴더에 합치기 전에 사람에게 묻는다 (2026-11-06 사용자 결정 3). RUN · AUTO 는 묻지 않는다. */
  requiresAgentMergeApproval(): boolean {
    return this.operationMode === "plan" || this.operationMode === "edit" || this.operationMode === "multi-edit";
  }

  /** True when the write target resolves to the configured Plan First plan file. */
  private isPlanFileTarget(input: unknown): boolean {
    if (!this.planFilePath || !this.workspaceRoot) return false;
    const target = pathFromInput(input);
    if (!target) return false;
    try {
      return resolveUnder(this.workspaceRoot, target) === resolveUnder(this.workspaceRoot, this.planFilePath);
    } catch {
      return false;
    }
  }

  private isCritical(spec: ToolSpec, input: unknown): boolean {
    return spec.permission === "execute" && classifyCommand(commandFromInput(input), this.workspaceRoot).critical;
  }

  private evaluateFreeze(spec: ToolSpec, input: unknown): PermissionDecision | undefined {
    // NOTE: This check resolves paths lexically (path.resolve) but does not call realpath.
    // A symlink under a frozen scope could redirect writes outside. The workspace boundary
    // check in workspacePath() (baseTools.ts) and the actual fs ops are responsible for
    // realpath-level enforcement. Freeze here is best-effort scope enforcement.
    const frozen = (this.controls.freezePaths ?? []).filter(Boolean);
    if (frozen.length === 0) return undefined;
    if (spec.permission === "execute" && spec.name === "bash") {
      // When careful is also enabled, defer to that branch in evaluate() — it carries a more
      // specific lane-based reason. Freeze still applies in spirit (careful escalates to ask).
      if (this.controls.careful) return undefined;
      return { state: "ask", reason: `Freeze scope is active; shell command requires approval to confirm it stays inside: ${frozen.join(", ")}` };
    }
    if (spec.permission === "write-light") {
      const targets = writeLightScopeTargets(spec.name, input);
      if (!targets) return undefined;
      if (!this.workspaceRoot) return { state: "deny", reason: "Freeze scope is active but workspace root is unavailable." };
      const outside = targets.find((target) => {
        const resolvedTarget = resolveUnder(this.workspaceRoot!, target);
        return !frozen.some((scope) => {
          const resolvedScope = resolveUnder(this.workspaceRoot!, scope);
          return resolvedTarget === resolvedScope || resolvedTarget.startsWith(resolvedScope + path.sep);
        });
      });
      return outside ? { state: "deny", reason: `Freeze scope blocks ${spec.name} writeScope outside: ${frozen.join(", ")}` } : undefined;
    }
    if (spec.permission !== "write") return undefined;
    const target = pathFromInput(input);
    if (!target) return { state: "deny", reason: "Freeze scope is active; write tools require an explicit target path." };
    if (!this.workspaceRoot) return { state: "deny", reason: "Freeze scope is active but workspace root is unavailable." };
    const resolvedTarget = resolveUnder(this.workspaceRoot, target);
    const allowed = frozen.some((scope) => {
      const resolvedScope = resolveUnder(this.workspaceRoot!, scope);
      return resolvedTarget === resolvedScope || resolvedTarget.startsWith(resolvedScope + path.sep);
    });
    return allowed ? undefined : { state: "deny", reason: `Freeze scope blocks ${spec.name} outside: ${frozen.join(", ")}` };
  }
}

function commandFromInput(input: unknown): string {
  return input && typeof input === "object" && typeof (input as { command?: unknown }).command === "string" ? (input as { command: string }).command : "";
}

// git subcommands the MULTI-EDIT orchestrator may run directly: `init` (bootstrap the repo so
// delegation/worktrees work) plus read-only diagnostics. Mutating subcommands (add/commit/reset/
// checkout/branch/remote/config/...) stay delegated to sub-agents.
const ORCHESTRATOR_GIT_SUBCOMMANDS = new Set(["init", "status", "log", "rev-parse", "diff", "show", "ls-files", "describe"]);

/** True for an orchestrator-permitted git command (no shell chaining), e.g. "git init", "git
 * status", "git rev-parse --show-toplevel". */
function isOrchestratorAllowedGit(command: string): boolean {
  if (/[;&|]/.test(command)) return false; // no chaining / command injection
  const match = /^\s*git\s+([a-z][a-z-]*)/.exec(command);
  return match ? ORCHESTRATOR_GIT_SUBCOMMANDS.has(match[1]) : false;
}

function pathFromInput(input: unknown): string | undefined {
  return input && typeof input === "object" && typeof (input as { path?: unknown }).path === "string" ? (input as { path: string }).path : undefined;
}

/**
 * Every path a write tool could land on, for the sensitivity check below.
 *
 * Deliberately NOT `pathFromInput`. That function also produces the trust
 * scope's `pathPrefix` (`suggestedScope`), and widening it would silently widen
 * what an "always allow" grant covers — a different decision with a different
 * blast radius. The two questions ("what will this remember?" and "what could
 * this touch?") only look alike.
 *
 * The keys are enumerated from the `write`-permission specs rather than
 * guessed:
 *
 * | tool | keys |
 * | --- | --- |
 * | `write_file` · `edit_file` · `patch_file` · `create_dir` · office tools | `path` |
 * | `patch_file` | `+++ b/…` lines inside `patch` |
 * | `move_path` | `from`, `to` |
 * | `ast_grep_replace` | `paths[]` |
 *
 * `move_path` is why this exists (감사 P0-4): its keys are `from`/`to`, so
 * `write_file {path: ".git/hooks/pre-commit"}` was correctly escalated in RUN
 * mode while `move_path {from: "x.sh", to: ".git/hooks/pre-commit"}` was not —
 * and the destination not existing is what makes the move *succeed*, so
 * `move_path`'s own no-overwrite rule is no defence here.
 *
 * A missing key means a missed escalation, never a wrong one: unknown keys are
 * ignored, so a tool absent from the table behaves exactly as it did before.
 */
function writeTargetsFromInput(input: unknown): string[] {
  if (!input || typeof input !== "object") return [];
  const args = input as Record<string, unknown>;
  const targets: string[] = [];
  for (const key of ["path", "from", "to"]) {
    const value = args[key];
    if (typeof value === "string" && value.length > 0) targets.push(value);
  }
  if (Array.isArray(args.paths)) {
    for (const value of args.paths) {
      if (typeof value === "string" && value.length > 0) targets.push(value);
    }
  }
  return targets;
}

/**
 * True when a write targets a security-sensitive in-workspace path that should be confirmed even in
 * RUN auto mode: the git dir (writing a hook = code execution on the next git op) or secret files
 * (.env*, private keys/certs). Normal source writes are NOT flagged — they are the point of RUN mode.
 * Conservative to avoid false positives (`.github/`, `.env.example`, and `.git` as a substring of
 * another name are not matched). Which input keys count as targets is `writeTargetsFromInput`'s job.
 */
/**
 * Every path a write-type call names — the keys above plus the `+++ b/…` headers of a `patch`. Exported so the context
 * store's ledger judges a write call's *arguments* by the same targets the write policy escalates on (Plan 168 review:
 * `write_file {path: ".env", content}` stored its content in plain text).
 */
export function writeTargetsOf(input: unknown): string[] {
  const targets: string[] = writeTargetsFromInput(input);
  const patch = input && typeof input === "object" ? (input as { patch?: unknown }).patch : undefined;
  if (typeof patch === "string") {
    for (const m of patch.matchAll(/^\+\+\+\s+b\/(.+)$/gm)) targets.push(m[1].trim());
  }
  return targets;
}

function isSensitiveWriteTarget(workspaceRoot: string | undefined, input: unknown): boolean {
  const targets = writeTargetsOf(input);
  // 판정 규칙은 `SensitivePath` 하나다(Plan 168 §17-3a). 쓰기 정책은 대소문자를 구분해 추출 전과 같게 판정한다.
  return targets.some((t) => {
    const norm = (workspaceRoot ? path.relative(workspaceRoot, path.resolve(workspaceRoot, t)) : t).replace(/\\/g, "/");
    return isSensitiveRelativePath(norm, { caseInsensitive: false });
  });
}

/**
 * 작업공간을 벗어나는 첫 쓰기 대상, 없으면 `undefined` (40회차 BUG-O).
 *
 * 판정 규칙은 도구 계층의 `workspacePath` 와 **같은 어휘 규칙**이다 — 루트에 붙여 풀고,
 * 거기서 밖으로 올라가면 밖이다. 그 함수를 그대로 부르지 않는 이유는 하나뿐이다:
 * 그것은 던지고, 여기서는 **묻기 전에 조용히 물어봐야** 한다. 규칙이 갈리지 않도록
 * 두 곳의 조건을 같은 문장으로 유지한다.
 *
 * 심볼릭 링크까지 따라가는 검사(`resolveWorkspaceRealPath`)는 여기서 하지 않는다 —
 * 그것은 파일시스템을 만지는 비동기 검사이고, 권한 판정은 동기다. 링크로 빠져나가는
 * 경우는 도구 계층이 지금처럼 잡는다. 여기서 거르는 것은 **명백히 밖을 가리키는 경로**,
 * 즉 사용자에게 물어봐야 소용없는 것뿐이다.
 *
 * 작업공간을 모르면(`workspaceRoot` 없음) 판정하지 않는다. 모르는 것으로 막으면 될 일도
 * 막는다.
 */
function workspaceEscapingWriteTarget(workspaceRoot: string | undefined, input: unknown): string | undefined {
  if (!workspaceRoot) return undefined;
  for (const target of writeTargetsFromInput(input)) {
    const resolved = path.resolve(workspaceRoot, target);
    const relative = path.relative(workspaceRoot, resolved);
    if (relative.startsWith("..") || path.resolve(relative) === relative) return target;
  }
  return undefined;
}

function writeLightScopeTargets(toolName: string, input: unknown): string[] | undefined {
  const args = input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
  if (toolName === "agent") {
    if (args.action !== "create") return undefined;
    return stringListFromAliases(args, ["writeScope", "write_scope"], ["src"]);
  }
  if (toolName === "multi_agent") {
    const tasks = Array.isArray(args.tasks) ? args.tasks : [];
    return tasks.flatMap((raw) => {
      const task = raw && typeof raw === "object" && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
      return stringListFromAliases(task, ["writeScope", "write_scope"], ["src"]);
    });
  }
  if (toolName === "delegate_task") {
    return stringListFromAliases(args, ["write_scope", "writeScope"], ["src"]);
  }
  return undefined;
}

function stringListFromAliases(record: Record<string, unknown>, keys: string[], fallback: string[]): string[] {
  for (const key of keys) {
    const value = record[key];
    const list = Array.isArray(value) ? value.filter((item): item is string => typeof item === "string" && item.trim().length > 0).map((item) => item.trim()) : [];
    if (list.length > 0) return list;
  }
  return fallback;
}

function resolveUnder(root: string, target: string): string {
  return path.resolve(root, target);
}
