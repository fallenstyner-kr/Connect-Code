/**
 * Plan 178 연결 계층 — OMC · Ponytail · REA 세 프로파일의 연결 정보(descriptor)와 준비 상태 **진단** (이번 범위: 진단까지).
 *
 * - 문서 §1 의 고정 commit · 선언 버전은 **참조 데이터**다. 네트워크로 조회하지 않고, 설치된 스냅숏(로컬 폴더에서 읽은 manifest ·
 *   package.json · `.git` 커밋)과 대조만 한다.
 * - 상태는 `off / ready / partial / blocked / unverified` + 사유 코드. 실행 검증은 하지 않으므로 `ready` 도 `execution-unverified` 를 함께 단다.
 * - OMC: `omc:<command>` namespace 로만 연결하고 기존 `/team` · `/ralph` · `/autopilot` 을 덮지 않는다. 한 run 의 실행 소유자는 Connect 하나다
 *   (외부 orchestration 실행은 미지원 — `orchestration-owner-connect`).
 * - Ponytail: 내장 통합이 소유자다. 외부 Ponytail 이 설치돼 있어도 내장 모드가 켜져 있으면 외부 것은 런타임에 싣지 않는다
 *   (`ponytail-builtin-owner`, `AddonRuntimeSnapshot` 이 같은 판정을 쓴다). 내장이 꺼져 있을 때만 외부 지침을 `ponytail:` namespace 로 쓴다.
 * - REA: manifest 가 없어도 스킬을 인식한다. 서비스(MCP) 바인딩은 `blocked`(`service-binding-unsupported`), Node 범위 요구는 실행 중인
 *   Node 와 비교해 진단만 한다. 서비스 · 분석 엔진을 띄우지 않는다.
 *
 * 로그 계약: 순수 계산 — 기록하지 않는다. descriptor 에 절대 경로 · 비밀값이 없다(상대 경로와 코드뿐).
 */
import type { ConnectSettings } from "../../config/schema.js";
import { isSupportedStatus } from "./AddonCompatibility.js";
import type { AddonInstallRecord, StoredAddon } from "./AddonRepository.js";
import type { AddonComponentKind, AddonCompatStatus } from "./AddonTypes.js";

export type AddonProfileId = "omc" | "ponytail" | "rea";
export type AddonConnectionState = "off" | "ready" | "partial" | "blocked" | "unverified";

/** 구성요소 하나가 기존 Connect 어디로 연결되는가 (Plan 178 §3). */
export interface ComponentBinding {
  kind: AddonComponentKind | "service";
  /** 플러그인 루트 기준 상대 경로 또는 `bundled:` · `package:` 표지. */
  source: string;
  target: "skill-catalog" | "slash-command" | "agent-catalog" | "mcp-lifecycle" | "hook-bridge" | "lsp-host" | "connect-ponytail" | "none";
  status: AddonCompatStatus;
  capabilities: string[];
  reasons: string[];
}

/** 실행 요구 사항 — 실행파일 · 버전 범위 · 필요한 서버/엔진과 준비 상태. */
export interface RuntimeRequirement {
  kind: "node" | "service";
  name: string;
  range?: string;
  current?: string;
  state: "ready" | "unsatisfied" | "blocked" | "unverified";
  reasons: string[];
}

export interface AddonConnectionDescriptor {
  id: AddonProfileId;
  source: { repository: string; commit: string; subdirectory?: string };
  declaredPluginName?: string;
  declaredPackageName?: string;
  declaredVersion?: string;
  profile: "claude-plugin" | "connect-feature" | "skill-and-service";
  bindings: ComponentBinding[];
  runtimeRequirements: RuntimeRequirement[];
  /** 연결된 설치 세대(없으면 ""). */
  generation: string;
  state: AddonConnectionState;
  reasonCodes: string[];
}

interface ProfileReference {
  id: AddonProfileId;
  profile: AddonConnectionDescriptor["profile"];
  repository: string;
  commit: string;
  declaredPluginName?: string;
  declaredPackageName?: string;
  declaredVersion: string;
  /** 참조 commit 에서 선언된 Node 범위(REA). 설치본에 값이 있으면 그것이 먼저다. */
  nodeRange?: string;
  /** 이 프로파일로 설치할 때 쓰는 namespace. */
  namespace: string;
  matchSkill?: string;
}

/** Plan 178 §1 의 참조 데이터 — 조회하지 않는다. 바뀌면 문서와 함께 고친다. */
export const ADDON_PROFILE_REFERENCES: readonly ProfileReference[] = Object.freeze([
  {
    id: "omc", profile: "claude-plugin", repository: "Yeachan-Heo/oh-my-claudecode", commit: "e10206d8789b0ac4e5214eddbfbd203c1b757dea",
    declaredPluginName: "oh-my-claudecode", declaredPackageName: "oh-my-claude-sisyphus", declaredVersion: "5.7.19", namespace: "omc",
  },
  {
    id: "ponytail", profile: "connect-feature", repository: "DietrichGebert/ponytail", commit: "09c434ab73ca43761c5d8b0c5d341926c2fba710",
    declaredPluginName: "ponytail", declaredVersion: "5.3.2", namespace: "ponytail",
  },
  {
    id: "rea", profile: "skill-and-service", repository: "morluto/rea", commit: "570abe95f2a35b5c580a5ec2fca90c33d4114bdc",
    declaredPackageName: "rea-agents", declaredVersion: "6.8.0", nodeRange: "^22.23.4 || ^24.22.1 || >=26.12.1", namespace: "rea",
    matchSkill: "reverse-engineer-anything",
  },
]);

export function profileReference(id: AddonProfileId): ProfileReference {
  return ADDON_PROFILE_REFERENCES.find((reference) => reference.id === id)!;
}

/** 분석 결과가 어느 프로파일인가 — manifest 이름 · 패키지 이름 · 스킬 이름으로만. */
export function matchProfile(info: { pluginName?: string; packageName?: string; skillNames?: readonly string[] }): AddonProfileId | undefined {
  for (const reference of ADDON_PROFILE_REFERENCES) {
    if (reference.declaredPluginName && info.pluginName === reference.declaredPluginName) return reference.id;
    if (reference.declaredPackageName && info.packageName === reference.declaredPackageName) return reference.id;
    if (reference.matchSkill && info.skillNames?.includes(reference.matchSkill)) return reference.id;
  }
  return undefined;
}

export function matchStoredProfile(stored: Pick<StoredAddon, "pluginName" | "packageName" | "components">): AddonProfileId | undefined {
  return matchProfile({
    pluginName: stored.pluginName,
    packageName: stored.packageName,
    skillNames: stored.components.filter((component) => component.kind === "skill").map((component) => component.name),
  });
}

/** 내장 Ponytail 이 이 설정에서 켜져 있는가(외부 Ponytail 을 싣지 않는 조건). */
export function builtinPonytailActive(settings: ConnectSettings): boolean {
  const mode = settings.skills?.ponytail?.mode;
  return mode === "lite" || mode === "full" || mode === "ultra";
}

type Version = [number, number, number];

function parseVersion(text: string): Version | undefined {
  const match = /^v?(\d+)(?:\.(\d+|x|\*))?(?:\.(\d+|x|\*))?$/i.exec(text.trim());
  if (!match) return undefined;
  const part = (value: string | undefined): number => (value === undefined || /^[x*]$/i.test(value) ? 0 : Number(value));
  return [Number(match[1]), part(match[2]), part(match[3])];
}

function compare(a: Version, b: Version): number {
  return a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
}

/**
 * Node 버전이 범위(`^a.b.c || >=x.y.z`, `~`, `>` `<` `<=` `=`, 공백 AND)를 만족하는가. 읽지 못하는 문법이면 `undefined` — 지어내지 않는다.
 */
export function satisfiesNodeRange(version: string, range: string): boolean | undefined {
  const current = parseVersion(version);
  if (!current) return undefined;
  let anyParsed = false;
  for (const alternative of range.split("||")) {
    const comparators = alternative.trim().split(/\s+/).filter(Boolean);
    if (comparators.length === 0) continue;
    let ok = true;
    for (const comparator of comparators) {
      const match = /^(\^|~|>=|<=|>|<|=)?(.+)$/.exec(comparator);
      const bound = match ? parseVersion(match[2]!) : undefined;
      if (!match || !bound) return undefined;
      const op = match[1] ?? "=";
      const cmp = compare(current, bound);
      const upper: Version = op === "^" ? (bound[0] > 0 ? [bound[0] + 1, 0, 0] : [0, bound[1] + 1, 0]) : [bound[0], bound[1] + 1, 0];
      const pass = op === "^" || op === "~" ? cmp >= 0 && compare(current, upper) < 0
        : op === ">=" ? cmp >= 0 : op === "<=" ? cmp <= 0 : op === ">" ? cmp > 0 : op === "<" ? cmp < 0 : cmp === 0;
      if (!pass) ok = false;
    }
    anyParsed = true;
    if (ok) return true;
  }
  return anyParsed ? false : undefined;
}

function bindingTarget(kind: AddonComponentKind): ComponentBinding["target"] {
  switch (kind) {
    case "skill": return "skill-catalog";
    case "command": return "slash-command";
    case "agent": return "agent-catalog";
    case "hook": return "hook-bridge";
    case "mcp": return "mcp-lifecycle";
    case "lsp": return "lsp-host";
    default: return "none";
  }
}

export interface ProfileInput {
  record: AddonInstallRecord;
  /** 현재 세대의 분석 결과. 읽지 못했으면 없다. */
  stored?: StoredAddon;
}

/**
 * 세 프로파일의 descriptor 를 만든다. `installed` 는 설치 목록 전체(프로파일과 맞는 것을 여기서 고른다). `nodeVersion` 은 비교할
 * Node 버전(기본: 지금 실행 중인 Node).
 */
export function diagnoseProfiles(input: { settings: ConnectSettings; installed: readonly ProfileInput[]; nodeVersion?: string }): AddonConnectionDescriptor[] {
  const integrationOn = input.settings.integrations.claudeAddons?.enabled === true;
  const nodeVersion = input.nodeVersion ?? process.versions.node;
  return ADDON_PROFILE_REFERENCES.map((reference) => {
    const match = input.installed.find((entry) => entry.stored ? matchStoredProfile(entry.stored) === reference.id
      : matchProfile({ pluginName: entry.record.pluginName, packageName: entry.record.packageName }) === reference.id);
    const reasons: string[] = [];
    const bindings: ComponentBinding[] = [];
    const requirements: RuntimeRequirement[] = [];
    const stored = match?.stored;
    for (const component of stored?.components ?? []) {
      const capabilities = component.kind === "skill"
        ? [component.modelInvocable === false ? "" : "model-lookup", component.userInvocable === false ? "" : "user-slash"].filter(Boolean)
        : component.kind === "command" ? ["user-slash"] : [];
      bindings.push({ kind: component.kind, source: component.relPath, target: bindingTarget(component.kind), status: component.status, capabilities, reasons: component.reasons });
    }
    if (reference.id === "rea") {
      bindings.push({ kind: "service", source: `package:${reference.declaredPackageName}`, target: "mcp-lifecycle", status: "unsupported", capabilities: [], reasons: ["service-binding-unsupported"] });
      requirements.push({ kind: "service", name: "rea-mcp", state: "blocked", reasons: ["service-binding-unsupported"] });
      const range = stored?.nodeRange ?? reference.nodeRange!;
      const satisfied = satisfiesNodeRange(nodeVersion, range);
      requirements.push({
        kind: "node", name: "node", range, current: nodeVersion,
        state: satisfied === undefined ? "unverified" : satisfied ? "ready" : "unsatisfied",
        reasons: [satisfied === undefined ? "node-range-unparsed" : satisfied ? "node-range-satisfied" : "node-range-unsatisfied"],
      });
    }
    if (reference.id === "omc") {
      reasons.push("namespace-omc", "orchestration-owner-connect");
      if (stored?.components.some((component) => component.kind === "mcp")) {
        requirements.push({ kind: "service", name: "omc-mcp", state: "blocked", reasons: ["mcp-not-started"] });
      }
    }
    if (reference.id === "ponytail") {
      const builtin = builtinPonytailActive(input.settings);
      bindings.unshift({ kind: "skill", source: "bundled:ponytail", target: "connect-ponytail", status: "native", capabilities: ["mode", "band"], reasons: [builtin ? "builtin-integration-active" : "builtin-mode-off"] });
      if (builtin) reasons.push("builtin-integration-active");
      if (match && builtin) reasons.push("ponytail-builtin-owner", "external-not-loaded");
      if (match && !builtin) reasons.push("external-instructions-only");
    }
    if (match) {
      const declaredVersion = stored?.declaredVersion ?? stored?.packageVersion;
      reasons.push(!match.record.sourceCommit ? "commit-unknown" : match.record.sourceCommit === reference.commit ? "commit-matches-reference" : "commit-differs-from-reference");
      reasons.push(!declaredVersion ? "version-unknown" : declaredVersion === reference.declaredVersion ? "version-matches-reference" : "version-differs-from-reference");
    } else {
      reasons.push("not-installed");
    }

    let state: AddonConnectionState;
    if (reference.id === "ponytail" && !match) {
      state = builtinPonytailActive(input.settings) ? "ready" : "off";
    } else if (!match) {
      state = "off";
    } else if (!integrationOn) {
      state = "off";
      reasons.push("integration-disabled");
    } else if (!match.record.enabled) {
      state = "off";
      reasons.push("addon-disabled");
    } else if (!stored) {
      state = "blocked";
      reasons.push("generation-unreadable");
    } else {
      const external = bindings.filter((binding) => binding.source !== "bundled:ponytail");
      const supported = external.filter((binding) => isSupportedStatus(binding.status));
      const requirementsReady = requirements.every((requirement) => requirement.state === "ready");
      if (reference.id === "ponytail" && builtinPonytailActive(input.settings)) state = "partial";
      else if (supported.length === 0) state = "blocked";
      else if (supported.length < external.length || !requirementsReady) state = "partial";
      else state = "ready";
    }
    if (state === "ready") reasons.push("execution-unverified");
    return {
      id: reference.id,
      source: { repository: reference.repository, commit: reference.commit },
      ...(reference.declaredPluginName ? { declaredPluginName: reference.declaredPluginName } : {}),
      ...(reference.declaredPackageName ? { declaredPackageName: reference.declaredPackageName } : {}),
      declaredVersion: reference.declaredVersion,
      profile: reference.profile,
      bindings,
      runtimeRequirements: requirements,
      generation: match?.record.current.generation ?? "",
      state,
      reasonCodes: [...new Set(reasons)],
    };
  });
}
