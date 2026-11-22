import { normalizeToolName } from "./ToolName.js";
import { compileCoworkToolNames } from "../capabilities/CapabilityCompiler.js";
import { BUILTIN_CAPABILITIES } from "../capabilities/builtins/index.js";
import type { ToolRunPurpose, ToolSpec } from "./specs.js";

/**
 * Plan 122 RC-09 (§5.6): which registered tools are exposed to the PROVIDER for a given run purpose.
 *
 * This trims only the `tools` schema sent in the provider request — the full ToolRegistry and the
 * ToolExecutor lookup are left intact, so `tool_search`, MCP, and plugin tools can still be invoked
 * dynamically. The plan explicitly forbids removing tools from the registry itself for this reason.
 *
 * Scope kept deliberately narrow: only `plan-decomposition` is filtered, because its intent is
 * unambiguous — that turn exists solely to obtain one `plan_decompose` call, yet it currently ships
 * the entire base/extra/MCP/plugin tool schema, which wastes tokens and confuses tool selection on
 * weak local models. Other purposes return their specs unchanged (their minimal allowlists need
 * careful per-purpose enumeration and are left for a follow-up). The filter never strips the list to
 * empty — if none of the allowed tools are registered it returns the specs unchanged, so a forced
 * tool choice can never be sent an empty tool set.
 */
const DECOMPOSITION_ALLOW = new Set(["plan_decompose", "ask_user_question"]);

/**
 * Plan 124 (F-04/RC-03): tools hidden from a `goal-iteration` run's provider schema.
 *
 * A goal iteration is a WORK turn — it should edit files and run commands directly, not spawn a
 * separate plan or sub-agent that a goal never drives to completion. `plan_decompose` only creates a
 * plan record (it does not execute it), and create-only `agent` only creates a pending sub-agent
 * record that requires `/agents start`; the goal runtime counted both as a "successful tool" and
 * either left an orphan running plan or claimed false progress. Hiding them from the provider schema
 * (registry/executor untouched, so anything already scheduled still runs) stops a goal from producing
 * those orphans. `multi_agent` is NOT hidden — it actually spawns and runs its workers.
 */
const GOAL_ITERATION_DENY = new Set(["plan_decompose", "agent"]);

/**
 * GUI_Plan 39 §4.3: the manifest projection and this constant run together, and
 * a tool needs both to execute.
 *
 * The constant stays for one release as the deny-only fallback the plan
 * prescribes — it can only ever narrow the manifest set, never widen it — so a
 * manifest that gained a Cowork surface by mistake still cannot expose a tool
 * here. What changes is that the manifest is now load-bearing: a Cowork tool
 * without one is not callable, which is what makes its declared risk, approval
 * and audit policy something other than documentation.
 */
const MANIFEST_COWORK_TOOLS = compileCoworkToolNames(BUILTIN_CAPABILITIES);

const COWORK_ALLOW = new Set([
  "ask_user_question",
  "cowork_document_read_outline",
  "cowork_document_read_nodes",
  "cowork_document_search",
  "cowork_document_create_proposal",
  "cowork_document_validate_proposal",
  "cowork_document_render_preview",
  "cowork_image_read_canvas",
  "cowork_image_read_asset",
  "cowork_image_generate",
  "cowork_image_edit",
  "cowork_image_analyze",
]);

/**
 * Whether a tool may execute in the supplied profile.  This is exported for
 * `ToolExecutor`, which repeats the check at execution time.  Hiding a tool
 * from the provider schema alone is not a security boundary because a remote
 * provider can still fabricate a tool-call name.
 */
export function isToolAllowedForRunPurpose(name: string, runPurpose: ToolRunPurpose | undefined, permission?: ToolSpec["permission"]): boolean {
  if (
    runPurpose === "cowork-document" ||
    runPurpose === "cowork-image" ||
    runPurpose === "cowork-mixed"
  ) {
    const normalized = normalizeToolName(name);
    return MANIFEST_COWORK_TOOLS.has(normalized) && COWORK_ALLOW.has(normalized);
  }
  /*
   * 분해 런은 실행 시점에도 허용 목록만 돌린다 (QA1029 DESKTOP-BUG-001 · S1).
   *
   * 스키마에서 숨기는 것만으로는 막지 못한다 — 위 주석대로 모델(이나 서버)은 보이지 않는 이름도 지어 부를 수 있다. 실측:
   * 스텁이 `plan_decompose` 대신 bash · write_file · node 셸 쓰기를 불렀고, 계획이 만들어지기도 전에 작업공간 파일 둘이
   * 실제로 생겼다(데스크톱 2/2, CLI 재현 1/1; 실모델 swift 는 `lib/math.js` 를 plan_decompose 보다 7 분 먼저 바꿨다).
   * 분해 턴은 계획 기록 하나를 얻는 자리이고 일은 단계가 한다 — 여기서 바뀐 파일은 단계 체크포인트 · 되돌리기 밖에 있다.
   */
  if (runPurpose === "plan-decomposition") return DECOMPOSITION_ALLOW.has(normalizeToolName(name));
  /*
   * 모호성 게이트 런은 **읽기 도구와 질문만** 돈다 (QA1029 1.7.4 재검증 DESKTOP-R-001 · S1).
   *
   * 게이트는 목표가 얼마나 분명한지 점수를 매기는 자리다 — 기존 코드라면 몇 번 읽어 보라고 시킨다(`AmbiguityGate.ts`). 그런데 이
   * 목적은 걸러지지 않아 모든 도구가 돌았다. 실측: 설치 기본값(`ambiguityGate.enabled=true`)에서 `/plan-execute` 가 계획 전에
   * write_file · node 셸 쓰기로 파일을 바꿨고(스텁 4/4, swift 실모델 1/1 — `lib/math.js`), 카드도 로그도 없었으며 workspaceWrite 에서
   * write_file 이 승인도 묻지 않았다. 분해 런과 같은 자리를 막는다. 판정은 이름이 아니라 도구가 선언한 등급(`read`)이다 — 새 읽기
   * 도구는 그대로 쓰이고, 쓰기 · 실행 · 네트워크 · 하위 에이전트 · 계획 기록(`internal`)은 거절된다. 등급을 모르면(이름만 아는
   * 호출자) 거절한다.
   */
  if (runPurpose === "ambiguity-gate") return permission === "read" || normalizeToolName(name) === "ask_user_question";
  return true;
}

/**
 * 모델에게 보내는 목록 (2026-11-08 T1 · T1b): 목적별 필터 위에 **광고해도 쓸 수 없는 도구**를 뺀다.
 *   - `unavailableReason` 이 있는 도구(이 런타임에서 동작할 수 없다 — LSP 브리지가 없는 호스트의 `lsp_*`).
 *   - 사용자가 끈 도구(`permissions.toolAccess.disabledTools`). 실행 거부(`PermissionPolicy`)와 같은 **정확한 이름** 비교다.
 * 둘 다 레지스트리 · 실행기는 건드리지 않는다 — 불리면 지금처럼 사유와 함께 거절된다. 둘 다 빼서 목적의 목록이 비면 목적의 목록을 그대로 둔다
 * (강제 도구 선택에 빈 목록을 보내지 않는다 — 아래 goal-iteration 과 같은 안전판). 운영 모드(PLAN 등) · `readOnly` 는 여기서 보지 않는다(승인 카드 결정).
 */
export function providerVisibleSpecs(specs: ToolSpec[], runPurpose: ToolRunPurpose | undefined, options: { disabledTools?: readonly string[]; keep?: string } = {}): ToolSpec[] {
  const purposed = purposeVisibleSpecs(specs, runPurpose);
  const disabled = options.disabledTools && options.disabledTools.length > 0 ? new Set(options.disabledTools) : undefined;
  if (!disabled && !purposed.some((spec) => spec.unavailableReason !== undefined)) return purposed;
  // `keep` 은 이 요청의 이름 지정 강제 도구 선택이다 — 빼면 `tool_choice` 가 목록에 없는 도구를 가리켜 서버가 400 으로 거절한다(검토 MEDIUM). 남겨 두면 불렸을 때 실행 거부가 이유를 말한다.
  const usable = purposed.filter((spec) => spec.name === options.keep || (spec.unavailableReason === undefined && !disabled?.has(spec.name)));
  return usable.length > 0 ? usable : purposed;
}

function purposeVisibleSpecs(specs: ToolSpec[], runPurpose: ToolRunPurpose | undefined): ToolSpec[] {
  if (
    runPurpose === "cowork-document" ||
    runPurpose === "cowork-image" ||
    runPurpose === "cowork-mixed"
  ) {
    return specs.filter((spec) => isToolAllowedForRunPurpose(spec.name, runPurpose));
  }
  if (runPurpose === "plan-decomposition") {
    /*
     * 실행 경계(`isToolAllowedForRunPurpose`)와 같은 집합만 보인다 (QA1029 T1 독립 검토 LOW). 예전에는 `plan_decompose` 가 등록되지
     * 않은 레지스트리에서 "빈 목록 금지" 로 전체 스키마를 보냈는데, 그 도구들은 이제 실행 시점에 전부 거절된다 — 부를 수 없는 도구를
     * 광고하는 셈이다. 그 상태에서는 이름을 지정한 강제 도구 선택(`plan_decompose`)도 어차피 성립하지 않는다(등록 경로는 언제나
     * 이 도구를 넣으므로 실제로는 닿지 않는 갈래다).
     */
    return specs.filter((spec) => DECOMPOSITION_ALLOW.has(normalizeToolName(spec.name)));
  }
  if (runPurpose === "ambiguity-gate") return specs.filter((spec) => isToolAllowedForRunPurpose(spec.name, runPurpose, spec.permission));
  if (runPurpose === "goal-iteration") {
    const filtered = specs.filter((spec) => !GOAL_ITERATION_DENY.has(normalizeToolName(spec.name)));
    // Never strip to empty (forced-tool-choice safety): if the deny list somehow removed everything,
    // fall back to the full set rather than sending `tools: []`.
    return filtered.length > 0 ? filtered : specs;
  }
  return specs;
}
