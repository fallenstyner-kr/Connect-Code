/* global acquireVsCodeApi */
// ConnectMessaging — early-message queue prevents race where the extension posts
// init/restoreMessages before main.js finishes setting up its handler.
window.ConnectMessaging = (() => {
  const vscode = acquireVsCodeApi();
  const queue = [];
  let handler = null;

  // Listen immediately so no messages are lost
  window.addEventListener("message", (event) => {
    if (handler) {
      try { handler(event.data); } catch (err) { console.error("ConnectMessaging handler error:", err); }
    } else {
      queue.push(event.data);
    }
  });

  function post(type, payload = {}) {
    vscode.postMessage({ type, ...payload });
  }

  function onMessage(h) {
    handler = h;
    while (queue.length) {
      const message = queue.shift();
      try { handler(message); } catch (err) { console.error("ConnectMessaging handler error:", err); }
    }
  }

  /*
   * 웹뷰 상태 — 사이드바를 접었다 펴거나 창을 다시 열어도 남는 작은 화면 선호(자동 스크롤 등, 2026-11-18).
   * VS Code 는 이 값을 보관하고, VS2022 shim 은 이 창이 떠 있는 동안만 들고 있다. 없거나 실패하면 `undefined` / 무시.
   */
  function getState() {
    try {
      return typeof vscode.getState === "function" ? vscode.getState() : undefined;
    } catch (_error) {
      return undefined;
    }
  }

  function setState(value) {
    try {
      if (typeof vscode.setState === "function") vscode.setState(value);
    } catch (_error) {
      // 남기지 못해도 화면은 그대로 쓴다.
    }
  }

  return { post, onMessage, getState, setState };
})();
