/** Log contract: catalog diagnostics contain only source/code; no skill bodies or source paths are logged. */
import { createHash } from "node:crypto";
import * as path from "node:path";

import type { ConnectSettings } from "../config/schema.js";
import { detectClaudeCompatPaths } from "../features/ClaudeCompatDetector.js";
import { looksLikeSecret } from "../engine/runtime/GeneratedSkillStore.js";
import { SkillIndex } from "./SkillIndex.js";
import { loadSkillsFromPaths, type SkillRecord } from "./SkillLoader.js";
import { ponytailSkills } from "./PonytailAddon.js";
import { PluginLoader } from "../engine/plugins/PluginLoader.js";
import { loadAddonRuntimeSnapshot, type AddonRuntimeSnapshot } from "../engine/addons/AddonRuntimeSnapshot.js";
import { addonSkillRecords } from "../engine/addons/ClaudeAddonAdapters.js";

/**
 * "이 작업공간에서 쓸 수 있는 스킬"의 단일 조립점 (GUI_Plan 51 §4.2.1).
 *
 * 이 모듈이 생긴 이유는 하나다. 스킬을 **고르는 곳**(Home의 스킬 버튼)과 **적용하는
 * 곳**(런 시작)과 **모델이 스스로 찾는 곳**(`skill_lookup`의 색인)이 서로 다른 목록을
 * 보면, 목록에 있는데 적용이 안 되거나 그 반대가 된다.
 *
 * 밖으로 나가는 것은 **요약뿐**이다. 본문도 절대 경로도 원문 fs 오류도 나가지 않는다.
 * 선택은 이름이 아니라 **opaque ID**로 한다 — `skills.paths` 두 곳에 `review`가 각각
 * 있으면 이름만으로는 어느 쪽인지 정할 수 없고, 목록에서 두 번째를 눌렀는데 첫 번째가
 * 적용되는 것은 성공처럼 보이는 잘못된 실행이다.
 */

/** 스킬이 어디서 왔는가. 경로가 아니라 화면 배지다. */
export type SkillSource = "settings" | "claude-compat" | "generated" | "bundled" | "plugin" | "addon";

/** 렌더러가 받는 전부. */
export interface RuntimeSkillSummary {
  /** `skill_` + SHA-256 digest. 경로로 역변환되지 않는다. */
  id: string;
  name: string;
  description: string;
  source: SkillSource;
  /** 로더가 16KB에서 자른 **뒤**의 본문 바이트. 실제로 전송되는 양이다. */
  bytes: number;
  hasMcp: boolean;
  /** 경고 배지용. 적용을 막지는 않는다 — 사용자 자신의 파일이다. */
  secretSuspected: boolean;
}

/** 런 하나에 고정된 스킬. 호스트가 ID를 해석해 만든다. */
export type AppliedSkill = Readonly<{
  id: string;
  name: string;
  body: string;
  source: SkillSource;
  bytes: number;
}>;

export interface RuntimeSkillCatalog {
  /** `skill_lookup`이 재사용할 색인. 스킬이 하나도 없으면 없다(§4.2.1). */
  index?: SkillIndex;
  status: "unconfigured" | "ready" | "empty" | "partial";
  summaries: RuntimeSkillSummary[];
  /** 안전 코드와 출처만. 경로도 원문 오류도 없다. */
  diagnostics: Array<{ source: SkillSource; code: string }>;
  resolve(id: string): { summary: RuntimeSkillSummary; record: SkillRecord } | undefined;
  /**
   * Claude 애드온 실행 스냅숏(Plan 177 §5) — `integrations.claudeAddons.enabled` 일 때만 있다. 이 카탈로그가 실은 애드온 세대가 이것이다.
   * 꺼져 있으면 키 자체가 없다(카탈로그 모양이 종전과 같다).
   */
  addons?: AddonRuntimeSnapshot;
}

/** 목록·진단·공개 문자열의 상한. 사용자 파일이 화면과 IPC 크기를 정하게 두지 않는다. */
const MAX_SUMMARIES = 500;
const MAX_DIAGNOSTICS = 50;
const MAX_NAME_CHARS = 128;
const MAX_DESCRIPTION_CHARS = 512;

/**
 * 스킬을 찾을 경로와 그 출처.
 *
 * 순서가 곧 우선순위다. `SkillLoader`가 같은 파일을 두 번 담지 않으므로 먼저 오는 것이
 * 남는다. `createRuntimeEnvironment`가 쓰던 순서를 그대로 지킨다.
 */
export function resolveSkillPaths(
  settings: ConnectSettings,
  workspaceRoot: string,
): Array<{ path: string; source: SkillSource }> {
  const out: Array<{ path: string; source: SkillSource }> = settings.skills.paths
    .map((entry) => ({ path: entry, source: "settings" as const }));
  const claudeCompat = settings.compatibility.claudeCompat;
  if (claudeCompat.enabled && claudeCompat.loadSkills) {
    const skillsDir = claudeCompat.skillsPath ?? detectClaudeCompatPaths(workspaceRoot).skillsDir;
    if (skillsDir) out.push({ path: skillsDir, source: "claude-compat" });
  }
  return out;
}

/**
 * 같은 파일이면 같은 ID, 다른 파일이면 다른 ID.
 *
 * 재시작해도 같아야 하고(선택을 다시 확인할 수 있어야 한다), 경로로 되돌아갈 수는 없어야
 * 한다(렌더러가 경로를 알게 되는 통로가 되면 안 된다). digest가 둘을 동시에 만족한다.
 *
 * 대소문자는 낮추지 않는다 — 대소문자를 구분하는 파일시스템에서 `Review.md`와 `review.md`는
 * 다른 파일이고, 여기서 뭉개면 서로를 가린다.
 */
function skillIdFor(source: SkillSource, filePath: string, name: string): string {
  // `addon:<id>/<세대>/<상대 경로>` 는 가상 표지다 — cwd 에 붙여 풀면 실행 위치마다 ID 가 달라진다.
  const normalised = filePath.startsWith("generated:") || filePath.startsWith("addon:") ? filePath : path.resolve(filePath);
  const digest = createHash("sha256")
    .update(source).update("\0")
    .update(normalised.replace(/\\/g, "/")).update("\0")
    .update(name)
    .digest("hex");
  return `skill_${digest}`;
}

function clamp(value: string, max: number): string {
  return value.length > max ? value.slice(0, max) : value;
}

/**
 * 카탈로그를 만든다.
 *
 * 출처 하나가 읽히지 않아도 나머지는 쓸 수 있어야 한다 — 경로 하나가 사라졌다고 스킬
 * 전체를 못 쓰게 되는 편이 나쁘다. 그래서 실패는 던지지 않고 **진단으로 남는다**, 그리고
 * `status`가 "일부만 읽혔다"를 말한다.
 */
export async function loadRuntimeSkillCatalog(options: {
  settings: ConnectSettings;
  workspaceRoot: string;
}): Promise<RuntimeSkillCatalog> {
  const sources = resolveSkillPaths(options.settings, options.workspaceRoot);
  if (options.settings.integrations.plugins.enabled) {
    const seenSourcePaths = new Set(sources.map((entry) => path.resolve(entry.path).toLowerCase()));
    const pushPluginSkillPath = (candidate: string): void => {
      const resolved = path.resolve(candidate);
      const key = resolved.toLowerCase();
      if (seenSourcePaths.has(key)) return;
      seenSourcePaths.add(key);
      sources.push({ path: resolved, source: "plugin" });
    };
    const plugins = await new PluginLoader().load(options.settings.integrations.plugins.paths);
    for (const plugin of plugins.loaded) {
      if (plugin.skillPaths && plugin.skillPaths.length > 0) {
        for (const skillPath of plugin.skillPaths) pushPluginSkillPath(skillPath);
      } else if (plugin.rootDirectory) {
        pushPluginSkillPath(path.join(plugin.rootDirectory, "skills"));
      }
    }
  }
  const diagnostics: Array<{ source: SkillSource; code: string }> = [];
  const addDiagnostic = (source: SkillSource, code: string): void => {
    if (diagnostics.length < MAX_DIAGNOSTICS) diagnostics.push({ source, code });
  };

  const byId = new Map<string, { summary: RuntimeSkillSummary; record: SkillRecord }>();
  /** 같은 digest가 두 번 나오면 어느 쪽인지 정할 수 없다 — 둘 다 감춘다(fail closed). */
  const collided = new Set<string>();
  /** 겹치는 디렉터리(예: `skills/` 와 `skills/pdf`)에서 같은 SKILL.md 파일이 중복 스캔된 경우 건너뛴다. */
  const seenSkillFiles = new Set<string>();
  const records: SkillRecord[] = [];

  const admit = (record: SkillRecord, source: SkillSource): void => {
    const fileKey = `${source}\0${(record.path.startsWith("generated:") || record.path.startsWith("addon:") ? record.path : path.resolve(record.path)).replace(/\\/g, "/").toLowerCase()}\0${record.name}`;
    if (seenSkillFiles.has(fileKey)) return;
    seenSkillFiles.add(fileKey);
    const id = skillIdFor(source, record.path, record.name);
    if (collided.has(id)) return;
    if (byId.has(id)) {
      byId.delete(id);
      collided.add(id);
      addDiagnostic(source, "SKILL_ID_COLLISION");
      return;
    }
    if (byId.size >= MAX_SUMMARIES) {
      addDiagnostic(source, "SKILL_LIST_TRUNCATED");
      return;
    }
    byId.set(id, {
      summary: {
        id,
        name: clamp(record.name, MAX_NAME_CHARS),
        description: clamp(record.description, MAX_DESCRIPTION_CHARS),
        source,
        bytes: Buffer.byteLength(record.body, "utf8"),
        hasMcp: Boolean(record.mcp),
        secretSuspected: looksLikeSecret(record.body),
      },
      record,
    });
    records.push(record);
  };

  for (const entry of sources) {
    let loaded: SkillRecord[];
    try {
      loaded = await loadSkillsFromPaths([entry.path]);
    } catch {
      // 원문 오류는 경로를 담는다. 코드만 내보낸다.
      addDiagnostic(entry.source, "SKILL_SOURCE_UNREADABLE");
      continue;
    }
    if (loaded.length === 0) addDiagnostic(entry.source, "SKILL_SOURCE_EMPTY");
    for (const record of loaded) admit(record, entry.source);
  }

  /*
   * 승격된 생성 스킬은 `SkillIndex`가 가진 규칙(같은 이름이면 덮지 않음)을 그대로 쓴다.
   * 규칙을 여기서 다시 쓰면 두 벌이 되고, 언젠가 갈린다.
   */
  const index = new SkillIndex();
  await index.reload(sources.map((entry) => entry.path)).catch(() => undefined);
  if (options.settings.skills.ponytail?.mode && options.settings.skills.ponytail.mode !== "off") {
    const bundled = ponytailSkills().filter(record => !records.some(existing => existing.name === record.name));
    for (const record of bundled) admit(record, "bundled");
    index.addRecords(bundled);
  }
  /*
   * Plan 177 P1 — 설치된 Claude 애드온의 스킬. 통합이 꺼져 있으면 스냅숏이 `undefined` 이고 디스크도 읽지 않는다 — 이 블록이 없던 때와
   * 카탈로그 · 색인이 같다(`test/addons-off-identity.test.ts`). 이름이 `<namespace>:<skill>` 이라 같은 이름의 기존 스킬을 덮지 않는다.
   * 사용자 선택 목록에는 `user-invocable` 인 것만, 모델 색인(`skill_lookup`)에는 `disable-model-invocation` 이 아닌 것만 넣는다.
   */
  const addons = await loadAddonRuntimeSnapshot({ settings: options.settings });
  if (addons) {
    for (const diagnostic of addons.diagnostics) addDiagnostic("addon", diagnostic.code);
    const entries = addonSkillRecords(addons);
    for (const entry of entries) if (entry.userInvocable) admit(entry.record, "addon");
    index.addRecords(entries.filter((entry) => entry.modelInvocable).map((entry) => entry.record));
  }
  const beforeGenerated = new Set(index.list().map((record) => record.path));
  await index.addPromotedGenerated(options.workspaceRoot).catch(() => {
    addDiagnostic("generated", "SKILL_SOURCE_UNREADABLE");
    return 0;
  });
  for (const record of index.list()) {
    if (beforeGenerated.has(record.path)) continue;
    admit(record, "generated");
  }

  const summaries = [...byId.values()].map((entry) => entry.summary);
  const status: RuntimeSkillCatalog["status"] = sources.length === 0 && summaries.length === 0
    ? "unconfigured"
    : summaries.length === 0
      ? "empty"
      : diagnostics.length > 0
        ? "partial"
        : "ready";

  return {
    // 스킬이 하나도 없으면 색인을 넘기지 않는다. `createRuntimeEnvironment`에서 그 값이
    // `undefined`로 남는 것이 스킬 MCP 도구 등록을 막는 장치이기 때문이다.
    index: index.count > 0 ? index : undefined,
    status,
    summaries,
    diagnostics,
    resolve: (id: string) => byId.get(id),
    ...(addons ? { addons } : {}),
  };
}
