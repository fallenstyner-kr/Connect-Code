/**
 * 35차 BUG-023 · BUG-046 회귀 시험 — [계획만] 은 승인으로도 파일을 바꾸지 않고, 승인 카드 사유는 한국어로 나온다.
 */
import { test } from "node:test";
import * as assert from "node:assert/strict";
import * as os from "node:os";
import * as path from "node:path";
import { PermissionPolicy } from "../src/engine/permissions/PermissionPolicy.js";
import { localizeRuntimeMessage } from "../src/i18n/runtimeMessages.js";
import type { ToolSpec } from "../src/engine/tools/specs.js";
import { createDefaultSettings } from "../src/config/schema.js";
import type { OperationMode, PermissionMode } from "../src/config/schema.js";

const workspace = path.join(os.tmpdir(), "connect-plan-lock-ws");
const PLAN_FILE = "plan/current-plan.md";

function spec(name: string, permission: ToolSpec["permission"]): ToolSpec {
  return { name, permission, description: name, inputSchema: { type: "object" } } as unknown as ToolSpec;
}

function policy(operationMode: OperationMode, locked: boolean, defaultMode: PermissionMode = "workspaceWrite", protectedTools: string[] = []): PermissionPolicy {
  const permissions = createDefaultSettings().permissions;
  return new PermissionPolicy(
    { ...permissions, defaultMode, toolAccess: { disabledTools: [], protectedTools } },
    workspace,
    {},
    operationMode,
    false,
    PLAN_FILE,
    { autoApprove: false, confirmCritical: true },
    locked,
  );
}

const write = spec("write_file", "write");
const bash = spec("bash", "execute");

test("plan lock denies source writes and allows asking for the plan file only", () => {
  for (const mode of ["workspaceWrite", "dangerFullAccess"] as const) {
    const locked = policy("plan", true, mode);
    assert.equal(locked.evaluate(write, { path: "src/a.ts", content: "x" }).state, "deny", mode);
    assert.equal(locked.evaluate(write, { path: PLAN_FILE, content: "x" }).state, "ask", mode);
  }
});

test("plan lock wins over protectedTools, which would otherwise offer an approval", () => {
  const locked = policy("plan", true, "workspaceWrite", ["write_file"]);
  assert.equal(locked.evaluate(write, { path: "src/a.ts", content: "x" }).state, "deny");
});

test("plan lock blocks commands that can change files, keeps read-only commands", () => {
  const locked = policy("plan", true);
  for (const command of ["echo x > a.txt", "rm a.txt", "npm install left-pad", "node -e \"require('fs').writeFileSync('a','b')\""]) {
    assert.equal(locked.evaluate(bash, { command }).state, "deny", command);
  }
  assert.notEqual(locked.evaluate(bash, { command: "git status" }).state, "deny");
});

test("plan lock blocks delegation and MCP calls but not planning bookkeeping", () => {
  const locked = policy("plan", true);
  for (const name of ["agent", "multi_agent", "delegate_task", "worker_task", "apply_agent_merge"]) {
    assert.equal(locked.evaluate(spec(name, "write-light"), {}).state, "deny", name);
  }
  assert.equal(locked.evaluate(spec("mcp_files_call", "execute"), { tool: "write" }).state, "deny");
  assert.equal(locked.evaluate(spec("todo_write", "write-light"), {}).state, "allow");
});

test("without the host flag, and in other modes, decisions are unchanged", () => {
  assert.equal(policy("plan", false).evaluate(write, { path: "src/a.ts" }).state, "ask");
  assert.equal(policy("edit", true).evaluate(write, { path: "src/a.ts" }).state, "ask");
  assert.equal(policy("plan", true, "readOnly").evaluate(write, { path: "src/a.ts" }).state, "deny");
});

test("approval and denial reasons shown on cards are translated to Korean", () => {
  const reasons = [
    policy("plan", true).evaluate(bash, { command: "rm a.txt" }).reason,
    policy("plan", true).evaluate(write, { path: "src/a.ts" }).reason,
    policy("auto", true).evaluate(bash, { command: "rm -rf build" }).reason,
    policy("edit", true).evaluate(bash, { command: "echo x > a.txt" }).reason,
  ];
  for (const reason of reasons) {
    assert.match(localizeRuntimeMessage(reason, "ko"), /[가-힣]/, reason);
  }
});
