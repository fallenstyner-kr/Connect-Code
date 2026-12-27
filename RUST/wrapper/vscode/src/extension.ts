import { activateDesktopBridge } from "./desktopBridge.js";
import { bridgeExecutable } from "./desktopBridgeSupport.js";
import * as vscode from "vscode";
import { Settings } from "./config/Settings.js";
import { VsCodeSecretStore } from "./config/VsCodeSecretStore.js";
import { guardWorkspaceEscalation } from "./config/workspaceGuardedConfiguration.js";
import { SidebarChatProvider } from "./ui/SidebarChatProvider.js";
import { flushBashChildRegistry } from "./engine/tools/impls/baseTools.js";
import { closeAllContextStores } from "./engine/contextStore/ContextStore.js";
import { explainSelection } from "./ui/commands/explainSelection.js";
import { exportChat } from "./ui/commands/exportChat.js";
import { focusChat } from "./ui/commands/focusChat.js";
import { newChat } from "./ui/commands/newChat.js";

let provider: SidebarChatProvider | undefined;
let closeBridge: (() => Promise<void>) | undefined;

export function activate(context: vscode.ExtensionContext): void {
  // Windows: 데스크톱 앱과 같은 호스트·화면을 쓴다. 아래 TypeScript 구현은 실행 파일이 없는 플랫폼용이다.
  const bridge = bridgeExecutable(context.extensionUri.fsPath);
  if (bridge) {
    closeBridge = activateDesktopBridge(context, bridge);
    return;
  }
  // 업그레이드 키 폴백은 지금 프로필의 수신자를 본다(갭 보고서 #13 · 리뷰 L1). 사이드바와 같은 가드를 지난 값으로 읽는다.
  const secrets = new VsCodeSecretStore(context.secrets,
    () => Settings.loadInstallation(guardWorkspaceEscalation(vscode.workspace.getConfiguration("connectCode"))).profiles);
  provider = new SidebarChatProvider(context, secrets);

  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider(SidebarChatProvider.viewId, provider, {
      webviewOptions: { retainContextWhenHidden: true }
    }),

    // Commands wired to dedicated handlers (mirrors Import/connect-code/src/extension.ts)
    vscode.commands.registerCommand("connectCode.newChat",               () => provider && newChat(provider)),
    vscode.commands.registerCommand("connectCode.exportChat",            () => provider && exportChat(provider)),
    vscode.commands.registerCommand("connectCode.explainSelection",      () => provider && explainSelection(provider)),
    vscode.commands.registerCommand("connectCode.focusChat",             () => provider && focusChat(provider)),
    vscode.commands.registerCommand("connectCode.pickMode",              () => provider?.pickModeCommand()),
    vscode.commands.registerCommand("connectCode.pickEngine",            () => provider?.pickEngineCommand()),
    vscode.commands.registerCommand("connectCode.pickModel",             () => provider?.pickModelCommand()),
    vscode.commands.registerCommand("connectCode.tuneParams",            () => provider?.tuneParamsCommand()),
    vscode.commands.registerCommand("connectCode.setApiKey",             () => provider?.setApiKey()),
    vscode.commands.registerCommand("connectCode.manageServers",         () => provider?.manageServersCommand()),
    vscode.commands.registerCommand("connectCode.showIntegrationRoadmap",() => provider?.showIntegrationRoadmapCommand()),
    vscode.commands.registerCommand("connectCode.selectSecondBrainFolder",() => provider?.selectSecondBrainFolder()),
    vscode.commands.registerCommand("connectCode.selectConfigPath",       (...args: unknown[]) => provider?.selectConfigPath(args[0] as string, args[1] as "folder" | "file" | "folders")),
    vscode.commands.registerCommand("connectCode.exportSettings",          () => provider?.exportSettingsCommand()),
    vscode.commands.registerCommand("connectCode.importSettings",          () => provider?.importSettingsCommand()),

    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration("connectCode")) provider?.refreshSettings();
    })
  );
}

export async function deactivate(): Promise<void> {
  // 브리지 호스트가 초안 · 세션을 남기고 끝날 때까지 기다린다(최대 4초).
  await closeBridge?.();
  closeBridge = undefined;
  // 2026-11-09 QA R3-006: 도는 턴이 있으면 멈추고 그 사용자 글을 세션에 남긴다 — 다른 정리보다 먼저(제한 시간 있음). 없으면 즉시 돌아온다.
  await provider?.preserveInFlightTurnOnShutdown().catch(() => undefined);
  // Plan 108 (P2-3): let in-flight best-effort background work (Second Brain raw capture) finish
  // writing before the extension host tears down, instead of silently dropping it.
  await provider?.flushPendingBackgroundTasks();
  // Plan 110/111 (B-5, P2-1): with the just-flushed raw notes on disk, make a bounded attempt to
  // compile them so a VSIX user who never runs `/brain compile` still gets their vault built. Bounded
  // internally so it cannot delay host teardown; unfinished work resumes idempotently on next start.
  await provider?.compilePendingBrainOnShutdown();
  // Plan 109/111 (Z-A/Z-5): reap any bash-spawned descendants still alive at shutdown — sweep cost no
  // longer matters once the extension host is tearing down, and waiting for the next periodic janitor
  // tick would let them outlive the process that could still reap them.
  // includeRunning (종합 QA 2026-10-17, H-3): 여기서는 실행 중인 명령도 정리한다 — deactivate 는 실행을 중단하지 않고
  // 내려가므로, 그 명령을 끝낼 timeout/abort 경로가 함께 사라진다. 평상시 청소는 실행 중인 명령을 건드리지 않는다.
  await flushBashChildRegistry({ includeRunning: true });
  // Plan 168 §15: 컨텍스트 저장소 연결을 닫는다(TRUNCATE checkpoint · `open.<pid>` 표지 제거). 동기이고 열린 것이 없으면 아무것도 안 한다.
  closeAllContextStores();
  provider = undefined;
}

export function loadSettingsForTests(): ReturnType<typeof Settings.load> {
  return Settings.load();
}
