/**
 * 호환 진단 규칙 (Plan 177 §4 · §7.1) — 파서가 읽은 메타데이터 · 본문을 구성요소 상태와 사유 코드로 바꾼다.
 *
 * 이번 버전(지침형 1차)의 판정:
 * - 지침형 스킬 · 단순 Markdown 명령 → `native`. 본문이 기존 16KiB 상한을 넘으면 `adapted` + `body-truncated`
 *   (기존 `SkillLoader` 와 같은 절단을 거친다 — 상한을 넘겨 싣는 설계는 택하지 않았다).
 * - `allowed-tools` → `unsupported`(`allowed-tools-unenforced`). 좁히는 제약인데 슬래시 실행 경로가 도구 집합을 줄일 수단이 없다 —
 *   조용히 버리면 원본보다 넓은 권한으로 돈다(Plan 177 §7.1).
 * - 동적 shell 문맥(`` !`…` `` · ```` ```! ````) · `context: fork` · `agent:` · 스킬 frontmatter `hooks` → `unsupported`.
 * - `model` · `effort` 힌트 · 플러그인 경로 변수 · 지원 파일 · 모르는 frontmatter 키 → `adapted`(의미가 원본과 같다고 하지 않는다).
 * - agents → `unverified`(식별만, 등록하지 않음). hooks · MCP · LSP · modules · userConfig · output style · 플러그인 settings → `unsupported`.
 *
 * 로그 계약: 순수 함수 — 기록하지 않는다.
 */
import type { AddonComponent, AddonCompatStatus, AddonDiagnostic, AddonExecutionPolicy, AddonSupportLevel } from "./AddonTypes.js";

/** frontmatter 값 — 문자열 · 문자열 목록 · 불리언. */
export type FrontmatterValue = string | string[] | boolean;

/** 정보성 키 — 의미를 바꾸지 않는다. */
const INFORMATIONAL_KEYS = new Set([
  "name", "description", "license", "version", "metadata", "compatibility", "when_to_use", "when-to-use", "argument-hint", "author", "tags",
]);
const INVOCATION_KEYS = new Set(["disable-model-invocation", "user-invocable"]);

/** 상태의 엄격도 — 여러 사유가 겹치면 가장 엄격한 것이 이긴다. */
const STATUS_RANK: Record<AddonCompatStatus, number> = {
  native: 0,
  adapted: 1,
  unverified: 2,
  "permission-required": 3,
  "dependency-missing": 4,
  unsupported: 5,
};

export function stricterStatus(a: AddonCompatStatus, b: AddonCompatStatus): AddonCompatStatus {
  return STATUS_RANK[a] >= STATUS_RANK[b] ? a : b;
}

export function isSupportedStatus(status: AddonCompatStatus): boolean {
  return status === "native" || status === "adapted";
}

/** 사유 코드에 넣는 외부 키 이름 — 영숫자 · `-` · `_` 만, 40자. */
function codeSafe(value: string): string {
  return value.toLowerCase().replace(/[^a-z0-9_-]/g, "_").slice(0, 40);
}

export function truthy(value: FrontmatterValue | undefined): boolean {
  if (typeof value === "boolean") return value;
  return typeof value === "string" && /^(true|yes|on)$/i.test(value.trim());
}

/** 문자열 · 목록 · 쉼표/공백 구분 문자열을 비지 않은 목록으로. */
export function listValue(value: FrontmatterValue | undefined): string[] {
  if (Array.isArray(value)) return value.map((item) => item.trim()).filter(Boolean);
  if (typeof value === "string") return value.split(/[,\s]+/).map((item) => item.trim()).filter(Boolean);
  return [];
}

/** 스킬 · 명령의 frontmatter 판정. `status` 와 사유 코드, 호출 조건을 돌려준다. */
export function classifyInstructionFrontmatter(fields: ReadonlyMap<string, FrontmatterValue>): {
  status: AddonCompatStatus;
  reasons: string[];
  modelInvocable: boolean;
  userInvocable: boolean;
} {
  let status: AddonCompatStatus = "native";
  const reasons: string[] = [];
  const mark = (next: AddonCompatStatus, reason: string): void => {
    status = stricterStatus(status, next);
    if (!reasons.includes(reason)) reasons.push(reason);
  };
  for (const [key, value] of fields) {
    if (INFORMATIONAL_KEYS.has(key) || INVOCATION_KEYS.has(key)) continue;
    switch (key) {
      case "allowed-tools":
        if (listValue(value).length > 0) mark("unsupported", "allowed-tools-unenforced");
        break;
      case "context":
        if (typeof value === "string" && value.trim() === "fork") mark("unsupported", "context-fork-unsupported");
        else mark("adapted", "context-hint-ignored");
        break;
      case "agent":
        mark("unsupported", "agent-delegation-unsupported");
        break;
      case "hooks":
        mark("unsupported", "skill-hooks-not-executed");
        break;
      case "model":
      case "effort":
        mark("adapted", "model-hint-ignored");
        break;
      case "mcp":
        // Connect 스킬 frontmatter 의 내장 MCP 블록. 외부 애드온에서는 서버를 띄우지 않는다(레코드에서 지운다).
        mark("adapted", "embedded-mcp-ignored");
        break;
      default:
        mark("adapted", `unknown-field:${codeSafe(key)}`);
    }
  }
  return {
    status,
    reasons,
    modelInvocable: !truthy(fields.get("disable-model-invocation")),
    userInvocable: fields.has("user-invocable") ? truthy(fields.get("user-invocable")) : true,
  };
}

/** 본문 판정 — 동적 shell 문맥과 플러그인 경로 변수. */
export function classifyInstructionBody(body: string): { status: AddonCompatStatus; reasons: string[] } {
  const reasons: string[] = [];
  let status: AddonCompatStatus = "native";
  // `` !`cmd` `` 는 Claude 가 본문을 보내기 전에 셸에서 실행해 결과로 바꾼다. ```` ```! ```` 블록도 같다. 실행하지 않으므로 의미가 없다.
  if (/(^|[^\\])!`[^`\n]+`/m.test(body) || /^\s*```!/m.test(body)) {
    status = "unsupported";
    reasons.push("dynamic-shell-context");
  }
  if (/\$\{CLAUDE_(PLUGIN_ROOT|PLUGIN_DATA|SKILL_DIR|PROJECT_DIR)\}/.test(body)) {
    status = stricterStatus(status, "adapted");
    reasons.push("plugin-path-variable");
  }
  return { status, reasons };
}

/** 이름이 `/<namespace>:<name>` 으로 쓸 수 있는가 — 공백 · `:` · `/` 가 없고 64자 이하. */
export function isUsableComponentName(name: string): boolean {
  return /^[\p{L}\p{N}][\p{L}\p{N}._-]{0,63}$/u.test(name);
}

/**
 * 애드온 전체 지원 수준. 지원하는 구성요소가 하나도 없으면 `unsupported`, 지원 안 되는 것 · 해결 안 된 의존성이 하나라도 있으면
 * "지침 전용 부분 활성화"(`instructions-partial`), 전부 지원이지만 `adapted` 가 있으면 `adapted`, 전부 `native` 일 때만 `full`.
 */
export function supportLevelOf(components: readonly AddonComponent[], diagnostics: readonly AddonDiagnostic[]): AddonSupportLevel {
  const supported = components.filter((component) => isSupportedStatus(component.status));
  if (supported.length === 0) return "unsupported";
  const blockingDiagnostic = diagnostics.some((item) => item.code === "dependencies-unresolved");
  if (blockingDiagnostic || supported.length < components.length) return "instructions-partial";
  return supported.every((component) => component.status === "native") ? "full" : "adapted";
}

/** `executionPolicy` 를 이번 버전이 실제로 쓰는 값으로. 둘째 값은 진단 코드(없으면 `undefined`). */
export function effectiveExecutionPolicy(value: unknown): { policy: "instructions-only"; diagnostic?: "policy-approved-components-unsupported" } {
  const requested = value as AddonExecutionPolicy | undefined;
  return requested === "approved-components"
    ? { policy: "instructions-only", diagnostic: "policy-approved-components-unsupported" }
    : { policy: "instructions-only" };
}
