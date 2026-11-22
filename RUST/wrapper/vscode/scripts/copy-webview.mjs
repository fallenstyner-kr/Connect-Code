#!/usr/bin/env node
import { chmod, copyFile, mkdir, readdir } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(process.cwd());
const source = join(root, "src", "ui", "webview");
const target = join(root, "out", "src", "ui", "webview");
await mkdir(target, { recursive: true });
for (const file of await readdir(source)) {
  if (file.endsWith(".html") || file.endsWith(".css") || file.endsWith(".js")) {
    await copyFile(join(source, file), join(target, file));
  }
}

// out/cli.js carries a shebang; mark it executable so package.json's bin entry works
// when the file is invoked directly (npx, $PATH symlinks, etc.). Tolerate ENOENT for
// configurations that compile only the webview portion.
await chmod(join(root, "out", "cli.js"), 0o755).catch((error) => {
  if (error && error.code !== "ENOENT") throw error;
});
