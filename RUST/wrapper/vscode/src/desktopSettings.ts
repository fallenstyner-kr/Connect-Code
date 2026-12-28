// Log contract: VS Code setting names are reported to the user; setting values are never logged or stored (only their hashes). No `vscode` import (so tests can load it).
/**
 * Windows 에서 VS Code 의 `connectCode.*` 를 바꾸면 그 값만 데스크톱 호스트에 보낸다(49차 BUG-053).
 *
 * 한 방향(VS Code → 프로그램)이다. 마지막으로 처리한 사용자 값을 해시로 기억해, 화면이 닫혀 있거나 확장이 켜지기 전에
 * 바꾼 것도 다음에 보낸다. 기록이 없는데 값이 이미 있으면(업그레이드) 한 번 묻는다. 호스트의 설정 가져오기를 그대로
 * 쓰므로 검사와 위험한 변경의 확인이 화면에서 저장할 때와 같다.
 */

import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";

/** 프로그램 설정 화면(`desktop/src/overlay.js` 의 SCHEMA)에서 동작하는 항목. 시험이 둘을 대조한다. */
export const EDITOR_SETTINGS: readonly string[] = `
mode permissions.nonInteractive.defaultAction language outputLanguage requestTimeout activeProfileId profiles
generation.temperature generation.topP generation.topK generation.maxOutputTokens anthropic.promptCache.enabled
anthropic.promptCache.ttl smartRouter.enabled run.confirmCritical runtime.maxIterations runtime.autoContinueUntilComplete
runtime.maxAutoContinues runtime.firstTokenTimeoutMs runtime.iterationDelayMs retry.maxAttempts
completionVerification.maxVerificationRetries runtime.maxFileReadsPerRun runtime.maxBashCallsPerRun
runtime.maxShellCallsPerRun runtime.maxWriteFileCallsPerRun runtime.maxEditFileCallsPerRun runtime.maxPatchFileCallsPerRun
runtime.maxGlobCallsPerRun runtime.maxGrepCallsPerRun runtime.maxBrainQueryCallsPerRun runtime.maxBrainReadCallsPerRun
runtime.maxBrainWriteCallsPerRun runtime.maxToolCallsPerRunDefault contextWindow.maxTokens contextWindow.warnThresholdRatio
contextWindow.compactAtTokens contextWindow.compaction.targetRatio contextWindow.compaction.summaryMaxTokens
contextStore.enabled contextStore.journal.enabled toolOutput.gate.enabled memory.recall.maxInjectBytes
outputVisibility.showStatus outputVisibility.showToolOutput outputVisibility.hideNonEssentialTasks
outputVisibility.hideNonEssentialMessages undo.showWarnings goal.maxIterations goal.maxAutoContinues goal.tokenBudget
goal.maxConsecutiveFailures plan.maxPhases plan.phaseMaxIterations plan.confirmDecomposition plan.llmDecomposition
backgroundTasks.defaultConcurrency parallelAgents.allowNonGit multiEdit.maxAgents hooks.timeoutMs
hooks.contextInjection.maxCharsPerFile hooks.contextInjection.maxTotalChars hooks.contextInjection.injectReadme
hooks.toolOutputTruncator.maxOutputChars hooks.sessionRecovery.todoContinuation.enabled
hooks.sessionRecovery.emptyResponseRecovery.enabled hooks.thinkMode.enabled hooks.thinkMode.highBudget
hooks.thinkMode.mediumBudget hooks.thinkMode.minimalBudget integrations.mcp.enabled integrations.mcp.defaultRequestTimeoutMs
integrations.mcp.servers integrations.plugins.enabled integrations.webSearch.enabled secondBrain.enabled secondBrain.path
secondBrain.contextInjectEnabled secondBrain.autoIndexUsedFiles secondBrain.retrieval.mode
secondBrain.obsidian.writeObsidianConfig skills.paths
`.trim().split(/\s+/);

/** 화면에는 없지만 엔진이 읽고, 호스트의 가져오기가 저장하는 항목. */
export const OTHER_PROGRAM_SETTINGS: readonly string[] = [
  "permissions.defaultMode",
  "run.autoApprove",
  "runtime.streamIdleTimeoutMs",
  "contextWindow.compaction.timeoutMs",
  "outputVisibility.showHiddenSummary",
  "hooks.enabled",
  "hooks.contextInjection.enabled",
  "integrations.plugins.paths",
  "integrations.calendar.enabled",
  "integrations.calendar.credentialRef",
  "integrations.calendar.calendarId",
  "integrations.webSearch.provider",
  "integrations.webSearch.maxResults",
  "compatibility.claudeCompat.enabled",
  "compatibility.claudeCompat.loadSkills",
  "brainPath",
];

const SUPPORTED = new Set([...EDITOR_SETTINGS, ...OTHER_PROGRAM_SETTINGS]);

/**
 * VS Code 키(`connectCode.` 뺀 것)를 프로그램이 저장하는 이름으로. 프로그램이 받지 않는 키는 `undefined`.
 * 호스트의 가져오기는 모르는 최상위 그룹을 말없이 버리므로, 이름이 다른 둘은 여기서 바꾼다.
 */
export function programKey(key: string): string | undefined {
  if (!SUPPORTED.has(key)) return undefined;
  if (key === "brainPath") return "secondBrain.path";
  return key.replace(/^compatibility\.claudeCompat\./, "integrations.claudeCompat.");
}

export interface Inspected {
  defaultValue?: unknown;
  globalValue?: unknown;
  workspaceValue?: unknown;
  workspaceFolderValue?: unknown;
}

type Inspect = (key: string) => Inspected | undefined;

/** 처리한 사용자 값의 해시. 값에는 비밀이 들어 있을 수 있어 그대로 두지 않는다. */
export interface Seen {
  /** 처리할 때마다 오른다 — 두 창이 같은 변경을 가려내는 데 쓴다. */
  rev: number;
  hashes: Record<string, string>;
  /** 업그레이드 전부터 있던 값을 아직 묻지 않았다. */
  ask?: boolean;
}

export const SEEN_KEY = "connectCode.seenUserSettings";

const hash = (value: unknown): string => createHash("sha256").update(JSON.stringify(value) ?? "").digest("hex");

/** 사용자가 정한 값. `null` 은 빈 값을 허용하는 키의 "설정 안 함" 이다. */
const userValue = (found: Inspected | undefined): unknown => found?.globalValue ?? undefined;

/** 사용자가 값을 정한 키만. */
function userHashes(keys: readonly string[], inspect: Inspect): Record<string, string> {
  const found: Record<string, string> = {};
  for (const key of keys) {
    const value = userValue(inspect(key));
    if (value !== undefined) found[key] = hash(value);
  }
  return found;
}

function workspaceValues(keys: readonly string[], inspect: Inspect): Map<string, string> {
  return new Map(keys.map((key) => {
    const found = inspect(key);
    return [key, JSON.stringify([found?.workspaceValue, found?.workspaceFolderValue])];
  }));
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as { code?: string }).code === "EPERM";
  }
}

/**
 * 같은 확장의 여러 창 중 하나만 묻고 보내게 하는 표지. 표지를 만든 프로세스가 끝났거나 10분이 지나면 다시 잡는다.
 */
export function fileClaims(folder: string): { claim(id: string): boolean; release(id: string): void } {
  const file = (id: string) => path.join(folder, `claim-${id}`);
  return {
    claim(id) {
      try {
        fs.mkdirSync(folder, { recursive: true });
        for (const { name } of fs.readdirSync(folder, { withFileTypes: true })) {
          if (!name.startsWith("claim-")) continue;
          const old = path.join(folder, name);
          try {
            const owner = Number(fs.readFileSync(old, "utf8"));
            if (Date.now() - fs.statSync(old).mtimeMs > 600_000 || (owner > 0 && !alive(owner))) fs.rmSync(old, { force: true });
          } catch { /* 읽을 수 없는 표지 하나가 이 창의 표지를 막지 않는다. */ }
        }
        fs.writeFileSync(file(id), String(process.pid), { flag: "wx" });
        return true;
      } catch (error) {
        // 표지를 만들 수 없는 환경이면 말없이 버리기보다 이 창이 처리한다.
        return (error as { code?: string }).code !== "EEXIST";
      }
    },
    release(id) {
      try {
        fs.rmSync(file(id), { force: true });
      } catch { /* 10분 뒤에 낡은 것으로 지워진다. */ }
    },
  };
}

export function importContent(send: ReadonlyMap<string, unknown>): string {
  const settings: Record<string, unknown> = {};
  for (const [key, value] of send) {
    const name = programKey(key);
    if (name) settings[name] = value;
  }
  return JSON.stringify({ type: "connect-code-settings", settings });
}

/** 호스트가 화면에 보내는 스크립트 `함수(JSON.parse("…"))` 에서 설정 응답을 꺼낸다. */
export function parseSettingsReply(js: string): { name: "confirmImport" | "settingsSaved"; value: Record<string, unknown> } | undefined {
  const found = /^window\.__connectDesktop && window\.__connectDesktop\.(confirmImport|settingsSaved)\(JSON\.parse\((".*")\)\)$/s.exec(js);
  if (!found) return undefined;
  try {
    const value = JSON.parse(JSON.parse(found[2]!) as string) as unknown;
    if (!value || typeof value !== "object") return undefined;
    return { name: found[1] as "confirmImport" | "settingsSaved", value: value as Record<string, unknown> };
  } catch {
    return undefined;
  }
}

/** 화면의 가져오기가 "위험"으로 강조하는 것과 같은 변경 — 있으면 저장하기 전에 묻는다. */
export function riskLines(preview: Record<string, unknown>, korean: boolean): string[] {
  const t = (ko: string, en: string) => (korean ? ko : en);
  const lines: string[] = [];
  const change = (field: string, label: string) => {
    const value = preview[field] as { from?: unknown; to?: unknown } | null | undefined;
    if (value) lines.push(`${label}: ${String(value.from) || "-"} → ${String(value.to) || "-"}`);
  };
  change("permissionChange", t("권한 모드", "Permission mode"));
  change("modeChange", t("실행 모드", "Run mode"));
  change("serverChange", t("모델 서버 주소", "Model server address"));
  change("mcpSwitch", t("MCP 전체 스위치", "MCP master switch"));
  const list = (field: string): unknown[] => (Array.isArray(preview[field]) ? (preview[field] as unknown[]) : []);
  const names = (field: string) => list(field).map((item) =>
    typeof item === "string" ? item : String((item as { name?: unknown; server?: unknown }).name ?? (item as { server?: unknown }).server ?? "?"));
  for (const profile of list("profileChanges") as Array<{ name?: unknown; from?: unknown; to?: unknown }>) {
    if (profile.from) lines.push(`${t("서버 프로필", "Server profile")} ${String(profile.name)}: ${String(profile.from)} → ${String(profile.to)}`);
  }
  const group = (field: string, label: string) => {
    if (list(field).length) lines.push(`${label}: ${names(field).join(", ")}`);
  };
  group("profilesRemoved", t("없어지는 서버 프로필", "Server profiles removed"));
  group("mcpChanges", t("새로 실행되거나 바뀌는 MCP 서버", "MCP servers added or changed"));
  group("mcpRemoved", t("없어지는 MCP 서버", "MCP servers removed"));
  group("mcpTurnedOff", t("꺼지는 MCP 서버", "MCP servers turned off"));
  group("emptiedSecrets", t("저장된 값이 비워지는 MCP 서버", "MCP servers whose saved values are emptied"));
  return lines;
}

export interface ForwarderDeps {
  /** `package.json` 이 내놓는 설정 키(`connectCode.` 뺀 것). */
  keys: readonly string[];
  inspect: Inspect;
  /** 처리한 값의 기록(`globalState`). */
  store: { read(): Seen | undefined; write(seen: Seen): void };
  claim(id: string): boolean;
  release(id: string): void;
  /** 호스트에 한 줄 보낸다. 호스트가 없거나 화면이 아직이면 `false`. */
  write(line: string): boolean;
  /** `decline` 은 거절 단추의 글자. 없으면 VS Code 의 "취소". */
  confirm(question: string, detail: string, decline?: string): PromiseLike<boolean>;
  notify(level: "info" | "warning", message: string): void;
  /** 화면이 열려 있지 않아 적용을 미뤘다 — 여는 방법과 함께 알린다. */
  waiting(message: string): void;
  /** 보내는 일이 모두 끝났다. */
  idle?(): void;
  korean: boolean;
  replyTimeoutMs?: number;
}

/** 처리할 값 하나. `hash` 가 없으면 지운 것이다. */
interface Change {
  key: string;
  hash?: string;
}

interface InFlight {
  /** 끝나면 기록할 값. */
  settles: Change[];
  /** 호스트에 보낸 키. */
  keys: string[];
  content?: string;
  /** 업그레이드한 사용자의 값 — 프로그램과 다른 것만 묻는다. */
  existing?: boolean;
  unset?: boolean;
  stage: "preview" | "asking" | "saving";
  claim: string;
  /** 호스트가 답에 그대로 돌려준다 — 화면이 스스로 저장한 답과 가른다. */
  origin: string;
  timer?: ReturnType<typeof setTimeout>;
}

export class SettingsForwarder {
  private others: Map<string, string>;
  private readonly told = new Set<string>();
  /** 다시 보내지 않는 값(답이 없었거나 다른 창이 맡았다). 기록이 한 번 더 바뀌면 다시 본다. */
  private readonly skipped = new Set<string>();
  /** 미리 보기를 부탁한 내용. */
  private readonly previews = new Set<string>();
  private inFlight: InFlight | undefined;
  private saidWaiting = false;
  private saidElsewhere = false;
  private serial = 0;
  private readonly window = Math.random().toString(36).slice(2, 8);

  constructor(private readonly deps: ForwarderDeps) {
    this.others = workspaceValues(deps.keys, deps.inspect);
    // 기록이 없는데 값이 이미 있으면 업그레이드다. 묻기 전에 지운 키도 알 수 있게 지금의 값을 적어 둔다.
    if (!deps.store.read()) {
      const hashes = userHashes(deps.keys, deps.inspect);
      deps.store.write({ rev: 0, hashes, ...(Object.keys(hashes).length ? { ask: true } : {}) });
    }
  }

  /** 프로그램에 보내는 중인가 — 그동안 새 지시는 잠깐 잡아 둔다. */
  get busy(): boolean {
    return this.inFlight !== undefined;
  }

  /** 설정이 바뀐 뒤에 부른다. */
  sync(): void {
    const now = workspaceValues(this.deps.keys, this.deps.inspect);
    const changed = new Set(this.changes().map((change) => change.key));
    this.tellOnce(this.deps.keys.filter((key) => now.get(key) !== this.others.get(key) && !changed.has(key)),
      "작업 영역(폴더) 설정은 프로그램에 적용하지 않습니다. 사용자 설정에서 바꿔 주세요",
      "Workspace and folder settings are not applied to the program. Change the user setting instead");
    this.others = now;
    this.saidWaiting = false;
    this.flush(true);
  }

  /** 화면이 준비되면 부른다. `changedNow` 면 보낼 수 없을 때 알린다. */
  flush(changedNow = false): void {
    if (this.inFlight) return;
    const seen = this.deps.store.read();
    if (!seen || seen.ask) {
      this.askAboutExisting(changedNow);
      return;
    }
    const changes = this.changes();
    const unsupported = changes.filter((change) => !programKey(change.key));
    this.tellOnce(unsupported.filter((change) => change.hash).map((change) => change.key),
      "Connect Code 프로그램이 받지 않는 설정이라 적용하지 않았습니다",
      "Not applied: the Connect Code program does not take these settings");
    const removed = changes.filter((change) => programKey(change.key) && !change.hash);
    // 같은 이름으로 저장되는 다른 키에 값이 남아 있으면 그 값이 프로그램의 값이 된다. 지운 값과 같으면 보낼 것이 없다.
    const covered: Change[] = [];
    const replaced: Change[] = [];
    const takingOver = new Map<string, string>();
    for (const change of removed) {
      const other = this.deps.keys.find((key) =>
        key !== change.key && programKey(key) === programKey(change.key) && userValue(this.deps.inspect(key)) !== undefined);
      if (other === undefined) continue;
      const left = hash(userValue(this.deps.inspect(other)));
      if (left === seen.hashes[change.key]) covered.push(change);
      else {
        replaced.push(change);
        takingOver.set(other, left);
      }
    }
    // VS Code 는 기본값을 고르면 settings.json 에서 키를 지운다 — 화면이 보여 주는 그 값을 보낸다.
    const unmatched = removed.filter((change) => !covered.includes(change) && !replaced.includes(change));
    const restored = unmatched.filter((change) => restorable(change.key, this.deps.inspect(change.key)?.defaultValue));
    const empty = unmatched.filter((change) => !restored.includes(change));
    // 남은 것은 지운다. 목록·권한·MCP 서버는 지우는 것만으로 사라지거나 풀리면 안 되고, 최상위 값은 프로그램이 지우지 못한다.
    const manual = empty.filter((change) =>
      replacesEntries(change.key, this.deps.inspect(change.key)?.defaultValue) || !removable(programKey(change.key)!));
    if (manual.length) {
      this.deps.notify("warning", `${this.text(
        "값을 지운 설정은 프로그램에 그대로 남아 있습니다. Connect Code 설정 화면(⚙)에서 바꿔 주세요",
        "The program keeps the value of a removed setting. Change it in the Connect Code settings screen (⚙)")}: ${full(manual.map((change) => change.key))}`);
    }
    this.settle([...unsupported, ...covered, ...manual]);

    const values = changes.filter((change) => programKey(change.key) && (change.hash || restored.includes(change)));
    for (const [key, left] of takingOver) {
      if (!values.some((change) => change.key === key)) values.push({ key, hash: left });
    }
    if (values.length) {
      const content = this.content(values.map((change) => change.key));
      this.send([...values, ...replaced], { content }, { type: "desktop:importSettings", content }, changedNow);
      return;
    }
    const unset = empty.filter((change) => !manual.includes(change));
    if (unset.length) {
      const names = [...new Set(unset.map((change) => programKey(change.key)))];
      this.send(unset, { unset: true }, { type: "desktop:saveSettings", unset: names }, changedNow);
    }
  }

  /** 호스트가 끝났다 — 답을 못 받은 값은 다음 호스트에 다시 보낸다. */
  hostStopped(): void {
    if (this.inFlight) this.finish(false);
  }

  /** 호스트가 화면에 보내는 스크립트를 먼저 본다. `true` 면 화면에 넘기지 않는다. */
  intercept(js: string): boolean {
    const reply = parseSettingsReply(js);
    if (!reply) return false;
    const current = this.inFlight;
    if (reply.name === "confirmImport") {
      // 화면의 가져오기 창이 부른 미리 보기는 그대로 둔다.
      if (!this.previews.has(String(reply.value["raw"]))) return false;
      if (current?.stage === "preview" && reply.value["raw"] === current.content) void this.answerPreview(current, reply.value);
      return true;
    }
    // 우리 요청의 답을 화면에 넘기면 열려 있는 창이 닫히고 설정 화면이 "저장했습니다" 라고 말한다. 늦게 온 답도 같다.
    if (!String(reply.value["origin"]).startsWith(`vscode-${this.window}-`)) return false;
    if (!current || reply.value["origin"] !== current.origin) return true;
    const rejected = Array.isArray(reply.value["rejected"]) ? (reply.value["rejected"] as unknown[]).map(String) : [];
    this.report(current, rejected);
    return true;
  }

  private changes(): Change[] {
    const seen = this.deps.store.read();
    if (!seen) return [];
    const now = userHashes(this.deps.keys, this.deps.inspect);
    return this.deps.keys
      .filter((key) => now[key] !== seen.hashes[key])
      .map((key) => ({ key, hash: now[key] }))
      .filter((change) => !this.skipped.has(this.mark(change)));
  }

  private mark(change: Change): string {
    return `${this.deps.store.read()?.rev}:${change.key}=${change.hash}`;
  }

  private skip(changes: readonly Change[]): void {
    for (const change of changes) this.skipped.add(this.mark(change));
  }

  /** 보낼 값. 묻는 사이에 지운 목록 · 빈 기본값은 없는 것으로 본다 — 보내면 프로그램의 서버 · 프로필이 지워진다. */
  private valueOf(key: string): unknown {
    const found = this.deps.inspect(key);
    return userValue(found) ?? (restorable(key, found?.defaultValue) ? found?.defaultValue : undefined);
  }

  private content(keys: readonly string[]): string {
    return importContent(new Map(keys.map((key): [string, unknown] => [key, this.valueOf(key)]).filter(([, value]) => value !== undefined)));
  }

  private settle(changes: Change[]): void {
    const seen = this.deps.store.read();
    if (!changes.length && seen && !seen.ask) return;
    const hashes = { ...seen?.hashes };
    for (const change of changes) {
      if (change.hash) hashes[change.key] = change.hash;
      else delete hashes[change.key];
    }
    this.deps.store.write({ rev: (seen?.rev ?? 0) + 1, hashes });
  }

  private send(settles: Change[], what: { content?: string; unset?: boolean; existing?: boolean }, message: object, changedNow: boolean): void {
    const claim = what.existing ? "existing" : hash([this.deps.store.read()?.rev, settles.map((change) => [change.key, change.hash])]).slice(0, 32);
    if (!this.deps.claim(claim)) {
      // 다른 창이 맡았다. 버리지 않는다 — 그 창이 못 끝내면 다음 기회에 이 창이 잡는다.
      if (what.existing && !this.saidElsewhere) {
        this.saidElsewhere = true;
        this.deps.notify("info", this.text(
          "다른 VS Code 창에서 설정을 적용할지 묻고 있습니다. 그 창에서 답해 주세요",
          "Another VS Code window is asking about these settings. Answer it there"));
      }
      return;
    }
    const origin = `vscode-${this.window}-${++this.serial}`;
    if (!this.deps.write(JSON.stringify({ ...message, origin }))) {
      this.deps.release(claim);
      if (changedNow && !this.saidWaiting) {
        this.saidWaiting = true;
        this.deps.waiting(`${this.text("Connect Code 화면을 열면 적용합니다", "It is applied when the Connect Code view is open")}: ${full(settles.map((change) => change.key))}`);
      }
      return;
    }
    const keys = settles.map((change) => change.key).filter((key) => programKey(key));
    if (what.content) this.previews.add(what.content);
    this.inFlight = { ...what, settles, keys, claim, origin, stage: what.unset ? "saving" : "preview" };
    this.arm();
  }

  /** 업그레이드: 예전에 VS Code 에 정해 두고 적용된 적 없는 값. */
  private askAboutExisting(changedNow: boolean): void {
    const now = userHashes(this.deps.keys, this.deps.inspect);
    const settles = Object.keys(now).map((key) => ({ key, hash: now[key]! }));
    const keys = Object.keys(now).filter((key) => programKey(key));
    if (!keys.length) {
      this.tellOnce(Object.keys(now),
        "Connect Code 프로그램이 받지 않는 설정이라 적용하지 않았습니다",
        "Not applied: the Connect Code program does not take these settings");
      this.settle(settles);
      this.flush(changedNow); // 그 사이에 지운 값
      return;
    }
    if (settles.every((change) => this.skipped.has(this.mark(change)))) return;
    const content = this.content(keys);
    this.send(settles, { content, existing: true }, { type: "desktop:importSettings", content }, changedNow);
  }

  private async answerPreview(current: InFlight, preview: Record<string, unknown>): Promise<void> {
    clearTimeout(current.timer);
    const risks = riskLines(preview, this.deps.korean);
    if (current.existing) {
      const names = Array.isArray(preview["changedSettings"]) ? (preview["changedSettings"] as unknown[]).map(String) : [];
      const differing = current.keys.filter((key) => differs(key, names) && this.valueOf(key) !== undefined);
      this.tellOnce(current.settles.map((change) => change.key).filter((key) => !programKey(key)),
        "Connect Code 프로그램이 받지 않는 설정이라 적용하지 않았습니다",
        "Not applied: the Connect Code program does not take these settings");
      // 프로그램이 받지 않는 값은 "달라지는 설정" 에 없다 — 묻지 않고 넘어가는 까닭을 말한다.
      const unusable = (Array.isArray(preview["ignored"]) ? (preview["ignored"] as unknown[]) : []).map(String)
        .filter((line) => current.keys.some((key) => line.startsWith(`${programKey(key)}=`)));
      if (unusable.length) {
        this.deps.notify("warning", `${this.text("적용하지 못했습니다", "Could not apply")}: ${unusable.join(" / ")}`);
      }
      if (!differing.length) {
        this.finish(true);
        return;
      }
      current.keys = differing;
      current.content = this.content(differing);
      current.stage = "asking";
      const yes = await this.deps.confirm(
        this.text(
          "VS Code 에 설정해 둔 값이 Connect Code 에는 적용되어 있지 않습니다. 적용할까요?",
          "Some settings made in VS Code are not in effect in Connect Code. Apply them?"),
        [full(differing).replaceAll(", ", "\n"), ...risks].join("\n"),
        this.text("그대로 두기", "Keep as is"),
      );
      if (this.inFlight !== current) return;
      if (!yes) {
        this.deps.notify("info", `${this.text("Connect Code 의 값을 그대로 두었습니다. VS Code 에서 다시 바꾸면 적용합니다", "Kept the values in Connect Code. Change a setting in VS Code again to apply it")}: ${full(differing)}`);
        this.finish(true);
        return;
      }
    } else if (risks.length) {
      current.stage = "asking";
      const yes = await this.deps.confirm(
        this.text("이 VS Code 설정을 Connect Code 에 적용할까요?", "Apply this VS Code setting to Connect Code?"),
        risks.join("\n"),
      );
      if (this.inFlight !== current) return;
      if (!yes) {
        this.deps.notify("info", `${this.text("적용하지 않았습니다", "Not applied")}: ${full(current.keys)}`);
        this.finish(true);
        return;
      }
    }
    current.stage = "saving";
    const line = { type: "desktop:importSettings", content: current.content, confirm: true, origin: current.origin };
    if (!this.deps.write(JSON.stringify(line))) {
      this.hostStopped();
      return;
    }
    this.arm();
  }

  private report(current: InFlight, rejected: string[]): void {
    const refused = current.keys.filter((key) => rejected.some((line) => line.startsWith(`${programKey(key)}=`)));
    // 어느 키인지 알 수 없는 거절(파일 쓰기 실패 등)이면 적용했다고 말하지 않고, 다음에 다시 보낸다.
    const unknown = rejected.length > refused.length;
    const taken = unknown ? [] : current.keys.filter((key) => !refused.includes(key));
    if (rejected.length) {
      this.deps.notify("warning", `${this.text("적용하지 못했습니다", "Could not apply")}: ${rejected.join(" / ")}`);
    }
    if (taken.length) {
      const done = current.unset
        ? this.text("Connect Code 에서 이 설정을 지워 기본값으로 되돌렸습니다", "Removed from Connect Code, which now uses its default")
        : this.text("Connect Code 에 적용했습니다", "Applied to Connect Code");
      this.deps.notify("info", `${done}: ${full(taken)}`);
    }
    if (unknown) this.skip(current.settles);
    this.finish(!unknown);
  }

  private arm(): void {
    const current = this.inFlight!;
    current.timer = setTimeout(() => {
      if (this.inFlight !== current) return;
      this.deps.notify("warning", `${this.text(
        "설정을 적용했는지 확인하지 못했습니다. Connect Code 설정 화면(⚙)에서 확인해 주세요",
        "Could not confirm that the settings were applied. Check the Connect Code settings screen (⚙)")}: ${full(current.keys)}`);
      this.skip(current.settles);
      this.finish(false);
    }, this.deps.replyTimeoutMs ?? 20_000);
    current.timer.unref?.();
  }

  /** `settled` 면 기록한다. 아니면 표지를 놓아 다시 보낼 수 있게 한다. */
  private finish(settled: boolean): void {
    const current = this.inFlight!;
    clearTimeout(current.timer);
    this.inFlight = undefined;
    if (settled) this.settle(current.settles);
    else this.deps.release(current.claim);
    this.flush();
    if (!this.inFlight) this.deps.idle?.();
  }

  private tellOnce(keys: string[], ko: string, en: string): void {
    const fresh = keys.filter((key) => !this.told.has(key));
    for (const key of fresh) this.told.add(key);
    if (fresh.length) this.deps.notify("warning", `${this.text(ko, en)}: ${full(fresh)}`);
  }

  private text(ko: string, en: string): string {
    return this.deps.korean ? ko : en;
  }
}

/** 프로그램에 있는 항목을 통째로 바꾸는 값(목록 · 객체, 쓰는 서버를 고르는 프로필). */
function replacesEntries(key: string, defaultValue: unknown): boolean {
  return key === "activeProfileId" || (typeof defaultValue === "object" && defaultValue !== null);
}

/** 지운 키 대신 VS Code 화면의 기본값을 보낼 수 있는가. */
function restorable(key: string, value: unknown): boolean {
  if (replacesEntries(key, value)) return false;
  return typeof value === "boolean" || typeof value === "number" || (typeof value === "string" && value !== "");
}

/** 프로그램의 설정 파일에서 지울 수 있는 이름. */
function removable(name: string): boolean {
  return name.includes(".") && !name.startsWith("permissions.") && !name.startsWith("integrations.mcp.");
}

/** 미리 보기의 "달라지는 설정" 이름에 이 키가 들어 있는가. */
function differs(key: string, names: readonly string[]): boolean {
  const own = [programKey(key)!, ...(key === "permissions.defaultMode" ? ["permissionMode"] : [])];
  return own.some((name) => names.some((changed) => changed === name || changed.startsWith(`${name}.`) || name.startsWith(`${changed}.`)));
}

function full(keys: readonly string[]): string {
  return keys.map((key) => `connectCode.${key}`).join(", ");
}
