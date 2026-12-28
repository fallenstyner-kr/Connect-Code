// 49차 BUG-081·085: 대화 화면(`webview/main.js`)의 순수 함수를 그대로 잘라 불러 본다.
const fs = require("fs");
const assert = require("assert");

const [, , mainPath, koPath, enginePath] = process.argv;
const src = fs.readFileSync(mainPath, "utf8").replace(/\r\n/g, "\n");
const ko = JSON.parse(fs.readFileSync(koPath, "utf8"));
const engine = fs.readFileSync(enginePath, "utf8");

function cut(name) {
  const start = src.indexOf(`  function ${name}(`);
  assert(start >= 0, `main.js 에 ${name} 이 없습니다`);
  return src.slice(start, src.indexOf("\n  }\n", start) + 4);
}

const tt = (key, fallback) => ko[key] || fallback;
const names = ["attachmentLine", "restoredPromptText", "replaceGoalMarker", "continuationReason"];
const load = new Function("tt", "t", "providerStopReason", "lastProviderFailure", "outputSequenceEl",
  `${names.map(cut).join("\n")}\nreturn { ${names.join(", ")} };`);
const view = load(tt, (key) => ko[key] || key, () => ko["continue.providerStreamError"], null, null);

// 첨부가 든 지시는 다시 열었을 때에도 이름만 보인다.
const file = (name, body) => `### ${name} (text/plain)\n\n\`\`\`\n${body}\n\`\`\``;
assert.strictEqual(view.restoredPromptText(`이 파일 봐 줘\n\n${file("a.txt", "첫 줄\n둘째 줄")}`), "이 파일 봐 줘\n📎 a.txt");
assert.strictEqual(view.restoredPromptText(`${file("a.txt", "x")}\n\n[Attachment: C:\\work\\.tmp\\b.png]`), "📎 a.txt, b.png");
assert.strictEqual(view.restoredPromptText("Please inspect these files.\n\n[Attachment: /tmp/b.pdf]"), "📎 b.pdf");
// 첨부한 마크다운 속의 코드 펜스 · 제목에서 첨부가 끝나지 않는다.
const readme = "# Title\n\n```sh\nnpm i\n```\n\n### Usage\n\nrun it\n\n```\nx\n```\n\n[Attachment: C:\\old.png]\nmore";
assert.strictEqual(view.restoredPromptText(`요약해 줘\n\n${file("README.md", readme)}`), "요약해 줘\n📎 README.md");
assert.strictEqual(view.restoredPromptText(`x\n\n${file("README.md", readme)}\n\n[Attachment: C:\\d\\s.png]`), "x\n📎 README.md, s.png");
// 원문에 첨부 머리와 똑같은 줄이 있으면 이름이 하나 더 보일 뿐, 원문은 보이지 않는다.
assert.strictEqual(view.restoredPromptText(file("a.md", `앞\n\`\`\`\n\n${file("b.json", "{}")}\n\n뒤`)), "📎 a.md, b.json");
// 1MB 첨부(펜스 · 제목이 가득해도)도 곧바로 끝난다.
const big = "```\n\n### h\n\n".repeat(80000);
const from = process.hrtime.bigint();
assert.strictEqual(view.restoredPromptText(`x\n\n${file("big.md", big)}`), "x\n📎 big.md");
assert(Number(process.hrtime.bigint() - from) / 1e6 < 2000, "첨부 읽기가 글 길이에 비례하지 않습니다");
// 사용자가 친 글은 손대지 않는다.
for (const typed of ["### 제목 (a/b)\n\n```\ncode\n```\n설명해 줘", "[Attachment: x] 라는 글이 뭐야?", "그냥 지시",
  "the marker is [Attachment: C:\\secret\\x.png]", "why does the log say [Attachment: foo.png]\nand what next?"]) {
  assert.strictEqual(view.restoredPromptText(typed), typed);
}

// 목표 완료 표식.
assert.strictEqual(view.replaceGoalMarker("끝.\n\nGOAL_COMPLETE"), "끝.\n\n(목표 완료)");
assert.strictEqual(view.replaceGoalMarker("끝. **GOAL_COMPLETE**\n"), "끝. (목표 완료)\n");
for (const kept of ["표식 GOAL_COMPLETE 는 엔진이 읽습니다.", "```\nGOAL_COMPLETE\n```", "`GOAL_COMPLETE`"]) {
  assert.strictEqual(view.replaceGoalMarker(kept), kept);
}

// 엔진이 보낼 수 있는 모든 끝 사유에 우리말 문장이 있고, 내부 이름이 보이지 않는다.
const reasons = new Set([...engine.matchAll(/stop_reason = "([a-z_-]+)"/g)].map((m) => m[1]));
for (const m of engine.matchAll(/const [A-Z_]+: &str = "(command-failed|plan-not-executed)";/g)) reasons.add(m[1]);
for (const goal of ["stagnated", "max-iterations", "budget-exceeded"]) reasons.add(goal);
reasons.delete("completed");
assert(reasons.size >= 12, `엔진에서 읽은 사유가 너무 적습니다: ${[...reasons]}`);
const neutral = ko["continue.stoppedEarly"];
for (const reason of reasons) {
  const text = view.continuationReason(reason);
  assert(/[가-힣]/.test(text) && text !== neutral, `${reason} 의 문장이 없습니다: ${text}`);
  assert(!text.includes(reason), `${reason} 이 그대로 보입니다: ${text}`);
}
assert.strictEqual(view.continuationReason("some-new-reason"), neutral);
// 화면 동작 — 함수를 잘라 작은 가짜 화면에서 돌린다.
const scope = (body, args) => new Function(...Object.keys(args), body)(...Object.values(args));

// BUG-078: 먼저 실행하게 된 지시의 말풍선은 아직 기다리는 말풍선보다 앞으로 간다.
{
  const Node = { DOCUMENT_POSITION_FOLLOWING: 4 };
  const items = [];
  const bubble = (name, queued) => {
    const el = {
      name,
      isConnected: true,
      classList: { contains: (c) => c === "msg-queued" && queued },
      compareDocumentPosition: (other) => (items.indexOf(other) > items.indexOf(el) ? 4 : 2),
      get nextElementSibling() { return items[items.indexOf(el) + 1] || null; },
    };
    items.push(el);
    return el;
  };
  const chat = { insertBefore: (el, ref) => { items.splice(items.indexOf(el), 1); items.splice(items.indexOf(ref), 0, el); } };
  const first = bubble("일번", true);
  const second = bubble("이번", false);
  const opened = bubble("이번답", false);
  opened._ownerBubble = second;
  const move = scope(`${cut("moveAheadOfWaiting")}\nreturn moveAheadOfWaiting;`, { queuedBubbles: [first, second], chat, Node });
  move([second], second);
  assert.deepStrictEqual(items.map((el) => el.name), ["이번", "이번답", "일번"]);
}

// 쉬는 중의 `/new` 는 "새 채팅" 단추와 같은 메시지를 보낸다. 실행 중이거나 첨부가 있으면 지시로 다룬다.
{
  const run = (text, { sending = false, files = [] } = {}) => {
    const posted = [];
    const input = { value: text };
    const send = scope(`let contextUsedTokens = 9;\n${cut("send")}\nreturn send;`, {
      input, pendingFiles: files, sending, runInFlight: false, STOP_WORD_PATTERN: /^\/?cancel$/i,
      promptMode: () => "queue", autosize() {}, updateContextGauge() {}, ConnectMessaging: { post: (type) => posted.push(type) },
      preserveAssistantOutputBeforeUserMessage() { throw new Error("prompt"); }, attachmentLine: () => { throw new Error("prompt"); },
    });
    let prompt = false;
    try { send(); } catch (e) { prompt = e.message === "prompt"; if (!prompt) throw e; }
    return [posted, prompt, input.value];
  };
  assert.deepStrictEqual(run(" /new "), [["newChat"], false, ""]);
  assert.strictEqual(run("/new feature please")[1], true);
  assert.strictEqual(run("/new", { sending: true })[1], true);
  assert.strictEqual(run("/new", { files: [{ name: "a" }] })[1], true);
}

// 멈춤이 돌려준 "이어서 진행" 은 다시 누를 수 있다. 다른 카드의 단추는 그대로다.
{
  const card = (prompt) => {
    const button = { disabled: true, textContent: "대기 중" };
    return { _continuation: prompt, button, querySelector: () => button };
  };
  const [mine, other] = [card("계속해 주세요"), card("다른 지시")];
  scope(`${cut("releaseReturnedContinue")}\nreturn releaseReturnedContinue;`, {
    continueShownByTask: new Map([["a", mine], ["b", other], ["c", true]]), tt,
  })("먼저 친 글\n\n계속해 주세요");
  assert.deepStrictEqual([mine.button.disabled, other.button.disabled], [false, true]);
}

// BUG-079: 중지 · 내보내기의 더블클릭은 둘째 클릭을 버린다. 다른 단추의 더블클릭은 그대로다.
{
  const start = src.indexOf("  let singleShotClicked = false;");
  const end = src.indexOf("  }, true);\n", start);
  assert(start >= 0 && end > start, "둘째 클릭을 버리는 처리가 없습니다");
  let listener = null;
  scope(src.slice(start, end + "  }, true);\n".length), { document: { addEventListener: (_, f) => { listener = f; } } });
  const click = (id, detail) => {
    let dropped = false;
    const button = { id };
    listener({ detail, target: { closest: () => button }, preventDefault() {}, stopImmediatePropagation() { dropped = true; } });
    return !dropped;
  };
  assert.deepStrictEqual([click("stopButton", 1), click("attachButton", 2)], [true, false]);
  assert.deepStrictEqual([click("exportButton", 1), click("exportButton", 2)], [true, false]);
  assert.deepStrictEqual([click("modelButton", 1), click("modelButton", 2)], [true, true]);
}

// BUG-051: "상태 메시지 표시" · "도구 원문 출력 표시".
{
  const classes = new Set();
  const document = { body: { classList: { toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)) } } };
  const configure = scope(`let outputVisibility;\n${cut("configureOutputVisibility")}\nreturn configureOutputVisibility;`,
    { document, updateHiddenSummary() {} });
  configure({ showStatus: false, showToolOutput: false });
  assert.deepStrictEqual([...classes].sort(), ["fold-tool-output", "hide-status"]);
  configure({ showStatus: true });
  assert.deepStrictEqual([...classes], []);

  // 명령의 결과(내용이 실린 끝난 진행)는 상태 줄을 숨겨도 남는다.
  const element = () => ({ aux: true, removeAttribute(name) { if (name === "data-aux") this.aux = false; } });
  let made = [];
  const add = () => { made.push(element()); return made[made.length - 1]; };
  const progress = scope(`${cut("renderProgress")}\nreturn renderProgress;`, {
    updateKeyEls: new Map(), setAssistantPlaceholder() {}, appendTaskEntry: add, appendTaskOutput: add,
    outPrefix: () => "", appendContinueAction() {}, uiLocale: "ko",
  });
  for (const [status, kept] of [["completed", false], ["running", true]]) {
    made = [];
    progress({ stage: "s", title: "t", detail: "d", status });
    assert.deepStrictEqual(made.map((el) => el.aux), [kept, kept], status);
  }

  // 접힌 도구 원문은 단추로 열고 닫는다.
  let pressed = null;
  const open = new Set();
  const output = {
    classList: { contains: (c) => open.has(c), toggle: (c) => (open.has(c) ? open.delete(c) : open.add(c)) },
    insertAdjacentElement: (_, button) => { button.nextElementSibling = output; },
  };
  const button = { setAttribute(name, value) { this[name] = value; }, addEventListener: (_, f) => { pressed = f; } };
  scope(`${cut("addToolOutputFold")}\nreturn addToolOutputFold;`, { document: { createElement: () => button }, t: (key) => ko[key] })(output);
  assert.strictEqual(button.textContent, ko["output.showFolded"]);
  pressed();
  assert.deepStrictEqual([open.has("is-open"), button.textContent, button["aria-expanded"]], [true, ko["output.hideFolded"], "true"]);
}
console.log("ok");
