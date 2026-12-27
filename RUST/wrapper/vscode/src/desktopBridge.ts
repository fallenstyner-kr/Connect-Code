// Log contract: the bridge's stderr is forwarded to the "Connect Code" output channel; page messages are never logged.
/**
 * Windows 에서는 데스크톱 앱과 **같은 호스트·같은 화면**을 쓴다.
 *
 * `bin/connect-desktop.exe --bridge vscode` 를 띄워, 그것이 준 화면을 웹뷰에 싣고 메시지만 옮긴다.
 * 기능은 데스크톱에 한 번 넣으면 여기에도 나온다. 실행 파일이 없는 플랫폼(Mac · Linux)에서는
 * 기존 TypeScript 확장이 그대로 동작한다.
 */
import * as vscode from "vscode";
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import * as readline from "node:readline";
import { fillInputScript, hostStoppedScript, isRestartRequest, isWebLink } from "./desktopBridgeSupport.js";

const VIEW_ID = "connectCode.chatView";

const clickScript = (id: string): string => `(function(){var b=document.getElementById(${JSON.stringify(id)});if(b)b.click();})()`;

class DesktopBridge implements vscode.WebviewViewProvider, vscode.Disposable {
  private webview: vscode.Webview | undefined;
  private host: ChildProcessWithoutNullStreams | undefined;
  private pageReady = false;
  private waiting: string[] = [];
  /** 지금 호스트를 띄운 폴더. */
  private folder: string | undefined;
  /** 마지막으로 닫은 호스트가 정리를 끝내는 시점. */
  private closing: Promise<void> = Promise.resolve();

  constructor(private readonly executable: string, private readonly output: vscode.OutputChannel) {}

  resolveWebviewView(view: vscode.WebviewView): void {
    this.attach(view.webview);
    // 뷰가 다시 만들어진 뒤에 옛 뷰의 dispose 가 늦게 오면 새 호스트를 죽이던 경합(U-5):
    // 지금 붙어 있는 웹뷰가 이 뷰일 때만 멈춘다.
    view.onDidDispose?.(() => {
      if (this.webview === view.webview) {
        this.webview = undefined;
        this.stop();
      }
    });
  }

  private attach(webview: vscode.Webview): void {
    webview.options = { enableScripts: true };
    this.webview = webview;
    webview.onDidReceiveMessage((raw) => {
      const message = raw as { __ipc?: unknown };
      if (typeof message?.__ipc !== "string") return;
      if (isRestartRequest(message.__ipc)) {
        if (!this.host) this.start();
        return;
      }
      const stdin = this.host?.stdin;
      // V-10: 호스트가 끝나는 중이면 닫힌 파이프에 쓰지 않는다.
      if (stdin && (stdin as { writable?: boolean }).writable !== false) stdin.write(`${message.__ipc.replace(/[\r\n]+/g, " ")}\n`);
      if (!this.pageReady) {
        try {
          const parsed = JSON.parse(message.__ipc) as { type?: unknown };
          if (parsed?.type === "ready") {
            this.pageReady = true;
            for (const script of this.waiting.splice(0)) this.evaluate(script);
          }
        } catch { /* 비JSON 또는 ready 외 메시지 */ }
      }
    });
    this.start();
  }

  /** 첫 폴더가 바뀐 때만 다시 띄운다 — 폴더를 더하기만 해도 실행 중이던 작업이 끊겼다. */
  followWorkspace(): void {
    if (vscode.workspace.workspaceFolders?.[0]?.uri.fsPath !== this.folder) this.start();
  }

  /** 작업 폴더가 바뀌었거나 처음 열 때 호스트를 (다시) 띄운다. */
  start(): void {
    void this.stop();
    if (!this.webview) return;
    const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
    this.folder = folder;
    const args = ["--bridge", "vscode", ...(folder ? ["--workspace", folder] : [])];
    const host = spawn(this.executable, args, { windowsHide: true });
    this.host = host;
    this.pageReady = false;
    host.stdin.on("error", () => undefined); // 호스트가 먼저 끝난 경우 — exit 처리가 알린다.
    host.stderr.setEncoding("utf8").on("data", (chunk) => this.output.append(chunk));
    readline.createInterface({ input: host.stdout }).on("line", (line) => this.receive(host, line));
    host.on("error", (error) => {
      this.output.appendLine(`[bridge] ${error.message}`);
      if (this.host !== host) return;
      this.host = undefined;
      this.evaluate(hostStoppedScript());
      void vscode.window
        .showErrorMessage(`Connect Code 호스트 시작에 실패했습니다 (${error.message}).`, "다시 시작")
        .then((choice) => choice && !this.host && this.start());
    });
    host.once("exit", (code: number | null) => {
      if (this.host !== host) return; // 우리가 끝낸 것
      this.host = undefined;
      this.evaluate(hostStoppedScript());
      void vscode.window
        .showErrorMessage(`Connect Code 호스트가 종료되었습니다 (code ${code ?? "?"}).`, "다시 시작")
        .then((choice) => choice && !this.host && this.start());
    });
  }

  private receive(host: ChildProcessWithoutNullStreams, line: string): void {
    if (this.host !== host || !this.webview) return;
    let message: { bridge?: string; html?: string; js?: string; url?: string };
    try {
      message = JSON.parse(line);
    } catch {
      this.output.appendLine("[bridge] unreadable line from host");
      return;
    }
    if (message.bridge === "page" && message.html) this.webview.html = message.html;
    else if (message.bridge === "eval" && message.js) void this.webview.postMessage({ __eval: message.js });
    else if (message.bridge === "openLink" && isWebLink(message.url)) void vscode.env.openExternal(vscode.Uri.parse(message.url));
  }

  private evaluate(script: string): void {
    void this.webview?.postMessage({ __eval: script });
  }

  /** 명령에서 화면을 조작한다 — 아직 열리지 않았으면 열고, 준비된 뒤에 실행한다. */
  async run(script: string): Promise<void> {
    await vscode.commands.executeCommand(`${VIEW_ID}.focus`);
    if (this.pageReady) this.evaluate(script);
    else this.waiting.push(script);
  }

  /** stdin 을 닫으면 호스트가 데스크톱 창 닫기와 같은 정리를 하고 끝난다. 끝나지 않으면 4초 뒤 강제 종료. */
  stop(): Promise<void> {
    const host = this.host;
    if (!host) return this.closing;
    this.host = undefined;
    this.closing = new Promise((resolve) => {
      const kill = setTimeout(() => {
        host.kill();
        resolve();
      }, 4000);
      kill.unref?.();
      host.once("exit", () => {
        clearTimeout(kill);
        resolve();
      });
    });
    host.stdin.end();
    return this.closing;
  }

  // 여기서 바로 죽이면 호스트가 초안 · 세션 · 되돌리기 기록을 남기지 못한다.
  dispose(): void {
    void this.stop();
  }
}

/**
 * 돌려주는 함수는 `deactivate` 가 기다린다 — 확장 호스트가 먼저 끝나면 Node 가 자식 프로세스를 함께 끝내
 * 호스트의 마무리 저장이 끊긴다.
 */
export function activateDesktopBridge(context: vscode.ExtensionContext, executable: string): () => Promise<void> {
  const output = vscode.window.createOutputChannel("Connect Code");
  const bridge = new DesktopBridge(executable, output);
  const command = (id: string, action: (...args: unknown[]) => unknown) => vscode.commands.registerCommand(id, action);
  const click = (id: string) => () => bridge.run(clickScript(id));

  context.subscriptions.push(
    output,
    bridge,
    vscode.window.registerWebviewViewProvider(VIEW_ID, bridge, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => bridge.followWorkspace()),
    command("connectCode.newChat", click("newChatButton")),
    command("connectCode.exportChat", click("exportButton")),
    command("connectCode.focusChat", () => bridge.run(`document.getElementById("input")?.focus()`)),
    command("connectCode.explainSelection", () => {
      const editor = vscode.window.activeTextEditor;
      const selection = editor?.document.getText(editor.selection) ?? "";
      if (!editor || !selection.trim()) {
        void vscode.window.showWarningMessage("설명할 코드를 먼저 선택하세요.");
        return;
      }
      return bridge.run(fillInputScript(`이 코드를 분석하고 설명해줘:\n\n\`\`\`${editor.document.languageId}\n${selection}\n\`\`\``));
    }),
    // 서버·모델·API 키는 데스크톱의 "프로필" 창, 나머지 설정은 "설정" 창에 있다.
    ...["connectCode.manageServers", "connectCode.pickEngine", "connectCode.pickModel", "connectCode.setApiKey"].map((id) =>
      command(id, click("engineButton"))),
    ...[
      "connectCode.pickMode",
      "connectCode.tuneParams",
      "connectCode.selectSecondBrainFolder",
      "connectCode.selectConfigPath",
      "connectCode.exportSettings",
      "connectCode.importSettings",
      "connectCode.showIntegrationRoadmap",
    ].map((id) => command(id, click("settingsButton"))),
  );
  return () => bridge.stop();
}
