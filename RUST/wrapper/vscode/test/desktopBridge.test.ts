import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { bridgeExecutable, fillInputScript } from "../src/desktopBridgeSupport.js";

test("the bridge is used only on Windows with both executables present", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cc-bridge-"));
  fs.mkdirSync(path.join(dir, "bin"));
  assert.equal(bridgeExecutable(dir, "win32"), undefined);
  fs.writeFileSync(path.join(dir, "bin", "connect-desktop.exe"), "x");
  assert.equal(bridgeExecutable(dir, "win32"), undefined, "engine is required too");
  fs.writeFileSync(path.join(dir, "bin", "connect-engine.exe"), "x");
  assert.equal(bridgeExecutable(dir, "win32"), path.join(dir, "bin", "connect-desktop.exe"));
  assert.equal(bridgeExecutable(dir, "linux"), undefined);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("selected code is inserted as data, not executed as script", () => {
  const nasty = '");alert(1);//\n</script>';
  const script = fillInputScript(nasty);
  const input = { value: "", dispatchEvent: () => true, focus: () => undefined };
  new Function("document", "Event", script)({ getElementById: () => input }, class {});
  assert.equal(input.value, nasty);
});
