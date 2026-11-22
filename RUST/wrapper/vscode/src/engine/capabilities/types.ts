/**
 * Capability manifests are the policy boundary shared by the Code and Cowork
 * surfaces.  They deliberately contain no Electron or renderer types so the
 * same decision can be made by the CLI, the agent process and the desktop
 * host.
 */
export type CapabilityStatus = "disabled" | "beta" | "production";
export type CapabilitySurface = "code" | "cowork";
export type CapabilityPlatform = "windows" | "macos" | "linux";
export type CapabilityAccess = "read" | "write" | "execute" | "interactive";
export type CapabilityNetwork = "none" | "local" | "remote";
export type ExecutionZone =
  | "host-structured"
  | "agent-utility"
  | "confidential-local"
  | "internet-isolated"
  | "native-app";

export interface ToolCapabilityManifestV1 {
  schemaVersion: 1;
  id: string;
  toolName: string;
  version: number;
  title: string;
  description: string;
  availability: {
    status: CapabilityStatus;
    surfaces: CapabilitySurface[];
    platforms: CapabilityPlatform[];
    featureFlag?: string;
    workspaceRequired: boolean;
    trustedWorkspaceRequired: boolean;
  };
  scope: {
    kind: "workspace" | "project" | "artifact" | "connected-folder" | "external-service" | "application";
    remoteAllowed: boolean;
    crossProjectAllowed: boolean;
    pathPolicy?: "none" | "workspace-read" | "workspace-write" | "project-read" | "project-proposal-write";
  };
  risk: {
    access: CapabilityAccess;
    network: CapabilityNetwork;
    secretExposure: "none" | "possible" | "likely";
    reversibility: "reversible" | "proposal-only" | "compensatable" | "irreversible";
    userDataImpact: "none" | "bounded" | "material" | "critical";
    externalSideEffect: boolean;
  };
  runtime: {
    adapter: "native" | "mcp" | "browser" | "computer" | "shell" | "scheduler" | "subagent";
    executionZone: ExecutionZone;
    executableRequired: boolean;
    healthCheckRequired: boolean;
    supportsCancellation: boolean;
    cancellationAckRequired: boolean;
    maxDurationMs: number;
    maxResultBytes: number;
    idempotency: "safe" | "keyed" | "unsafe";
  };
  approval: {
    required: "never" | "risk-based" | "always";
    persistentAllowed: boolean;
    persistentMaxScope?: "workspace" | "project" | "artifact";
    externalTransferApproval: "none" | "preview" | "explicit";
    destructiveConfirmation: "none" | "explicit" | "typed-target";
  };
  routing: {
    family: "agent" | "file" | "search" | "web" | "connector" | "browser" | "computer" | "artifact" | "scheduler" | "shell";
    priority: number;
    accuracy: number;
    determinism: number;
    cancellability: number;
    auditability: number;
    exfiltrationRisk: number;
    irreversibility: number;
    requiresCapabilities?: string[];
  };
  audit: {
    recordInvocation: boolean;
    recordTargetDigest: boolean;
    recordResultDigest: boolean;
    contentLogging: "forbidden" | "redacted" | "metadata-only";
    retentionClass: "run" | "project" | "security";
  };
  /** Managed MCP entries use this to bind a manifest to a pinned catalog row. */
  integration?: {
    kind: "builtin-mcp" | "custom-mcp" | "native";
    serverId?: string;
    source?: string;
    version?: string;
    sourceSha256?: string;
    license?: string;
    zonePolicy?: string;
  };
}

export type CapabilityHealthStatus = "unknown" | "healthy" | "degraded" | "unavailable" | "failed";

export interface CapabilityHealth {
  status: CapabilityHealthStatus;
  checkedAt?: string;
  message?: string;
  toolCount?: number;
  revision?: number;
}

export interface CapabilityContext {
  surface: CapabilitySurface;
  platform: CapabilityPlatform;
  workspaceId?: string;
  projectId?: string;
  trusted: boolean;
  enabledFeatureFlags: ReadonlySet<string>;
  healthByCapability: ReadonlyMap<string, CapabilityHealth>;
  grants?: readonly CapabilityGrant[];
  safeMode?: boolean;
  snapshotRevision?: number;
}

export type CapabilityAvailabilityReason =
  | "available"
  | "status-disabled"
  | "beta-opt-in-required"
  | "wrong-surface"
  | "unsupported-platform"
  | "workspace-required"
  | "workspace-untrusted"
  | "grant-required"
  | "health-unavailable"
  | "isolation-unavailable"
  | "external-app-missing"
  | "safe-mode-disabled"
  | "policy-denied";

export interface CapabilityAvailability {
  capabilityId: string;
  available: boolean;
  reason: CapabilityAvailabilityReason;
  status: CapabilityStatus;
  health: CapabilityHealthStatus;
  userAction?: "trust-workspace" | "enable-beta" | "install-external-app" | "configure" | "retry-health-check";
  snapshotRevision: number;
}

export interface CapabilityGrant {
  capabilityId: string;
  scope: "workspace" | "project" | "artifact";
  scopeId: string;
  expiresAt?: string;
  manifestVersion: number;
}

export interface EffectiveApprovalPolicy {
  required: "never" | "risk-based" | "always";
  persistentAllowed: boolean;
  externalTransferApproval: "none" | "preview" | "explicit";
  destructiveConfirmation: "none" | "explicit" | "typed-target";
  reason: string;
}

export interface CapabilityProjection {
  revision: number;
  providerTools: string[];
  executableToolNames: Set<string>;
  rendererCards: CapabilityCardView[];
  approvalPolicies: Map<string, EffectiveApprovalPolicy>;
}

export interface CapabilityCardView {
  capabilityId: string;
  title: string;
  description: string;
  status: CapabilityStatus;
  availability: CapabilityAvailability;
  executionZone: ExecutionZone;
  risk: ToolCapabilityManifestV1["risk"];
  integration?: ToolCapabilityManifestV1["integration"];
}

export interface RouteCandidate {
  capability: ToolCapabilityManifestV1;
  availability: CapabilityAvailability;
}

export interface RouteDecision {
  selected?: RouteCandidate;
  candidates: Array<RouteCandidate & { score: number; rejection?: string }>;
  reason: string;
  snapshotRevision: number;
}
