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

/** 화면이 호스트에 보내는 것과 같은 메시지를 보내는 화면 스크립트. */
export function postScript(type: string): string {
  return `window.ipc.postMessage(JSON.stringify({type:${JSON.stringify(type)}}))`;
}

/** 실행 모드 목록 — 화면의 선택 상자(`modeSelect`)와 같은 값, 설명은 사용 안내의 표. */
export const RUN_MODES = [
  { value: "plan", label: "PLAN", ko: "파일을 바꾸지 않고 분석하고 계획합니다", en: "Analyzes and plans without changing files" },
  { value: "edit", label: "EDIT", ko: "파일을 바꾸거나 명령을 실행하기 전에 묻습니다", en: "Asks before changing files or running commands" },
  { value: "multi-edit", label: "MULTI-EDIT", ko: "여러 하위 에이전트에게 나눠 맡깁니다", en: "Splits the work between several sub-agents" },
  {
    value: "run",
    label: "RUN",
    ko: "일반 작업은 묻지 않고, 삭제·민감 파일·작업 폴더 밖·위험 명령은 확인합니다",
    en: "Runs normal work without asking; asks for deletions, sensitive files, outside the folder and risky commands",
  },
  {
    value: "auto",
    label: "AUTO ⚠",
    ko: "모든 권한을 묻지 않고 허용합니다",
    en: "Allows every permission without asking",
  },
] as const;

/** 화면에서 직접 고른 것처럼 실행 모드를 바꾼다. */
export function pickModeScript(mode: string): string {
  return `(function(){var s=document.getElementById("modeSelect");if(!s)return;s.value=${JSON.stringify(mode)};s.dispatchEvent(new Event("change",{bubbles:true}));s.focus();})()`;
}

/** 설정 창을 열고, 창이 뜨면 "생성" 분류를 고른다. */
export function openGenerationSettingsScript(): string {
  return `(function(){window.ipc.postMessage(JSON.stringify({type:"openSettings"}));var left=50;(function pick(){var found=Array.prototype.find.call(document.querySelectorAll(".connect-vsc-nav"),function(b){return /^(생성|Generation)/.test(b.textContent)});if(found)found.click();else if(--left>0)setTimeout(pick,100)})()})()`;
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

interface PageLine {
  type?: unknown;
  value?: unknown;
  promptId?: unknown;
  files?: unknown;
  all?: unknown;
  restoreToInput?: unknown;
}

function parseLine(line: string): PageLine {
  try {
    return (JSON.parse(line) as PageLine | null) ?? {};
  } catch {
    return {};
  }
}

/** 호스트의 `is_stop_command` 와 같은 낱말 — 일감이 아니라 중지다. */
const STOP_WORD = /^\/?(?:cancel|cancelomc|stopomc)$/i;
// `regenerate` 는 호스트가 지시를 화면에 되돌려 보낼 뿐이라 여기 없다 — 그 지시가 `prompt` 로 올 때 잡는다.
const RUN_TYPES = ["prompt", "promptWithFile", "queuePrompt", "continueRun", "continuationResume", "desktop:runQueuedNow"];

const stopWord = (message: PageLine): boolean => STOP_WORD.test(String(message.value ?? "").trim());

/** 화면이 호스트에 보내는 줄 가운데 모델을 부르거나 그 차례를 바꾸는 것. */
export function startsRun(line: string): boolean {
  const message = parseLine(line);
  return RUN_TYPES.includes(String(message.type)) && !stopWord(message);
}

export function isStop(line: string): boolean {
  const message = parseLine(line);
  return message.type === "stopGeneration" || (RUN_TYPES.includes(String(message.type)) && stopWord(message));
}

/** 화면이 받는 호스트 메시지를 확장이 대신 보낸다. */
const toPage = (message: object): string => `window.__onMessage && window.__onMessage(${JSON.stringify(JSON.stringify(message))})`;

/** 되돌린 지시를 입력칸에 넣고 말풍선을 거둔다. 첨부는 입력칸에 되돌릴 수 없어 이름을 알린다. */
function restoreScript(messages: PageLine[], korean: boolean): string | undefined {
  const written = messages.filter((message) => String(message.value ?? "").trim() || (Array.isArray(message.files) && message.files.length));
  if (!written.length) return undefined;
  const files = written.flatMap((message) => (Array.isArray(message.files) ? message.files : []))
    .map((file) => String((file as { name?: unknown } | null)?.name ?? "?"));
  const notice = (korean
    ? `실행을 멈췄습니다. 보내지 않은 명령 ${written.length}개를 입력칸으로 되돌렸습니다.`
    : `Run stopped. ${written.length} unsent command(s) were returned to the input box.`)
    + (files.length ? ` ${korean ? "첨부 파일은 다시 붙여 주세요" : "Attach the files again"}: ${files.join(", ")}` : "");
  return toPage({
    type: "focusInput",
    restoreText: written.map((message) => String(message.value ?? "")).filter(Boolean).join("\n\n"),
    restoredPromptIds: written.map((message) => message.promptId).filter((id) => typeof id === "string"),
    notice,
  });
}

/** 설정을 보내는 동안 화면의 지시를 잡아 둔다. 호스트는 이 줄들을 아직 모른다. */
export class HeldLines {
  private lines: string[] = [];

  hold(line: string): void {
    this.lines.push(line);
  }

  /** 받은 순서대로 꺼낸다. */
  take(): string[] {
    return this.lines.splice(0);
  }

  /** 중지: 호스트가 대기 중인 명령을 다루듯 비우고 입력칸으로 되돌린다. */
  drop(korean: boolean): string | undefined {
    return restoreScript(this.take().map(parseLine), korean);
  }

  /** 잡아 둔 지시의 취소는 여기서 처리한다. `forward` 면 호스트에도 보낸다. */
  cancel(line: string, korean: boolean): { forward: boolean; script?: string } {
    const message = parseLine(line);
    if (message.type !== "desktop:cancelQueuedPrompt") return { forward: true };
    const all = message.all === true;
    const removed: PageLine[] = [];
    this.lines = this.lines.filter((held) => {
      const other = parseLine(held);
      const match = all
        ? other.type === "queuePrompt" || other.type === "desktop:runQueuedNow"
        : other.promptId === message.promptId;
      if (match) removed.push(other);
      return !match;
    });
    const queued = removed.filter((other) => other.type === "queuePrompt");
    const ids = queued.map((other) => other.promptId).filter((id) => typeof id === "string");
    let script: string | undefined;
    if (ids.length) {
      script = message.restoreToInput === true
        ? restoreScript(queued, korean)
        : `window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.removeQueuedBubbles(${JSON.stringify({ promptIds: ids })})`;
    }
    // 모두 취소는 호스트의 대기열도 비워야 한다.
    return { forward: all || !queued.length, script };
  }
}
