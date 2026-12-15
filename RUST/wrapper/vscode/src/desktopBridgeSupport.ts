// Log contract: pure helpers for the desktop bridge — no logging, no `vscode` import (so tests can load them).
import * as fs from "node:fs";
import * as path from "node:path";

export function bridgeExecutable(extensionPath: string, platform: NodeJS.Platform = process.platform): string | undefined {
  if (platform !== "win32") return undefined;
  const bin = path.join(extensionPath, "bin");
  const host = path.join(bin, "connect-desktop.exe");
  return fs.existsSync(host) && fs.existsSync(path.join(bin, "connect-engine.exe")) ? host : undefined;
}

/** 편집기에서 고른 코드를 입력창에 넣는 화면 스크립트. */
export function fillInputScript(text: string): string {
  return `(function(){var i=document.getElementById("input");if(!i)return;i.value=${JSON.stringify(text)};i.dispatchEvent(new Event("input",{bubbles:true}));i.focus();})()`;
}

/** V-10: 호스트가 열라고 한 링크는 http(s) 만 연다 (VS2022 의 `OpenLinkAfterAsking` 과 같은 규칙). */
export function isWebLink(url: unknown): url is string {
  return typeof url === "string" && /^https?:\/\//i.test(url);
}
