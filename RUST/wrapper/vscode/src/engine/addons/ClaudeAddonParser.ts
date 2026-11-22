/**
 * Claude Code 플러그인 규격 파서 (Plan 177 §3 · §5, P0) — 메모리 스냅숏(`SourceSnapshot`)만 읽어 중간 표현을 만든다.
 *
 * 읽는 것: `.claude-plugin/plugin.json`(없어도 기본 레이아웃을 인식), `.claude-plugin/marketplace.json`(플러그인 목록만 — 선택은 사용자가
 * 한다, 전체 자동 활성화 없음), `skills/**\/SKILL.md`, `commands/**\/*.md`, `agents/**\/*.md`, `hooks/*.json`, `.mcp.json`, `.lsp.json`,
 * `output-styles/`, 루트 `settings.json`, manifest 의 `userConfig` · `modules` · `dependencies`, 루트 `package.json` 의 이름 · 버전 · `engines.node`.
 * manifest 가 없고 기본 레이아웃도 없으면 스킬 묶음 레이아웃(`.agents/skills` · `.claude/skills`)을 본다(Plan 178 REA).
 *
 * 잘못된 JSON · YAML, 빈 파일, 큰 문서, 한글 · Unicode, 모르는 필드를 **던지지 않고 진단**한다. 던지는 것은 출처 안전에 관한 것
 * (`ADDON_PATH_ESCAPE` · `ADDON_DUPLICATE_MANIFEST` · 선택 실패 · 플러그인이 아님)뿐이다.
 *
 * 외부 manifest 의 `id` · `instructionAddon` · `rootDirectory` · `trustedRoot` · `permissions` · `adapter` · `tools` 같은 내부 · 권한 메타데이터는
 * 읽지 않는다(`ignored-privileged-field`) — 설치 기록은 이 계층이 계산한 값으로만 만든다(Plan 177 §5).
 *
 * 로그 계약: 순수 계산 — 기록하지 않는다. 결과의 경로는 플러그인 루트 기준 상대 경로뿐이다.
 */
import { MAX_BODY_BYTES, TRUNCATION_FOOTER, parseSkill } from "../../skills/SkillLoader.js";
import {
  classifyInstructionBody,
  classifyInstructionFrontmatter,
  isUsableComponentName,
  stricterStatus,
  supportLevelOf,
  type FrontmatterValue,
} from "./AddonCompatibility.js";
import { normalizeDeclaredRelPath, subSnapshot, type SourceSnapshot } from "./AddonSourceResolver.js";
import { AddonError, type AddonComponent, type AddonCompatStatus, type AddonDiagnostic, type AddonSupportLevel } from "./AddonTypes.js";

/** 파서 판 — 설치 기록(`addon.json`)에 남는다. 판정 규칙을 바꾸면 올린다. */
export const ADDON_PARSER_VERSION = "1";
/** 비교한 Claude 규격 문서의 조사 기준일(Plan 177 머리말). */
export const CLAUDE_SPEC_BASIS = "2026-10-27";

const MANIFEST_REL = ".claude-plugin/plugin.json";
const MARKETPLACE_REL = ".claude-plugin/marketplace.json";

const KNOWN_MANIFEST_FIELDS = new Set([
  "$schema", "name", "version", "description", "author", "homepage", "repository", "license", "keywords",
  "commands", "agents", "skills", "hooks", "mcpServers", "lspServers", "outputStyles", "userConfig", "modules", "dependencies",
]);
/** 내부 신뢰 · 권한 메타데이터 — 외부 manifest 가 정하지 못한다. */
const PRIVILEGED_MANIFEST_FIELDS = new Set(["id", "instructionAddon", "rootDirectory", "trustedRoot", "permissions", "adapter", "tools", "trusted"]);

export interface MarketplaceEntry {
  name: string;
  /** 플러그인 폴더(소스 루트 기준 상대). 원격 소스 · 탈출이면 없다. */
  relPath?: string;
  remote: boolean;
  escapes: boolean;
  description?: string;
}

export interface MarketplaceInfo {
  name?: string;
  entries: MarketplaceEntry[];
  diagnostics: AddonDiagnostic[];
}

export interface ParsedAddon {
  pluginName?: string;
  declaredVersion?: string;
  description?: string;
  packageName?: string;
  packageVersion?: string;
  nodeRange?: string;
  layout: "manifest" | "default-layout" | "skill-pack";
  components: AddonComponent[];
  diagnostics: AddonDiagnostic[];
  supportLevel: AddonSupportLevel;
}

export interface AddonAnalysis {
  /** 소스 루트 기준 플러그인 폴더(`""` 이면 루트 자신). */
  pluginRel: string;
  marketplace?: MarketplaceInfo;
  snapshot: SourceSnapshot;
  parsed: ParsedAddon;
}

function decodeText(content: Buffer): string {
  const text = new TextDecoder("utf-8").decode(content as unknown as Uint8Array);
  return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
}

/** 스냅숏의 실제 키(대소문자 무시 찾기 — 충돌은 스냅숏이 이미 거절했다). */
function findKey(snapshot: SourceSnapshot, rel: string): string | undefined {
  if (snapshot.files.has(rel)) return rel;
  const folded = rel.toLowerCase();
  for (const key of snapshot.files.keys()) if (key.toLowerCase() === folded) return key;
  return undefined;
}

function hasDirectory(snapshot: SourceSnapshot, rel: string): boolean {
  const lead = `${rel.toLowerCase()}/`;
  for (const key of snapshot.files.keys()) if (key.toLowerCase().startsWith(lead)) return true;
  return false;
}

type JsonRead = { ok: true; value: unknown } | { ok: false; code: "empty-file" | "invalid-json" };

function readJson(snapshot: SourceSnapshot, rel: string): JsonRead | undefined {
  const key = findKey(snapshot, rel);
  if (!key) return undefined;
  const text = decodeText(snapshot.files.get(key)!);
  if (text.trim() === "") return { ok: false, code: "empty-file" };
  try {
    return { ok: true, value: JSON.parse(text) as unknown };
  } catch {
    return { ok: false, code: "invalid-json" };
  }
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}

function optionalString(value: unknown, max = 200): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim().slice(0, max) : undefined;
}

function unquote(value: string): string {
  const trimmed = value.trim();
  if (trimmed.length >= 2 && ((trimmed.startsWith("\"") && trimmed.endsWith("\"")) || (trimmed.startsWith("'") && trimmed.endsWith("'")))) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

function scalar(raw: string): FrontmatterValue {
  let value = raw.trim();
  // 줄 끝 주석 제거. 정규식 `\s+#.*$` 는 긴 공백 열에서 이차 시간이 걸려(공백 10만 개에 약 5초) 선형 탐색으로 한다.
  if (!/^["']/.test(value)) {
    const comment = value.search(/\s#/);
    if (comment >= 0) value = value.slice(0, comment).trimEnd();
  }
  if (/^(true|false)$/i.test(value)) return value.toLowerCase() === "true";
  if (value.startsWith("[") && value.endsWith("]")) {
    return value.slice(1, -1).split(",").map(unquote).filter((item) => item.length > 0);
  }
  return unquote(value);
}

/**
 * frontmatter 의 최상위 키만 읽는 작은 스캐너. 스칼라 · 따옴표 · 인라인 목록 · 블록 목록(`- x`) · 블록 스칼라(`|` `>`) ·
 * 중첩 매핑(값은 `"{mapping}"` — 존재만 의미가 있다)을 다룬다. 닫는 `---` 가 없으면 `unterminated`(필드 없음).
 * 이름 · 설명 · 본문 처리는 기존 `parseSkill` 이 하고, 여기서는 Claude 메타데이터(호출 조건 · 도구 제한 · fork …)만 본다.
 */
export function splitFrontmatter(raw: string): { fields: Map<string, FrontmatterValue>; body: string; state: "none" | "ok" | "unterminated" } {
  const lines = raw.split(/\r?\n/);
  const fields = new Map<string, FrontmatterValue>();
  if (lines[0]?.trim() !== "---") return { fields, body: raw, state: "none" };
  const end = lines.findIndex((line, index) => index > 0 && line.trim() === "---");
  if (end < 0) return { fields, body: raw, state: "unterminated" };
  // 같은 키가 두 번 나오면 비어 있지 않은 값이 남는다 — 뒤에 빈 값을 다시 적어 앞의 제약(`allowed-tools` 등)을 지우지 못하게.
  const setField = (key: string, value: FrontmatterValue): void => {
    const empty = value === "" || (Array.isArray(value) && value.length === 0);
    if (empty && fields.has(key)) return;
    fields.set(key, value);
  };
  let i = 1;
  while (i < end) {
    // 따옴표 키(`"allowed-tools":`)도 같은 키로 읽고, 키는 소문자 · `_`→`-` 로 맞춘다 — 판정(`allowed-tools` 차단 등)을
    // 표기만 바꿔 피하지 못하게.
    const match = /^(["']?)([A-Za-z_][\w-]*)\1\s*:\s?(.*)$/.exec(lines[i]!);
    if (!match) { i += 1; continue; }
    const key = match[2]!.toLowerCase().replace(/_/g, "-");
    const rest = match[3]!.trim();
    i += 1;
    const block: string[] = [];
    while (i < end && (lines[i]!.trim() === "" || /^\s/.test(lines[i]!) || (rest === "" && /^-\s/.test(lines[i]!)))) {
      block.push(lines[i]!);
      i += 1;
    }
    if (/^[|>][+-]?[1-9]?\s*(#.*)?$/.test(rest)) {
      const text = block.map((line) => line.trim());
      setField(key, (rest.startsWith(">") ? text.join(" ") : text.join("\n")).trim());
    } else if (rest === "") {
      const items = block.filter((line) => /^\s*-\s+/.test(line)).map((line) => unquote(line.replace(/^\s*-\s+/, "")));
      setField(key, items.length > 0 ? items : block.some((line) => line.trim()) ? "{mapping}" : "");
    } else {
      setField(key, scalar(rest));
    }
  }
  return { fields, body: lines.slice(end + 1).join("\n"), state: "ok" };
}

/** 본문을 기존 스킬 상한(16KiB)으로 자른다 — `SkillLoader.parseSkill` 과 같은 규칙 · 같은 꼬리표. */
function truncateBody(body: string): { body: string; truncated: boolean } {
  if (Buffer.byteLength(body, "utf8") <= MAX_BODY_BYTES) return { body, truncated: false };
  const buf = Buffer.from(body, "utf8");
  const view = buf as unknown as Uint8Array;
  let end = MAX_BODY_BYTES - Buffer.byteLength(TRUNCATION_FOOTER, "utf8");
  while (end > 0 && (view[end]! & 0xc0) === 0x80) end -= 1;
  return { body: buf.subarray(0, end).toString("utf8") + TRUNCATION_FOOTER, truncated: true };
}

function baseName(rel: string): string {
  return rel.slice(rel.lastIndexOf("/") + 1);
}

function dirName(rel: string): string {
  const index = rel.lastIndexOf("/");
  return index < 0 ? "" : rel.slice(0, index);
}

/** manifest 의 경로 필드(문자열 또는 문자열 목록) → 정규 상대 경로 목록. 탈출이면 던진다. */
function declaredPaths(value: unknown): string[] {
  const raw = Array.isArray(value) ? value : value === undefined ? [] : [value];
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== "string") continue;
    const rel = normalizeDeclaredRelPath(item);
    if (rel === undefined) throw new AddonError("ADDON_PATH_ESCAPE");
    // 루트 자신(`./`)을 구성요소 폴더로 적으면 README 까지 명령이 된다 — 받지 않는다.
    if (rel !== "") out.push(rel);
  }
  return out;
}

/** `root` 아래(또는 `root` 자신인 파일)의 `.md` 파일들. */
function markdownUnder(snapshot: SourceSnapshot, root: string, filter: (rel: string) => boolean): string[] {
  const lead = root === "" ? "" : `${root.toLowerCase()}/`;
  return [...snapshot.files.keys()].filter((key) => {
    const folded = key.toLowerCase();
    return (folded === root.toLowerCase() || folded.startsWith(lead)) && folded.endsWith(".md") && filter(key);
  });
}

/** marketplace 파일을 읽는다(없으면 `undefined`). 플러그인 목록만 해석하고 아무것도 활성화하지 않는다. */
export function readMarketplace(snapshot: SourceSnapshot): MarketplaceInfo | undefined {
  const read = readJson(snapshot, MARKETPLACE_REL);
  if (!read) return undefined;
  if (!read.ok) return { entries: [], diagnostics: [{ code: read.code, relPath: MARKETPLACE_REL }] };
  const record = asRecord(read.value);
  if (!record) return { entries: [], diagnostics: [{ code: "invalid-marketplace", relPath: MARKETPLACE_REL }] };
  const diagnostics: AddonDiagnostic[] = [];
  const pluginRoot = typeof asRecord(record.metadata)?.pluginRoot === "string" ? String(asRecord(record.metadata)!.pluginRoot) : undefined;
  const entries: MarketplaceEntry[] = [];
  for (const item of Array.isArray(record.plugins) ? record.plugins : []) {
    const entry = asRecord(item);
    const name = optionalString(entry?.name, 100);
    if (!entry || !name) {
      diagnostics.push({ code: "marketplace-entry-invalid", relPath: MARKETPLACE_REL });
      continue;
    }
    if (entry.strict === false || ["commands", "agents", "skills", "hooks", "mcpServers", "lspServers"].some((key) => entry[key] !== undefined)) {
      diagnostics.push({ code: "marketplace-entry-components-ignored", relPath: MARKETPLACE_REL });
    }
    const source = entry.source;
    if (typeof source !== "string") {
      entries.push({ name, remote: true, escapes: false, description: optionalString(entry.description) });
      continue;
    }
    const joined = pluginRoot !== undefined && !/^\.{1,2}\//.test(source) ? `${pluginRoot}/${source}` : source;
    const rel = normalizeDeclaredRelPath(joined === "./" || joined === "." ? "." : joined);
    entries.push({ name, relPath: rel === undefined ? undefined : rel, remote: false, escapes: rel === undefined, description: optionalString(entry.description) });
  }
  return { name: optionalString(record.name, 100), entries, diagnostics };
}

/** 루트가 그 자체로 플러그인 꼴인가 — manifest 또는 기본 레이아웃 또는 스킬 묶음 레이아웃. */
function looksLikePlugin(snapshot: SourceSnapshot): boolean {
  if (findKey(snapshot, MANIFEST_REL)) return true;
  if (["commands", "agents", "skills", "hooks", ".agents/skills", ".claude/skills"].some((dir) => hasDirectory(snapshot, dir))) return true;
  return findKey(snapshot, ".mcp.json") !== undefined;
}

/**
 * 소스 스냅숏에서 설치 대상 플러그인을 고르고 분석한다. `pluginName` 이 없으면 루트가 플러그인일 때만 루트를 고른다 — marketplace 만
 * 있는 소스는 `ADDON_PLUGIN_SELECTION_REQUIRED`(이름 목록은 `detail`)로 멈춘다. 전체 자동 활성화는 없다.
 */
export function analyzeSnapshot(source: SourceSnapshot, pluginName?: string): AddonAnalysis {
  const marketplace = readMarketplace(source);
  let pluginRel = "";
  if (pluginName) {
    const wanted = pluginName.toLowerCase();
    const matches = marketplace?.entries.filter((entry) => entry.name.toLowerCase() === wanted) ?? [];
    if (matches.length > 1) throw new AddonError("ADDON_DUPLICATE_MANIFEST");
    const match = matches[0];
    if (match) {
      if (match.remote) throw new AddonError("ADDON_PLUGIN_REMOTE_SOURCE");
      if (match.escapes || match.relPath === undefined) throw new AddonError("ADDON_PATH_ESCAPE");
      pluginRel = match.relPath;
    } else {
      const rootManifest = readJson(source, MANIFEST_REL);
      const rootName = rootManifest?.ok ? optionalString(asRecord(rootManifest.value)?.name, 100) : undefined;
      if (rootName?.toLowerCase() !== wanted) throw new AddonError("ADDON_PLUGIN_NOT_FOUND");
    }
  } else if (!looksLikePlugin(source)) {
    if (marketplace && marketplace.entries.length > 0) {
      throw new AddonError("ADDON_PLUGIN_SELECTION_REQUIRED", marketplace.entries.map((entry) => entry.name).join(", "));
    }
    throw new AddonError("ADDON_NOT_A_PLUGIN");
  }
  const snapshot = subSnapshot(source, pluginRel);
  if (snapshot.files.size === 0) throw new AddonError("ADDON_PLUGIN_NOT_FOUND");
  const parsed = parseClaudeAddon(snapshot);
  if (marketplace) parsed.diagnostics.push(...marketplace.diagnostics);
  return { pluginRel, marketplace, snapshot, parsed };
}

/** 선택한 플러그인 폴더의 스냅숏을 구성요소로 바꾼다. */
export function parseClaudeAddon(snapshot: SourceSnapshot): ParsedAddon {
  const diagnostics: AddonDiagnostic[] = [...snapshot.diagnostics];
  const components: AddonComponent[] = [];
  const manifestRead = readJson(snapshot, MANIFEST_REL);
  let manifest: Record<string, unknown> = {};
  if (manifestRead && !manifestRead.ok) diagnostics.push({ code: manifestRead.code, relPath: MANIFEST_REL });
  if (manifestRead?.ok) {
    const record = asRecord(manifestRead.value);
    if (record) manifest = record;
    else diagnostics.push({ code: "invalid-manifest", relPath: MANIFEST_REL });
  }
  for (const key of Object.keys(manifest)) {
    if (PRIVILEGED_MANIFEST_FIELDS.has(key)) diagnostics.push({ code: `ignored-privileged-field:${key}`, relPath: MANIFEST_REL });
    else if (!KNOWN_MANIFEST_FIELDS.has(key)) diagnostics.push({ code: "unknown-manifest-field", relPath: MANIFEST_REL });
  }
  for (const key of snapshot.files.keys()) {
    if (key !== findKey(snapshot, MANIFEST_REL) && key.toLowerCase().endsWith("/.claude-plugin/plugin.json")) diagnostics.push({ code: "nested-plugin-manifest-ignored", relPath: key });
  }
  if (findKey(snapshot, "plugin.json")) diagnostics.push({ code: "connect-manifest-not-used", relPath: "plugin.json" });

  const hasManifest = manifestRead !== undefined;
  const defaultLayout = ["commands", "agents", "skills", "hooks"].some((dir) => hasDirectory(snapshot, dir)) || findKey(snapshot, ".mcp.json") !== undefined;
  const layout: ParsedAddon["layout"] = hasManifest ? "manifest" : defaultLayout ? "default-layout" : "skill-pack";

  const skillRoots = ["skills", ...declaredPaths(manifest.skills)];
  if (layout === "skill-pack") skillRoots.push(".agents/skills", ".claude/skills");
  if (layout === "skill-pack" && !skillRoots.some((root) => hasDirectory(snapshot, root))) throw new AddonError("ADDON_NOT_A_PLUGIN");
  parseSkills(snapshot, skillRoots, components);
  parseCommands(snapshot, ["commands", ...declaredPaths(manifest.commands)], components);
  for (const rel of new Set(["agents", ...declaredPaths(manifest.agents)].flatMap((root) => markdownUnder(snapshot, root, () => true)))) {
    const { fields } = splitFrontmatter(decodeText(snapshot.files.get(rel)!));
    const name = typeof fields.get("name") === "string" && fields.get("name") ? String(fields.get("name")) : baseName(rel).replace(/\.md$/i, "");
    components.push({ kind: "agent", name, relPath: rel, status: "unverified", reasons: ["agent-not-registered"] });
  }
  parseHooks(snapshot, manifest.hooks, components);
  parseServerMap(snapshot, "mcp", ".mcp.json", manifest.mcpServers, components);
  parseServerMap(snapshot, "lsp", ".lsp.json", manifest.lspServers, components);
  for (const [key, value] of Object.entries(asRecord(manifest.userConfig) ?? {})) {
    const sensitive = asRecord(value)?.sensitive === true;
    components.push({ kind: "user-config", name: key.slice(0, 100), relPath: MANIFEST_REL, status: "unsupported", reasons: sensitive ? ["user-config-unsupported", "sensitive-value"] : ["user-config-unsupported"] });
  }
  if (manifest.modules !== undefined) components.push({ kind: "module", name: "modules", relPath: MANIFEST_REL, status: "unsupported", reasons: ["sdk-module-unsupported"] });
  const styles = new Set(["output-styles", ...declaredPaths(manifest.outputStyles)].flatMap((root) => markdownUnder(snapshot, root, () => true)));
  for (const rel of styles) components.push({ kind: "output-style", name: baseName(rel).replace(/\.md$/i, ""), relPath: rel, status: "unsupported", reasons: ["output-style-unsupported"] });
  const settingsKey = findKey(snapshot, "settings.json");
  if (settingsKey) components.push({ kind: "settings", name: "settings.json", relPath: settingsKey, status: "unsupported", reasons: ["plugin-settings-unsupported"] });
  if (manifest.dependencies !== undefined) diagnostics.push({ code: "dependencies-unresolved", relPath: MANIFEST_REL });
  if (["scripts", "bin"].some((dir) => hasDirectory(snapshot, dir))) diagnostics.push({ code: "scripts-present-not-run" });

  const packageRead = readJson(snapshot, "package.json");
  const pkg = packageRead?.ok ? asRecord(packageRead.value) : undefined;
  if (packageRead && !packageRead.ok) diagnostics.push({ code: packageRead.code, relPath: "package.json" });
  if (pkg?.scripts !== undefined) diagnostics.push({ code: "package-scripts-not-run", relPath: "package.json" });

  return {
    pluginName: optionalString(manifest.name, 100),
    declaredVersion: optionalString(manifest.version, 50),
    description: optionalString(manifest.description, 300),
    packageName: optionalString(pkg?.name, 100),
    packageVersion: optionalString(pkg?.version, 50),
    nodeRange: optionalString(asRecord(pkg?.engines)?.node, 100),
    layout,
    components,
    diagnostics,
    supportLevel: supportLevelOf(components, diagnostics),
  };
}

function parseSkills(snapshot: SourceSnapshot, roots: string[], components: AddonComponent[]): void {
  const skillFiles = [...new Set(roots.flatMap((root) => markdownUnder(snapshot, root, (rel) => baseName(rel).toLowerCase() === "skill.md")))].sort();
  const skillDirs = skillFiles.map(dirName);
  for (const rel of skillFiles) {
    const dir = dirName(rel);
    const lead = dir ? `${dir}/` : "";
    const resourceCount = [...snapshot.files.keys()].filter((key) => key !== rel && key.startsWith(lead)
      && !skillDirs.some((other) => other !== dir && other.startsWith(lead) && key.startsWith(`${other}/`))).length;
    const raw = decodeText(snapshot.files.get(rel)!);
    const front = splitFrontmatter(raw);
    // 이름 · 설명 · 본문 정리 · 16KiB 절단은 기존 로더 규칙 그대로(가상 경로라 이름이 없으면 폴더 이름을 쓴다).
    const record = parseSkill(raw, `addon/${rel}`);
    // 기존 로더는 따옴표를 벗기지 않는다(`description: "…"`). 그 동작은 그대로 두고, 애드온 쪽은 스캐너가 읽은 값을 먼저 쓴다.
    const fmName = front.fields.get("name");
    const fmDescription = front.fields.get("description");
    components.push(instructionComponent("skill", rel, front, record ? {
      name: typeof fmName === "string" && fmName.trim() ? fmName.trim() : record.name,
      description: typeof fmDescription === "string" ? fmDescription.trim() : record.description,
      body: record.body,
    } : undefined, resourceCount));
  }
}

function parseCommands(snapshot: SourceSnapshot, roots: string[], components: AddonComponent[]): void {
  for (const rel of [...new Set(roots.flatMap((root) => markdownUnder(snapshot, root, () => true)))].sort()) {
    const raw = decodeText(snapshot.files.get(rel)!);
    const front = splitFrontmatter(raw);
    const body = front.body.trim();
    const description = typeof front.fields.get("description") === "string" ? String(front.fields.get("description")) : "";
    components.push(instructionComponent("command", rel, front, body ? { name: baseName(rel).replace(/\.md$/i, ""), description, body } : undefined, 0));
  }
}

function instructionComponent(
  kind: "skill" | "command",
  rel: string,
  front: ReturnType<typeof splitFrontmatter>,
  record: { name: string; description: string; body: string } | undefined,
  resourceCount: number,
): AddonComponent {
  const fallbackName = kind === "skill" ? baseName(dirName(rel)) || "skill" : baseName(rel).replace(/\.md$/i, "");
  if (!record) return { kind, name: fallbackName, relPath: rel, status: "unsupported", reasons: ["empty-body"] };
  const meta = classifyInstructionFrontmatter(front.fields);
  let status: AddonCompatStatus = meta.status;
  const reasons = [...meta.reasons];
  if (front.state === "unterminated") {
    status = stricterStatus(status, "adapted");
    reasons.push("frontmatter-unterminated");
  }
  const bodyCheck = classifyInstructionBody(record.body);
  status = stricterStatus(status, bodyCheck.status);
  reasons.push(...bodyCheck.reasons);
  // 스킬 본문은 `parseSkill` 이 이미 잘랐다(꼬리표로 안다). 명령은 같은 상한을 여기서 건다.
  const cut = kind === "skill" ? { body: record.body, truncated: record.body.endsWith(TRUNCATION_FOOTER) } : truncateBody(record.body);
  if (cut.truncated) {
    status = stricterStatus(status, "adapted");
    reasons.push("body-truncated");
  }
  if (resourceCount > 0) {
    status = stricterStatus(status, "adapted");
    reasons.push("resource-read-unsupported");
  }
  if (!isUsableComponentName(record.name)) {
    status = "unsupported";
    reasons.push("invalid-name");
  }
  if (kind === "command" && !meta.userInvocable) {
    // 명령은 사용자 슬래시로만 닿는다 — 모델 전용 명령은 쓸 길이 없다.
    status = "unsupported";
    reasons.push("model-only-command");
  }
  const hint = front.fields.get("argument-hint");
  return {
    kind,
    name: record.name,
    relPath: rel,
    status,
    reasons,
    description: record.description.slice(0, 512),
    ...(status === "native" || status === "adapted" ? { body: cut.body, bytes: Buffer.byteLength(cut.body, "utf8") } : {}),
    modelInvocable: meta.modelInvocable,
    userInvocable: meta.userInvocable,
    ...(typeof hint === "string" && hint ? { argumentHint: hint.slice(0, 200) } : {}),
    ...(resourceCount > 0 ? { resourceCount } : {}),
  };
}

function hookEventNames(value: unknown): string[] {
  const record = asRecord(value);
  if (!record) return [];
  const map = asRecord(record.hooks) ?? record;
  return Object.keys(map).filter((key) => key !== "description" && key !== "$schema" && key !== "modules");
}

function parseHooks(snapshot: SourceSnapshot, declared: unknown, components: AddonComponent[]): void {
  const files = new Set([...snapshot.files.keys()].filter((key) => /^hooks\/[^/]+\.json$/i.test(key)));
  if (typeof declared === "string" || Array.isArray(declared)) for (const rel of declaredPaths(declared)) { const key = findKey(snapshot, rel); if (key) files.add(key); }
  const addEvents = (relPath: string, value: unknown): void => {
    const events = hookEventNames(value);
    for (const event of events) components.push({ kind: "hook", name: event.slice(0, 100), relPath, status: "unsupported", reasons: ["hooks-not-executed"] });
    if (asRecord(value)?.modules !== undefined) components.push({ kind: "module", name: "modules", relPath, status: "unsupported", reasons: ["sdk-module-unsupported"] });
    if (events.length === 0 && asRecord(value)?.modules === undefined) components.push({ kind: "hook", name: baseName(relPath), relPath, status: "unsupported", reasons: ["hooks-not-executed", "no-events"] });
  };
  for (const rel of [...files].sort()) {
    const read = readJson(snapshot, rel)!;
    if (!read.ok) components.push({ kind: "hook", name: baseName(rel), relPath: rel, status: "unsupported", reasons: ["hooks-not-executed", read.code] });
    else addEvents(rel, read.value);
  }
  if (asRecord(declared)) addEvents(MANIFEST_REL, declared);
}

function parseServerMap(snapshot: SourceSnapshot, kind: "mcp" | "lsp", fileRel: string, declared: unknown, components: AddonComponent[]): void {
  const reason = kind === "mcp" ? "mcp-not-started" : "lsp-unsupported";
  const addServers = (relPath: string, value: unknown): void => {
    const record = asRecord(value);
    const map = asRecord(record?.mcpServers) ?? asRecord(record?.servers) ?? asRecord(record?.lspServers) ?? record ?? {};
    for (const [name, config] of Object.entries(map)) {
      const server = asRecord(config);
      const transport = kind === "lsp" ? undefined : typeof server?.url === "string" ? (server.type === "sse" ? "sse" : "http") : typeof server?.command === "string" ? "stdio" : "unknown";
      components.push({ kind, name: name.slice(0, 100), relPath, status: "unsupported", reasons: transport ? [reason, `transport-${transport}`] : [reason] });
    }
  };
  const read = readJson(snapshot, fileRel);
  if (read && !read.ok) components.push({ kind, name: fileRel, relPath: fileRel, status: "unsupported", reasons: [reason, read.code] });
  if (read?.ok) addServers(findKey(snapshot, fileRel)!, read.value);
  if (typeof declared === "string") {
    const rel = declaredPaths(declared)[0]!;
    const declaredRead = rel.toLowerCase() === fileRel.toLowerCase() ? undefined : readJson(snapshot, rel);
    if (declaredRead && !declaredRead.ok) components.push({ kind, name: baseName(rel), relPath: rel, status: "unsupported", reasons: [reason, declaredRead.code] });
    if (declaredRead?.ok) addServers(findKey(snapshot, rel)!, declaredRead.value);
  } else if (asRecord(declared)) {
    addServers(MANIFEST_REL, declared);
  }
}
