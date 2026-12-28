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
import {
  fillInputScript,
  hostStoppedScript,
  HeldLines,
  isRestartRequest,
  isStop,
  isWebLink,
  openGenerationSettingsScript,
  startsRun,
  pickModeScript,
  postScript,
  RUN_MODES,
} from "./desktopBridgeSupport.js";
import { fileClaims, SEEN_KEY, SettingsForwarder, type Inspected, type Seen } from "./desktopSettings.js";
import { showIntegrationRoadmap } from "./ui/quickpicks/integrationRoadmap.js";

const VIEW_ID = "connectCode.chatView";

const clickScript = (id: string): string => `(function(){var b=document.getElementById(${JSON.stringify(id)});if(b)b.click();})()`;

class DesktopBridge implements vscode.WebviewViewProvider, vscode.Disposable {
  private webview: vscode.Webview | undefined;
  private host: ChildProcessWithoutNullStreams | undefined;
  private pageReady = false;
  private waiting: string[] = [];
  /** 설정을 보내는 동안 잡아 둔 지시 — 바뀐 설정으로 돌게 한다. */
  private readonly held = new HeldLines();
  private readonly korean = vscode.env.language.toLowerCase().startsWith("ko");
  /** 지금 호스트를 띄운 폴더. */
  private folder: string | undefined;
  /** 마지막으로 닫은 호스트가 정리를 끝내는 시점. */
  private closing: Promise<void> = Promise.resolve();
  /** VS Code 설정 변경을 호스트에 보내는 곳. */
  settings: SettingsForwarder | undefined;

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
      const line = message.__ipc.replace(/[\r\n]+/g, " ");
      if (isStop(line)) {
        this.giveBackHeld(); // 호스트가 돌려주는 더 앞의 명령이 이 앞에 붙는다
        this.write(line);
      } else if (this.settings?.busy && startsRun(line)) {
        this.held.hold(line);
      } else {
        const { forward, script } = this.held.cancel(line, this.korean);
        if (script) this.evaluate(script);
        if (forward) this.write(line);
      }
      if (!this.pageReady) {
        try {
          const parsed = JSON.parse(message.__ipc) as { type?: unknown };
          if (parsed?.type === "ready") {
            this.pageReady = true;
            for (const script of this.waiting.splice(0)) this.evaluate(script);
            this.settings?.flush();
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
    // 프로그램의 언어 설정이 "자동" 이면 VS Code 의 표시 언어를 따른다.
    const env = { ...process.env, CONNECT_HOST_LANGUAGE: vscode.env.language };
    const host = spawn(this.executable, args, { windowsHide: true, env });
    this.host = host;
    this.pageReady = false;
    host.stdin.on("error", () => undefined); // 호스트가 먼저 끝난 경우 — exit 처리가 알린다.
    host.stderr.setEncoding("utf8").on("data", (chunk) => this.output.append(chunk));
    readline.createInterface({ input: host.stdout }).on("line", (line) => this.receive(host, line));
    host.on("error", (error) => {
      this.output.appendLine(`[bridge] ${error.message}`);
      if (this.host !== host) return;
      this.host = undefined;
      this.giveBackHeld();
      this.settings?.hostStopped();
      this.evaluate(hostStoppedScript());
      void vscode.window
        .showErrorMessage(`Connect Code 호스트 시작에 실패했습니다 (${error.message}).`, "다시 시작")
        .then((choice) => choice && !this.host && this.start());
    });
    host.once("exit", (code: number | null) => {
      if (this.host !== host) return; // 우리가 끝낸 것
      this.host = undefined;
      this.giveBackHeld();
      this.settings?.hostStopped();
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
    else if (message.bridge === "eval" && message.js) {
      if (!this.settings?.intercept(message.js)) void this.webview.postMessage({ __eval: message.js });
    }
    else if (message.bridge === "openLink" && isWebLink(message.url)) void vscode.env.openExternal(vscode.Uri.parse(message.url));
  }

  /** 호스트에 한 줄 보낸다. 화면이 아직이면 보내지 않는다. */
  send(line: string): boolean {
    return this.pageReady && this.write(line);
  }

  private write(line: string): boolean {
    const stdin = this.host?.stdin;
    // V-10: 호스트가 끝나는 중이면 닫힌 파이프에 쓰지 않는다.
    if (!stdin || (stdin as { writable?: boolean }).writable === false) return false;
    stdin.write(`${line}\n`);
    return true;
  }

  release(): void {
    for (const line of this.held.take()) this.write(line);
  }

  private giveBackHeld(): void {
    const script = this.held.drop(this.korean);
    if (script) this.evaluate(script);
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
    // 다시 띄우는 경우 새 화면의 입력칸으로 되돌린다.
    const script = this.held.drop(this.korean);
    if (script) this.waiting.push(script);
    this.settings?.hostStopped();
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
  const korean = vscode.env.language.toLowerCase().startsWith("ko");
  const t = (ko: string, en: string) => (korean ? ko : en);
  const post = (type: string) => () => bridge.run(postScript(type));
  const configuration = () => vscode.workspace.getConfiguration("connectCode");

  bridge.settings = new SettingsForwarder({
    keys: contributedKeys(context.extension.packageJSON),
    inspect: (key) => configuration().inspect(key) as Inspected | undefined,
    store: {
      read: () => context.globalState.get<Seen>(SEEN_KEY),
      write: (seen) => void context.globalState.update(SEEN_KEY, seen),
    },
    ...fileClaims(context.globalStorageUri.fsPath),
    write: (line) => bridge.send(line),
    idle: () => bridge.release(),
    confirm: async (question, detail, decline) => {
      const apply = { title: t("적용", "Apply") };
      // 닫기(Esc)를 거절 단추로 삼아, 단추가 셋이 되지 않게 한다.
      const items = decline ? [apply, { title: decline, isCloseAffordance: true }] : [apply];
      return (await vscode.window.showWarningMessage(question, { modal: true, detail }, ...items)) === apply;
    },
    notify: (level, message) => {
      void (level === "warning" ? vscode.window.showWarningMessage(message) : vscode.window.showInformationMessage(message));
    },
    waiting: (message) => {
      const open = t("열기", "Open");
      void vscode.window.showInformationMessage(message, open).then((choice) => {
        if (choice === open) void bridge.run("void 0");
      });
    },
    korean,
  });
  let settingsTimer: ReturnType<typeof setTimeout> | undefined;

  const pickMode = async () => {
    const picked = await vscode.window.showQuickPick(
      RUN_MODES.map((mode) => ({ label: mode.label, detail: t(mode.ko, mode.en), value: mode.value })),
      { placeHolder: t("실행 모드를 고르세요", "Pick a run mode") },
    );
    if (picked) await bridge.run(pickModeScript(picked.value));
  };

  /** 설정 설명의 "폴더 선택…" 링크: VS Code 사용자 설정에 적으면 위의 전달이 프로그램에 보낸다. */
  const selectConfigPath = async (key?: unknown, kind?: unknown) => {
    if (typeof key !== "string") return post("openSettings")();
    const chosen = await vscode.window.showOpenDialog({
      canSelectFiles: kind === "file",
      canSelectFolders: kind !== "file",
      canSelectMany: kind === "folders",
      openLabel: t("선택", "Select"),
    });
    if (!chosen?.length) return;
    const picked = chosen.map((uri) => uri.fsPath);
    const before = configuration().inspect<unknown>(key)?.globalValue;
    const value = kind === "folders" ? [...new Set([...(Array.isArray(before) ? before : []), ...picked])] : picked[0];
    await configuration().update(key, value, vscode.ConfigurationTarget.Global);
  };

  context.subscriptions.push(
    output,
    bridge,
    vscode.window.registerWebviewViewProvider(VIEW_ID, bridge, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.workspace.onDidChangeWorkspaceFolders(() => bridge.followWorkspace()),
    // 설정 화면은 글자를 칠 때마다 알린다 — 잠깐 모아서 한 번에 보낸다.
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (!event.affectsConfiguration("connectCode")) return;
      clearTimeout(settingsTimer);
      settingsTimer = setTimeout(() => bridge.settings?.sync(), 800);
    }),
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
    command("connectCode.pickMode", pickMode),
    command("connectCode.tuneParams", () => bridge.run(openGenerationSettingsScript())),
    command("connectCode.selectSecondBrainFolder", post("selectSecondBrainFolder")),
    command("connectCode.selectConfigPath", selectConfigPath),
    command("connectCode.exportSettings", post("exportSettings")),
    command("connectCode.importSettings", post("importSettings")),
    command("connectCode.showIntegrationRoadmap", () => showIntegrationRoadmap()),
  );
  return () => bridge.stop();
}

/** `package.json` 이 내놓는 설정 키(`connectCode.` 뺀 것). */
function contributedKeys(packageJson: unknown): string[] {
  const configuration = (packageJson as { contributes?: { configuration?: unknown } } | undefined)?.contributes?.configuration;
  return [configuration].flat().flatMap((section) =>
    Object.keys((section as { properties?: object } | undefined)?.properties ?? {}).map((key) => key.replace(/^connectCode\./, "")));
}
