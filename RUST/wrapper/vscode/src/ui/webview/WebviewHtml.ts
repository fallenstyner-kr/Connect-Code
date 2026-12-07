export interface WebviewHtmlOptions {
  cspSource: string;
  styleUri: string;
  scriptUri?: string;
  messagingUri?: string;
  formatterUri?: string;
  mainUri?: string;
  agentManagerUri?: string;
  nonce?: string;
}

export function renderWebviewHtml(options: WebviewHtmlOptions): string {
  const nonce = options.nonce ?? createNonce();
  const mainUri = options.mainUri ?? options.scriptUri ?? "";
  const messagingUri = options.messagingUri ?? mainUri;
  const formatterUri = options.formatterUri ?? mainUri;
  const agentManagerUri = options.agentManagerUri ?? (mainUri ? mainUri.replace(/main\.js(\?.*)?$/, "agentManagerModal.js$1") : "");
  return `<!DOCTYPE html>
<html lang="en" style="height:100%;">
<head>
  <meta charset="UTF-8">
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src ${options.cspSource} data:; style-src ${options.cspSource} 'unsafe-inline'; script-src ${options.cspSource} 'nonce-${nonce}'; font-src ${options.cspSource};">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <link rel="stylesheet" href="${options.styleUri}">
  <title>Connect Code</title>
  <style>
    /* inline fallback so the welcome card always shows even if external CSS fails to load */
    html, body { height: 100%; margin: 0; }
    body { display: flex; flex-direction: column; background: var(--vscode-sideBar-background, #1e1e1e); color: var(--vscode-foreground, #cccccc); font-family: var(--vscode-font-family, sans-serif); font-size: 13px; }
    .topbar { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 8px 10px; min-height: 44px; border-bottom: 1px solid var(--vscode-sideBar-border, #303844); }
    .brand { display: flex; align-items: center; gap: 8px; font-weight: 700; }
    .toolbar { display: flex; align-items: center; gap: 5px; }
    .main { flex: 1; min-height: 0; display: flex; flex-direction: column; }
    .chat { flex: 1; min-height: 0; overflow: auto; padding: 16px 12px 12px; }
    .welcome { min-height: 60%; display: grid; place-content: center; gap: 8px; text-align: center; padding: 24px 16px; }
    .welcome h1 { margin: 0; font-size: 26px; color: var(--vscode-foreground, #cccccc); }
    .welcome p { max-width: 320px; margin: 0; line-height: 1.55; color: var(--vscode-descriptionForeground, #9ba8b5); }
    .welcome-mark { font-size: 34px; color: var(--vscode-textLink-foreground, #28b6a6); }
    .composer { flex: 0 0 auto; padding: 10px; border-top: 1px solid var(--vscode-sideBar-border, #303844); }
    .composer-box { padding: 8px; border: 1px solid var(--vscode-input-border, #303844); border-radius: 6px; background: var(--vscode-input-background, #181b22); }
    .composer-footer { display: flex; justify-content: space-between; align-items: center; gap: 8px; margin-top: 4px; }
    .composer-actions { display: flex; gap: 5px; }
    .hint { color: var(--vscode-descriptionForeground, #9ba8b5); font-size: 11px; }
    textarea { width: 100%; min-height: 28px; max-height: 150px; box-sizing: border-box; resize: none; border: none; outline: none; background: transparent; color: inherit; font: inherit; }
    button, select { font: inherit; cursor: pointer; }
    .icon-button, .send-button { width: 30px; height: 30px; display: inline-flex; align-items: center; justify-content: center; border: 1px solid var(--vscode-button-border, #303844); border-radius: 6px; background: var(--vscode-button-secondaryBackground, #20252e); color: var(--vscode-button-secondaryForeground, #cccccc); }
    .send-button { background: var(--vscode-button-background, #28b6a6); color: var(--vscode-button-foreground, #ffffff); border-color: transparent; }
    .mode-select, .model-select { height: 28px; padding: 0 6px; border: 1px solid var(--vscode-input-border, #303844); border-radius: 6px; background: var(--vscode-input-background, #20252e); color: var(--vscode-input-foreground, #cccccc); }
    .profile-button { width: 30px; min-width: 30px; max-width: 30px; height: 30px; display: inline-flex; align-items: center; justify-content: center; flex: 0 0 30px; padding: 0; border: 1px solid var(--vscode-input-border, #303844); border-radius: 6px; background: var(--vscode-input-background, #20252e); color: var(--vscode-input-foreground, #cccccc); }
    [hidden] { display: none !important; }
    .stop { display: none; }
  </style>
</head>
<body class="is-empty" style="height:100%;display:flex;flex-direction:column;margin:0;">
  <header class="topbar">
    <div class="brand">
      <span class="brand-mark">*</span>
      <span id="brandName" data-i18n="app.name">Connect Code</span>
      <!-- 지금 대화의 이름 (2026-11-18). 있으면 앱 이름 자리에 보인다(main.js renderChatTitle). -->
      <span id="chatTitle" class="chat-title" hidden></span>
    </div>
    <div class="toolbar">
      <select id="modeSelect" class="mode-select" data-i18n-aria-label="label.mode" aria-label="Mode">
        <option value="plan">PLAN</option>
        <option value="edit">EDIT</option>
        <option value="multi-edit">MULTI-EDIT</option>
        <option value="run">RUN</option>
        <option value="auto" data-i18n-title="mode.auto.warning" title="Runs normal file edits and commands without asking. Deleting files still asks, and writes outside the work folder are refused. Use RUN to also confirm network tools.">AUTO ⚠</option>
      </select>
      <!-- 스크린 리더가 경고를 듣는다 (v55). option 의 title 은 안정적으로
           읽히지 않고, 그 자리가 하필 되돌릴 수 없는 실행을 켜는 모드의 경고다.
           AUTO 가 골라졌을 때만 aria-describedby 로 연결한다 — 항상 연결하면
           PLAN 을 골라도 이 경고가 읽혀 거짓말이 된다. -->
      <span id="modeAutoWarning" class="visually-hidden" data-i18n="mode.auto.warning">Runs normal file edits and commands without asking. Deleting files still asks, and writes outside the work folder are refused. Use RUN to also confirm network tools.</span>
      <!-- QA1029 VSCODE-BUG-003: 효력 있는 모드가 작업공간 설정에서 왔거나 그 값이 무시됐을 때만 보인다(main.js modeSourceView). -->
      <span id="modeSource" class="mode-source" hidden></span>
      <!-- 실행 중 전송 방식 (49회차 QA). 종전에는 Shift/Ctrl 키 조합뿐이라
           그 기능이 있다는 것을 화면에서 알 길이 없었다. 키 조합은 그대로 둔다. -->
      <select id="steerSelect" class="mode-select" data-i18n-aria-label="steer.mode" aria-label="How to send during a run" hidden>
        <option value="queue" data-i18n="steer.queue">Queue</option>
        <option value="inject" data-i18n="steer.inject">Inject now</option>
        <option value="abort-redirect" data-i18n="steer.abortRedirect">Stop and redirect</option>
      </select>
      <select id="modelSelect" class="model-select" data-i18n-aria-label="label.model" aria-label="Model"></select>
      <button id="engineButton" class="profile-button" data-i18n-title="action.profile" data-i18n-aria-label="action.profile" title="Profile" aria-label="Profile">🔌</button>
      <button id="skillsButton" class="icon-button" data-i18n-title="action.skills" data-i18n-aria-label="action.skills" aria-label="Skills">🧩</button>
      <button id="agentManagerButton" class="icon-button" title="Agent Management Mode" aria-label="Agent Management Mode">🤖</button>
      <button id="settingsButton" class="icon-button" data-i18n-title="action.settings" data-i18n-aria-label="action.settings" aria-label="Settings">⚙</button>
      <button id="exportButton" class="icon-button" data-i18n-title="action.export" data-i18n-aria-label="action.export" aria-label="Export">⬇</button>
      <button id="newChatButton" class="icon-button" data-i18n-title="action.newChat" data-i18n-aria-label="action.newChat" aria-label="New chat">💬</button>
    </div>
  </header>

  <div id="statusBar" class="status-bar"></div>

  <main class="main">
    <section id="chat" class="chat" aria-live="polite">
      <div class="welcome">
        <div class="welcome-mark">*</div>
        <h1 data-i18n="welcome.title">Connect Code</h1>
        <p data-i18n="welcome.subtitle">Understands your project, writes code, and runs the tasks you approve.</p>
        <div class="welcome-examples">
          <button type="button" class="welcome-example" data-i18n="welcome.example1">Explain how this project is structured</button>
          <button type="button" class="welcome-example" data-i18n="welcome.example2">Find and fix the bug in this file</button>
          <button type="button" class="welcome-example" data-i18n="welcome.example3">Write tests for the code I selected</button>
        </div>
      </div>
    </section>

    <section id="assistantPanel" class="assistant-panel" data-i18n-aria-label="label.assistantResponse" aria-label="Assistant response" hidden>
      <div class="assistant-panel-head">
        <span class="assistant-panel-label" data-i18n="label.assistantResponse">Assistant response</span>
        <span class="assistant-panel-meta">Output</span>
      </div>
      <div id="assistantOutput" class="assistant-panel-body"></div>
    </section>

    <footer class="composer">
      <div id="attachPreview" class="attach-preview"></div>
      <div class="composer-box">
        <textarea id="input" rows="1" data-i18n-placeholder="placeholder.input" placeholder="What would you like to build?"></textarea>
        <div class="composer-footer">
          <span class="hint" data-i18n="hint.input">Enter to send - Shift+Enter for a new line</span>
          <!-- 자동 스크롤 켜기/끄기 (2026-11-18 사용자 요청). 체크 = 사용자 의사, 위로 올려 둔 동안의 멈춤은 is-paused 로만 표시.
               툴팁은 상태(따라감 · 멈춤)마다 달라 main.js renderAutoScrollToggle 이 번역해 넣는다. index.html 과 같은 마크업. -->
          <label id="autoScrollToggle" class="autoscroll-toggle">
            <input type="checkbox" checked>
            <span data-i18n="autoScroll.label">Auto-scroll</span>
          </label>
          <div class="composer-actions">
            <div id="thinkModeControl" class="think-mode-control">
              <label for="thinkModeSelect" class="think-mode-label" data-i18n="thinkMode.label">Think:</label>
              <select id="thinkModeSelect" class="think-mode-select" data-i18n-aria-label="thinkMode.ariaLabel" data-i18n-title="thinkMode.ariaLabel" aria-label="Think mode" title="Think mode">
                <option value="off" data-i18n="thinkMode.option.off">Off</option>
                <option value="auto" data-i18n="thinkMode.option.auto">Auto</option>
                <option value="low" data-i18n="thinkMode.option.low">Low</option>
                <option value="medium" data-i18n="thinkMode.option.medium">Medium</option>
                <option value="xhigh" data-i18n="thinkMode.option.xhigh">xHigh</option>
              </select>
              <span id="thinkModeBadge" class="think-mode-badge"></span>
            </div>
            <div id="contextGauge" class="context-gauge" data-i18n-title="label.contextWindow" data-i18n-aria-label="label.contextWindowUsage" title="Context window" role="img" aria-label="Context window usage">
              <svg viewBox="0 0 20 20" width="18" height="18" aria-hidden="true">
                <circle class="cg-track" cx="10" cy="10" r="8" fill="none" stroke-width="3"></circle>
                <circle id="contextGaugeArc" class="cg-arc" cx="10" cy="10" r="8" fill="none" stroke-width="3" stroke-linecap="round" transform="rotate(-90 10 10)" stroke-dasharray="50.265" stroke-dashoffset="50.265"></circle>
              </svg>
              <span id="contextGaugeLabel" class="cg-label">0%</span>
            </div>
            <button id="vimButton" class="icon-button" data-i18n-title="action.vim" data-i18n-aria-label="action.vim" title="VIM input mode" aria-label="VIM input mode">⌨</button>
            <button id="voiceButton" class="icon-button" data-i18n-title="action.voice" data-i18n-aria-label="action.voice" title="Voice input" aria-label="Voice input">🎤</button>
            <button id="attachButton" class="icon-button" data-i18n-title="action.attach" data-i18n-aria-label="action.attach" aria-label="Attach file">📎</button>
            <button id="stopButton" class="icon-button stop" data-i18n-title="action.stop" data-i18n-aria-label="action.stop" aria-label="Stop">⏹</button>
            <button id="sendButton" class="send-button" data-i18n-title="action.send" data-i18n-aria-label="action.send" aria-label="Send">➤</button>
          </div>
        </div>
      </div>
      <input id="fileInput" type="file" multiple hidden accept="image/*,audio/*,.txt,.md,.csv,.json,.js,.ts,.tsx,.jsx,.html,.css,.py,.java,.rs,.go,.yaml,.yml,.xml,.toml">
    </footer>
  </main>

  <script nonce="${nonce}" src="${messagingUri}"></script>
  <script nonce="${nonce}" src="${formatterUri}"></script>
  <script nonce="${nonce}" src="${mainUri}"></script>
  ${agentManagerUri ? `<script nonce="${nonce}" src="${agentManagerUri}"></script>` : ""}
</body>
</html>`;
}

export function createNonce(): string {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
  let value = "";
  for (let index = 0; index < 32; index += 1) value += alphabet[Math.floor(Math.random() * alphabet.length)];
  return value;
}
