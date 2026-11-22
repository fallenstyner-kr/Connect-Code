/**
 * Runs an npm script only when the desktop sources are present.
 *
 * `desktop/` sources were removed from the working tree on purpose (2026-11-02) while the VS Code and
 * VS2022 hosts keep shipping. The desktop gates then fail on every commit for a reason unrelated to the
 * change, so the pre-commit hook was bypassed with `--no-verify` — which also skips every other gate.
 * This wrapper lets the desktop gates skip themselves (and say so) instead; they run again as soon as
 * the sources are back.
 *
 * Usage: node scripts/desktop-if-present.mjs <npm-script>
 */
import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const script = process.argv[2];
if (!script || !/^[a-z0-9:_-]+$/i.test(script)) {
  process.stderr.write("usage: node scripts/desktop-if-present.mjs <npm-script>\n");
  process.exit(2);
}
if (!existsSync(join(root, "desktop", "tsconfig.json")) || !existsSync(join(root, "desktop", "src"))) {
  process.stdout.write(`skip - ${script}: desktop sources are not in this working tree\n`);
  process.exit(0);
}
const result = spawnSync("npm", ["run", script], { cwd: root, stdio: "inherit", shell: process.platform === "win32" });
process.exit(result.status ?? 1);
