import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import test from "node:test";

// 49차 BUG-069 · BUG-053 — 확장 소개 페이지가 말하는 기본 실행 모드와 설정.
test("the extension readme names RUN as the default mode and does not call the settings unused", () => {
  const readme = fs.readFileSync(path.resolve(process.cwd(), "README.md"), "utf8");
  assert.match(readme, /기본값은 RUN/);
  assert.doesNotMatch(readme, /기본 모드는 AUTO|기본값은 AUTO/);
  assert.doesNotMatch(readme, /Windows에서는 사용하지 않습니다/);
});
