/**
 * 코드감사 2026-12-03 3차 — VS Code 래퍼 W-2 · W-4 · W-5 · W-6 · W-7 · W-8 회귀 시험.
 *
 * 엔진을 띄우지 않는다. 프록시가 엔진 줄을 번역하는 함수와 조종 파일에 쓰는 내용만 본다.
 */
import { test } from "node:test";
import * as assert from "node:assert/strict";
import * as path from "node:path";
import {
  engineSessionFileFor,
  promptWithImageMarkers,
  questionControlAnswer,
  settleCard,
  translateEngineEventToRuntimeEvent,
  withRunId,
} from "../src/engine/runtime/RustRuntimeProxy.js";
import { forwardRuntimeEvent, toolErrorWasNotRun } from "../src/ui/host/RuntimeEventForwarder.js";
import type { HostToWebview } from "../src/ui/webview/types.js";

type Written = { responses?: Array<Record<string, unknown>> };

function permissionEvent(extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    type: "permissionRequest",
    request: {
      requestId: "req-1",
      reason: "write",
      critical: false,
      cannotRemember: false,
      allowAlwaysScope: "tool:write_file",
      toolUse: { id: "req-1", name: "write_file", input: { path: "a.txt" } },
      ...extra,
    },
  };
}

async function settlePermission(event: Record<string, unknown>, answer: Record<string, unknown>): Promise<Written[]> {
  const written: Written[] = [];
  const options = { prompter: { requestPermission: async () => answer } } as never;
  await settleCard(event, options, (msg) => written.push(msg as Written));
  return written;
}

test("W-2: allowAlways answer is sent to the engine as remember:true", async () => {
  const written = await settlePermission(permissionEvent(), { approved: true, reason: "ok", remember: true });
  assert.equal(written.length, 1);
  assert.equal(written[0].responses?.[0].remember, true);
  assert.equal(written[0].responses?.[0].approved, true);
});

test("W-2: allowOnce / allowForRun do not send remember", async () => {
  const once = await settlePermission(permissionEvent(), { approved: true, reason: "ok" });
  assert.equal(once[0].responses?.[0].remember, undefined);
  const run = await settlePermission(permissionEvent(), { approved: true, reason: "ok", rememberForRun: true });
  assert.equal(run[0].responses?.[0].remember, undefined);
  assert.equal(run[0].responses?.[0].rememberForRun, true);
});

test("W-2: remember is never sent when the engine said cannotRemember or critical", async () => {
  const cannot = await settlePermission(permissionEvent({ cannotRemember: true }), { approved: true, reason: "ok", remember: true });
  assert.equal(cannot[0].responses?.[0].remember, undefined);
  const critical = await settlePermission(permissionEvent({ critical: true, cannotRemember: true }), { approved: true, reason: "ok", remember: true });
  assert.equal(critical[0].responses?.[0].remember, undefined);
});

test("W-2: cannotRemember reaches the webview permission card", () => {
  const translated = translateEngineEventToRuntimeEvent(permissionEvent({ cannotRemember: true }), "run-1");
  assert.ok(translated && translated.type === "permission-request");
  assert.equal(translated.cannotRemember, true);
  const posted: HostToWebview[] = [];
  forwardRuntimeEvent(translated, { post: (m) => posted.push(m), language: "en", maxTokens: 1000, activeToolUses: new Map(), cardWaitTimeoutMs: 1000 });
  const card = posted.find((m) => m.type === "permissionRequest") as { request: { cannotRemember?: boolean } } | undefined;
  assert.equal(card?.request.cannotRemember, true);
});

test("W-4: each conversation id gets its own engine session file", () => {
  const ws = path.resolve("ws");
  const a = engineSessionFileFor(ws, "session-a");
  const b = engineSessionFileFor(ws, "session-b");
  assert.notEqual(a, b);
  assert.equal(a, path.join(ws, ".connect-code", "sessions", "session-a.json"));
  // No id: the old single file.
  assert.equal(engineSessionFileFor(ws, undefined), path.join(ws, ".connect-code", "session.json"));
  // Path characters cannot escape the sessions folder.
  const evil = engineSessionFileFor(ws, "../../etc/passwd");
  assert.equal(path.dirname(evil), path.join(ws, ".connect-code", "sessions"));
});

test("W-5: a refused tool is recognized as 'not run'", () => {
  const raw = {
    type: "toolEnd",
    toolUse: { id: "t1", name: "bash" },
    result: { ok: false, content: "Permission denied", data: { message: "Permission denied" }, refused: true },
  };
  const translated = translateEngineEventToRuntimeEvent(raw, "run-1");
  assert.ok(translated && translated.type === "tool-error");
  assert.equal(translated.result, undefined);
  assert.equal(toolErrorWasNotRun(translated), true);
  const posted: HostToWebview[] = [];
  forwardRuntimeEvent(translated, { post: (m) => posted.push(m), language: "en", maxTokens: 1000, activeToolUses: new Map(), cardWaitTimeoutMs: 1000 });
  const end = posted.find((m) => m.type === "toolEnd") as { result: { refused?: boolean } } | undefined;
  assert.equal(end?.result.refused, true);
});

test("W-5: a tool that ran and failed keeps its structured result", () => {
  const data = { exitCode: 1, stdout: "", stderr: "boom" };
  const raw = { type: "toolEnd", toolUse: { id: "t2", name: "bash" }, result: { ok: false, content: "boom", data } };
  const translated = translateEngineEventToRuntimeEvent(raw, "run-1");
  assert.ok(translated && translated.type === "tool-error");
  assert.deepEqual(translated.result, data);
  assert.equal(toolErrorWasNotRun(translated), false);
});

test("W-6: image attachments become engine [Attachment: <path>] markers", () => {
  const png = path.resolve("img", "a.png");
  const bmp = path.resolve("img", "b.bmp");
  const out = promptWithImageMarkers("look", [{ path: png }, { path: bmp }]);
  assert.ok(out.prompt.startsWith("look"));
  assert.ok(out.prompt.includes(`[Attachment: ${png}]`));
  assert.ok(!out.prompt.includes("b.bmp"));
  assert.deepEqual(out.skipped, [bmp]);
  assert.equal(promptWithImageMarkers("plain", undefined).prompt, "plain");
});

test("W-7: the summary carries a runId", () => {
  const summary = withRunId({ type: "summary", success: false, stopReason: "error", text: "" }, "s1:abc");
  assert.equal(summary.runId, "s1:abc");
  // If the engine ever sends its own runId, it wins.
  assert.equal(withRunId({ type: "summary", runId: "engine-run" }, "s1:abc").runId, "engine-run");
});

test("W-8: a canceled or empty answer still writes a non-empty response", async () => {
  assert.equal(questionControlAnswer({ answered: true, answer: "yes" }), "yes");
  assert.match(questionControlAnswer({ answered: false, reason: "No answer provided." }), /No answer provided/);
  assert.ok(questionControlAnswer({ answered: false, answer: "   " }).trim().length > 0);

  const written: Written[] = [];
  const options = { questionHandler: { askUserQuestion: async () => ({ answered: false, reason: "No answer provided." }) } } as never;
  const event = { type: "userQuestion", event: { requestId: "q1", question: "Which?", options: [] } };
  await settleCard(event, options, (msg) => written.push(msg as Written));
  assert.equal(written.length, 1);
  const response = written[0].responses?.[0];
  assert.equal(response?.kind, "question");
  assert.equal(response?.questionId, "q1");
  assert.ok(String(response?.answer).trim().length > 0);
});
