import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  EDITOR_SETTINGS,
  fileClaims,
  OTHER_PROGRAM_SETTINGS,
  programKey,
  riskLines,
  SettingsForwarder,
  type ForwarderDeps,
  type Inspected,
  type Seen,
} from "../src/desktopSettings.js";
import { Settings } from "../src/config/Settings.js";
import type { SettingsSource } from "../src/config/Settings.js";
import { rejectsWorkspaceSetting } from "../src/config/schema.js";
import { HeldLines, isStop, openGenerationSettingsScript, pickModeScript, postScript, RUN_MODES, startsRun } from "../src/desktopBridgeSupport.js";

// 49차 BUG-053 · BUG-120
const read = (file: string) => fs.readFileSync(path.resolve(process.cwd(), file), "utf8");
const properties: Record<string, { enum?: string[]; default?: unknown }> = Object.assign(
  {},
  ...JSON.parse(read("package.json")).contributes.configuration.map((section: { properties: object }) => section.properties),
);
const contributed = Object.keys(properties).map((key) => key.replace(/^connectCode\./, ""));

test("the settings the program edits are the ones forwarded", () => {
  const overlay = read("../../desktop/src/overlay.js");
  const active = overlay
    .split("\n")
    .map((line) => ({ key: /\{ cat: "[^"]+", key: "([^"]+)"/.exec(line)?.[1], inert: line.includes("inert: true") }))
    .filter((row) => row.key && !row.inert && contributed.includes(row.key))
    .map((row) => row.key!);
  assert.deepEqual([...EDITOR_SETTINGS].sort(), active.sort());
  for (const key of OTHER_PROGRAM_SETTINGS) {
    assert.ok(contributed.includes(key), `${key} is not contributed`);
    assert.ok(!EDITOR_SETTINGS.includes(key), `${key} is listed twice`);
  }
});

test("VS Code setting names map to the names the program saves", () => {
  const table: Array<[string, string | undefined]> = [
    ["mode", "mode"],
    ["language", "language"],
    ["profiles", "profiles"],
    ["generation.temperature", "generation.temperature"],
    ["permissions.defaultMode", "permissions.defaultMode"],
    ["brainPath", "secondBrain.path"],
    ["compatibility.claudeCompat.enabled", "integrations.claudeCompat.enabled"],
    ["compatibility.claudeCompat.loadSkills", "integrations.claudeCompat.loadSkills"],
    // 프로그램이 받지 않는 것: 읽지 않는 키, 호스트가 저장하지 않는 그룹.
    ["undo.maxCheckpoints", undefined],
    ["completionVerification.command", undefined],
    ["compatibility.claudeCompat.loadAgents", undefined],
    ["optional.telegram.enabled", undefined],
    ["logging.execution.level", undefined],
    ["ambiguityGate.enabled", undefined],
  ];
  for (const [vscodeName, programName] of table) {
    assert.ok(contributed.includes(vscodeName), vscodeName);
    assert.equal(programKey(vscodeName), programName, vscodeName);
  }
  // 호스트의 가져오기가 받는 최상위 이름만 보낸다(그 밖은 말없이 버려진다).
  const main = read("../../desktop/src/main.rs");
  const sections = /const ALLOWED_SECTIONS: &\[&str\] = &\[([\s\S]*?)\];/.exec(main)![1]!;
  const saved = new Set([...sections.matchAll(/"([A-Za-z]+)"/g)].map((match) => match[1]!));
  for (const top of ["engine", "baseUrl", "model", "permissionMode", "mode", "language", "outputLanguage", "requestTimeout", "maxContextFiles"]) saved.add(top);
  for (const key of contributed) {
    const name = programKey(key);
    if (name) assert.ok(saved.has(name.split(".")[0]!), `${key} -> ${name} would be dropped by the host`);
  }
});

test("every setting description says what happens on Windows", () => {
  for (const [file, saved, ignored] of [
    ["package.nls.ko.json", "여기서 바꾸면 그 값을 저장합니다.)", "**Windows에서는 적용되지 않습니다.**"],
    ["package.nls.json", "a change here is saved to them.)", "**Not applied on Windows.**"],
  ] as const) {
    const nls = JSON.parse(read(file)) as Record<string, string>;
    for (const key of contributed) {
      const name = (properties[`connectCode.${key}`] as { markdownDescription: string }).markdownDescription.replaceAll("%", "");
      assert.ok(nls[name]!.endsWith(programKey(key) ? saved : ignored), `${file}: ${key}`);
    }
  }
});

/** 창끼리 함께 쓰는 것: VS Code 설정 · `globalState` 기록 · 표지. */
function machine(user: Record<string, unknown> = {}, seen?: Seen) {
  const values = new Map<string, Inspected>(
    contributed.map((key) => [key, { defaultValue: properties[`connectCode.${key}`]!.default, globalValue: user[key] }]),
  );
  const claims = new Set<string>();
  const state: { seen: Seen | undefined } = { seen };
  const set = (key: string, patch: Inspected) => values.set(key, { ...values.get(key), ...patch });
  return { values, claims, state, set };
}

/** VS Code 창 하나와 그 호스트를 흉내 낸다. */
function harness(user: Record<string, unknown> = {}, options: { open?: boolean; answer?: boolean; on?: ReturnType<typeof machine> } = {}) {
  // 기록이 있는 상태에서 시작한다 — 기록이 없는 경우는 `on: machine(값)` 으로 만든다.
  const shared = options.on ?? machine(user, recorded(user));
  const state = { open: options.open ?? true, answer: options.answer ?? true, idle: 0 };
  type Sent = { type: string; content?: string; confirm?: boolean; unset?: string[]; origin: string };
  const sent: Sent[] = [];
  const said: string[] = [];
  const asked: Array<{ question: string; detail: string; decline?: string }> = [];
  const deps: ForwarderDeps = {
    keys: contributed,
    inspect: (key) => shared.values.get(key),
    store: { read: () => shared.state.seen, write: (seen) => { shared.state.seen = structuredClone(seen); } },
    claim: (id) => !shared.claims.has(id) && Boolean(shared.claims.add(id)),
    release: (id) => void shared.claims.delete(id),
    write: (line) => {
      if (!state.open) return false;
      sent.push(JSON.parse(line) as Sent);
      return true;
    },
    confirm: async (question, detail, decline) => {
      asked.push({ question, detail, decline });
      return state.answer;
    },
    notify: (level, message) => said.push(`${level}: ${message}`),
    waiting: (message) => said.push(`waiting: ${message}`),
    idle: () => void state.idle++,
    korean: true,
    replyTimeoutMs: 60,
  };
  const forwarder = new SettingsForwarder(deps);
  const reply = (name: string, value: unknown) =>
    forwarder.intercept(`window.__connectDesktop && window.__connectDesktop.${name}(JSON.parse(${JSON.stringify(JSON.stringify(value))}))`);
  const settings = (at: number) => (JSON.parse(sent.at(at)!.content!) as { settings: Record<string, unknown> }).settings;
  const preview = (changes: Record<string, unknown> = {}) => reply("confirmImport", { raw: sent.at(-1)!.content, ...changes });
  const saved = (applied: string[], rejected: string[] = []) => reply("settingsSaved", { applied, rejected, origin: sent.at(-1)!.origin });
  const tick = () => new Promise((resolve) => setTimeout(resolve, 5));
  return { forwarder, set: shared.set, shared, sent, said, asked, reply, preview, saved, settings, tick, state };
}

/** `user` 의 값을 이미 처리한 기록. */
function recorded(user: Record<string, unknown>): Seen {
  const seen: Seen = { rev: 0, hashes: {} };
  for (const [key, value] of Object.entries(user)) seen.hashes[key] = createHash("sha256").update(JSON.stringify(value)).digest("hex");
  return seen;
}

test("values already handled are not sent again, and only the changed ones are sent", async () => {
  const h = harness({ mode: "edit", "generation.temperature": 0.9 });
  h.forwarder.flush();
  h.forwarder.sync();
  assert.equal(h.sent.length, 0, "the program's settings must not be overwritten at start");
  h.set("generation.temperature", { globalValue: 0.2 });
  h.forwarder.sync();
  assert.deepEqual(h.settings(0), { "generation.temperature": 0.2 });
  assert.equal(h.forwarder.busy, true);
  assert.equal(h.preview({ modeChange: null }), true, "the preview is ours and does not reach the page");
  await h.tick();
  assert.equal(h.asked.length, 0);
  assert.equal(h.sent[1]!.confirm, true);
  assert.equal(h.saved(["generation"]), true, "the page would close its open dialog on this reply");
  assert.equal(h.forwarder.busy, false);
  assert.equal(h.state.idle, 1);
  assert.match(h.said.join("\n"), /info: Connect Code 에 적용했습니다: connectCode\.generation\.temperature/);
  h.forwarder.flush();
  assert.equal(h.sent.length, 2);
  assert.ok(!JSON.stringify(h.shared.state.seen).includes("0.2"), "only hashes are stored");
});

test("the page keeps the replies to its own saves, and never gets ours", async () => {
  const h = harness();
  h.set("mode", { globalValue: "edit" });
  h.forwarder.sync();
  assert.equal(h.reply("settingsSaved", { applied: ["mode"], rejected: [], origin: null }), false, "the page's own save");
  assert.equal(h.reply("confirmImport", { raw: "{}" }), false, "the page's own import");
  await new Promise((resolve) => setTimeout(resolve, 120));
  // 늦게 온 답도 화면에 넘기지 않는다.
  assert.equal(h.saved(["mode"]), true);
  assert.equal(h.preview(), true);
});

test("a change made before the extension started is sent when the view opens", () => {
  const on = machine({ mode: "plan" }, recorded({ mode: "run" }));
  const h = harness({}, { on, open: false });
  assert.equal(h.sent.length + h.said.length, 0, "nothing happens at activation");
  h.state.open = true;
  h.forwarder.flush();
  assert.deepEqual(h.settings(0), { mode: "plan" });
  const manifest = JSON.parse(read("package.json")) as { activationEvents: string[] };
  assert.deepEqual(manifest.activationEvents, ["onStartupFinished"], "the change is not noticed until the view opens otherwise");
});

test("values set before this version are asked about once, naming only what differs", async () => {
  for (const answer of [true, false]) {
    const on = machine({ mode: "plan", "generation.temperature": 0.7 });
    const h = harness({}, { on, answer });
    assert.equal(h.sent.length, 0);
    h.forwarder.flush();
    assert.equal(h.sent[0]!.confirm, undefined, "a preview first: nothing is applied silently");
    h.preview({ changedSettings: ["mode"], modeChange: { from: "run", to: "plan" } });
    await h.tick();
    assert.equal(h.asked.length, 1);
    assert.equal(h.asked[0]!.decline, "그대로 두기");
    assert.match(h.asked[0]!.detail, /connectCode\.mode/);
    assert.doesNotMatch(h.asked[0]!.detail, /temperature/);
    if (answer) {
      assert.deepEqual(h.settings(1), { mode: "plan" });
      h.saved(["mode"]);
    } else {
      assert.equal(h.sent.length, 1);
      assert.match(h.said.join("\n"), /그대로 두었습니다/);
    }
    // 다음에 켜도 다시 묻지 않는다.
    const again = harness({}, { on });
    again.forwarder.flush();
    assert.equal(again.sent.length, 0);
  }
});

test("values the program already has are recorded without a question", async () => {
  const on = machine({ mode: "run" });
  const h = harness({}, { on });
  h.forwarder.flush();
  h.preview({ changedSettings: [] });
  await h.tick();
  assert.equal(h.asked.length + h.said.length, 0);
  assert.ok(on.state.seen!.hashes["mode"]);
});

test("an earlier value the program cannot take is named, not dropped silently", async () => {
  const on = machine({ mode: "plan", "multiEdit.maxAgents": 32 });
  const h = harness({}, { on });
  h.forwarder.flush();
  h.preview({ changedSettings: ["mode"], ignored: ["multiEdit.maxAgents=32 (16 이하여야 합니다)", "other=1 (x)"] });
  await h.tick();
  assert.equal(h.asked.length, 1);
  const told = h.said.filter((line) => /적용하지 못했습니다/.test(line));
  assert.equal(told.length, 1, h.said.join("\n"));
  assert.match(told[0]!, /multiEdit\.maxAgents=32/);
  assert.doesNotMatch(told[0]!, /other=1/);
});

test("two windows ask and send a change only once", async () => {
  const on = machine({}, { rev: 0, hashes: {} });
  const first = harness({}, { on });
  const second = harness({}, { on });
  on.set("mode", { globalValue: "auto" });
  first.forwarder.sync();
  second.forwarder.sync();
  assert.equal(first.sent.length, 1);
  assert.equal(second.sent.length, 0);
  first.preview({ modeChange: { from: "run", to: "auto" } });
  await first.tick();
  first.saved(["mode"]);
  second.forwarder.flush();
  assert.equal(second.sent.length, 0);
  // 되돌리고 다시 바꿔도 한 번씩 보낸다.
  for (const value of ["plan", "auto"]) {
    on.set("mode", { globalValue: value });
    second.forwarder.sync();
    assert.deepEqual(second.settings(-1), { mode: value });
    second.preview();
    await second.tick();
    second.saved(["mode"]);
  }
});

test("the claim of one window keeps the others out until it is released or old", () => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "cc-claims-"));
  const claims = fileClaims(folder);
  assert.equal(claims.claim("a"), true);
  assert.equal(fileClaims(folder).claim("a"), false);
  claims.release("a");
  assert.equal(claims.claim("a"), true);
  const past = new Date(Date.now() - 700_000);
  fs.utimesSync(path.join(folder, "claim-a"), past, past);
  assert.equal(fileClaims(folder).claim("a"), true);
  // 죽은 VS Code 가 남긴 표지는 10분을 기다리지 않는다.
  fs.writeFileSync(path.join(folder, "claim-b"), String((spawnSync(process.execPath, ["-e", ""]) as { pid?: number }).pid));
  assert.equal(fileClaims(folder).claim("b"), true);
  assert.equal(fileClaims(folder).claim("b"), false, "a live owner keeps it");
  fs.rmSync(folder, { recursive: true, force: true });
});

test("another window holding the upgrade question is said once, and the values are not given up", () => {
  const on = machine({ mode: "plan" });
  on.claims.add("existing");
  const h = harness({}, { on });
  h.forwarder.flush();
  h.forwarder.flush();
  assert.equal(h.sent.length, 0);
  assert.equal(h.said.length, 1, h.said.join("\n"));
  assert.match(h.said[0]!, /다른 VS Code 창/);
  on.claims.delete("existing");
  h.forwarder.flush();
  assert.equal(h.sent.length, 1);
});

test("a risky change is asked first and a refusal saves nothing", async () => {
  const h = harness({}, { answer: false });
  h.set("mode", { globalValue: "auto" });
  h.forwarder.sync();
  h.preview({ modeChange: { from: "run", to: "auto" } });
  await h.tick();
  assert.deepEqual(h.asked.map((entry) => entry.detail), ["실행 모드: run → auto"]);
  assert.equal(h.sent.length, 1);
  assert.match(h.said.join("\n"), /적용하지 않았습니다: connectCode\.mode/);
  h.forwarder.flush();
  assert.equal(h.sent.length, 1, "the refusal is remembered");
});

test("a value the program refuses is reported with its reason", async () => {
  const h = harness();
  h.set("requestTimeout", { globalValue: -1 });
  h.set("mode", { globalValue: "plan" });
  h.forwarder.sync();
  h.preview();
  await h.tick();
  h.saved(["mode"], ["requestTimeout=-1 (1 이상)"]);
  assert.match(h.said.join("\n"), /warning: 적용하지 못했습니다: requestTimeout=-1/);
  assert.match(h.said.join("\n"), /info: Connect Code 에 적용했습니다: connectCode\.mode$/m);
  h.forwarder.flush();
  assert.equal(h.sent.length, 2, "the refused value is not sent again");
});

test("unsupported and workspace settings are named once and never sent", () => {
  const h = harness();
  h.set("undo.maxCheckpoints", { globalValue: 3 });
  h.set("mode", { workspaceValue: "auto" });
  h.forwarder.sync();
  h.set("undo.maxCheckpoints", { globalValue: 4 });
  h.set("mode", { workspaceValue: "plan" });
  h.forwarder.sync();
  assert.equal(h.sent.length, 0);
  assert.equal(h.said.length, 2, h.said.join("\n"));
  assert.match(h.said.join("\n"), /받지 않는 설정.*connectCode\.undo\.maxCheckpoints/);
  assert.match(h.said.join("\n"), /작업 영역.*connectCode\.mode/);
});

test("a change made while the view is closed is applied when it opens", () => {
  const h = harness({}, { open: false });
  h.set("mode", { globalValue: "edit" });
  h.forwarder.sync();
  assert.match(h.said.join("\n"), /waiting: Connect Code 화면을 열면 적용합니다: connectCode\.mode/);
  h.state.open = true;
  h.forwarder.flush();
  assert.deepEqual(h.settings(0), { mode: "edit" });
});

test("a host that stops before answering gets the value again, and silence is reported", async () => {
  const h = harness();
  h.set("mode", { globalValue: "edit" });
  h.state.open = true;
  h.forwarder.sync();
  h.state.open = false;
  h.forwarder.hostStopped();
  h.state.open = true;
  h.forwarder.flush();
  assert.deepEqual(h.settings(1), { mode: "edit" });
  await new Promise((resolve) => setTimeout(resolve, 120));
  assert.match(h.said.join("\n"), /확인하지 못했습니다/);
  assert.equal(h.sent.length, 2, "no retry loop");
  assert.equal(h.shared.claims.size, 0);
});

test("choosing VS Code's default deletes the key, and that default is sent like any change", async () => {
  const h = harness({
    mode: "auto", "permissions.defaultMode": "dangerFullAccess", "secondBrain.enabled": true,
    "secondBrain.path": "D:/notes", "contextWindow.compaction.timeoutMs": 90000,
  });
  for (const key of ["mode", "permissions.defaultMode", "secondBrain.enabled", "secondBrain.path", "contextWindow.compaction.timeoutMs"]) {
    h.set(key, { globalValue: undefined });
  }
  h.forwarder.sync();
  assert.deepEqual(h.settings(0), {
    mode: "run",
    "permissions.defaultMode": "workspaceWrite",
    "secondBrain.enabled": false,
    "contextWindow.compaction.timeoutMs": 120000,
  });
  h.preview({ modeChange: { from: "auto", to: "run" } });
  await h.tick();
  assert.equal(h.asked.length, 1, "the same question as for any other change");
  h.saved(["mode"]);
  // 보여 줄 기본값이 없는 것만 지운다.
  assert.equal(h.sent.at(-1)!.type, "desktop:saveSettings");
  assert.deepEqual(h.sent.at(-1)!.unset, ["secondBrain.path"]);
  h.saved(["secondBrain"]);
  assert.match(h.said.join("\n"), /지워 기본값으로 되돌렸습니다: connectCode\.secondBrain\.path/);
  const count = h.sent.length;
  h.forwarder.flush();
  assert.equal(h.sent.length, count);
});

test("keys the user never set stay untouched", () => {
  const h = harness();
  h.forwarder.flush();
  h.forwarder.sync();
  assert.equal(h.sent.length, 0);
  assert.equal(h.said.length, 0);
});

test("a value deleted before the upgrade question was asked is sent too", () => {
  const on = machine({ "secondBrain.enabled": true });
  const h = harness({}, { on, open: false });
  h.set("secondBrain.enabled", { globalValue: undefined });
  h.forwarder.sync();
  h.state.open = true;
  h.forwarder.flush();
  assert.deepEqual(h.settings(0), { "secondBrain.enabled": false });
});

test("a list deleted while the upgrade question is prepared is not sent as an empty list", async () => {
  const h = harness({}, { on: machine({ profiles: [{ id: "a" }], mode: "plan" }) });
  h.forwarder.flush();
  h.set("profiles", { globalValue: undefined });
  h.preview({ changedSettings: ["mode", "profiles"] });
  await h.tick();
  assert.doesNotMatch(h.asked[0]!.detail, /profiles/);
  assert.deepEqual(h.settings(1), { mode: "plan" });
});

// 목록의 기본값을 보내면 프로그램의 목록이 통째로 바뀐다.
test("deleting every setting sends its default, removes it, or leaves it to the settings screen", async () => {
  const supported = contributed.filter((key) => programKey(key));
  const h = harness({}, { on: machine({}, recorded(Object.fromEntries(supported.map((key) => [key, "earlier"])))) });
  h.forwarder.flush();
  const named = h.said[0]!.split(": ").at(-1)!.split(", ").map((name) => name.replace("connectCode.", ""));
  assert.deepEqual(named.sort(), ["activeProfileId", "integrations.mcp.servers", "integrations.plugins.paths", "profiles", "skills.paths"]);
  const sent = h.settings(0);
  const defaults: Record<string, unknown> = {};
  const removed: string[] = [];
  for (const key of supported) {
    if (named.includes(key)) continue;
    const value = properties[`connectCode.${key}`]!.default;
    if (value === null || value === "" || value === undefined) removed.push(programKey(key)!);
    else defaults[programKey(key)!] = value;
  }
  assert.deepEqual(sent, defaults);
  assert.ok(Object.values(sent).every((value) => typeof value !== "object"), "no list replaces the program's");
  assert.deepEqual([...new Set(removed)].sort(), [
    "contextWindow.maxTokens", "generation.maxOutputTokens", "generation.topK", "generation.topP",
    "hooks.contextInjection.maxCharsPerFile", "hooks.thinkMode.highBudget", "hooks.thinkMode.mediumBudget",
    "hooks.thinkMode.minimalBudget", "secondBrain.path",
  ]);
  h.preview();
  await h.tick();
  h.saved(Object.keys(sent));
  assert.equal(h.sent.at(-1)!.type, "desktop:saveSettings");
  assert.deepEqual(h.sent.at(-1)!.unset, [...new Set(removed)]);
});

test("an emptied number is removed from the program like a deleted one", () => {
  const h = harness({ "generation.topP": 0.5 });
  h.set("generation.topP", { globalValue: null });
  h.forwarder.sync();
  assert.deepEqual(h.sent[0]!.unset, ["generation.topP"]);
});

test("of two names for one value, the one that is left is sent when they differed", () => {
  for (const [deleted, left] of [["brainPath", "secondBrain.path"], ["secondBrain.path", "brainPath"]] as const) {
    const h = harness({ brainPath: "D:/a", "secondBrain.path": "D:/b" });
    h.set(deleted, { globalValue: undefined });
    h.forwarder.sync();
    assert.deepEqual(h.settings(0), { "secondBrain.path": left === "brainPath" ? "D:/a" : "D:/b" }, deleted);
    h.preview();
    assert.equal(h.said.length, 0, h.said.join("\n"));
  }
  const same = harness({ brainPath: "D:/a", "secondBrain.path": "D:/a" });
  same.set("brainPath", { globalValue: undefined });
  same.forwarder.sync();
  assert.equal(same.sent.length + same.said.length, 0);
  assert.equal(same.shared.state.seen!.hashes["brainPath"], undefined);
});

test("one unreadable claim does not stop this window from claiming", () => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "cc-claims-"));
  fs.mkdirSync(path.join(folder, "claim-broken"));
  assert.equal(fileClaims(folder).claim("a"), true);
  assert.equal(fileClaims(folder).claim("a"), false);
  fs.rmSync(folder, { recursive: true, force: true });
});

// 데스크톱 호스트가 없는 경로(Mac · Linux)는 화면에 "설정 안 함" 으로 보이는 키도 종전 값으로 동작한다.
test("the extension without the desktop host keeps its install values", () => {
  const load = (user: Record<string, unknown> = {}) => Settings.loadInstallation({
    get: (key: string) => (key in user ? user[key] : properties[`connectCode.${key}`]?.default),
    inspect: (key: string) => ({ globalValue: user[key] }),
  } as unknown as SettingsSource);
  const fresh = load();
  assert.deepEqual(fresh.profiles.map((profile) => profile.model), ["qwen_3.8"]);
  assert.equal(fresh.activeProfileId, "default-openai-compatible");
  assert.deepEqual(fresh.integrations.mcp.servers.map((server) => server.id), ["playwright", "filesystem", "comfyui-image", "excel", "ppt"]);
  assert.equal(fresh.generation.topK, 20);
  assert.equal(fresh.generation.maxOutputTokens, 65536);
  assert.equal(fresh.hooks.contextInjection.maxCharsPerFile, 20000);
  assert.equal(fresh.hooks.thinkMode.highBudget, 32768);
  assert.equal(load({ "generation.topK": null }).generation.topK, 20);

  const own = load({ profiles: [{ id: "mine", label: "m", engine: "openai-compat", baseUrl: "http://127.0.0.1:1/v1", model: "m" }], "integrations.mcp.servers": [], "generation.topK": 7 });
  assert.deepEqual(own.profiles.map((profile) => profile.id), ["mine"]);
  assert.deepEqual(own.integrations.mcp.servers, []);
  assert.equal(own.generation.topK, 7);
  // 새 설치에서 저장소는 설치 프로필을 고를 수 있다.
  assert.equal(rejectsWorkspaceSetting("activeProfileId", "default-openai-compatible", () => undefined), false);
});

test("only the messages that start a run or change its turn are held back", () => {
  for (const [line, held] of [
    ['{"type":"prompt","value":"hi"}', true],
    ['{"type":"queuePrompt","value":"next"}', true],
    ['{"type":"desktop:runQueuedNow","promptId":"p2"}', true],
    ['{"type":"continueRun"}', true],
    ['{"type":"continuationResume","value":"go on"}', true],
    // 호스트가 지시를 화면에 되돌려 보낼 뿐이다 — 그 지시가 `prompt` 로 올 때 잡는다.
    ['{"type":"regenerate","regenerationId":"r1"}', false],
    ['{"type":"prompt","value":"/cancel"}', false],
    ['{"type":"queuePrompt","value":"stopomc"}', false],
    ['{"type":"ready"}', false],
    ['{"type":"desktop:saveSettings"}', false],
    ["not json", false],
  ] as const) assert.equal(startsRun(line), held, line);
  assert.equal(isStop('{"type":"stopGeneration"}'), true);
  assert.equal(isStop('{"type":"queuePrompt","value":" /Cancel "}'), true);
  assert.equal(isStop('{"type":"queuePrompt","value":"/cancel the order"}'), false);
});

/** 스크립트가 화면에 보내는 메시지. */
function pageMessage(script: string): Record<string, unknown> {
  let got = "";
  new Function("window", script)({ __onMessage: (raw: string) => (got = raw) });
  return JSON.parse(got) as Record<string, unknown>;
}

test("held lines keep their order, and Stop returns them to the input box", () => {
  const held = new HeldLines();
  const lines = [
    '{"type":"prompt","value":"first","promptId":"p1"}',
    '{"type":"queuePrompt","value":"second","promptId":"p2","files":[{"name":"a.png"}]}',
    '{"type":"desktop:runQueuedNow","promptId":"p2"}',
  ];
  for (const line of lines) held.hold(line);
  assert.deepEqual(held.take(), lines);
  assert.equal(held.drop(true), undefined, "nothing left");

  for (const line of lines) held.hold(line);
  const restored = pageMessage(held.drop(true)!);
  assert.equal(restored["type"], "focusInput");
  assert.equal(restored["restoreText"], "first\n\nsecond");
  assert.deepEqual(restored["restoredPromptIds"], ["p1", "p2"]);
  assert.match(String(restored["notice"]), /2개를 입력칸으로 되돌렸습니다.*다시 붙여 주세요: a\.png/);
  assert.deepEqual(held.take(), []);
});

test("cancelling a held line never sends it", () => {
  const held = new HeldLines();
  held.hold('{"type":"prompt","value":"first","promptId":"p1"}');
  held.hold('{"type":"queuePrompt","value":"second","promptId":"p2"}');
  held.hold('{"type":"desktop:runQueuedNow","promptId":"p2"}');
  const one = held.cancel('{"type":"desktop:cancelQueuedPrompt","promptId":"p2"}', true);
  assert.equal(one.forward, false, "the host does not know this line");
  assert.match(one.script!, /removeQueuedBubbles\(\{"promptIds":\["p2"\]\}\)/);
  held.hold('{"type":"queuePrompt","value":"third","promptId":"p3"}');
  const all = held.cancel('{"type":"desktop:cancelQueuedPrompt","all":true}', true);
  assert.equal(all.forward, true, "the host has its own queue");
  assert.match(all.script!, /"p3"/);
  assert.deepEqual(held.take(), ['{"type":"prompt","value":"first","promptId":"p1"}'], "the first instruction is not a queued one");
  assert.deepEqual(held.cancel('{"type":"desktop:cancelQueuedPrompt","promptId":"host"}', true), { forward: true, script: undefined });
  assert.deepEqual(held.cancel('{"type":"ready"}', true), { forward: true });
});

test("the defaults VS Code shows are the program's", () => {
  const overlay = read("../../desktop/src/overlay.js").split("\n");
  const onScreen = (key: string): unknown => {
    const line = overlay.find((row) => row.includes("cat:") && row.includes(`key: "${key}",`));
    const def = line && /def: (\[\]|"[^"]*"|[^,}\s]+)/.exec(line)?.[1];
    return def ? JSON.parse(def) : undefined;
  };
  // 설정 화면에 없는 항목은 엔진의 코드에서 확인한다.
  const engine: Record<string, [unknown, string, string]> = {
    "contextWindow.compaction.timeoutMs": [120000, "agent.rs", 'raw_u64("contextWindow.compaction.timeoutMs", 120_000)'],
    "hooks.contextInjection.enabled": [true, "agent.rs", 'raw_bool("hooks.contextInjection.enabled", true)'],
    "compatibility.claudeCompat.enabled": [true, "claude_compat.rs", '"/integrations/claudeCompat/enabled").and_then(Value::as_bool) == Some(false)'],
  };
  for (const [value, file, code] of Object.values(engine)) assert.ok(read(`../../engine/src/${file}`).includes(code), `${file}: ${String(value)}`);
  // 켜 두면 Mac · Linux 의 엔진이 작업 폴더의 것을 읽어 들이고, 기본을 켬으로 보이면 화면에서 켤 수가 없어 꺼 둔 채 설명한다.
  const stated = ["hooks.contextInjection.enabled", "compatibility.claudeCompat.enabled"];
  for (const key of contributed.filter(programKey)) {
    const property = properties[`connectCode.${key}`] as { type?: unknown; default?: unknown; markdownDescription: string };
    const program = key in engine ? engine[key]![0] : onScreen(key);
    if (program === undefined || property.default === undefined) continue;
    if (stated.includes(key)) {
      const name = property.markdownDescription.replaceAll("%", "");
      assert.ok((JSON.parse(read("package.nls.ko.json")) as Record<string, string>)[name]!.includes(`기본값은 \`${String(program)}\``), key);
      assert.ok((JSON.parse(read("package.nls.json")) as Record<string, string>)[name]!.includes(`default of \`${String(program)}\``), key);
    } else if (program === "" && Array.isArray(property.type)) {
      assert.equal(property.default, null, `${key} is not set in the program`);
    } else {
      assert.deepEqual(property.default, program, key);
    }
  }
});

test("the risky changes are the ones the import screen highlights", () => {
  assert.deepEqual(riskLines({ profileChanges: [{ name: "new", from: null, to: "x" }] }, false), []);
  assert.deepEqual(
    riskLines({ serverChange: { from: "http://a", to: "http://b" }, mcpRemoved: ["playwright"], profilesRemoved: ["old"] }, false),
    ["Model server address: http://a → http://b", "Server profiles removed: old", "MCP servers removed: playwright"],
  );
});

// 호스트가 실제로 받는 메시지 이름과 화면의 요소 — 바뀌면 명령이 말없이 아무것도 하지 않는다.
test("the commands open their target in the desktop page", () => {
  const main = read("../../desktop/src/main.rs");
  for (const type of ["openSettings", "exportSettings", "importSettings", "selectSecondBrainFolder", "desktop:importSettings"]) {
    assert.ok(main.includes(`"${type}" =>`), type);
  }
  assert.ok(read("../../desktop/src/overlay.js").includes('"connect-vsc-nav"'));
  // 호스트가 요청의 표지를 돌려주지 않으면 우리 답이 화면으로 가서 열린 창이 닫힌다.
  assert.ok(main.includes('"rejected": rejected, "origin": origin }'));
  assert.equal(main.split('&applied, &rejected, &m["origin"]').length, 3);
  const page = read("../../webview/index.html");
  assert.deepEqual(RUN_MODES.map((mode) => mode.value), properties["connectCode.mode"]!.enum);
  for (const mode of RUN_MODES) assert.ok(page.includes(`<option value="${mode.value}"`), mode.value);
  const sent: string[] = [];
  new Function("window", postScript("exportSettings"))({ ipc: { postMessage: (text: string) => sent.push(text) } });
  assert.deepEqual(sent, ['{"type":"exportSettings"}']);
  const select = { value: "", events: [] as string[], dispatchEvent(event: { type: string }) { this.events.push(event.type); }, focus: () => undefined };
  new Function("document", "Event", pickModeScript("plan"))(
    { getElementById: (id: string) => (id === "modeSelect" ? select : null) },
    class { constructor(readonly type: string) {} },
  );
  assert.deepEqual([select.value, select.events], ["plan", ["change"]]);
  let clicked = "";
  const nav = ["일반 · 연결 · 프로필", "생성 · AI · 캐시"].map((label) => ({ textContent: `${label}3`, click: () => { clicked = label; } }));
  new Function("window", "document", openGenerationSettingsScript())(
    { ipc: { postMessage: (text: string) => sent.push(text) } },
    { querySelectorAll: () => nav },
  );
  assert.equal(clicked, "생성 · AI · 캐시");
});
