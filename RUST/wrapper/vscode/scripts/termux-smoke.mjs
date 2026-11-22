#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(process.cwd());
const cliPath = join(root, "out", "cli.js");
const packagePath = join(root, "package.json");
const checks = [];

function record(name, ok, detail, fix) {
  checks.push({ name, ok, detail, fix });
}

/*
 * 자기 세션에서 돈다 (105회차).
 *
 * 종전에는 `--session` 없이 돌아 **공유 기본 세션**(`~/.connect-code/sessions/latest.json`)을
 * 잡으려 했다. 그런데 그 세션은 사용자가 앱을 켜 두면 VSIX 호스트가 실행 임차권을 쥐고
 * 30초마다 갱신한다. 그래서 개발자가 창을 열어 둔 동안 이 스크립트는 **항상**
 * "Another Connect-Code run is already active for this session" 으로 실패했다.
 *
 * 임차권 자체는 옳게 동작하고 있었다 — 두 호스트가 한 세션을 동시에 몰지 못하게 막는 것이
 * 그것의 일이다. 고칠 곳은 잠금이 아니라 **자기 세션을 쓰지 않던 이 스크립트**다.
 */
const smokeSession = join(mkdtempSync(join(tmpdir(), "connect-termux-smoke-")), "session.json");

function runCli(args) {
  // `run` 만 세션을 잡는다. `help` 같은 것에 붙이면 알 수 없는 인자가 된다.
  const scoped = args[0] === "run" ? [...args, "--session", smokeSession] : args;
  return spawnSync(process.execPath, [cliPath, ...scoped], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, NO_COLOR: "1" },
  });
}

function packageVersion() {
  try {
    return JSON.parse(readFileSync(packagePath, "utf8")).version;
  } catch {
    return undefined;
  }
}

const isTermux = Boolean(process.env.PREFIX?.includes("com.termux") || process.env.TERMUX_VERSION);
const version = packageVersion();

record("node", Number(process.versions.node.split(".")[0]) >= 18, `node ${process.versions.node}`, "Install Node.js 18 or newer in the local/Termux environment.");
record("package", Boolean(version), version ? `package version ${version}` : "package.json not readable", "Run this script from the Connect Code project root.");
record("cli artifact", existsSync(cliPath), cliPath, "Run npm run compile before the smoke test.");

if (existsSync(cliPath)) {
  const help = runCli(["help"]);
  record("cli help", help.status === 0 && help.stdout.includes("Commands:"), trimOutput(help.stdout || help.stderr), "Check out/cli.js and run npm run compile.");

  const cliVersion = runCli(["run", "/version", "--memory-log-disabled"]);
  record("cli version", cliVersion.status === 0 && (!version || cliVersion.stdout.trim() === version), trimOutput(cliVersion.stdout || cliVersion.stderr), "Rebuild with npm run compile and verify src/version.ts matches package.json.");

  const status = runCli(["run", "/status", "--output-format", "json", "--memory-log-disabled"]);
  let parsed = false;
  try {
    // JSON Lines: 슬래시 명령은 `slash-result` 뒤에 `summary` 한 줄이 더 온다(4차 QA N5) — 줄마다 읽고 `slash-result` 가 있는지 본다.
    parsed = status.stdout.split("\n").map((line) => line.trim()).filter(Boolean).map((line) => JSON.parse(line)).some((event) => event.type === "slash-result");
  } catch {
    parsed = false;
  }
  record("cli json status", status.status === 0 && parsed, trimOutput(status.stdout || status.stderr), "JSON mode should not require stdin or VS Code APIs.");
}

const failed = checks.filter((check) => !check.ok);
process.stdout.write(`Connect Code Termux smoke\n`);
process.stdout.write(`root: ${root}\n`);
process.stdout.write(`platform: ${process.platform} ${process.arch}${isTermux ? " termux" : ""}\n\n`);
for (const check of checks) {
  process.stdout.write(`${check.ok ? "OK" : "FAIL"} ${check.name}: ${check.detail}\n`);
  if (!check.ok) process.stdout.write(`  fix: ${check.fix}\n`);
}
process.stdout.write(`\nsummary: ${checks.length - failed.length}/${checks.length} checks passed\n`);
process.exitCode = failed.length === 0 ? 0 : 1;

function trimOutput(value) {
  return value.trim().replace(/\s+/g, " ").slice(0, 240);
}
