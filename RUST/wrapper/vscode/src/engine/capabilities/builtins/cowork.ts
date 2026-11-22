import type { ToolCapabilityManifestV1 } from "../types.js";

/**
 * Manifests for the native tools a Cowork run may execute (GUI_Plan 39 P0-01).
 *
 * `ToolVisibilityPolicy.COWORK_ALLOW` is a hard-coded allowlist: it decides
 * both what the provider sees and what `ToolExecutor` will run, but it carries
 * no risk, approval, cancellation or audit information, so those decisions are
 * re-derived by hand at each call site. These manifests are the single source
 * the plan asks for; `CapabilityCompiler.compileCoworkToolNames` reproduces the
 * allowlist from them, and `test/capability-projection.test.ts` fails if the
 * two ever disagree. The constant stays as the deny-only fallback for one
 * release, per §4.3 of the plan.
 *
 * Nothing here widens what a Cowork run can do — the set is exactly the twelve
 * tools already allowed.
 */

type Routing = ToolCapabilityManifestV1["routing"];

interface NativeInput {
  id: string;
  toolName: string;
  title: string;
  description: string;
  family: Routing["family"];
  access: ToolCapabilityManifestV1["risk"]["access"];
  network: ToolCapabilityManifestV1["risk"]["network"];
  reversibility: ToolCapabilityManifestV1["risk"]["reversibility"];
  scopeKind: ToolCapabilityManifestV1["scope"]["kind"];
  routing: Routing;
  maxDurationMs: number;
}

function nativeManifest(input: NativeInput): ToolCapabilityManifestV1 {
  const remote = input.network === "remote";
  const mutates = input.reversibility !== "reversible";
  return {
    schemaVersion: 1,
    id: input.id,
    toolName: input.toolName,
    version: 1,
    title: input.title,
    description: input.description,
    availability: {
      status: "production",
      surfaces: ["cowork"],
      platforms: ["windows", "macos", "linux"],
      workspaceRequired: true,
      trustedWorkspaceRequired: true,
    },
    scope: {
      kind: input.scopeKind,
      remoteAllowed: remote,
      crossProjectAllowed: false,
      // Cowork never writes a file directly: a document change becomes a
      // proposal revision that only an explicit user apply can promote.
      pathPolicy: mutates ? "project-proposal-write" : "project-read",
    },
    risk: {
      access: input.access,
      network: input.network,
      secretExposure: remote ? "possible" : "none",
      reversibility: input.reversibility,
      userDataImpact: mutates ? "bounded" : "none",
      externalSideEffect: remote,
    },
    runtime: {
      adapter: "native",
      executionZone: "agent-utility",
      executableRequired: false,
      healthCheckRequired: false,
      supportsCancellation: true,
      cancellationAckRequired: false,
      maxDurationMs: input.maxDurationMs,
      maxResultBytes: 262_144,
      idempotency: input.access === "read" ? "safe" : "keyed",
    },
    approval: {
      required: remote ? "always" : "risk-based",
      // A proposal is reviewable before it changes anything, so a persistent
      // grant is bounded by the project. A remote transfer never is.
      persistentAllowed: !remote,
      persistentMaxScope: remote ? undefined : "project",
      externalTransferApproval: remote ? "explicit" : "none",
      destructiveConfirmation: "none",
    },
    routing: input.routing,
    audit: {
      recordInvocation: true,
      recordTargetDigest: true,
      recordResultDigest: mutates,
      contentLogging: remote ? "redacted" : "metadata-only",
      retentionClass: mutates ? "project" : "run",
    },
    integration: { kind: "native" },
  };
}

const readRouting = (priority: number): Routing => ({
  family: "artifact",
  priority,
  accuracy: 5,
  determinism: 5,
  cancellability: 4,
  auditability: 5,
  exfiltrationRisk: 0,
  irreversibility: 0,
});

export const COWORK_NATIVE_CAPABILITIES: readonly ToolCapabilityManifestV1[] = [
  nativeManifest({
    id: "cowork.ask-user-question",
    toolName: "ask_user_question",
    title: "사용자에게 질문",
    description: "실행을 중단하고 사용자에게 필요한 결정을 묻습니다.",
    family: "agent",
    access: "interactive",
    network: "none",
    reversibility: "reversible",
    scopeKind: "workspace",
    routing: { ...readRouting(90), family: "agent", accuracy: 5, determinism: 5 },
    maxDurationMs: 600_000,
  }),
  nativeManifest({
    id: "cowork.document.read-outline",
    toolName: "cowork_document_read_outline",
    title: "문서 목차 읽기",
    description: "문서의 제목 구조를 읽습니다.",
    family: "artifact",
    access: "read",
    network: "none",
    reversibility: "reversible",
    scopeKind: "project",
    routing: readRouting(100),
    maxDurationMs: 30_000,
  }),
  nativeManifest({
    id: "cowork.document.read-nodes",
    toolName: "cowork_document_read_nodes",
    title: "문서 본문 읽기",
    description: "선택한 문서 노드의 본문을 읽습니다.",
    family: "artifact",
    access: "read",
    network: "none",
    reversibility: "reversible",
    scopeKind: "project",
    routing: readRouting(100),
    maxDurationMs: 30_000,
  }),
  nativeManifest({
    id: "cowork.document.search",
    toolName: "cowork_document_search",
    title: "문서 검색",
    description: "문서 안에서 문자열을 찾습니다.",
    family: "search",
    access: "read",
    network: "none",
    reversibility: "reversible",
    scopeKind: "project",
    routing: { ...readRouting(100), family: "search" },
    maxDurationMs: 30_000,
  }),
  nativeManifest({
    id: "cowork.document.create-proposal",
    toolName: "cowork_document_create_proposal",
    title: "문서 제안 만들기",
    description: "검토 가능한 문서 변경 제안을 만듭니다. 정본은 바뀌지 않습니다.",
    family: "artifact",
    access: "write",
    network: "none",
    reversibility: "proposal-only",
    scopeKind: "project",
    routing: { ...readRouting(95), accuracy: 5, determinism: 4, irreversibility: 1 },
    maxDurationMs: 120_000,
  }),
  nativeManifest({
    id: "cowork.document.validate-proposal",
    toolName: "cowork_document_validate_proposal",
    title: "문서 제안 검증",
    description: "제안이 문서 스키마와 대상 노드에 맞는지 검사합니다.",
    family: "artifact",
    access: "read",
    network: "none",
    reversibility: "reversible",
    scopeKind: "project",
    routing: readRouting(95),
    maxDurationMs: 30_000,
  }),
  nativeManifest({
    id: "cowork.document.render-preview",
    toolName: "cowork_document_render_preview",
    title: "문서 미리보기",
    description: "제안 적용 결과를 미리 렌더링합니다.",
    family: "artifact",
    access: "read",
    network: "none",
    reversibility: "reversible",
    scopeKind: "project",
    routing: readRouting(90),
    maxDurationMs: 60_000,
  }),
  nativeManifest({
    id: "cowork.image.read-canvas",
    toolName: "cowork_image_read_canvas",
    title: "이미지 캔버스 읽기",
    description: "이미지 캔버스의 레이어 구조를 읽습니다.",
    family: "artifact",
    access: "read",
    network: "none",
    reversibility: "reversible",
    scopeKind: "project",
    routing: readRouting(100),
    maxDurationMs: 30_000,
  }),
  nativeManifest({
    id: "cowork.image.read-asset",
    toolName: "cowork_image_read_asset",
    title: "이미지 자산 읽기",
    description: "이미지 자산의 메타데이터를 읽습니다.",
    family: "artifact",
    access: "read",
    network: "none",
    reversibility: "reversible",
    scopeKind: "project",
    routing: readRouting(100),
    maxDurationMs: 30_000,
  }),
  nativeManifest({
    id: "cowork.image.generate",
    toolName: "cowork_image_generate",
    title: "이미지 생성",
    description: "이미지 provider로 새 후보 이미지를 생성합니다.",
    family: "artifact",
    access: "write",
    network: "remote",
    reversibility: "proposal-only",
    scopeKind: "project",
    routing: { family: "artifact", priority: 70, accuracy: 3, determinism: 2, cancellability: 4, auditability: 4, exfiltrationRisk: 4, irreversibility: 1 },
    maxDurationMs: 300_000,
  }),
  nativeManifest({
    id: "cowork.image.edit",
    toolName: "cowork_image_edit",
    title: "이미지 편집",
    description: "원본을 보존한 채 편집된 후보 이미지를 만듭니다.",
    family: "artifact",
    access: "write",
    network: "remote",
    reversibility: "proposal-only",
    scopeKind: "project",
    routing: { family: "artifact", priority: 70, accuracy: 3, determinism: 2, cancellability: 4, auditability: 4, exfiltrationRisk: 4, irreversibility: 1 },
    maxDurationMs: 300_000,
  }),
  nativeManifest({
    id: "cowork.image.analyze",
    toolName: "cowork_image_analyze",
    title: "이미지 분석",
    description: "이미지를 provider로 보내 설명을 받습니다.",
    family: "artifact",
    access: "read",
    network: "remote",
    reversibility: "reversible",
    scopeKind: "project",
    routing: { family: "artifact", priority: 65, accuracy: 3, determinism: 2, cancellability: 4, auditability: 4, exfiltrationRisk: 4, irreversibility: 0 },
    maxDurationMs: 180_000,
  }),
];
