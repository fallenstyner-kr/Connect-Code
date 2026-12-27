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

/**
 * 호스트가 끝나면 화면에 남기는 안내. 그대로 두면 화면은 살아 있는 것처럼 보이고 입력은 조용히 버려진다.
 * "다시 시작" 은 `bridge:restart` 를 보낸다 — 호스트가 아니라 확장이 받는다 (VS2022 의 `HostStoppedScript` 와 같다).
 */
export function hostStoppedScript(): string {
  return `(function(){if(document.getElementById("connectHostStopped"))return;var ko=String(window.__connectLocale||navigator.language||"").toLowerCase().indexOf("ko")===0;var bar=document.createElement("div");bar.id="connectHostStopped";bar.setAttribute("role","alert");bar.style.cssText="position:fixed;left:0;right:0;top:0;z-index:2147483647;display:flex;gap:10px;align-items:center;justify-content:center;flex-wrap:wrap;padding:10px 14px;background:#3a2a0c;color:#ffd98a;border-bottom:1px solid #b7791f;font-size:12.5px";var text=document.createElement("span");text.textContent=ko?"Connect Code 호스트가 종료되었습니다. 지금 입력하는 것은 전달되지 않습니다.":"The Connect Code host has stopped. Anything you enter now is not delivered.";var button=document.createElement("button");button.type="button";button.textContent=ko?"다시 시작":"Restart";button.addEventListener("click",function(){window.ipc.postMessage(JSON.stringify({type:"bridge:restart"}))});bar.appendChild(text);bar.appendChild(button);(document.body||document.documentElement).appendChild(bar)})()`;
}

/** 화면이 보낸 것이 위 안내의 "다시 시작" 인가. */
export function isRestartRequest(raw: string): boolean {
  try {
    return (JSON.parse(raw) as { type?: unknown } | null)?.type === "bridge:restart";
  } catch {
    return false;
  }
}

/** V-10: 호스트가 열라고 한 링크는 http(s) 만 연다 (VS2022 의 `OpenLinkAfterAsking` 과 같은 규칙). */
export function isWebLink(url: unknown): url is string {
  return typeof url === "string" && /^https?:\/\//i.test(url);
}
