// Connect Code 데스크톱 고도화 모듈 (Phase A · B · C · D).
// overlay.js 직후에 주입되며 window.__connectDesktopInternal 을 공유한다.
(function () {
  "use strict";
  if (window.__connectDesktopEnhancements) return;
  var I = window.__connectDesktopInternal;
  if (!I) return;

  var ko = I.isKo ? I.isKo() : I.ko;
  var post = I.post;
  var el = I.el;
  var field = I.field;
  var select = I.select;
  var textInput = I.textInput;

  // ── 공통 상태 ────────────────────────────────────────────────────────────────
  var state = {
    theme: "dark",
    slashCommands: [],
    connection: { ok: null, modelsCount: 0, model: "", baseUrl: "", activeProfile: "" },
    undoStatus: { undoCount: 0, redoCount: 0, checkpoints: [], redoCheckpoints: [] },
    promptLibrary: [],
    terminalHistory: [],
    terminalHistIdx: -1,
    terminalRunning: false,
    terminalCwd: "",
    lastUsageMetrics: null,
    sessionPinnedMap: {},
    // H-7: 서버 이름별 연결 테스트 콜백 — 단일 슬롯이면 서버 A·B 를 연달아 눌렀을 때 A 의 단추가 영구 비활성으로 남았다.
    mcpTestCbs: {},
    searchWorkspaceCb: null,
    searchWorkspaceReqId: 0,
    searchWorkspaceSeq: 0,
    brainReadCb: null,
    brainListCb: null,
    // 답을 기다리는 노트 저장 — 요청 번호 → 처리 함수. 검색 답과 섞이지 않고, 저장한 그 노트에만 적용된다.
    brainSaveCbs: {},
    brainSaveSeq: 0,
    brainPathErrCb: null,
    sessionSearchCb: null,
    pendingJumpLine: null,
    pendingQueue: [],
    isRunning: false,
    corruptConfig: null
  };
  var toolbarRefs = null;
  var explorerEnhRefs = null;
  var termRefs = null;

  // ── 0. 스타일 주입 ──────────────────────────────────────────────────────────
  function ensureEnhancementStyle() {
    if (document.getElementById("connectDesktopEnhStyle")) return;
    if (!document.head) return;
    var s = el("style", { id: "connectDesktopEnhStyle" });
    s.textContent =
      /* BUG-013: .topbar 가 채팅 스크롤 시 줄어들어 2줄 툴바가 좌측 탐색기 헤더를 덮어쓰는 현상 방지 + 1280px 단일 행 정렬 */
      ".topbar{flex:0 0 auto!important;flex-shrink:0!important;height:auto!important;position:relative;z-index:20}" +
      ".toolbar{gap:5px!important}" +
      ".toolbar .mode-select{min-width:96px!important;max-width:138px!important;height:30px!important;padding:0 8px!important;font-size:12px!important}" +
      ".toolbar .model-select{min-width:128px!important;max-width:210px!important;height:30px!important;padding:0 8px!important;font-size:12px!important}" +
      ".toolbar .profile-button,.toolbar .icon-button{width:30px!important;min-width:30px!important;max-width:30px!important;height:30px!important;flex:0 0 30px!important;font-size:14px!important}" +
      "body:not(.vscode-light) #engineButton{filter:brightness(1.55)}" +
      /* 멀티에이전트 미활성 상태에서 빈 #ccAmLiveChip 대시(-) 노출 차단 */
      ".cc-am-live-chip{display:none!important}" +
      ".cc-am-live-chip.is-show{display:inline-flex!important}" +
      /* Diff · Second Brain 등 .connect-vsc-modal 의 createModalShell 헤더 좌측 패딩 보정 */
      ".session-modal.connect-vsc-modal > .session-modal-head{padding:12px 16px!important;margin:0!important;width:100%;box-sizing:border-box;border-bottom:1px solid var(--line);background:var(--panel-2);flex:0 0 auto}" +
      /* 상단 연결 상태 칩 & 확장 버튼 */
      ".connect-enh-conn-chip{display:inline-flex;align-items:center;gap:5px;height:28px;padding:0 8px;border-radius:14px;" +
      "border:1px solid var(--line);background:var(--panel-2);color:var(--text);font:inherit;font-size:11.5px;font-weight:600;" +
      "cursor:pointer;white-space:nowrap;max-width:140px;overflow:hidden;text-overflow:ellipsis}" +
      ".connect-enh-conn-chip:hover{border-color:var(--accent)}" +
      ".connect-enh-dot{width:8px;height:8px;border-radius:50%;flex:0 0 8px;background:#888}" +
      ".connect-enh-dot.is-ok{background:#34d399;box-shadow:0 0 6px rgba(52,211,153,.6)}" +
      ".connect-enh-dot.is-warn{background:#fbbf24}" +
      ".connect-enh-dot.is-err{background:#f87171}" +
      /* 동작 중(Running) 인디케이터 — 2x2 네모 점 회전 + 깜박이는 Running 텍스트 */
      ".connect-enh-run-chip{display:none;align-items:center;gap:6px;height:28px;padding:0 9px;border-radius:14px;" +
      "border:1px solid rgba(40,182,166,.65);background:rgba(40,182,166,.14);color:var(--accent-fg,#2dd4bf);" +
      "font:inherit;font-size:11.5px;font-weight:700;white-space:nowrap;flex:0 0 auto;user-select:none}" +
      ".connect-enh-run-chip.is-running{display:inline-flex}" +
      ".connect-enh-desktop-chip{display:none;align-items:center;height:28px;padding:0 10px;border-radius:14px;font-size:12px;font-weight:600;color:#7c2d12;background:#fed7aa;border:1px solid #fb923c}" +
      ".connect-enh-desktop-chip.is-active{display:inline-flex}" +
      ".connect-enh-compact{position:fixed;top:0;left:0;right:0;bottom:0;z-index:2147483647;display:flex;align-items:center;justify-content:center;gap:12px;font-size:12px;font-weight:600;color:#7c2d12;background:#fed7aa}" +
      ".cc-desktop-dryrun{margin:6px 10px;padding:8px 12px;border:1px dashed #60a5fa;border-radius:8px}" +
      ".cc-desktop-dryrun-badge{font-size:12px;font-weight:700;color:#7db8fc;margin-bottom:4px}body.vscode-light .cc-desktop-dryrun-badge{color:#1d4ed8}" +
      ".cc-desktop-dryrun-note{font-size:12px;opacity:.85;margin-top:4px}" +
      ".connect-enh-emergency{margin:6px 10px;padding:8px 12px;border-radius:8px;font-size:12px;font-weight:600;color:#fff;background:#b91c1c;cursor:pointer}" +
      ".cc-desktop-card{margin:8px 0;padding:8px 10px;border:1px solid var(--vscode-focusBorder,#fb923c);border-radius:6px}" +
      ".cc-desktop-window{font-weight:600;margin-bottom:6px;word-break:break-all}" +
      ".cc-desktop-why{display:flex;flex-wrap:wrap;gap:4px;margin-bottom:6px}" +
      ".cc-desktop-chip{padding:1px 8px;border-radius:10px;background:#fecaca;color:#7f1d1d;font-size:11px;font-weight:600}" +
      ".cc-desktop-failed{margin:8px 0;padding:6px 10px;border:1px solid #b91c1c;border-radius:6px;color:#b91c1c;font-weight:600}" +
      ".cc-desktop-steps{margin:0;padding-left:22px}" +
      ".cc-desktop-steps li.is-risky strong{color:#b91c1c}" +
      ".cc-desktop-detail{margin:2px 0 6px;white-space:pre-wrap;word-break:break-all;font-family:inherit;font-size:12px;opacity:.9}" +
      ".cc-desktop-preview{display:block;margin-top:6px;max-width:100%;image-rendering:pixelated;border:1px solid rgba(128,128,128,.5)}" +
      ".connect-enh-sq-spinner{display:grid;grid-template-columns:repeat(2,4px);grid-template-rows:repeat(2,4px);gap:2px;width:10px;height:10px;flex:0 0 10px;animation:connectSqSpin 1.6s linear infinite}" +
      ".connect-enh-sq-dot{width:4px;height:4px;border-radius:1px;background:currentColor;opacity:.25;animation:connectSqPulse 1s ease-in-out infinite}" +
      ".connect-enh-sq-dot.d1{animation-delay:0s}" +
      ".connect-enh-sq-dot.d2{animation-delay:.25s}" +
      ".connect-enh-sq-dot.d4{animation-delay:.5s}" +
      ".connect-enh-sq-dot.d3{animation-delay:.75s}" +
      ".connect-enh-run-text{animation:connectRunBlink 1.1s ease-in-out infinite}" +
      "@keyframes connectSqSpin{0%{transform:rotate(0deg)}100%{transform:rotate(360deg)}}" +
      "@keyframes connectSqPulse{0%,100%{opacity:.22;transform:scale(.82)}40%{opacity:1;transform:scale(1.08)}}" +
      "@keyframes connectRunBlink{0%,100%{opacity:1}50%{opacity:.35}}" +
      "body.vscode-light .connect-enh-run-chip{color:#0f766e;background:rgba(15,118,110,.1);border-color:rgba(15,118,110,.45)}" +
      ".connect-enh-tbtn{position:relative;display:inline-flex;align-items:center;justify-content:center;width:28px;height:28px;" +
      "min-width:28px;padding:0;border-radius:6px;border:1px solid var(--line);background:var(--panel-2);color:var(--text);" +
      "font:inherit;font-size:13px;cursor:pointer;flex:0 0 auto}" +
      ".connect-enh-tbtn:hover{border-color:var(--accent);background:var(--surface-hover)}" +
      ".connect-enh-tbtn:disabled{opacity:.42;cursor:not-allowed}" +
      ".connect-enh-tbadge{position:absolute;top:-4px;right:-4px;min-width:14px;height:14px;padding:0 3px;border-radius:7px;" +
      "background:var(--accent,#28b6a6);color:#061a18;font-size:9.5px;font-weight:800;display:none;align-items:center;justify-content:center}" +
      ".connect-enh-tbadge.is-show{display:inline-flex}" +
      /* Git 상태 배지 */
      ".connect-dt-git-badge{margin-left:auto;padding:0 4px;border-radius:3px;font-size:10px;font-weight:700;font-family:ui-monospace,Consolas,monospace;flex:0 0 auto}" +
      ".connect-dt-git-badge.is-m{color:#f59e0b;background:rgba(245,158,11,.14)}" +
      ".connect-dt-git-badge.is-a{color:#34d399;background:rgba(52,211,153,.14)}" +
      ".connect-dt-git-badge.is-d{color:#f87171;background:rgba(248,113,113,.14)}" +
      ".connect-dt-git-badge.is-u{color:#38bdf8;background:rgba(56,189,248,.14)}" +
      ".connect-dt-git-branch{display:inline-flex;align-items:center;gap:3px;padding:1px 6px;border-radius:10px;font-size:10.5px;" +
      "background:rgba(40,182,166,.14);color:var(--accent-fg,#28b6a6);font-weight:600;max-width:110px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      /* 탐색기 탭(트리/검색) & 프로젝트 검색 */
      ".connect-enh-exp-tabs{display:flex;gap:4px;padding:6px 8px 0;border-bottom:1px solid var(--line)}" +
      ".connect-enh-exp-tab{flex:1;padding:5px 6px;font:inherit;font-size:11.5px;font-weight:600;border:none;border-bottom:2px solid transparent;" +
      "background:transparent;color:var(--muted);cursor:pointer}" +
      ".connect-enh-exp-tab.is-active{color:var(--accent-fg,#28b6a6);border-bottom-color:var(--accent,#28b6a6)}" +
      ".connect-enh-search-pane{display:none;flex:1 1 auto;min-height:0;flex-direction:column;gap:6px;padding:8px;overflow:hidden}" +
      ".connect-enh-search-pane.is-open{display:flex}" +
      ".connect-enh-search-results{flex:1 1 auto;min-height:0;overflow-y:auto;display:flex;flex-direction:column;gap:6px}" +
      ".connect-enh-sfile{border:1px solid var(--line);border-radius:6px;overflow:hidden;background:var(--panel-2)}" +
      ".connect-enh-sfile-head{padding:4px 8px;font-size:11.5px;font-weight:700;background:rgba(128,128,128,.08);display:flex;justify-content:space-between;gap:6px}" +
      ".connect-enh-shit{display:flex;gap:6px;padding:4px 8px;font-family:ui-monospace,Consolas,monospace;font-size:11px;cursor:pointer;border-top:1px solid rgba(128,128,128,.12);text-align:left;width:100%;background:transparent;color:var(--text);border-left:none;border-right:none;border-bottom:none}" +
      ".connect-enh-shit:hover{background:rgba(40,182,166,.12)}" +
      ".connect-enh-sline{color:var(--accent-fg,#28b6a6);flex:0 0 auto;min-width:28px;text-align:right}" +
      ".connect-enh-stext{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      /* / 및 @ 자동완성 플로팅 팝업 */
      ".connect-enh-ac{position:fixed;z-index:12000;min-width:280px;max-width:460px;max-height:260px;overflow-y:auto;" +
      "border-radius:8px;border:1px solid var(--line);background:var(--panel,#161b22);color:var(--text);" +
      "box-shadow:0 12px 32px rgba(0,0,0,.45);padding:4px;display:none}" +
      ".connect-enh-ac.is-open{display:block}" +
      ".connect-enh-ac-item{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:6px 9px;border-radius:5px;cursor:pointer;font-size:12.5px}" +
      ".connect-enh-ac-item:hover,.connect-enh-ac-item.is-sel{background:rgba(40,182,166,.18);color:var(--text)}" +
      ".connect-enh-ac-cmd{font-family:ui-monospace,Consolas,monospace;font-weight:700;color:var(--accent-fg,#28b6a6);white-space:nowrap}" +
      ".connect-enh-ac-desc{font-size:11.5px;color:var(--muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      /* 프롬프트 라이브러리 칩 바 — 좁은 창(680px)에서 OS 기본 스크롤바가 입력창 테두리를 덮지 않게 숨김 */
      ".connect-enh-pbar{display:flex;align-items:center;gap:5px;padding:0 2px 6px;overflow-x:auto;scrollbar-width:none;-ms-overflow-style:none}" +
      ".connect-enh-pbar::-webkit-scrollbar{display:none;height:0}" +
      /* 22차 QA BUG-004: 숨긴 스크롤바 탓에 마지막 칩("⚙ 템플릿")이 화면 밖으로 잘려도 더 끌 수
         있다는 표시가 전혀 없었다. 주석이 가리키던 680px 가 실제로는 640px 문턱 밖(640<680)이라
         줄바꿈이 걸리지 않던 게 원인 — 데스크톱 창의 최소 너비(720px, main.rs with_min_inner_size)
         아래에서는 항상 줄바꿈되도록 문턱을 680px 로 올린다. */
      "@media (max-width:680px){.connect-enh-pbar{flex-wrap:wrap;overflow-x:visible}.connect-enh-pchip{white-space:normal;word-break:break-word}}" +
      /* 상단 ⋯ 도구 오버플로 팝오버 & 손상 설정 복구 배너 & Usage check 기본 숨김 */
      ".connect-enh-more-wrap{position:relative;display:inline-flex;align-items:center}" +
      ".connect-enh-more-menu{position:fixed;z-index:13000;min-width:210px;padding:5px;border-radius:8px;border:1px solid var(--line);background:var(--panel,#161b22);box-shadow:0 12px 32px rgba(0,0,0,.45);display:none;flex-direction:column;gap:2px}" +
      ".connect-enh-more-menu.is-open{display:flex}" +
      ".connect-enh-more-item{display:flex;align-items:center;gap:8px;width:100%;padding:7px 10px;border:none;border-radius:5px;background:transparent;color:var(--text);font:inherit;font-size:12.5px;text-align:left;cursor:pointer;white-space:nowrap}" +
      ".connect-enh-more-item:hover{background:var(--surface-hover);color:var(--accent-fg,#28b6a6)}" +
      ".connect-corrupt-banner{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;padding:8px 12px;margin:8px 14px 0;border-radius:8px;border:1px solid rgba(248,113,113,.55);background:rgba(248,113,113,.13);color:var(--text);font-size:12px}" +
      ".connect-enh-hide-usage{display:none!important}" +
      ".connect-enh-pchip{font:inherit;font-size:11px;padding:3px 9px;border-radius:12px;border:1px solid var(--line);" +
      "background:var(--panel-2);color:var(--text);cursor:pointer;white-space:nowrap;flex:0 0 auto}" +
      ".connect-enh-pchip:hover{border-color:var(--accent);color:var(--accent-fg,#28b6a6)}" +
      /* 세션 모달 확장(검색 · 고정 · 삭제) */
      ".connect-enh-sess-search{display:flex;gap:6px;margin-bottom:8px}" +
      ".connect-enh-sess-actions{display:inline-flex;gap:4px;margin-left:6px;flex:0 0 auto}" +
      ".connect-enh-sess-btn{font:inherit;font-size:11px;padding:2px 6px;border-radius:4px;border:1px solid var(--line);background:transparent;color:var(--text);cursor:pointer}" +
      ".connect-enh-sess-btn:hover{border-color:var(--accent)}" +
      ".connect-enh-sess-btn.is-pinned{border-color:var(--accent);background:rgba(40,182,166,.16);color:var(--accent-fg,#28b6a6)}" +
      ".connect-enh-sess-btn.is-del:hover{border-color:#f87171;color:#f87171}" +
      /* 다중 탭 모달리스 편집기 */
      ".connect-mt-tabs{display:flex;align-items:center;gap:2px;padding:4px 8px 0;background:var(--surface-sunken,#0d1015);border-bottom:1px solid var(--line);overflow-x:auto;flex:0 0 auto}" +
      /* 저장하지 않은 탭은 점과 함께 색으로도 알린다. */
      ".connect-mt-tab.is-dirty{color:var(--warning-fg,#f59e0b);font-weight:700}" +
      ".connect-mt-tab{display:inline-flex;align-items:center;gap:6px;padding:5px 10px;border-radius:6px 6px 0 0;font-size:12px;" +
      "border:1px solid transparent;border-bottom:none;background:transparent;color:var(--muted);cursor:pointer;white-space:nowrap;max-width:190px}" +
      ".connect-mt-tab.is-active{background:var(--panel);color:var(--text);border-color:var(--line);font-weight:600}" +
      ".connect-mt-tab-x{border:none;background:transparent;color:inherit;cursor:pointer;padding:0 2px;font-size:12px;opacity:.7}" +
      ".connect-mt-tab-x:hover{opacity:1;color:#f87171}" +
      ".connect-mt-ext-banner{display:none;align-items:center;justify-content:space-between;gap:8px;padding:6px 10px;background:rgba(245,158,11,.15);border-bottom:1px solid rgba(245,158,11,.4);font-size:12px}" +
      ".connect-mt-ext-banner.is-show{display:flex}" +
      ".connect-mt-findbar{display:none;align-items:center;flex-wrap:wrap;gap:6px;padding:6px 10px;background:var(--panel-2);border-bottom:1px solid var(--line);font-size:12px}" +
      ".connect-mt-findbar.is-open{display:flex}" +
      ".connect-mt-findbar input{min-height:26px;padding:2px 7px;font-size:12px;width:150px}" +
      ".connect-mt-editor-wrap{display:flex;flex:1 1 auto;min-height:0;overflow:hidden;border:1px solid var(--line);border-radius:6px;background:var(--surface-sunken,#0d1015)}" +
      /* 아래 여백: 편집 칸의 가로 스크롤 막대만큼 더 굴러야 맨 아래에서도 줄 번호가 맞는다. */
      ".connect-mt-gutter{width:46px;flex:0 0 46px;padding:10px 6px 40px 4px;text-align:right;font-family:ui-monospace,Consolas,monospace;font-size:12.5px;line-height:1.5;color:var(--muted);user-select:none;overflow:hidden;border-right:1px solid var(--line);background:rgba(128,128,128,.05);white-space:pre}" +
      /* 공용 main.css 의 `textarea{max-height:150px}` 는 채팅 입력칸용이다 — 창을 채우는 편집 칸은 푼다.
         contain:strict 는 긴 파일에서 입력할 때 바깥 배치를 다시 하지 않게 한다. */
      ".connect-mt-textarea{flex:1 1 auto;min-width:0;min-height:0;max-height:none;border:none!important;border-radius:0!important;outline:none;resize:none;padding:10px 12px;font-family:ui-monospace,Consolas,monospace;font-size:12.5px;line-height:1.5;background:transparent;color:var(--text);tab-size:2;white-space:pre;overflow:auto;contain:strict}" +
      ".connect-mt-highlight{flex:1 1 auto;min-width:0;min-height:0;margin:0;padding:10px 12px;font-family:ui-monospace,Consolas,monospace;font-size:12.5px;line-height:1.5;overflow:auto;color:var(--text);white-space:pre;display:none}" +
      ".connect-mt-hl-kw{color:#c084fc;font-weight:600}.connect-mt-hl-str{color:#86efac}.connect-mt-hl-com{color:#6b7280;font-style:italic}.connect-mt-hl-num{color:#fbbf24}" +
      "body.vscode-light .connect-mt-hl-kw{color:#7c3aed}body.vscode-light .connect-mt-hl-str{color:#15803d}body.vscode-light .connect-mt-hl-com{color:#64748b}body.vscode-light .connect-mt-hl-num{color:#b45309}" +
      ".connect-dt-float-win.is-minimized{height:42px!important;min-height:42px!important;overflow:hidden!important}" +
      ".connect-dt-float-win.is-minimized .connect-mt-tabs,.connect-dt-float-win.is-minimized .connect-dt-float-body,.connect-dt-float-win.is-minimized .connect-dt-float-foot{display:none!important}" +
      ".connect-dt-float-win.is-maximized{left:12px!important;top:12px!important;width:calc(100vw - 24px)!important;height:calc(100vh - 24px)!important}" +
      /* 시각적 Diff 뷰어 */
      ".connect-diff-table{width:100%;border-collapse:collapse;font-family:ui-monospace,Consolas,monospace;font-size:12px;line-height:1.45}" +
      ".connect-diff-ln{width:40px;padding:1px 6px;text-align:right;color:var(--muted);user-select:none;border-right:1px solid var(--line);vertical-align:top}" +
      ".connect-diff-op{width:18px;padding:1px 4px;text-align:center;user-select:none;font-weight:700}" +
      ".connect-diff-txt{padding:1px 8px;white-space:pre-wrap;word-break:break-all}" +
      ".connect-diff-row-add{background:rgba(34,197,94,.16)}.connect-diff-row-add .connect-diff-op{color:#4ade80}" +
      ".connect-diff-row-del{background:rgba(239,68,68,.16)}.connect-diff-row-del .connect-diff-op{color:#f87171}" +
      "body.vscode-light .connect-diff-row-add{background:rgba(34,197,94,.2)}body.vscode-light .connect-diff-row-del{background:rgba(239,68,68,.18)}" +
      "body.vscode-light .connect-diff-row-add .connect-diff-op{color:#15803d}body.vscode-light .connect-diff-row-del .connect-diff-op{color:#b91c1c}" +
      "body.vscode-light .connect-kpi-val{color:#0b4f49}" +
      /* 하단 내장 터미널 드로어 + 높이 드래그 리사이저(UX-005) */
      ".connect-term-drawer{display:none;flex-direction:column;height:220px;min-height:130px;max-height:68vh;border-top:2px solid var(--accent,#28b6a6);background:var(--surface-sunken,#0d1015);color:var(--text);flex:0 0 auto;position:relative}" +
      ".connect-term-drawer.is-open{display:flex}" +
      ".connect-term-resizer{height:7px;flex:0 0 7px;cursor:ns-resize;background:var(--panel-2);display:flex;align-items:center;justify-content:center;user-select:none;touch-action:none;outline:none}" +
      ".connect-term-resizer::after{content:'';width:38px;height:2.5px;border-radius:2px;background:var(--muted,#6e7681);opacity:.55;transition:background .15s,opacity .15s}" +
      ".connect-term-resizer:hover::after,.connect-term-resizer:focus-visible::after,.connect-term-resizer.is-dragging::after{background:var(--accent,#28b6a6);opacity:1}" +
      ".connect-term-head{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:5px 10px;background:var(--panel-2);border-bottom:1px solid var(--line);font-size:12px;font-weight:600}" +
      ".connect-term-out{flex:1 1 auto;min-height:0;overflow-y:auto;padding:8px 10px;font-family:ui-monospace,Consolas,monospace;font-size:12px;line-height:1.45;white-space:pre-wrap;word-break:break-word}" +
      ".connect-term-form{display:flex;align-items:center;gap:6px;padding:6px 10px;border-top:1px solid var(--line);background:var(--panel)}" +
      ".connect-term-form input{flex:1 1 auto;font-family:ui-monospace,Consolas,monospace;font-size:12.5px;min-height:30px;padding:4px 8px}" +
      /* 커맨드 팔레트 */
      ".connect-cmd-backdrop{position:fixed;inset:0;z-index:13000;background:rgba(0,0,0,.48);display:flex;justify-content:center;align-items:flex-start;padding-top:11vh}" +
      ".connect-cmd-box{width:min(620px,92vw);max-height:70vh;display:flex;flex-direction:column;border-radius:10px;border:1px solid var(--line);background:var(--panel,#161b22);color:var(--text);box-shadow:0 18px 48px rgba(0,0,0,.55);overflow:hidden}" +
      ".connect-cmd-head{display:flex;align-items:center;gap:6px;border-bottom:1px solid var(--line);background:var(--panel-2);padding-right:8px}" +
      ".connect-cmd-input{flex:1 1 auto;min-width:0;border:none;padding:12px 14px;font:inherit;font-size:14px;background:transparent;color:var(--text);outline:none;box-sizing:border-box}" +
      ".connect-cmd-close{flex:0 0 auto;border:1px solid var(--line);background:transparent;color:var(--muted);border-radius:6px;width:28px;height:28px;font-size:13px;cursor:pointer;display:inline-flex;align-items:center;justify-content:center}" +
      ".connect-cmd-close:hover{color:var(--text);border-color:var(--accent)}" +
      ".connect-mcp-cmd{display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;overflow:hidden;word-break:break-all;font-family:ui-monospace,Consolas,monospace;font-size:11px;margin-top:4px;max-height:4.8em}" +
      ".connect-cmd-list{overflow-y:auto;padding:6px;display:flex;flex-direction:column;gap:2px}" +
      ".connect-cmd-row{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:8px 10px;border-radius:6px;cursor:pointer;font-size:13px;border:none;background:transparent;color:var(--text);text-align:left;width:100%}" +
      ".connect-cmd-row:hover,.connect-cmd-row.is-sel{background:rgba(40,182,166,.18)}" +
      ".connect-cmd-kbd{font-family:ui-monospace,Consolas,monospace;font-size:11px;padding:2px 6px;border-radius:4px;border:1px solid var(--line);color:var(--muted)}" +
      /* BUG-018: 성능 배지 (tok/s · TTFT) 를 응답 텍스트와 같은 줄에 붙이지 않고 별도 줄에 표시 */
      ".connect-perf-badge{display:flex;width:fit-content;align-items:center;gap:6px;margin-top:8px;padding:2px 8px;border-radius:10px;font-size:11px;font-family:ui-monospace,Consolas,monospace;color:var(--muted);background:rgba(128,128,128,.1);border:1px solid rgba(128,128,128,.18)}" +
      ".connect-kpi-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(130px,1fr));gap:8px;margin-bottom:8px}" +
      ".connect-kpi-card{padding:10px 12px;border-radius:8px;border:1px solid var(--line);background:var(--panel-2);display:flex;flex-direction:column;gap:3px}" +
      ".connect-kpi-val{font-size:18px;font-weight:800;color:var(--accent-fg,#28b6a6)}" +
      ".connect-kpi-lbl{font-size:11px;color:var(--muted)}" +
      /* Second Brain 분할 뷰 */
      /* 낮은 창에서는 목록 · 편집 칸이 줄어든다 — "노트 저장" 이 창 밖으로 밀리지 않게 (49차 BUG-091). */
      ".connect-brain-split{display:grid;grid-template-columns:240px 1fr;grid-template-rows:minmax(0,1fr);gap:10px;flex:1 1 auto;min-height:150px;max-height:56vh}" +
      "@media (max-width:680px){.connect-brain-split{grid-template-columns:1fr;grid-template-rows:minmax(50px,1fr) minmax(0,3fr);min-height:220px}}" +
      ".connect-brain-list{border:1px solid var(--line);border-radius:6px;overflow-y:auto;padding:6px;display:flex;flex-direction:column;gap:4px;background:var(--surface-sunken,#0d1015)}" +
      ".connect-brain-item{padding:7px 8px;border-radius:5px;border:1px solid transparent;background:transparent;color:var(--text);text-align:left;cursor:pointer;font:inherit;font-size:12px}" +
      ".connect-brain-item:hover,.connect-brain-item.is-active{background:rgba(40,182,166,.14);border-color:var(--accent)}" +
      /* BUG-011: 라이트 테마(body.vscode-light) 오버라이드 */
      /* 밝은 바탕의 글 대비 4.5:1 이상 (49차 BUG-107) */
      "body.vscode-light .connect-enh-more-item:hover,body.vscode-light .connect-enh-pchip:hover{color:#0f5e56}" +
      "body.vscode-light .connect-dt-git-badge.is-m{color:#7c4f00}body.vscode-light .connect-dt-git-badge.is-a{color:#04603f}" +
      "body.vscode-light .connect-dt-git-badge.is-d{color:#a50011}body.vscode-light .connect-dt-git-badge.is-u{color:#075985}" +
      "body.vscode-light .connect-enh-sess-btn.is-del:hover,body.vscode-light .connect-mt-tab-x:hover{color:#a50011}" +
      "body.vscode-light .connect-enh-ac{background:var(--panel,#ffffff);box-shadow:0 10px 28px rgba(15,23,42,.18)}" +
      "body.vscode-light .connect-cmd-box{background:var(--panel,#ffffff);box-shadow:0 16px 40px rgba(15,23,42,.22)}" +
      "body.vscode-light .connect-mt-tabs,body.vscode-light .connect-mt-editor-wrap,body.vscode-light .connect-term-drawer,body.vscode-light .connect-brain-list{background:var(--surface-sunken,#f8fafc)}" +
      "body.vscode-light .connect-enh-tbadge{color:#ffffff;background:#0f766e}" +
      /* 대기 중인 명령어 인라인 버튼 & 상단 대기열 바 */
      ".msg-queued-tag{display:flex!important;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:6px}" +
      ".connect-pq-inline-actions{display:inline-flex;align-items:center;gap:4px;margin-left:auto}" +
      ".connect-pq-btn{font:inherit;font-size:11px;font-weight:600;padding:2px 7px;border-radius:5px;border:1px solid var(--line,#2a3240);background:var(--panel-2,#1c222d);color:var(--text,#e6edf3);cursor:pointer;line-height:1.35;white-space:nowrap}" +
      ".connect-pq-btn:hover{border-color:var(--accent,#28b6a6)}" +
      ".connect-pq-btn.is-run{border-color:rgba(40,182,166,.55);background:rgba(40,182,166,.16);color:var(--accent-fg,#2dd4bf)}" +
      ".connect-pq-btn.is-run:hover{background:rgba(40,182,166,.28)}" +
      ".connect-pq-btn.is-cancel{border-color:rgba(248,113,113,.45);color:#f87171}" +
      ".connect-pq-btn.is-cancel:hover{background:rgba(248,113,113,.16)}" +
      "body.vscode-light .connect-pq-btn.is-run{color:#0f766e}" +
      "body.vscode-light .connect-pq-btn.is-cancel{color:#a50011}" +
      "#chat{padding-bottom:16px}" +
      ".connect-pq-bar{display:none;flex-direction:column;gap:5px;margin:6px 10px 6px;padding:7px 10px;border-radius:8px;border:1px solid rgba(40,182,166,.4);background:var(--panel-2,#161c26);color:var(--text);font-size:12px;flex:0 0 auto;position:relative;z-index:5}" +
      ".connect-pq-bar.is-show{display:flex}" +
      ".connect-pq-bar-head{display:flex;align-items:center;justify-content:space-between;gap:8px;font-size:11.5px;font-weight:700;color:var(--accent-fg,#28b6a6)}" +
      ".connect-pq-row{display:flex;align-items:center;gap:6px;padding:4px 6px;border-radius:6px;background:rgba(128,128,128,.08)}" +
      ".connect-pq-idx{font-family:ui-monospace,Consolas,monospace;font-size:10.5px;color:var(--muted);flex:0 0 auto}" +
      ".connect-pq-text{flex:1 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:12px}" +
      "#voiceButton{display:none!important}" +
      ".connect-onboard-banner{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:10px 14px;margin:8px 12px 0;border-radius:10px;border:1px solid rgba(255,179,71,.45);background:rgba(255,179,71,.1);color:var(--text);font-size:12.5px;line-height:1.45;flex-wrap:wrap}" +
      "body.vscode-light .connect-onboard-banner{background:#fff8eb;border-color:#e0a136}" +
      ".connect-onboard-msg{display:flex;flex-direction:column;gap:2px;flex:1 1 260px;min-width:0}" +
      ".connect-onboard-msg strong{font-size:12.5px;font-weight:700}" +
      ".connect-onboard-msg span{font-size:11.5px;color:var(--muted);overflow-wrap:anywhere;word-break:break-word}" +
      ".connect-onboard-actions{display:flex;align-items:center;gap:6px;flex:0 0 auto}" +
      ".connect-onboard-btn{font:inherit;font-size:12px;font-weight:600;padding:5px 10px;border-radius:7px;border:1px solid var(--border);background:var(--panel);color:var(--text);cursor:pointer}" +
      ".connect-onboard-btn:hover{border-color:var(--accent,#28b6a6)}" +
      ".connect-onboard-btn.primary{background:var(--accent,#28b6a6);color:#071817;border-color:transparent}" +
      ".connect-onboard-close{font:inherit;font-size:13px;padding:3px 7px;border-radius:6px;border:1px solid transparent;background:transparent;color:var(--muted);cursor:pointer}" +
      ".connect-onboard-close:hover{color:var(--text);border-color:var(--border)}" +
      /* P3-1: 공용 webview 의 'R' 다시 생성 버튼을 명확한 라벨로 확장 */
      /* 공용 `.icon-button{width:36px!important}` 규칙보다 구체적이어야 글자가 잘리지 않는다 (BUG-012). */
      ".icon-button.regen-button.connect-enh-regen-btn{width:auto!important;min-width:auto!important;max-width:none!important;flex:0 0 auto!important;align-self:flex-start!important;justify-self:start!important;margin:6px 0 2px 4px!important;padding:0 9px!important;height:24px!important;font-size:11.5px!important;font-weight:600!important;display:inline-flex!important;align-items:center!important;gap:4px!important;white-space:nowrap!important}" +
      /* K-5: 중단된 미완료 입력 복원 알림 배너 */
      ".connect-enh-draft-banner{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:7px 12px;margin:0 12px 6px;border-radius:8px;border:1px solid rgba(56,189,248,.45);background:rgba(56,189,248,.12);color:var(--text);font-size:12px;line-height:1.4}" +
      "body.vscode-light .connect-enh-draft-banner{background:#f0f9ff;border-color:#0284c7}";
    document.head.appendChild(s);
  }

  /* K-4: 모델 0건 / 401 인증 실패 시 #modelSelect 가 빈 박스로 남지 않도록 안내 옵션을 유지한다. */
  function syncEmptyModelPlaceholder() {
    var msel = document.getElementById("modelSelect");
    if (!msel) return;
    var hasReal = Array.prototype.some.call(msel.options || [], function (o) { return Boolean(o.value); });
    if (hasReal) return;
    var c = state.connection || {};
    if (c.ok === false || !c.modelsCount || msel.options.length === 0) {
      // 첫 조회가 끝나기 전에는 "없음" 이 아니라 확인 중이다 (BUG-609).
      var label = c.ok !== true && c.ok !== false
        ? (ko ? "(모델 확인 중…)" : "(Checking models…)")
        : c.ok === false
          ? (ko ? "(서버에 연결되지 않음)" : "(Server not reachable)")
          : (ko ? "(모델 없음 — 서버 설정 필요)" : "(No models — configure server)");
      if (msel.options.length === 1 && msel.options[0].disabled && msel.options[0].textContent === label) {
        return;
      }
      msel.innerHTML = "";
      msel.appendChild(el("option", { value: "", disabled: "disabled", selected: "selected" }, label));
    }
  }

  /* 서버 목록에 없는 모델 이름도 쓰는 그대로 보인다 — 없으면 선택 칸이 첫 모델로 바뀐 것처럼 보인다(49차 BUG-045). */
  function keepUnlistedModel(listed, selected) {
    var msel = document.getElementById("modelSelect");
    if (!msel || !selected || !Array.isArray(listed) || !listed.length || listed.indexOf(selected) >= 0) return;
    msel.appendChild(el("option", { value: selected }, selected + (ko ? " (서버 목록에 없는 모델입니다)" : " (not in the server's list)")));
    msel.value = selected;
  }

  /* P3-1: 공용 webview 자산(RUST/webview)을 수정하지 않고 Desktop 오버레이에서 'R' 다시 생성 버튼을 개선한다. */
  function enhanceRegenButtons(forceRefresh) {
    var chat = document.getElementById("chat");
    if (!chat) return;
    var sel = forceRefresh ? "button.regen-button" : "button.regen-button:not([data-connect-enh-regen])";
    var btns = chat.querySelectorAll(sel);
    btns.forEach(function (btn) {
      btn.dataset.connectEnhRegen = "1";
      btn.classList.add("connect-enh-regen-btn");
      var label = ko ? "↻ 다시 생성" : "↻ Regenerate";
      var raw = (btn.textContent || "").trim();
      if (forceRefresh || !raw || raw === "R" || raw === "↻" || raw === "↻ 다시 생성" || raw === "↻ Regenerate") {
        btn.textContent = label;
      }
      var curTitle = (btn.title || "").trim();
      if (forceRefresh || !curTitle || curTitle === "R" || curTitle === "이 응답 다시 생성" || curTitle === "Regenerate this response") {
        btn.title = ko ? "이 응답 다시 생성" : "Regenerate this response";
      }
      btn.setAttribute("aria-label", label);
    });
  }

  function renderOnboardingBanner() {
    var mainEl = document.querySelector("main.main");
    if (!mainEl) return;
    var existing = document.getElementById("connectOnboardingBanner");
    var c = state.connection || {};
    var noModels = Boolean(c.ok === true && Number(c.modelsCount || 0) === 0);
    // 파일 전체가 깨진 경우는 아래 손상 배너(복구 버튼 포함)가 맡는다 — 같은 내용의 배너가 둘 뜨지 않게 한다
    // (39차 QA BUG-006). 그때의 연결 실패도 손상 때문이라 "서버를 먼저 설정하세요" 안내를 따로 띄우지 않는다.
    // 손상 배너를 닫으면 이 안내가 다시 그려진다.
    var corruptShown = Boolean(state.corruptConfig && state.corruptConfig.error);
    var configError = (c.configError && !corruptShown) ? String(c.configError) : "";
    var shouldShow = Boolean((c.ok === false || noModels || configError) && !state.onboardingDismissed && !corruptShown);
    if (!existing && !shouldShow) return;
    if (!existing) {
      existing = el("div", {
        id: "connectOnboardingBanner",
        class: "connect-onboard-banner",
        role: "region",
        "aria-label": ko ? "LLM 서버 연결 안내" : "LLM server setup notice"
      });
      var chatEl = document.getElementById("chat");
      mainEl.insertBefore(existing, chatEl || mainEl.firstChild);
    }
    existing.setAttribute("aria-label", ko ? "LLM 서버 연결 안내" : "LLM server setup notice");
    if (!shouldShow) {
      existing.style.display = "none";
      var oldClose = existing.querySelector(".connect-onboard-close");
      if (oldClose) oldClose.setAttribute("aria-label", ko ? "안내 닫기" : "Dismiss");
      return;
    }
    existing.style.display = "flex";
    existing.innerHTML = "";
    var msgBox = el("div", { class: "connect-onboard-msg" });
    var errText = c.error ? String(c.error) : "";
    var isAuthErr = Boolean(errText && (/401|403|unauthorized|forbidden|인증/i).test(errText));
    var titleText = configError
      ? !c.configPath
        ? (ko ? "⚠ 환경 변수(.env 포함)에 적은 모드를 쓸 수 없습니다" : "⚠ The mode set in an environment variable (or .env) cannot be used")
        : (ko ? "⚠ 설정 파일에 읽을 수 없는 값이 있습니다" : "⚠ A setting in the config file cannot be read")
      : noModels
        ? (ko ? "⚠ 연결된 서버에 로드된 모델이 없습니다" : "⚠ No models loaded on server")
        : (isAuthErr
          ? (ko ? "🔒 LLM 서버 인증이 필요합니다" : "🔒 LLM server authentication required")
          : (ko ? "🔌 LLM 서버에 연결되지 않았습니다" : "🔌 No LLM server connected"));
    msgBox.appendChild(el("strong", {}, titleText));
    var basePrefix = c.baseUrl ? ((ko ? "현재 주소: " : "Current baseUrl: ") + c.baseUrl + " — ") : "";
    var errDetail = errText ? (errText + " · ") : "";
    var guide = noModels
      ? (ko ? "설정 편집 또는 프로필 관리에서 사용 가능한 서버/모델을 선택하세요." : "Select a valid server or model in Settings or Server Profiles.")
      : (isAuthErr
        ? (ko ? "설정 편집 또는 프로필 관리에서 API 키를 입력·저장하세요." : "Enter and save a valid API key in Settings or Server Profiles.")
        : (ko ? "설정 편집 또는 프로필 관리에서 로컬 LLM(Ollama · LM Studio · vLLM)이나 API 키를 먼저 설정하세요." : "Configure a local LLM or API server in Settings or Server Profiles to start."));
    // 오류 문장에 이미 경로가 들어 있으면 다시 붙이지 않는다 (39차 QA BUG-006 — 경로가 두 번 나왔다).
    var configPathPart = (c.configPath && configError.indexOf(String(c.configPath)) < 0) ? (" · " + c.configPath) : "";
    var detail = configError
      ? configError + configPathPart + " — " +
        (!c.configPath
          ? (ko ? "환경 변수나 .env 를 고치거나, 설정 편집에서 모드를 골라 저장하세요." : "Correct the variable or .env, or choose the mode in Edit Settings and save.")
          : (ko ? "설정 편집에서 값을 고치거나 파일을 직접 수정하세요." : "Fix the value in Edit Settings or edit the file."))
      : basePrefix + errDetail + guide;
    msgBox.appendChild(el("span", {}, detail));

    var acts = el("div", { class: "connect-onboard-actions" });
    var settingsBtn = el("button", { type: "button", class: "connect-onboard-btn primary" }, ko ? "⚙ 설정 편집" : "⚙ Edit Settings");
    settingsBtn.addEventListener("click", function () { post({ type: "openSettings" }); });
    var profileBtn = el("button", { type: "button", class: "connect-onboard-btn" }, ko ? "🔌 프로필 관리" : "🔌 Server Profiles");
    profileBtn.addEventListener("click", function () { post({ type: "pickProfile" }); });
    var dismissBtn = el("button", {
      type: "button",
      class: "connect-onboard-close",
      "aria-label": ko ? "안내 닫기" : "Dismiss"
    }, "✕");
    dismissBtn.addEventListener("click", function () {
      state.onboardingDismissed = true;
      renderOnboardingBanner();
    });
    acts.appendChild(settingsBtn);
    acts.appendChild(profileBtn);
    acts.appendChild(dismissBtn);
    existing.appendChild(msgBox);
    existing.appendChild(acts);
  }

  // ── A-4: 테마 적용 & 영속화 ──────────────────────────────────────────────────
  var sysDarkMql = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
  function resolveIsLight(theme) {
    if (theme === "light") return true;
    if (theme === "dark") return false;
    return sysDarkMql ? !sysDarkMql.matches : false;
  }

  function applyTheme(theme, persist) {
    if (theme !== "dark" && theme !== "light" && theme !== "system") theme = "dark";
    state.theme = theme;
    var isLight = resolveIsLight(theme);
    if (document.body) {
      document.body.classList.toggle("vscode-light", isLight);
      document.body.classList.toggle("vscode-dark", !isLight);
    }
    // BUG-002: 스크롤바 · 입력 컨트롤이 다크 테마에서 흰색으로 남지 않게 브라우저에 현재 테마를 알린다.
    if (document.documentElement) document.documentElement.style.colorScheme = isLight ? "light" : "dark";
    var btn = document.getElementById("connectEnhThemeBtn");
    if (btn) {
      btn.textContent = theme === "light" ? "☀" : (theme === "system" ? "◐" : "🌙");
      btn.title = ko
        ? ("테마 전환 (현재: " + (theme === "light" ? "라이트" : theme === "system" ? "시스템 자동" : "다크") + ")")
        : ("Theme: " + theme);
    }
    if (typeof I.syncThemeContrastColors === "function") {
      I.syncThemeContrastColors();
    }
    if (persist) {
      post({ type: "desktop:saveUiState", theme: theme });
    }
  }

  if (sysDarkMql && typeof sysDarkMql.addEventListener === "function") {
    sysDarkMql.addEventListener("change", function () {
      if (state.theme === "system") applyTheme("system", false);
    });
  }

  // ── A-5 & B-1 & B-4 & C-1 & C-5: 상단 툴바 확장 버튼 ───────────────────────
  var toolbarInjected = false;
  function ensureToolbarWidgets() {
    if (toolbarInjected) return;
    var toolbar = document.querySelector(".toolbar");
    if (!toolbar) return;
    ensureEnhancementStyle();
    toolbarInjected = true;

    // 1) A-5: 실시간 서버 연결 상태 칩
    var connChip = el("button", {
      type: "button",
      id: "connectEnhConnChip",
      class: "connect-enh-conn-chip",
      title: ko ? "서버 연결 상태 확인 / 서버 프로필 관리 열기" : "Server connection status / Open Profiles"
    });
    connChip.appendChild(el("span", { class: "connect-enh-dot", id: "connectEnhConnDot" }));
    connChip.appendChild(el("span", { id: "connectEnhConnText" }, ko ? "확인 중" : "Checking"));
    connChip.addEventListener("click", function () {
      post({ type: "pickProfile" });
    });
    toolbar.appendChild(connChip);

    var runChip = el("div", {
      id: "connectEnhRunningChip",
      class: "connect-enh-run-chip",
      role: "status",
      "aria-live": "polite",
      title: ko ? "AI 응답 및 명령 실행 중" : "Running AI task"
    });
    var sqSpin = el("span", { class: "connect-enh-sq-spinner", "aria-hidden": "true" });
    sqSpin.appendChild(el("span", { class: "connect-enh-sq-dot d1" }));
    sqSpin.appendChild(el("span", { class: "connect-enh-sq-dot d2" }));
    sqSpin.appendChild(el("span", { class: "connect-enh-sq-dot d3" }));
    sqSpin.appendChild(el("span", { class: "connect-enh-sq-dot d4" }));
    runChip.appendChild(sqSpin);
    runChip.appendChild(el("span", { id: "connectEnhRunText", class: "connect-enh-run-text" }, ko ? "실행 중" : "Running"));
    toolbar.appendChild(runChip);
    // plan_skydive: 화면 제어 중 표시 — 평소에는 숨겨져 있다.
    toolbar.appendChild(el("div", { id: "connectEnhDesktopChip", class: "connect-enh-desktop-chip", role: "status", "aria-live": "polite" }));

    // 2) B-1: Undo / Redo / Diff 버튼
    var undoBtn = el("button", {
      type: "button",
      id: "connectEnhUndoBtn",
      class: "connect-enh-tbtn",
      title: ko ? "최근 AI 파일 변경 되돌리기 (Undo) — 작업 폴더 기준이라 대화를 바꿔도 유지됩니다" : "Undo last AI file changes (per work folder; kept across chats)",
      "aria-label": ko ? "최근 AI 파일 변경 되돌리기" : "Undo last AI file changes"
    }, "↩");
    undoBtn.appendChild(el("span", { class: "connect-enh-tbadge", id: "connectEnhUndoBadge" }, "0"));
    undoBtn.addEventListener("click", function () {
      post({ type: "desktop:runUndo" });
    });

    var redoBtn = el("button", {
      type: "button",
      id: "connectEnhRedoBtn",
      class: "connect-enh-tbtn",
      title: ko ? "되돌린 변경 다시 적용 (Redo)" : "Redo last undone file changes",
      "aria-label": ko ? "되돌린 변경 다시 적용" : "Redo last undone file changes"
    }, "↪");
    redoBtn.appendChild(el("span", { class: "connect-enh-tbadge", id: "connectEnhRedoBadge" }, "0"));
    redoBtn.addEventListener("click", function () {
      post({ type: "desktop:runRedo" });
    });

    var diffBtn = el("button", {
      type: "button",
      id: "connectEnhDiffBtn",
      class: "connect-enh-tbtn",
      title: ko ? "AI 파일 변경 Diff 및 체크포인트 브라우저" : "Visual Diff & Checkpoint Browser",
      "aria-label": ko ? "AI 변경 Diff 보기" : "Visual Diff & Checkpoint Browser"
    }, "±");
    diffBtn.addEventListener("click", function () {
      post({ type: "desktop:getUndoDiff", checkpointId: "" });
    });

    // 3) B-4: 내장 터미널 토글 + 신뢰 규칙 관리
    var termBtn = el("button", {
      type: "button",
      id: "connectEnhTermBtn",
      class: "connect-enh-tbtn",
      title: ko ? "내장 실행 터미널 토글 (Ctrl+`)" : "Toggle Integrated Terminal (Ctrl+`)",
      "aria-label": ko ? "내장 터미널 열기" : "Toggle Integrated Terminal"
    }, ">_");
    termBtn.style.fontSize = "11px";
    termBtn.style.fontWeight = "800";
    termBtn.addEventListener("click", toggleTerminalDrawer);

    var trustBtn = el("button", {
      type: "button",
      id: "connectEnhTrustBtn",
      class: "connect-enh-tbtn",
      title: ko ? "신뢰 규칙(trust.json) 관리" : "Manage Trust Rules",
      "aria-label": ko ? "신뢰 규칙 관리" : "Manage Trust Rules"
    }, "🛡");
    trustBtn.addEventListener("click", function () {
      post({ type: "desktop:getTrustRules" });
    });

    // 4) C-1: MCP 서버 관리 대시보드
    var mcpBtn = el("button", {
      type: "button",
      id: "connectEnhMcpBtn",
      class: "connect-enh-tbtn",
      title: ko ? "MCP 서버 관리 대시보드" : "MCP Server Dashboard",
      "aria-label": ko ? "MCP 서버 대시보드" : "MCP Server Dashboard"
    }, "🔗");
    mcpBtn.addEventListener("click", function () {
      post({ type: "desktop:getMcpView" });
    });

    // 4-b) 멀티에이전트 관리 모드 (3단 설정 창)
    var agentsBtn = el("button", {
      type: "button",
      id: "connectEnhAgentsBtn",
      class: "connect-enh-tbtn",
      title: ko ? "에이전트 관리 모드 (멀티에이전트 · 개별 서버 · Skills)" : "Agent Management Mode",
      "aria-label": ko ? "에이전트 관리 모드" : "Agent Management Mode"
    }, "🤖");
    agentsBtn.addEventListener("click", function () {
      if (window.__connectAgentManagerUi && typeof window.__connectAgentManagerUi.open === "function") {
        window.__connectAgentManagerUi.open();
      }
    });
    var amLiveChip = el("button", {
      type: "button",
      id: "ccAmLiveChip",
      class: "cc-am-live-chip",
      title: ko ? "실행 중인 멀티에이전트 상태 보기" : "View active multi-agent status"
    });
    amLiveChip.addEventListener("click", function () {
      if (window.__connectAgentManagerUi && typeof window.__connectAgentManagerUi.open === "function") {
        window.__connectAgentManagerUi.open();
      }
    });

    // 5) C-5: 활동 이력 & B-4: 신뢰 규칙 & C-3: Second Brain & B-5: 커맨드 팔레트를 '⋯ 도구' 팝오버로 통합 (896px 1줄 정렬)
    var moreWrap = el("div", { class: "connect-enh-more-wrap", id: "connectEnhMoreWrap" });
    var moreBtn = el("button", {
      type: "button",
      id: "connectEnhMoreBtn",
      class: "connect-enh-tbtn",
      title: ko ? "도구 더보기 (이력 · 신뢰 규칙 · Second Brain · 커맨드)" : "More Tools (History · Trust · Second Brain · Commands)",
      "aria-label": ko ? "도구 더보기" : "More Tools"
    }, "⋯");
    var moreMenu = el("div", { class: "connect-enh-more-menu", id: "connectEnhMoreMenu", role: "menu" });

    var histBtn = el("button", {
      type: "button",
      id: "connectEnhHistBtn",
      class: "connect-enh-more-item",
      role: "menuitem",
      title: ko ? "실행 활동 이력 및 성능(tok/s) 대시보드" : "Run History & Speed Analytics",
      "aria-label": ko ? "실행 활동 이력 대시보드" : "Run History & Speed Analytics"
    }, ko ? "📊 실행 이력 · 성능" : "📊 Run History");
    histBtn.addEventListener("click", function () {
      moreMenu.classList.remove("is-open");
      post({ type: "desktop:getRunHistory", limit: 40 });
    });

    var trustBtn = el("button", {
      type: "button",
      id: "connectEnhTrustBtn",
      class: "connect-enh-more-item",
      role: "menuitem",
      title: ko ? "신뢰 규칙(trust.json) 관리" : "Manage Trust Rules",
      "aria-label": ko ? "신뢰 규칙 관리" : "Manage Trust Rules"
    }, ko ? "🛡 신뢰 규칙 관리" : "🛡 Trust Rules");
    trustBtn.addEventListener("click", function () {
      moreMenu.classList.remove("is-open");
      post({ type: "desktop:getTrustRules" });
    });

    var brainBtn = el("button", {
      type: "button",
      id: "connectEnhBrainBtn",
      class: "connect-enh-more-item",
      role: "menuitem",
      title: ko ? "Second Brain 지식 베이스 브라우저" : "Second Brain Note Browser",
      "aria-label": ko ? "Second Brain" : "Second Brain"
    }, ko ? "🧠 Second Brain 노트" : "🧠 Second Brain");
    brainBtn.addEventListener("click", function () {
      moreMenu.classList.remove("is-open");
      post({ type: "selectSecondBrainFolder" });
    });

    var cmdBtn = el("button", {
      type: "button",
      id: "connectEnhCmdBtn",
      class: "connect-enh-more-item",
      role: "menuitem",
      title: ko ? "커맨드 팔레트 (Ctrl+K) / 파일 열기 (Ctrl+P)" : "Command Palette (Ctrl+K)",
      "aria-label": ko ? "커맨드 팔레트" : "Command Palette"
    }, ko ? "⌘ 커맨드 팔레트 (Ctrl+K)" : "⌘ Command Palette (Ctrl+K)");
    cmdBtn.addEventListener("click", function () {
      moreMenu.classList.remove("is-open");
      openCommandPalette("commands");
    });

    [histBtn, trustBtn, brainBtn, cmdBtn].forEach(function (item) { moreMenu.appendChild(item); });
    moreBtn.addEventListener("click", function (ev) {
      ev.stopPropagation();
      if (moreMenu.classList.toggle("is-open")) placeMoreMenu();
    });
    // 단추 아래에 오른쪽을 맞추되 화면 밖으로 나가지 않게 당긴다 (49차 BUG-064).
    function placeMoreMenu() {
      var rect = moreBtn.getBoundingClientRect();
      var width = moreMenu.offsetWidth, height = moreMenu.offsetHeight;
      moreMenu.style.right = "auto";
      moreMenu.style.left = Math.max(8, Math.min(rect.right - width, window.innerWidth - width - 8)) + "px";
      moreMenu.style.top = Math.max(8, Math.min(rect.bottom + 4, window.innerHeight - height - 8)) + "px";
    }
    window.addEventListener("resize", function () {
      if (moreMenu.classList.contains("is-open")) placeMoreMenu();
    });
    document.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape" && moreMenu.classList.contains("is-open")) moreMenu.classList.remove("is-open");
    });
    document.addEventListener("click", function (ev) {
      if (moreMenu.classList.contains("is-open") && !moreWrap.contains(ev.target) && !moreMenu.contains(ev.target)) {
        moreMenu.classList.remove("is-open");
      }
    });
    moreWrap.appendChild(moreBtn);
    document.body.appendChild(moreMenu);

    // 7) A-4: 다크/라이트 테마 토글
    var themeBtn = el("button", {
      type: "button",
      id: "connectEnhThemeBtn",
      class: "connect-enh-tbtn",
      title: ko ? "다크/라이트 테마 전환" : "Toggle Dark/Light Theme",
      "aria-label": ko ? "테마 전환" : "Toggle Theme"
    }, "🌙");
    themeBtn.addEventListener("click", function () {
      var next = state.theme === "dark" ? "light" : (state.theme === "light" ? "system" : "dark");
      applyTheme(next, true);
    });

    [undoBtn, redoBtn, diffBtn, termBtn, agentsBtn, amLiveChip, mcpBtn, moreWrap, themeBtn].forEach(function (b) {
      toolbar.appendChild(b);
    });
    toolbarRefs = {
      undoBtn: undoBtn, redoBtn: redoBtn, diffBtn: diffBtn, termBtn: termBtn,
      agentsBtn: agentsBtn, amLiveChip: amLiveChip, runChip: runChip, mcpBtn: mcpBtn, moreBtn: moreBtn,
      histBtn: histBtn, trustBtn: trustBtn, brainBtn: brainBtn, cmdBtn: cmdBtn, themeBtn: themeBtn
    };

    renderConnectionChip();
    renderUndoToolbar();
    applyTheme(state.theme, false);
    installToolbarLabels();
  }

  // ── 35차 QA 개선: 아이콘뿐인 상단 버튼에 글자 이름 ─────────────
  var TOOLBAR_LABELS = {
    engineButton: ["프로필", "Profile"], skillsButton: ["스킬", "Skills"], settingsButton: ["설정", "Settings"],
    exportButton: ["내보내기", "Export"], newChatButton: ["대화", "Chats"],
    connectEnhUndoBtn: ["되돌리기", "Undo"], connectEnhRedoBtn: ["다시 적용", "Redo"], connectEnhDiffBtn: ["변경 보기", "Diff"],
    connectEnhTermBtn: ["터미널", "Terminal"], connectEnhMcpBtn: ["MCP", "MCP"], connectEnhAgentsBtn: ["에이전트", "Agents"],
    connectEnhMoreBtn: ["더보기", "More"], connectEnhThemeBtn: ["테마", "Theme"]
  };

  function labelToolbarButtons() {
    Object.keys(TOOLBAR_LABELS).forEach(function (id) {
      var b = document.getElementById(id);
      if (!b) return;
      var text = TOOLBAR_LABELS[id][ko ? 0 : 1];
      var span = b.querySelector(".connect-tb-label");
      if (!span) {
        span = el("span", { class: "connect-tb-label", "aria-hidden": "true" });
        b.appendChild(span);
        b.classList.add("has-tb-label");
      }
      if (span.textContent !== text) span.textContent = text;
      // 마우스를 올리면 이름이 보이게 — 이미 긴 설명이 있으면 그대로 둔다.
      if (!b.getAttribute("title")) b.setAttribute("title", text);
      if (!b.getAttribute("aria-label")) b.setAttribute("aria-label", text);
    });
  }

  function installToolbarLabels() {
    if (!document.getElementById("connectUxPolishStyle") && document.head) {
      var st = el("style", { id: "connectUxPolishStyle" });
      st.textContent =
        ".connect-tb-label{display:none}" +
        "@media (min-width:1000px){.toolbar .has-tb-label{width:auto!important;max-width:none!important;min-width:30px!important;flex:0 0 auto!important;padding:0 8px!important;gap:4px}" +
        ".toolbar .has-tb-label .connect-tb-label{display:inline;font-size:11.5px;font-weight:600;white-space:nowrap}}";
      document.head.appendChild(st);
    }
    labelToolbarButtons();
    var toolbar = document.querySelector(".toolbar");
    if (toolbar && typeof MutationObserver === "function") {
      var timer = null;
      new MutationObserver(function () {
        if (timer) return;
        timer = setTimeout(function () { timer = null; labelToolbarButtons(); }, 60);
      }).observe(toolbar, { childList: true, subtree: true, characterData: true });
    }
  }

  function renderConnectionChip() {
    var dot = document.getElementById("connectEnhConnDot");
    var txt = document.getElementById("connectEnhConnText");
    var chip = document.getElementById("connectEnhConnChip");
    if (!dot || !txt || !chip) return;
    var c = state.connection;
    dot.className = "connect-enh-dot";
    if (c.ok === true && c.modelsCount > 0 && c.modelListed === false) {
      dot.classList.add("is-warn");
      txt.textContent = ko ? "목록에 없는 모델" : "Model not listed";
    } else if (c.ok === true && c.modelsCount > 0) {
      dot.classList.add("is-ok");
      // 모델 이름은 옆의 모델 선택 상자가 이미 보인다 — 칩은 연결 상태만 (BUG-008). 이름은 툴팁에 둔다.
      txt.textContent = ko ? "연결됨" : "Connected";
    } else if (c.ok === true) {
      dot.classList.add("is-warn");
      txt.textContent = ko ? "모델 없음" : "No models";
    } else if (c.ok === false) {
      dot.classList.add("is-err");
      var isAuthErr = Boolean(c.error && (/401|403|unauthorized|forbidden|인증/i).test(String(c.error)));
      txt.textContent = isAuthErr ? (ko ? "인증 필요" : "Auth required") : (ko ? "연결 끊김" : "Offline");
    } else {
      txt.textContent = ko ? "확인 중" : "Checking";
    }
    chip.title = (c.activeProfile ? "[" + c.activeProfile + "] " : "") + (c.model ? c.model + " " : "") +
      (c.baseUrl || "") +
      (c.overridden ? (ko ? " (환경 변수/.env 가 프로필 주소를 덮어씀)" : " (environment / .env overrides the profile)") : "") +
      (c.modelsCount ? (" · " + c.modelsCount + (ko ? "개 모델" : " models")) : "") +
      (c.modelListed === false ? (ko ? " — 서버 목록에 없는 모델입니다. 위 모델 목록에서 고를 수 있습니다" : " — the server does not list this model; pick one in the model list above") : "") +
      (c.error ? (" — " + c.error) : "") +
      (ko ? " (클릭: 프로필 관리)" : " (Click: Profiles)");
  }

  function renderUndoToolbar() {
    var uBtn = document.getElementById("connectEnhUndoBtn");
    var rBtn = document.getElementById("connectEnhRedoBtn");
    var uBadge = document.getElementById("connectEnhUndoBadge");
    var rBadge = document.getElementById("connectEnhRedoBadge");
    var uc = state.undoStatus.undoCount || 0;
    var rc = state.undoStatus.redoCount || 0;
    if (uBtn) uBtn.disabled = uc === 0;
    if (rBtn) rBtn.disabled = rc === 0;
    if (uBadge) {
      uBadge.textContent = String(uc);
      uBadge.classList.toggle("is-show", uc > 0);
    }
    if (rBadge) {
      rBadge.textContent = String(rc);
      rBadge.classList.toggle("is-show", rc > 0);
    }
  }

  // ── A-1: / 슬래시 명령어 & @ 파일 자동완성 팝업 ─────────────────────────────
  var acPopup = null;
  var acItems = [];
  var acIndex = 0;
  var acMode = null; // "slash" | "file"
  var acTokenStart = 0;

  var ZERO_ARG_SLASH = {
    "/status": 1, "/compact": 1, "/undo": 1, "/redo": 1, "/new": 1, "/help": 1, "/version": 1, "/numbers": 1
  };
  var SLASH_KO_DESC = {
    "/autopilot": "자율 실행 (계획 분해 + 목표 실행 + 검증)",
    "/plan-execute": "계획을 단계별로 분해해 도구로 실행",
    "/goal": "목표 달성까지 도구 호출 및 완료 검증 반복",
    "/ralph": "/goal 별칭 — 목표 달성까지 반복 실행",
    "/multi-edit": "다중 파일 병렬 편집 및 완료 검증",
    "/ultrawork": "고강도 심층 실행 및 검증 워크플로",
    "/ponytail": "최소 변경(Minimal-diff) 실행 및 검증",
    "/omc-agents": "OMC 에이전트 카탈로그 조회 (list | category | tier)",
    "/hooks": "훅 라이프사이클 및 작업 폴더 훅·MCP 승인 (pending | trust | untrust)",
    "/skill": "스킬 카탈로그 조회 및 생성 스킬 관리",
    "/undo": "직전 AI 파일 변경 되돌리기 (/undo [--skip | --force])",
    "/redo": "되돌린 파일 변경 다시 적용 (/redo [--skip])",
    "/new": "현재 작업 폴더에서 새 대화 시작",
    "/rename": "현재 대화 이름 변경 (/rename <새 제목>)",
    "/notepad": "모든 요청에 함께 보낼 메모 (/notepad [priority|working|manual <글> | remove <구분> <번호> | prune <구분|all> <개수>])",
    "/project-memory": "모든 요청에 함께 보낼 프로젝트 정보 (/project-memory [set <이름> <내용> | remove <이름>])",
    "/storage": "공용 데이터 폴더 및 작업공간 저장소 상태 조회",
    "/addons": "Claude Code 호환 애드온·MCP·스킬·명령 관리",
    "/plugin": "Claude Code 플러그인 및 마켓플레이스 관리",
    "/agent-manager": "멀티에이전트 관리 상태 조회 (status | list | validate)",
    "/agents-config": "/agent-manager 별칭 (status | list | validate)",
    "/compact": "대화 컨텍스트 메모리 즉시 요약·압축",
    "/help": "사용 가능한 슬래시 명령 목록 보기",
    "/status": "현재 모델·서버·모드·권한·작업 폴더 상태 보기",
    "/version": "엔진 버전 정보 보기",
    "/numbers": "앞 앱의 컨트롤에 번호 표시 (/numbers off 로 지움, Windows 데스크톱 앱)",
    "/click": "표시한 번호의 컨트롤 누르기 (/click <번호>)",
    "/desktop dry-run": "입력 없이 화면 조작 계획만 보기 (/desktop dry-run <요청>)"
  };
  function slashDescForUi(cmd) {
    if (!cmd) return "";
    var name = String(cmd.name || "");
    if (ko && SLASH_KO_DESC[name]) return SLASH_KO_DESC[name];
    return cmd.description || "";
  }

  function ensureAcPopup() {
    if (acPopup) return acPopup;
    ensureEnhancementStyle();
    acPopup = el("div", { class: "connect-enh-ac", id: "connectEnhAcPopup", role: "listbox" });
    document.body.appendChild(acPopup);
    return acPopup;
  }

  function closeAcPopup() {
    if (acPopup) acPopup.classList.remove("is-open");
    acItems = [];
    acMode = null;
  }

  function renderAcPopup(inputEl) {
    var pop = ensureAcPopup();
    pop.innerHTML = "";
    if (!acItems.length) {
      closeAcPopup();
      return;
    }
    acItems.forEach(function (it, idx) {
      var row = el("div", {
        class: "connect-enh-ac-item" + (idx === acIndex ? " is-sel" : ""),
        role: "option"
      });
      row.appendChild(el("span", { class: "connect-enh-ac-cmd" }, it.label));
      row.appendChild(el("span", { class: "connect-enh-ac-desc" }, it.desc || ""));
      row.addEventListener("mousedown", function (ev) {
        ev.preventDefault();
        applyAcItem(inputEl, it);
      });
      pop.appendChild(row);
    });
    var rect = inputEl.getBoundingClientRect();
    pop.style.left = Math.max(8, Math.min(rect.left, window.innerWidth - 360)) + "px";
    pop.style.width = Math.min(440, Math.max(280, rect.width)) + "px";
    pop.style.bottom = Math.max(12, window.innerHeight - rect.top + 6) + "px";
    pop.style.top = "auto";
    pop.classList.add("is-open");
  }

  function applyAcItem(inputEl, it) {
    var val = inputEl.value || "";
    var cur = typeof inputEl.selectionStart === "number" ? inputEl.selectionStart : val.length;
    var before = val.substring(0, acTokenStart);
    var after = val.substring(cur);
    var inserted = it.insertText;
    inputEl.value = before + inserted + after;
    var pos = (before + inserted).length;
    inputEl.selectionStart = inputEl.selectionEnd = pos;
    inputEl.dispatchEvent(new Event("input", { bubbles: true }));
    inputEl.focus();
    closeAcPopup();
  }

  function bindInputAutocomplete() {
    var inp = document.getElementById("input");
    if (!inp || inp.dataset.connectAcBound) return;
    inp.dataset.connectAcBound = "1";

    inp.addEventListener("input", function () {
      var val = inp.value || "";
      var pos = typeof inp.selectionStart === "number" ? inp.selectionStart : val.length;
      var before = val.substring(0, pos);

      // 1) 슬래시 명령어 (/ 로 시작)
      var slashMatch = before.match(/(?:^|\n)(\/[a-zA-Z0-9_-]*)$/);
      if (slashMatch) {
        var q = slashMatch[1].toLowerCase();
        acTokenStart = pos - slashMatch[1].length;
        acMode = "slash";
        var cmds = state.slashCommands.length ? state.slashCommands : [
          { name: "/autopilot", description: "자율 실행 (plan+goal+verify)" },
          { name: "/plan-execute", description: "계획 분해 후 단계별 실행" },
          { name: "/goal", description: "목표 달성까지 반복 실행" },
          { name: "/ultrawork", description: "고강도 자율 작업" },
          { name: "/undo", description: "직전 파일 변경 되돌리기" },
          { name: "/redo", description: "되돌린 변경 다시 적용" },
          { name: "/skill", description: "스킬 카탈로그 조회" },
          { name: "/hooks", description: "훅 라이프사이클 조회" },
          { name: "/rename", description: "현재 대화 이름 변경" }
        ];
        acItems = cmds.filter(function (c) {
          return String(c.name || "").toLowerCase().indexOf(q) === 0;
        }).slice(0, 10).map(function (c) {
          return { label: c.name, desc: slashDescForUi(c), insertText: c.name + " " };
        });
        acIndex = 0;
        renderAcPopup(inp);
        return;
      }

      // 2) @ 파일 참조
      var atMatch = before.match(/(?:^|\s)@([^\s@]*)$/);
      if (atMatch) {
        var fq = atMatch[1].toLowerCase();
        acTokenStart = pos - atMatch[1].length - 1;
        acMode = "file";
        var typed = inp.value, tokenStart = acTokenStart;
        I.searchFiles(fq, 12, function (files) {
          if (inp.value !== typed) return; // 그사이 더 쳤다
          acMode = "file";
          acTokenStart = tokenStart;
          acItems = files.map(function (f) {
            var rel = f.relPath || f.name;
            // `@` 를 남긴다 — 엔진이 사용자가 가리킨 파일로 알아야 민감 파일도 묻지 않고 읽는다 (49차 BUG-018).
            return { label: I.fileIconFor(f.name) + " " + rel, desc: I.fmtBytes(f.size), insertText: "@`" + rel + "` " };
          });
          acIndex = 0;
          renderAcPopup(inp);
        });
        return;
      }

      closeAcPopup();
    });

    inp.addEventListener("keydown", function (ev) {
      if (!acPopup || !acPopup.classList.contains("is-open") || !acItems.length) return;
      // 한글 조합을 확정하는 Enter/Tab 은 항목 선택이 아니다.
      if (ev.isComposing || ev.keyCode === 229) return;
      if (ev.key === "ArrowDown") {
        ev.preventDefault();
        acIndex = (acIndex + 1) % acItems.length;
        renderAcPopup(inp);
      } else if (ev.key === "ArrowUp") {
        ev.preventDefault();
        acIndex = (acIndex - 1 + acItems.length) % acItems.length;
        renderAcPopup(inp);
      } else if (ev.key === "Tab" || (ev.key === "Enter" && !ev.shiftKey)) {
        // 인자 없이 즉시 실행하는 슬래시 명령(/status, /compact, /undo, /redo 등)을 이미 완성해 친 뒤
        // Enter 를 누른 경우에는 팝업만 닫고 바로 전송되게 한다(Tab 은 기존처럼 공백 완성 유지).
        if (ev.key === "Enter" && acMode === "slash") {
          var exactCmd = String(inp.value || "").trim().toLowerCase();
          if (ZERO_ARG_SLASH[exactCmd]) {
            closeAcPopup();
            return;
          }
        }
        ev.preventDefault();
        ev.stopPropagation();
        applyAcItem(inp, acItems[acIndex]);
      } else if (ev.key === "Escape") {
        ev.preventDefault();
        closeAcPopup();
      }
    }, true);

    inp.addEventListener("blur", function () {
      setTimeout(closeAcPopup, 140);
    });

    // B-2: 파일 드래그&드롭 첨부
    var dropTarget = inp.closest(".composer-box") || inp;
    if (dropTarget && !dropTarget.dataset.connectDropBound) {
      dropTarget.dataset.connectDropBound = "1";
      // RD5-9(실행 QA 5차): 탐색기에서 끌어온 OS 파일(`Files`)도 받는다. 예전에는 앱 내부 탐색기의
      // MIME 만 받아 OS 파일을 놓으면 아무 반응이 없었다(기본 동작은 웹뷰를 파일로 이동시키려는 것이라
      // 이동 차단에 막혀 사라진다). 📎 버튼과 같은 길 — 공용 화면의 `fileInput` change 처리
      // (읽기 → 첨부 칩 → 전송 시 `ui-attach`) — 를 그대로 태운다.
      var hasType = function (ev, type) {
        return !!(ev.dataTransfer && ev.dataTransfer.types && Array.prototype.indexOf.call(ev.dataTransfer.types, type) >= 0);
      };
      dropTarget.addEventListener("dragover", function (ev) {
        if (hasType(ev, "application/x-connect-file") || hasType(ev, "Files")) {
          ev.preventDefault();
          ev.dataTransfer.dropEffect = "copy";
          dropTarget.style.outline = "2px dashed var(--accent,#28b6a6)";
        }
      });
      dropTarget.addEventListener("dragleave", function () {
        dropTarget.style.outline = "";
      });
      dropTarget.addEventListener("drop", function (ev) {
        dropTarget.style.outline = "";
        if (!ev.dataTransfer) return;
        var raw = ev.dataTransfer.getData("application/x-connect-file");
        if (raw) {
          ev.preventDefault();
          try {
            var f = JSON.parse(raw);
            I.insertFileIntoChatInput(f.relPath || f.name || "");
          } catch (_e) {}
          return;
        }
        var dropped = ev.dataTransfer.files;
        if (!dropped || !dropped.length) return;
        ev.preventDefault();
        var picker = document.getElementById("fileInput");
        if (!picker) {
          I.showCopyToast && I.showCopyToast(ko ? "파일 첨부 입력을 찾지 못했습니다." : "The file attach input was not found.");
          return;
        }
        try {
          picker.files = dropped;
          picker.dispatchEvent(new Event("change", { bubbles: true }));
        } catch (_e) {
          I.showCopyToast && I.showCopyToast(ko ? "끌어놓은 파일을 첨부하지 못했습니다. 📎 버튼으로 첨부해 주세요." : "Could not attach the dropped file. Use the 📎 button instead.");
        }
      });
      // 입력창 밖에 놓은 OS 파일은 웹뷰가 그 파일로 이동하려 들지 않게 막는다(이동 차단에 걸려 화면이 깜빡일 뿐 무반응).
      if (!window.__connectDropGuard) {
        window.__connectDropGuard = true;
        ["dragover", "drop"].forEach(function (name) {
          window.addEventListener(name, function (ev) {
            if (!hasType(ev, "Files") || (ev.target && ev.target.closest && ev.target.closest(".composer-box"))) return;
            ev.preventDefault();
            if (ev.dataTransfer) ev.dataTransfer.dropEffect = "none";
          });
        });
      }
    }
  }

  // ── B-5: 프롬프트 라이브러리 칩 바 & 관리 모달 ──────────────────────────────
  var BUILTIN_EN = {
    "builtin-review": {
      title: "Code Review",
      prompt: "Analyze recent changes or key files in this workspace and summarize bug risks and improvements."
    },
    "builtin-test": {
      title: "Write Tests",
      prompt: "Write unit tests for the core logic and run them to verify they pass."
    },
    "builtin-explain": {
      title: "Explain Structure",
      prompt: "Summarize this project's directory structure and core data flow clearly."
    },
    "builtin-fix": {
      title: "Fix Build Errors",
      prompt: "Run the build or tests, diagnose failures, fix them with minimal scope, and re-verify."
    }
  };
  // 화면에 보이는 제목·본문 — 영어 화면에서는 손대지 않은 내장 템플릿을 영어로 보인다.
  function shownTemplate(it) {
    return (!ko && it && it.id && BUILTIN_EN[it.id]) ? BUILTIN_EN[it.id] : it;
  }

  function renderPromptLibraryBar() {
    var box = document.querySelector(".composer-box");
    if (!box || !box.parentNode) return;
    ensureEnhancementStyle();
    var bar = document.getElementById("connectEnhPromptBar");
    if (!bar) {
      bar = el("div", { class: "connect-enh-pbar", id: "connectEnhPromptBar" });
      box.parentNode.insertBefore(bar, box);
    }
    bar.innerHTML = "";
    (state.promptLibrary || []).forEach(function (it) {
      var chipTitle = shownTemplate(it).title;
      var chipPrompt = shownTemplate(it).prompt;
      var chip = el("button", {
        type: "button",
        class: "connect-enh-pchip",
        title: chipPrompt
      }, "✨ " + chipTitle);
      chip.addEventListener("click", function () {
        var inp = document.getElementById("input");
        if (!inp) return;
        var cur = inp.value.trim();
        if (cur && cur !== chipPrompt.trim()) {
          if (!window.confirm(ko ? "입력창에 작성 중인 내용이 있습니다. 선택한 템플릿으로 덮어쓸까요?" : "Composer already has text. Replace it with this template?")) {
            return;
          }
        }
        putIntoChatInput(chipPrompt, true);
      });
      bar.appendChild(chip);
    });
    var editChip = el("button", {
      type: "button",
      class: "connect-enh-pchip",
      title: ko ? "자주 쓰는 프롬프트 템플릿 편집" : "Edit Prompt Library"
    }, ko ? "⚙ 템플릿" : "⚙ Prompts");
    editChip.addEventListener("click", openPromptLibraryModal);
    bar.appendChild(editChip);
  }

  // 채팅 입력창의 글은 말없이 지우지 않는다 — 뒤에 이어 붙인다(replace 는 부른 쪽이 물은 뒤).
  // 입력처럼 넣어야 Ctrl+Z 로 돌아온다 (49차 BUG-061).
  function putIntoChatInput(text, replace) {
    var inp = document.getElementById("input");
    if (!inp) return;
    var cur = inp.value;
    var start = replace || !cur.trim() ? 0 : cur.length;
    if (start) text = (cur.charAt(cur.length - 1) === "\n" ? "\n" : "\n\n") + text;
    I.replaceRange(inp, start, cur.length, text);
    inp.focus();
  }

  var promptDraft = null;
  (window.__connectUnsavedWindows = window.__connectUnsavedWindows || []).push(function () {
    return promptDraft ? promptDraft() : "";
  });

  function openPromptLibraryModal() {
    var shell = I.createModalShell(ko ? "프롬프트 라이브러리" : "Prompt Library");
    var wrap = el("div", { class: "connect-desktop-form" });
    var items = (state.promptLibrary || []).map(function (x) {
      return { id: x.id, title: x.title, prompt: x.prompt };
    });
    var listEl = el("div", { style: "display:flex;flex-direction:column;gap:8px" });
    var editing = null; // 고치는 중인 카드: { id, title, prompt, wasTitle, wasPrompt }
    var sent = null; // 저장을 보낸 수정 — 저장에 실패하면 편집 칸을 다시 연다.

    function editDirty() {
      return !!editing && (editing.title !== editing.wasTitle || editing.prompt !== editing.wasPrompt);
    }

    function editorCard(it) {
      var form = el("form", { class: "connect-desktop-card" });
      var titleIn = textInput(editing.title);
      titleIn.required = true;
      var bodyIn = el("textarea", { class: "connect-desktop-input", rows: "5" });
      bodyIn.value = editing.prompt;
      bodyIn.required = true;
      titleIn.addEventListener("input", function () { editing.title = titleIn.value; });
      bodyIn.addEventListener("input", function () { editing.prompt = bodyIn.value; });
      form.appendChild(field("connectPromptEditTitle", ko ? "제목" : "Title", titleIn));
      form.appendChild(field("connectPromptEditBody", ko ? "프롬프트 내용" : "Prompt Text", bodyIn));
      var acts = el("div", { class: "connect-desktop-actions" });
      var cancelBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "취소" : "Cancel");
      cancelBtn.addEventListener("click", function () {
        editing = null;
        redraw();
      });
      acts.appendChild(cancelBtn);
      acts.appendChild(el("button", { type: "submit", class: "connect-desktop-btn primary" }, ko ? "저장" : "Save"));
      form.appendChild(acts);
      form.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var title = editing.title.trim();
        var prompt = editing.prompt.trim();
        if (!title || !prompt) return;
        if (editDirty()) {
          // 내장 템플릿은 영어 화면에서 고정 문구로 덮어 보이므로, 고치면 내 템플릿(새 id)이 된다.
          var id = /^builtin-/.test(it.id) ? "p-" + Date.now() : it.id;
          sent = { from: it.id, title: title, prompt: prompt, wasTitle: editing.wasTitle, wasPrompt: editing.wasPrompt, base: editing.base };
          it.id = id;
          it.title = title;
          it.prompt = prompt;
          // 고친 하나만 보낸다 — 목록 전체를 보내면 다른 창에서 만든 템플릿이 사라진다 (49차 BUG-005).
          post({ type: "desktop:savePromptLibrary", op: "update", from: sent.from, was: sent.base, item: it });
        }
        editing = null;
        redraw();
      });
      return form;
    }

    // 호스트가 저장 뒤(다른 창의 것까지 합친 목록) · 저장 실패 · 창을 연 직후에 목록을 다시 보낸다 — 화면을 그 목록에 맞춘다.
    state.promptLibraryResync = function () {
      if (!listEl.isConnected) return;
      items = (state.promptLibrary || []).map(function (x) {
        return { id: x.id, title: x.title, prompt: x.prompt };
      });
      if (sent && !items.some(function (x) { return x.title === sent.title && x.prompt === sent.prompt; })) {
        if (items.some(function (x) { return x.id === sent.from; })) {
          editing = { id: sent.from, title: sent.title, prompt: sent.prompt, wasTitle: sent.wasTitle, wasPrompt: sent.wasPrompt, base: sent.base };
        } else {
          // 돌아온 목록에 그 항목이 없다(다른 창에서 삭제 · 설정 파일 손상) — 친 글은 추가 칸에 남긴다.
          tIn.value = sent.title;
          pIn.value = sent.prompt;
        }
      } else if (editDirty() && !items.some(function (x) { return x.id === editing.id; })) {
        tIn.value = editing.title;
        pIn.value = editing.prompt;
        editing = null;
      }
      sent = null;
      redraw();
    };

    function redraw() {
      listEl.innerHTML = "";
      items.forEach(function (it, idx) {
        if (editing && editing.id === it.id) {
          listEl.appendChild(editorCard(it));
          return;
        }
        var shown = shownTemplate(it);
        var card = el("div", { class: "connect-desktop-card" });
        var top = el("div", { class: "connect-desktop-card-top" });
        var info = el("div", { class: "connect-desktop-card-info" });
        info.appendChild(el("strong", {}, shown.title));
        info.appendChild(el("div", { class: "connect-desktop-hint" }, shown.prompt));
        top.appendChild(info);
        var btns = el("div", { class: "connect-desktop-card-btns" });
        var useBtn = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "입력창에 넣기" : "Use");
        useBtn.addEventListener("click", function () {
          if (promptDraft() && !window.confirm(ko ? "저장하지 않은 내용을 버리고 입력창에 넣을까요?" : "Discard your unsaved text and use this template?")) return;
          I.closeModal();
          putIntoChatInput(shown.prompt);
        });
        var editBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "수정" : "Edit");
        editBtn.addEventListener("click", function () {
          if (editDirty() && !window.confirm(ko ? "고치던 템플릿을 저장하지 않고 다른 것을 고칠까요?" : "Discard your changes to the other template?")) return;
          editing = { id: it.id, title: shown.title, prompt: shown.prompt, wasTitle: shown.title, wasPrompt: shown.prompt, base: { title: it.title, prompt: it.prompt } };
          redraw();
          var first = document.getElementById("connectPromptEditTitle");
          if (first) first.focus();
        });
        var delBtn = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "삭제" : "Delete");
        delBtn.addEventListener("click", function () {
          if (!window.confirm(ko ? "'" + shown.title + "' 템플릿을 삭제할까요?" : "Delete the template '" + shown.title + "'?")) return;
          items.splice(idx, 1);
          sent = null;
          post({ type: "desktop:savePromptLibrary", op: "delete", item: it, was: { title: it.title, prompt: it.prompt } });
          redraw();
        });
        btns.appendChild(useBtn);
        btns.appendChild(editBtn);
        btns.appendChild(delBtn);
        top.appendChild(btns);
        card.appendChild(top);
        listEl.appendChild(card);
      });
    }
    redraw();
    wrap.appendChild(listEl);

    var addSec = el("form", { class: "connect-desktop-section" });
    addSec.appendChild(el("div", { class: "connect-desktop-section-head" }, ko ? "새 프롬프트 템플릿 추가" : "Add Template"));
    var tIn = textInput("");
    tIn.placeholder = ko ? "예: 버그 원인 분석" : "e.g. Bug Analysis";
    var pIn = el("textarea", { class: "connect-desktop-input" });
    pIn.placeholder = ko ? "자주 입력하는 지시문을 작성하세요…" : "Enter reusable prompt…";
    addSec.appendChild(field("connectPromptTitle", ko ? "제목" : "Title", tIn));
    addSec.appendChild(field("connectPromptBody", ko ? "프롬프트 내용" : "Prompt Text", pIn));
    var acts = el("div", { class: "connect-desktop-actions" });
    var closeBtn = el("button", { type: "button" }, I.TEXT.close);
    // LB-3(코드감사 2026-12-02): closeModal 을 직접 부르면 closeGuard 를 건너뛴다 — requestCloseModal 이어야
    // 아래 setCloseGuard 가 실제로 Esc·배경클릭·X 전부에 적용된다(createModalShell 의 X·배경클릭은 이미
    // requestClose 를 쓰므로, 여기 버튼만 맞춰 준다).
    closeBtn.addEventListener("click", I.requestCloseModal || I.closeModal);
    var addBtn = el("button", { type: "submit", class: "primary" }, ko ? "추가 및 저장" : "Add & Save");
    acts.appendChild(closeBtn);
    acts.appendChild(addBtn);
    addSec.appendChild(acts);
    promptDraft = function () {
      if (!tIn.isConnected) return "";
      if (editDirty()) return ko ? "프롬프트 템플릿 (수정 저장 안 함)" : "Prompt template (changes not saved)";
      return tIn.value.trim() || pIn.value.trim() ? (ko ? "프롬프트 템플릿 (추가하지 않음)" : "Prompt template (not added)") : "";
    };
    addSec.addEventListener("submit", function (ev) {
      ev.preventDefault();
      if (!tIn.value.trim() || !pIn.value.trim()) return;
      var added = { id: "p-" + Date.now(), title: tIn.value.trim(), prompt: pIn.value.trim() };
      items.push(added);
      // 저장에 실패하면 친 글이 추가 칸으로 돌아온다.
      sent = { from: null, title: added.title, prompt: added.prompt };
      tIn.value = "";
      pIn.value = "";
      post({ type: "desktop:savePromptLibrary", op: "add", item: added });
      redraw();
    });
    wrap.appendChild(addSec);
    shell.box.appendChild(wrap);
    I.mountModal(shell);
    // 다른 창에서 만든 템플릿도 보이게 열 때 다시 읽는다 (49차 BUG-005).
    post({ type: "desktop:getPromptLibrary" });
    // LB-3: 입력 중이던 제목/본문이 있는데 Esc·배경클릭·X 로 그냥 닫으면 경고 없이 소실됐다.
    if (typeof I.setCloseGuard === "function") {
      I.setCloseGuard(
        function () {
          var draft = promptDraft();
          if (!draft) return true;
          return window.confirm(ko ? "저장하지 않은 프롬프트 템플릿이 있습니다. 닫으시겠습니까?" : "You have an unsaved prompt template. Close anyway?");
        },
        promptDraft
      );
    }
  }

  // ── A-3: 세션 모달 확장 (검색 · 고정 · 삭제) ─────────────────────────────────
  function enhanceSessionModal(modalEl) {
    if (!modalEl || modalEl.dataset.connectSessEnhanced) return;
    if (modalEl.classList.contains("connect-desktop-modal")) return;
    // BUG-002: 원본 main.js 의 설정 메뉴("S" 버튼)도 .session-modal 과 .session-history-list 를 공유하므로
    // .session-new-button 존재 여부로 실제 대화 세션 모달만 식별한다.
    if (!modalEl.querySelector(".session-new-button")) return;
    var listEl = modalEl.querySelector(".session-history-list, .session-list, .session-modal-list, ul");
    if (!listEl) return;
    modalEl.dataset.connectSessEnhanced = "1";
    ensureEnhancementStyle();

    var searchRow = el("div", { class: "connect-enh-sess-search" });
    var qIn = textInput("");
    qIn.placeholder = ko ? "🔍 대화 제목 · 메시지 내용 검색…" : "🔍 Search title & messages…";
    qIn.style.minHeight = "32px";
    var searchBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:32px;padding:4px 10px" }, ko ? "검색" : "Search");
    searchRow.appendChild(qIn);
    searchRow.appendChild(searchBtn);

    var resultsBox = el("div", { style: "display:none;flex-direction:column;gap:5px;max-height:280px;overflow-y:auto;margin-bottom:8px" });
    listEl.parentNode.insertBefore(searchRow, listEl);
    listEl.parentNode.insertBefore(resultsBox, listEl);

    var debounceTimer = null;
    function triggerSearch() {
      var q = qIn.value.trim();
      if (!q) {
        resultsBox.style.display = "none";
        listEl.style.display = "";
        return;
      }
      state.sessionSearchCb = function (rows) {
        resultsBox.innerHTML = "";
        resultsBox.style.display = "flex";
        listEl.style.display = "none";
        if (!rows || !rows.length) {
          resultsBox.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:12px;text-align:center" },
            rows && rows.failed ? rows.failed : ko ? "검색 결과가 없습니다." : "No matching sessions."
          ));
          return;
        }
        rows.forEach(function (s) {
          var row = el("div", { class: "connect-desktop-card", style: "padding:8px 10px;cursor:pointer" });
          var top = el("div", { style: "display:flex;align-items:center;justify-content:space-between;gap:6px" });
          var left = el("div", { style: "min-width:0;flex:1" });
          left.appendChild(el("strong", { style: "font-size:12.5px" }, (s.pinned ? "📌 " : "") + (s.title || s.id)));
          if (s.matchExcerpt) {
            left.appendChild(el("div", { class: "connect-desktop-hint" }, s.matchExcerpt));
          }
          top.appendChild(left);
          top.appendChild(buildSessionActionButtons(s.id, Boolean(s.pinned)));
          row.appendChild(top);
          row.addEventListener("click", function (ev) {
            if (ev.target && ev.target.closest && ev.target.closest("button")) return;
            post({ type: "loadSession", sessionId: s.id });
            var closeB = modalEl.querySelector(".session-modal-close");
            if (closeB) closeB.click();
          });
          resultsBox.appendChild(row);
        });
      };
      post({ type: "desktop:searchSessions", query: q });
    }
    qIn.addEventListener("input", function () {
      clearTimeout(debounceTimer);
      debounceTimer = setTimeout(triggerSearch, 180);
    });
    searchBtn.addEventListener("click", triggerSearch);
    // 검색 결과에서 고정·삭제하면 결과도 다시 불러온다 — 지운 대화가 결과에 남아 보이던 것(BUG-007).
    state.rerunSessionSearch = function () {
      if (resultsBox.style.display !== "none" && qIn.value.trim()) setTimeout(triggerSearch, 250);
    };

    // 기존 세션 행(.session-history-row)에 고정(📌) / 삭제(🗑) 버튼 자동 주입
    function injectRowButtons() {
      var rows = listEl.querySelectorAll(".session-history-row, [data-session-id], .session-item, li");
      rows.forEach(function (row) {
        if (row.dataset.connectRowEnh) return;
        var sid = row.getAttribute("data-session-id") ||
          (row.querySelector("[data-session-id]") && row.querySelector("[data-session-id]").getAttribute("data-session-id"));
        if (!sid) return;
        row.dataset.connectRowEnh = "1";
        var pinned = Boolean(state.sessionPinnedMap[sid]) || row.getAttribute("data-pinned") === "true" || (row.textContent || "").indexOf("📌") >= 0;
        row.appendChild(buildSessionActionButtons(sid, pinned));
      });
    }
    injectRowButtons();
    var mo = new MutationObserver(injectRowButtons);
    mo.observe(listEl, { childList: true, subtree: true });
  }

  function buildSessionActionButtons(sid, pinned) {
    var box = el("span", { class: "connect-enh-sess-actions" });
    var pinBtn = el("button", {
      type: "button",
      class: "connect-enh-sess-btn" + (pinned ? " is-pinned" : ""),
      title: ko ? "상단 고정 / 해제" : "Pin / Unpin"
    }, "📌");
    pinBtn.addEventListener("click", function (ev) {
      ev.preventDefault();
      ev.stopPropagation();
      post({ type: "desktop:togglePinSession", sessionId: sid });
      if (state.rerunSessionSearch) state.rerunSessionSearch();
    });
    var delBtn = el("button", {
      type: "button",
      class: "connect-enh-sess-btn is-del",
      title: ko ? "세션 삭제" : "Delete session"
    }, "🗑");
    delBtn.addEventListener("click", function (ev) {
      ev.preventDefault();
      ev.stopPropagation();
      if (!window.confirm(ko ? "이 대화 세션을 삭제하시겠습니까?" : "Delete this conversation?")) return;
      post({ type: "desktop:deleteSession", sessionId: sid });
      if (state.rerunSessionSearch) state.rerunSessionSearch();
    });
    box.appendChild(pinBtn);
    box.appendChild(delBtn);
    return box;
  }

  // ── B-2: 좌측 탐색기 확장 (CRUD · Git 브랜치 · 내용 검색 탭 · 확장 우클릭) ─
  var explorerEnhanced = false;
  var searchPaneDom = null;

  function ensureExplorerEnhancements() {
    var dom = I.getExplorerDom ? I.getExplorerDom() : null;
    if (!dom || !dom.aside || explorerEnhanced) return;
    explorerEnhanced = true;
    ensureEnhancementStyle();

    // 1) 헤더 액션에 새 파일 / 새 폴더 / OS 탐색기 열기 버튼 추가
    var acts = dom.aside.querySelector(".connect-dt-exp-actions");
    if (acts) {
      var newFileBtn = el("button", {
        type: "button",
        class: "connect-dt-exp-iconbtn",
        title: ko ? "새 파일 만들기" : "New File"
      }, "📄+");
      newFileBtn.style.fontSize = "11px";
      newFileBtn.addEventListener("click", function () { promptCreateEntry("file", ""); });

      var newDirBtn = el("button", {
        type: "button",
        class: "connect-dt-exp-iconbtn",
        title: ko ? "새 폴더 만들기" : "New Folder"
      }, "📁+");
      newDirBtn.style.fontSize = "11px";
      newDirBtn.addEventListener("click", function () { promptCreateEntry("dir", ""); });

      var revealBtn = el("button", {
        type: "button",
        class: "connect-dt-exp-iconbtn",
        title: ko ? "Windows 탐색기에서 열기" : "Reveal in OS Explorer"
      }, "↗");
      revealBtn.addEventListener("click", function () {
        post({ type: "desktop:revealInExplorer", path: "" });
      });

      acts.insertBefore(revealBtn, acts.firstChild);
      acts.insertBefore(newDirBtn, acts.firstChild);
      acts.insertBefore(newFileBtn, acts.firstChild);
    }

    // 사이드바 접힘 상태 영속화 연결
    var collapseBtn = dom.aside.querySelector(".connect-dt-exp-head .connect-dt-exp-iconbtn");
    if (collapseBtn) {
      collapseBtn.addEventListener("click", function () {
        setTimeout(function () {
          // 좁은 화면에서의 접기 · 펼치기는 저장하지 않는다 — 데스크톱 창의 설정을 바꾸지 않게.
          if (!(window.matchMedia && window.matchMedia("(max-width: 640px)").matches)) post({ type: "desktop:saveUiState", sidebarCollapsed: dom.aside.classList.contains("is-collapsed") });
        }, 0);
      });
    }

    // 2) Git 브랜치 배지
    var wsTop = dom.aside.querySelector(".connect-dt-ws-top");
    if (wsTop && !document.getElementById("connectEnhGitBranch")) {
      var brEl = el("span", { class: "connect-dt-git-branch", id: "connectEnhGitBranch", style: "display:none" }, "");
      wsTop.parentNode.insertBefore(brEl, wsTop.nextSibling);
    }

    // 3) [트리 | 내용 검색] 탭 바 & 프로젝트 전체 검색 패널
    var filterBox = dom.aside.querySelector(".connect-dt-ws-filter");
    if (filterBox && dom.treeWrap) {
      var tabs = el("div", { class: "connect-enh-exp-tabs" });
      var tTree = el("button", { type: "button", class: "connect-enh-exp-tab is-active" }, ko ? "🌲 파일 트리" : "🌲 Tree");
      var tSearch = el("button", { type: "button", class: "connect-enh-exp-tab" }, ko ? "🔍 내용 검색" : "🔍 Search");
      tabs.appendChild(tTree);
      tabs.appendChild(tSearch);
      filterBox.parentNode.insertBefore(tabs, filterBox);

      var sPane = el("div", { class: "connect-enh-search-pane" });
      var sForm = el("form", { class: "connect-desktop-row-inline" });
      var sIn = textInput("");
      sIn.style.minHeight = "28px";
      sIn.style.fontSize = "12px";
      sIn.style.padding = "3px 7px";
      sIn.placeholder = ko ? "전체 파일 텍스트 검색…" : "Search across files…";
      var sGo = el("button", { type: "submit", class: "connect-desktop-btn primary", style: "min-height:28px;padding:3px 9px;font-size:11.5px" }, "🔍");
      sForm.appendChild(sIn);
      sForm.appendChild(sGo);
      // 22차 QA BUG-006(의심됨): 네이티브 <form> 제출만으로는 한글 IME 로 마지막 음절을
      // 확정하는 Enter 가 조합 종료 처리에 먹혀 제출까지 안 이어지는 경우가 있다(main.js의
      // 입력창 Enter 처리와 같은 패턴, main.js:2173/4315 참조) — 조합 중이 아닐 때만 보조로
      // 직접 제출시켜 둔다.
      sIn.addEventListener("keydown", function (ev) {
        if (ev.key !== "Enter" || ev.isComposing || ev.keyCode === 229) return;
        ev.preventDefault();
        if (sForm.requestSubmit) sForm.requestSubmit();
        else sGo.click();
      });
      var sOpts = el("div", { style: "display:flex;align-items:center;gap:10px;font-size:11px;color:var(--muted)" });
      var rxChk = el("input", { type: "checkbox" });
      var rxLab = el("label", { style: "display:inline-flex;align-items:center;gap:4px;cursor:pointer" });
      rxLab.appendChild(rxChk);
      rxLab.appendChild(el("span", {}, "Regex"));
      var csChk = el("input", { type: "checkbox" });
      var csLab = el("label", { style: "display:inline-flex;align-items:center;gap:4px;cursor:pointer" });
      csLab.appendChild(csChk);
      csLab.appendChild(el("span", {}, "Aa"));
      var sCount = el("span", { style: "margin-left:auto" }, "");
      sOpts.appendChild(rxLab);
      sOpts.appendChild(csLab);
      sOpts.appendChild(sCount);
      var sRes = el("div", { class: "connect-enh-search-results" });
      sPane.appendChild(sForm);
      sPane.appendChild(sOpts);
      sPane.appendChild(sRes);
      dom.treeWrap.parentNode.insertBefore(sPane, dom.treeWrap.nextSibling);

      sForm.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var q = sIn.value.trim();
        if (!q) {
          // BUG-005: 빈 검색어는 이전 결과를 그대로 두지 않고 안내한다.
          state.searchWorkspaceReqId = ++state.searchWorkspaceSeq;
          sRes.innerHTML = "";
          sCount.textContent = "";
          sRes.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:14px;text-align:center", role: "status" }, ko ? "검색할 내용을 입력하세요." : "Type something to search for."));
          return;
        }
        sCount.textContent = ko ? "검색 중…" : "Searching…";
        var reqId = ++state.searchWorkspaceSeq;
        state.searchWorkspaceReqId = reqId;
        state.searchWorkspaceCb = function (res) {
          if (!res || res.requestId !== state.searchWorkspaceReqId) return;
          sRes.innerHTML = "";
          if (!res || !res.ok) {
            sCount.textContent = (res && res.error) || (ko ? "검색 실패" : "Error");
            return;
          }
          var total = res.totalMatches || 0;
          var shown = res.shownMatches || 0;
          var more = res.complete === false ? "+" : "";
          sCount.textContent = total + more + (ko ? "건" : " hits") +
            (shown < total ? (ko ? " (" + shown + "건 표시)" : " (" + shown + " shown)") : "");
          var notes = [];
          if (shown < total) notes.push(ko ? "파일마다 앞의 일부 결과만 표시합니다." : "Only the first results of each file are listed.");
          if (res.complete === false) notes.push(ko ? "검색 한도에 도달해 일부 파일은 확인하지 못했습니다." : "The search limit was reached; some files were not checked.");
          if (res.skippedLarge) notes.push(ko ? "4MB 를 넘는 파일 " + res.skippedLarge + "개는 검색하지 않았습니다." : res.skippedLarge + " file(s) over 4 MB were not searched.");
          if (notes.length) sRes.appendChild(el("div", { class: "connect-desktop-hint connect-enh-search-note", role: "status" }, "⚠ " + notes.join(" ")));
          if (!res.files || !res.files.length) {
            sRes.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:14px;text-align:center" }, ko ? "일치하는 내용이 없습니다." : "No matches."));
            return;
          }
          res.files.forEach(function (f) {
            var card = el("div", { class: "connect-enh-sfile" });
            var head = el("div", { class: "connect-enh-sfile-head" });
            head.appendChild(el("span", { style: "overflow:hidden;text-overflow:ellipsis;white-space:nowrap", title: f.relPath }, I.fileIconFor(f.name) + " " + f.relPath));
            var listed = (f.matches || []).length;
            var count = f.matchCount || listed;
            head.appendChild(el("span", { style: "opacity:.7;flex:0 0 auto" }, listed < count ? listed + "/" + count : String(count)));
            card.appendChild(head);
            (f.matches || []).forEach(function (m) {
              var hit = el("button", { type: "button", class: "connect-enh-shit" });
              hit.appendChild(el("span", { class: "connect-enh-sline" }, ":" + m.line));
              hit.appendChild(el("span", { class: "connect-enh-stext" }, m.text));
              hit.addEventListener("click", function () {
                state.pendingJumpLine = { path: f.path || f.relPath, line: m.line };
                post({ type: "desktop:previewFile", path: f.path || f.relPath, edit: true });
              });
              card.appendChild(hit);
            });
            sRes.appendChild(card);
          });
        };
        post({
          type: "desktop:searchWorkspace",
          query: q,
          regex: rxChk.checked,
          caseSensitive: csChk.checked,
          requestId: reqId
        });
      });

      tTree.addEventListener("click", function () {
        tTree.classList.add("is-active");
        tSearch.classList.remove("is-active");
        filterBox.style.display = "";
        dom.treeWrap.style.display = "";
        sPane.classList.remove("is-open");
      });
      tSearch.addEventListener("click", function () {
        tSearch.classList.add("is-active");
        tTree.classList.remove("is-active");
        filterBox.style.display = "none";
        dom.treeWrap.style.display = "none";
        sPane.classList.add("is-open");
        sIn.focus();
      });

      searchPaneDom = { sIn: sIn, tSearch: tSearch };
      explorerEnhRefs = {
        newFileBtn: newFileBtn,
        newDirBtn: newDirBtn,
        revealBtn: revealBtn,
        tTree: tTree,
        tSearch: tSearch,
        sIn: sIn
      };
    }
  }

  /** 결과를 기다리는 이름 입력 창. */
  var pendingNameOp = null;

  /** 호스트가 탐색기 작업 결과를 돌려준다. */
  function onExplorerOpResult(res) {
    res = res || {};
    var pending = pendingNameOp;
    if (pending && !pending.input.isConnected) { pendingNameOp = null; pending = null; }
    if (pending && pending.op === res.op) {
      if (res.ok) {
        pendingNameOp = null;
        I.closeModal();
        return;
      }
      pending.okBtn.disabled = false;
      pending.errorEl.textContent = res.message || (ko ? "실패했습니다." : "Failed.");
      pending.errorEl.style.display = "block";
      try { pending.input.focus(); pending.input.select(); } catch (_f) {}
      return;
    }
    if (res.message) I.showCopyToast(res.message);
  }

  function openTextPromptModal(opts) {
    opts = opts || {};
    var shell = I.createModalShell(opts.title || (ko ? "입력" : "Input"));
    var form = el("form", { class: "connect-desktop-form" });
    if (opts.label) {
      form.appendChild(el("div", { class: "connect-desktop-hint" }, opts.label));
    }
    var input = typeof I.textInput === "function"
      ? I.textInput(opts.initialValue || "")
      : el("input", { type: "text", value: opts.initialValue || "" });
    input.id = "connectDesktopTextPromptInput";
    input.placeholder = opts.placeholder || "";
    input.autocomplete = "off";
    form.appendChild(input);

    // 서버가 거절하면 이 창에 사유를 보이고 열어 둔다 — 입력한 이름을 다시 치지 않게 (35차 QA 개선).
    var errorEl = el("div", { class: "connect-desktop-status is-error", role: "alert", style: "display:none;margin-top:6px" });
    form.appendChild(errorEl);
    var acts = el("div", { class: "connect-desktop-actions" });
    var cancelBtn = el("button", { type: "button", class: "connect-desktop-btn" }, (I.TEXT && I.TEXT.cancel) || (ko ? "취소" : "Cancel"));
    cancelBtn.addEventListener("click", function () { pendingNameOp = null; I.closeModal(); });
    var okBtn = el("button", { type: "submit", class: "connect-desktop-btn primary" }, opts.submitLabel || (ko ? "확인" : "OK"));
    acts.appendChild(cancelBtn);
    acts.appendChild(okBtn);
    form.appendChild(acts);

    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var val = String(input.value || "");
      if (opts.op) {
        errorEl.style.display = "none";
        okBtn.disabled = true;
        pendingNameOp = { op: opts.op, input: input, okBtn: okBtn, errorEl: errorEl };
        var sent = typeof opts.onSubmit === "function" ? opts.onSubmit(val) : true;
        // 글을 돌려주면 입력이 잘못된 것 — 창을 열어 둔 채 사유를 보인다. 예전엔 이름을 비우고
        // [만들기]를 누르면 아무 말 없이 창이 닫혀, 만들어진 줄 알았다 (37차 QA BUG-1210-008).
        if (typeof sent === "string") {
          pendingNameOp = null;
          okBtn.disabled = false;
          errorEl.textContent = sent;
          errorEl.style.display = "block";
          try { input.focus(); } catch (_f) {}
          return;
        }
        if (sent === false) { pendingNameOp = null; okBtn.disabled = false; I.closeModal(); }
        return;
      }
      I.closeModal();
      if (typeof opts.onSubmit === "function") opts.onSubmit(val);
    });

    shell.box.appendChild(form);
    I.mountModal(shell);
    setTimeout(function () {
      try {
        input.focus();
        var valStr = String(input.value || "");
        if (valStr && valStr.slice(-1) === "/") {
          input.setSelectionRange(valStr.length, valStr.length);
        } else {
          input.select();
        }
      } catch (_f) {}
    }, 20);
  }

  function promptCreateEntry(kind, baseDirRel) {
    var prefix = baseDirRel ? (baseDirRel.replace(/\/+$/, "") + "/") : "";
    var label = kind === "dir"
      ? (ko ? "새 폴더 경로 입력 (작업공간 상대 경로):" : "New folder path (workspace-relative):")
      : (ko ? "새 파일 경로 입력 (작업공간 상대 경로):" : "New file path (workspace-relative):");
    openTextPromptModal({
      title: kind === "dir" ? (ko ? "새 폴더 만들기" : "New Folder") : (ko ? "새 파일 만들기" : "New File"),
      label: label,
      initialValue: prefix,
      placeholder: kind === "dir" ? "src/new_folder" : "src/new_file.txt",
      submitLabel: ko ? "만들기" : "Create",
      op: kind === "dir" ? "createDir" : "createFile",
      onSubmit: function (name) {
        var trimmed = String(name || "").trim();
        // 비었거나 폴더 경로만 남았다(`src/`) — 만들 이름이 없다.
        if (!trimmed || /[\/\\]$/.test(trimmed)) {
          return kind === "dir"
            ? (ko ? "만들 폴더 이름을 입력하세요." : "Enter a folder name.")
            : (ko ? "만들 파일 이름을 입력하세요." : "Enter a file name.");
        }
        return post({
          type: kind === "dir" ? "desktop:createDir" : "desktop:createFile",
          path: trimmed,
          openAfter: kind === "file"
        });
      }
    });
  }

  // 확장 컨텍스트 메뉴 (파일 & 폴더 공용)
  var enhCtxEl = null;
  function closeEnhCtx() {
    if (enhCtxEl) { enhCtxEl.remove(); enhCtxEl = null; }
  }
  document.addEventListener("mousedown", function (ev) {
    if (enhCtxEl && !enhCtxEl.contains(ev.target)) closeEnhCtx();
  }, true);

  function openEntryContextMenu(ev, node) {
    I.closeContextMenu();
    closeEnhCtx();
    ensureEnhancementStyle();
    var isDir = node.kind === "dir";
    var menu = el("div", { class: "connect-dt-ctx-menu", role: "menu" });
    var items = [];
    if (isDir) {
      items.push({ label: ko ? "📄 여기에 새 파일" : "📄 New File Here", action: function () { promptCreateEntry("file", node.relPath || node.name); } });
      items.push({ label: ko ? "📁 여기에 새 폴더" : "📁 New Folder Here", action: function () { promptCreateEntry("dir", node.relPath || node.name); } });
      items.push({ sep: true });
    } else {
      items.push({ label: ko ? "✏ 편집 모드로 열기" : "✏ Edit File", action: function () { post({ type: "desktop:previewFile", path: node.path || node.relPath, edit: true }); } });
      items.push({ label: ko ? "👁 미리보기" : "👁 Preview", action: function () { post({ type: "desktop:previewFile", path: node.path || node.relPath, edit: false }); } });
      items.push({ label: ko ? "🚀 프로그램으로 열기" : "🚀 Open with App", action: function () { post({ type: "desktop:openWithDefault", path: node.path || node.relPath }); } });
      items.push({ sep: true });
    }
    items.push({
      label: ko ? "🏷 이름 변경" : "🏷 Rename",
      action: function () {
        openTextPromptModal({
          title: ko ? "이름 변경" : "Rename",
          label: ko ? ("대상: " + (node.relPath || node.name || "") + " · / 를 쓰면 지금 폴더 안의 경로로 옮깁니다")
            : ("Target: " + (node.relPath || node.name || "") + " · a path with / is inside the current folder"),
          initialValue: node.name || "",
          placeholder: ko ? "새 이름 입력" : "Enter new name",
          submitLabel: ko ? "변경" : "Rename",
          op: "renameEntry",
          onSubmit: function (next) {
            var trimmed = String(next || "").trim();
            if (!trimmed || trimmed === node.name) return false;
            return post({ type: "desktop:renameEntry", path: node.path || node.relPath, newName: trimmed });
          }
        });
      }
    });
    items.push({
      label: ko ? "🗑 삭제" : "🗑 Delete",
      action: function () {
        var msg = node.isLink
          ? (ko ? "링크 '" + node.relPath + "' 만 지울까요? 가리키는 원본은 그대로 남습니다." : "Delete only the link '" + node.relPath + "'? What it points to is kept.")
          : isDir
          ? (ko ? "폴더 '" + node.relPath + "' 와 내부 파일을 모두 휴지통으로 옮길까요?" : "Move folder '" + node.relPath + "' and all its contents to the recycle bin?")
          : (ko ? "'" + node.relPath + "' 파일을 휴지통으로 옮길까요?" : "Move file '" + node.relPath + "' to the recycle bin?");
        if (!window.confirm(msg)) return;
        post({ type: "desktop:deleteEntry", path: node.path || node.relPath });
      }
    });
    items.push({ sep: true });
    items.push({
      label: ko ? "📂 OS 탐색기에서 열기" : "📂 Reveal in Explorer",
      action: function () { post({ type: "desktop:revealInExplorer", path: node.path || node.relPath }); }
    });
    items.push({
      label: ko ? "💬 대화 입력창에 경로 넣기" : "💬 Insert Path in Chat",
      action: function () { I.insertFileIntoChatInput(node.relPath || node.name); }
    });
    items.push({
      label: ko ? "📋 상대 경로 복사" : "📋 Copy Relative Path",
      action: function () {
        I.copyText(node.relPath || node.name || "", ko ? "상대 경로를 복사했습니다." : "Copied relative path.");
      }
    });
    items.push({
      label: ko ? "📋 전체 경로 복사" : "📋 Copy Full Path",
      action: function () {
        I.copyText(node.path || node.relPath || node.name || "", ko ? "전체 경로를 복사했습니다." : "Copied full path.");
      }
    });

    items.forEach(function (it) {
      if (it.sep) { menu.appendChild(el("div", { class: "connect-dt-ctx-sep" })); return; }
      var b = el("button", { type: "button", class: "connect-dt-ctx-item", role: "menuitem" }, it.label);
      b.addEventListener("click", function () { closeEnhCtx(); it.action(); });
      menu.appendChild(b);
    });
    document.body.appendChild(menu);
    var r = menu.getBoundingClientRect();
    menu.style.left = Math.min(ev.clientX, Math.max(8, window.innerWidth - r.width - 8)) + "px";
    menu.style.top = Math.min(ev.clientY, Math.max(8, window.innerHeight - r.height - 8)) + "px";
    enhCtxEl = menu;
  }

  // ── B-3: 다중 탭 모달리스 코드 편집기 (줄 번호 · 구문 강조 · Ctrl+F · 최소/최대화) ─
  var mtWin = null;
  var mtTabs = [];
  var mtActiveId = null;
  var mtUi = null;
  var mtStatus = null; // 편집기 상태 줄의 두 언어 문구 — 언어가 바뀌면 다시 적는다.

  function setMtStatus(koText, enText, isError) {
    mtStatus = [koText, enText];
    if (!mtUi) return;
    mtUi.statusEl.textContent = ko ? koText : enText;
    mtUi.statusEl.classList.toggle("is-error", Boolean(isError));
  }

  // 저장하지 않은 파일 목록을 호스트에 알린다 — 창 닫기 · 폴더 전환 전에 묻는 근거다.
  var reportedUnsaved = JSON.stringify([[], []]);
  function reportUnsaved() {
    var files = mtTabs.filter(function (t) { return t.dirty; }).map(function (t) { return t.relPath || t.name; });
    // 저장 전 입력이 있는 창은 각자 이름(없으면 빈 글)을 돌려주는 함수를 등록한다.
    var windows = (window.__connectUnsavedWindows || []).map(function (name) { return name(); }).filter(Boolean);
    var key = JSON.stringify([files, windows]);
    if (key === reportedUnsaved) return;
    reportedUnsaved = key;
    post({ type: "desktop:unsaved", files: files, windows: windows });
  }
  // 입력 직후 창을 닫아도 알 수 있게, 각 입력을 처리한 바로 뒤에 다시 본다.
  ["input", "change", "click"].forEach(function (kind) {
    document.addEventListener(kind, function () { setTimeout(reportUnsaved, 0); }, true);
  });
  setInterval(reportUnsaved, 500);

  function closeEditorWindow() {
    mtTabs = [];
    mtActiveId = null;
    if (mtWin) { mtWin.remove(); mtWin = null; }
    reportUnsaved();
  }

  function sameOrInside(rel, base) {
    var a = String(rel || "").replace(/\\/g, "/").toLowerCase();
    var b = String(base || "").replace(/\\/g, "/").toLowerCase();
    return Boolean(b) && (a === b || a.indexOf(b + "/") === 0);
  }

  // 탐색기에서 이름을 바꾸면 열린 탭도 새 이름을 따라간다.
  function onEntryRenamed(res) {
    if (!res || !res.oldRelPath) return;
    var changed = false;
    mtTabs.forEach(function (t) {
      if (!sameOrInside(t.relPath, res.oldRelPath)) return;
      var rest = String(t.relPath).slice(res.oldRelPath.length);
      var wasActive = mtActiveId === t.id;
      t.relPath = res.relPath + rest;
      t.path = res.path + rest.replace(/\//g, "\\");
      t.id = t.path;
      t.name = t.relPath.split("/").pop();
      t.deleted = false;
      t.externalChanged = false;
      if (wasActive) mtActiveId = t.id;
      changed = true;
    });
    if (changed && mtUi) { mtUi.render(); }
  }

  // 지운 파일의 탭은 닫는다. 저장하지 않은 내용이 있으면 남겨 다시 만들 수 있게 한다.
  function onEntryDeleted(res) {
    if (!res || !res.relPath || !mtTabs.length) return;
    mtTabs = mtTabs.filter(function (t) {
      if (!sameOrInside(t.relPath, res.relPath)) return true;
      if (!t.dirty) return false;
      t.deleted = true;
      t.externalChanged = true;
      return true;
    });
    if (!mtTabs.length) { closeEditorWindow(); return; }
    if (!mtTabs.some(function (t) { return t.id === mtActiveId; })) mtActiveId = mtTabs[0].id;
    if (mtUi) mtUi.render();
  }

  function closeEditor() {
    closeEditorWindow();
    state.terminalCwd = "";
  }

  function escapeHtml(s) {
    return String(s || "").replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }

  function highlightCode(code, filename) {
    var esc = escapeHtml(code);
    var ext = String(filename || "").split(".").pop().toLowerCase();
    // 주석, 문자열, 키워드, 숫자를 단일 패스로 토큰화해 HTML 태그 속성 내부가 재치환되지 않게 한다 (SEC-L01).
    var kwWords = "";
    if (ext === "rs") kwWords = "fn|let|mut|pub|struct|enum|impl|trait|match|if|else|for|while|loop|return|use|mod|async|await|const|static|where|type|true|false|Some|None|Ok|Err";
    else if (ext === "js" || ext === "ts" || ext === "tsx" || ext === "jsx") kwWords = "function|var|let|const|return|if|else|for|while|switch|case|break|new|class|import|export|async|await|try|catch|true|false|null|undefined";
    else if (ext === "py") kwWords = "def|class|import|from|return|if|elif|else|for|while|with|as|try|except|True|False|None|async|await";
    else if (ext === "json") kwWords = "true|false|null";
    var tokenRe = kwWords
      ? new RegExp('("(?:\\\\.|[^"\\\\])*")|\\b(' + kwWords + ')\\b|\\b(\\d+(?:\\.\\d+)?)\\b', "g")
      : /("(?:\\.|[^"\\])*")|\b(\d+(?:\.\d+)?)\b/g;
    var lines = esc.split("\n").map(function (line) {
      if (ext === "py" && /^\s*#/.test(line)) return '<span class="connect-mt-hl-com">' + line + "</span>";
      if (/^\s*\/\//.test(line)) return '<span class="connect-mt-hl-com">' + line + "</span>";
      return line.replace(tokenRe, function (m, strTok, g2, g3) {
        if (strTok !== undefined) return '<span class="connect-mt-hl-str">' + strTok + "</span>";
        if (kwWords && g2 !== undefined) return '<span class="connect-mt-hl-kw">' + g2 + "</span>";
        var numTok = kwWords ? g3 : g2;
        if (numTok !== undefined) return '<span class="connect-mt-hl-num">' + numTok + "</span>";
        return m;
      });
    });
    return lines.join("\n");
  }

  /* 편집기가 화면 밖으로 나가지 않게 크기와 위치를 줄인다. 최대화 상태는 CSS 가 맞춘다. */
  function keepEditorInView() {
    var win = mtWin;
    if (!win || !win.isConnected || win.classList.contains("is-maximized")) return;
    var maxW = Math.max(200, window.innerWidth - 16);
    var maxH = Math.max(120, window.innerHeight - 16);
    win.style.minWidth = Math.min(360, maxW) + "px";
    if (win.offsetWidth > maxW) win.style.width = maxW + "px";
    if (!win.classList.contains("is-minimized") && win.offsetHeight > maxH) win.style.height = maxH + "px";
    var box = win.getBoundingClientRect();
    win.style.left = Math.max(8, Math.min(box.left, window.innerWidth - box.width - 8)) + "px";
    win.style.top = Math.max(8, Math.min(box.top, window.innerHeight - box.height - 8)) + "px";
  }
  window.addEventListener("resize", keepEditorInView);

  function ensureMultiTabWindow() {
    if (mtWin && mtWin.isConnected) return mtWin;
    ensureEnhancementStyle();
    I.ensureStyle();

    var win = el("div", { class: "connect-dt-float-win", id: "connectDesktopFileWindow", role: "dialog", "aria-modal": "false", tabindex: "-1" }); // 탭·줄 번호를 눌러도 Ctrl+Z 가 이 창에 남는다
    win.style.outline = "none";
    var saved = I.getFloatBounds ? I.getFloatBounds() : null;
    var initW = saved ? saved.width : Math.min(780, Math.max(420, Math.round(window.innerWidth * 0.64)));
    var initH = saved ? saved.height : Math.min(580, Math.max(340, Math.round(window.innerHeight * 0.74)));
    var initL = saved ? saved.left : Math.min(280, Math.max(16, window.innerWidth - initW - 24));
    var initT = saved ? saved.top : 58;
    win.style.width = initW + "px";
    win.style.height = initH + "px";
    win.style.left = Math.max(8, Math.min(initL, Math.max(8, window.innerWidth - 140))) + "px";
    win.style.top = Math.max(8, Math.min(initT, Math.max(8, window.innerHeight - 60))) + "px";

    // 타이틀 바 (드래그 + 최소화 + 최대화 + 닫기)
    var head = el("div", { class: "connect-dt-float-head", title: ko ? "드래그하여 이동 (더블클릭: 최대화)" : "Drag to move" });
    var titleWrap = el("div", { class: "connect-dt-float-title-wrap" });
    titleWrap.appendChild(el("span", { class: "connect-dt-float-grip" }, "⠿"));
    var titleEl = el("span", { class: "connect-dt-float-title" }, ko ? "파일 편집기" : "File Editor");
    titleWrap.appendChild(titleEl);
    var headBtns = el("div", { style: "display:flex;align-items:center;gap:4px;flex:0 0 auto" });
    var minBtn = el("button", { type: "button", class: "connect-enh-tbtn", style: "width:26px;height:26px;min-width:26px;font-size:12px", title: ko ? "최소화" : "Minimize" }, "—");
    var maxBtn = el("button", { type: "button", class: "connect-enh-tbtn", style: "width:26px;height:26px;min-width:26px;font-size:12px", title: ko ? "최대화 / 복원" : "Maximize" }, "□");
    var closeAllBtn = el("button", { type: "button", class: "connect-enh-tbtn", style: "width:26px;height:26px;min-width:26px;font-size:12px", title: ko ? "창 닫기" : "Close" }, "✕");
    headBtns.appendChild(minBtn);
    headBtns.appendChild(maxBtn);
    headBtns.appendChild(closeAllBtn);
    head.appendChild(titleWrap);
    head.appendChild(headBtns);
    win.appendChild(head);

    minBtn.addEventListener("click", function () {
      win.classList.remove("is-maximized");
      win.classList.toggle("is-minimized");
      keepEditorInView();
    });
    maxBtn.addEventListener("click", function () {
      win.classList.remove("is-minimized");
      win.classList.toggle("is-maximized");
      keepEditorInView();
    });
    head.addEventListener("dblclick", function (ev) {
      if (ev.target && ev.target.closest && ev.target.closest("button")) return;
      win.classList.remove("is-minimized");
      win.classList.toggle("is-maximized");
      keepEditorInView();
    });

    function persistBounds() {
      if (!win.isConnected || win.classList.contains("is-minimized") || win.classList.contains("is-maximized")) return;
      var r = win.getBoundingClientRect();
      if (r.width > 120 && r.height > 120) {
        var b = { left: Math.round(r.left), top: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) };
        if (I.setFloatBounds) I.setFloatBounds(b);
        post({ type: "desktop:saveUiState", floatBounds: b });
      }
    }

    var dragging = false, dX = 0, dY = 0;
    function onMove(ev) {
      if (!dragging) return;
      win.style.left = Math.max(-win.offsetWidth + 90, Math.min(ev.clientX - dX, window.innerWidth - 90)) + "px";
      win.style.top = Math.max(0, Math.min(ev.clientY - dY, window.innerHeight - 44)) + "px";
    }
    function onUp() {
      if (!dragging) return;
      dragging = false;
      head.classList.remove("is-dragging");
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      persistBounds();
    }
    head.addEventListener("mousedown", function (ev) {
      if (ev.button !== 0 || win.classList.contains("is-maximized")) return;
      if (ev.target && ev.target.closest && ev.target.closest("button")) return;
      ev.preventDefault();
      var r = win.getBoundingClientRect();
      dragging = true;
      dX = ev.clientX - r.left;
      dY = ev.clientY - r.top;
      head.classList.add("is-dragging");
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", onUp);
    });
    win.addEventListener("mouseup", persistBounds);

    // 탭 바
    var tabBar = el("div", { class: "connect-mt-tabs" });
    win.appendChild(tabBar);

    // 외부 변경 감지 배너 (D-3)
    var extBanner = el("div", { class: "connect-mt-ext-banner" });
    var extMsg = el("span", {}, ko ? "⚠ 이 파일이 외부에서 변경되었습니다." : "⚠ File changed externally.");
    var extBtns = el("div", { style: "display:flex;gap:6px" });
    var extReload = el("button", { type: "button", class: "connect-desktop-btn primary", style: "min-height:24px;padding:2px 8px;font-size:11.5px" }, ko ? "↻ 다시 불러오기" : "↻ Reload");
    var extDismiss = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:2px 8px;font-size:11.5px" }, ko ? "무시" : "Dismiss");
    extBtns.appendChild(extReload);
    extBtns.appendChild(extDismiss);
    extBanner.appendChild(extMsg);
    extBanner.appendChild(extBtns);
    win.appendChild(extBanner);

    // 본문
    var body = el("div", { class: "connect-dt-float-body" });
    var bar = el("div", { class: "connect-dt-file-bar" });
    var barLeft = el("div", { class: "connect-dt-file-bar-left" });
    var modeBadge = el("span", { class: "connect-desktop-badge is-muted" }, "");
    var pathSpan = el("span", { class: "connect-desktop-hint", style: "overflow:hidden;text-overflow:ellipsis;white-space:nowrap" }, "");
    barLeft.appendChild(modeBadge);
    barLeft.appendChild(pathSpan);
    var barRight = el("div", { class: "connect-dt-file-bar-right" });
    var findBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px", title: "Ctrl+F" }, "🔍");
    var hlBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px" }, ko ? "🎨 강조" : "🎨 Highlight");
    var revertBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px;display:none" }, ko ? "↩ 저장된 내용으로" : "↩ Saved text");
    var modeBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px" }, "");
    barRight.appendChild(findBtn);
    barRight.appendChild(hlBtn);
    barRight.appendChild(revertBtn);
    barRight.appendChild(modeBtn);
    bar.appendChild(barLeft);
    bar.appendChild(barRight);
    body.appendChild(bar);

    // Ctrl+F 찾기 / 바꾸기 바
    var findBar = el("div", { class: "connect-mt-findbar" });
    var fIn = textInput("");
    fIn.placeholder = ko ? "찾기 (Enter)" : "Find";
    var rIn = textInput("");
    rIn.placeholder = ko ? "바꾸기" : "Replace";
    var fCount = el("span", { class: "connect-desktop-hint" }, "");
    var fCase = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:1px 7px;font-size:11px", "aria-pressed": "false", title: ko ? "대소문자 구분" : "Match case" }, "Aa");
    var fWord = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:1px 7px;font-size:11px", "aria-pressed": "false", title: ko ? "단어 단위로만" : "Whole word" }, ko ? "단어" : "Word");
    var fPrev = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:1px 7px;font-size:11px" }, "↑");
    var fNext = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:1px 7px;font-size:11px" }, "↓");
    var rOne = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:1px 7px;font-size:11px" }, ko ? "바꾸기" : "Replace");
    var rAll = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:1px 7px;font-size:11px" }, ko ? "모두" : "All");
    var fClose = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:1px 6px;font-size:11px" }, "✕");
    [fIn, fCase, fWord, fPrev, fNext, fCount, rIn, rOne, rAll, fClose].forEach(function (x) { findBar.appendChild(x); });
    body.appendChild(findBar);

    // 줄 번호 + 텍스트에어리어 + 구문 강조 미리보기
    var edWrap = el("div", { class: "connect-mt-editor-wrap" });
    var gutter = el("div", { class: "connect-mt-gutter" });
    var gutterNums = el("div", {}, "1");
    gutter.appendChild(gutterNums);
    // 탭마다 칸 하나(areaFor) — `ta` 는 늘 지금 보이는 칸이다. 파일이 열리지 않은 탭은 빈 칸을 보인다.
    var blankArea = makeArea();
    var ta = blankArea;
    var hlPre = el("pre", { class: "connect-mt-highlight" });
    edWrap.appendChild(gutter);
    edWrap.appendChild(ta);
    edWrap.appendChild(hlPre);
    body.appendChild(edWrap);
    // 이미지 뷰어 — showMultiTabFileEditor 가 실제 화면 경로라 이미지 분기가 여기 있어야 한다.
    var imgWrap = el("div", { class: "connect-dt-float-imgwrap", style: "display:none" });
    var imgEl = el("img", { class: "connect-dt-float-img" });
    imgEl.addEventListener("error", function () {
      setMtStatus(ko ? "이미지를 표시할 수 없습니다." : "Could not render the image.", "Could not render the image.", true);
    });
    imgWrap.appendChild(imgEl);
    body.appendChild(imgWrap);
    win.appendChild(body);

    // 하단 바
    var foot = el("div", { class: "connect-dt-float-foot" });
    var footLeft = el("div", { style: "display:flex;align-items:center;gap:10px;min-width:0;flex:1" });
    var cursorInfo = el("span", { class: "connect-desktop-hint", style: "font-family:ui-monospace,Consolas,monospace;white-space:nowrap" }, "Ln 1, Col 1");
    var statusEl = el("div", { class: "connect-desktop-status", role: "status" });
    footLeft.appendChild(cursorInfo);
    footLeft.appendChild(statusEl);
    var actions = el("div", { class: "connect-desktop-actions", style: "margin-top:0" });
    var forceBtn = el("button", { type: "button", class: "connect-desktop-btn danger", style: "display:none" }, ko ? "강제 덮어쓰기" : "Force Overwrite");
    var saveBtn = el("button", { type: "button", class: "connect-desktop-btn primary", style: "display:none" }, ko ? "💾 저장 (Ctrl+S)" : "💾 Save (Ctrl+S)");
    var insBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "💬 경로 넣기" : "💬 Insert Path");
    actions.appendChild(forceBtn);
    actions.appendChild(saveBtn);
    actions.appendChild(insBtn);
    foot.appendChild(footLeft);
    foot.appendChild(actions);
    win.appendChild(foot);

    document.body.appendChild(win);
    mtWin = win;
    keepEditorInView();

    function curTab() {
      for (var i = 0; i < mtTabs.length; i++) if (mtTabs[i].id === mtActiveId) return mtTabs[i];
      return mtTabs[0] || null;
    }

    // 지금 보이는 본문 — 강조 미리보기(<pre>) 아니면 텍스트 칸.
    function visibleView() {
      return hlPre.style.display === "block" ? hlPre : ta;
    }

    // 초점을 줄 때 화면이 커서 자리로 튀지 않게, 커서가 보이는 줄 밖이면 맨 위에 보이는 줄로 옮긴다.
    function focusEditor() {
      var first = Math.ceil(Math.max(0, ta.scrollTop - 10) / 18.75);
      var last = first + Math.max(1, Math.floor(ta.clientHeight / 18.75)) - 1;
      var val = ta.value || "";
      var line = lineAt(val, ta.selectionStart) - 1;
      if (line < first || line > last) {
        var pos = val.split("\n").slice(0, first).join("\n").length + (first ? 1 : 0);
        ta.setSelectionRange(pos, pos);
      }
      ta.focus({ preventScroll: true });
      updateGutterAndCursor();
    }

    // pos 가 몇 번째 줄인지 (1부터).
    function lineAt(val, pos) {
      var line = 1;
      for (var i = val.indexOf("\n"); i >= 0 && i < pos; i = val.indexOf("\n", i + 1)) line++;
      return line;
    }

    // 줄 번호는 보이는 줄만 그린다 — 전부 다시 그리면 1만 줄에서 키마다 0.3초가 걸렸다 (49차 BUG-058).
    var lineCount = 1, drawnLines = "";
    function paintGutter() {
      var view = visibleView();
      var top = view.scrollTop;
      var first = Math.min(Math.max(0, Math.floor((top - 10) / 18.75)), lineCount - 1);
      var last = Math.min(lineCount, first + Math.ceil(view.clientHeight / 18.75) + 2);
      if (drawnLines !== first + ":" + last) {
        drawnLines = first + ":" + last;
        var nums = [];
        for (var i = first + 1; i <= last; i++) nums.push(i);
        gutterNums.textContent = nums.join("\n");
      }
      gutterNums.style.transform = "translateY(" + (first * 18.75 - top) + "px)";
    }

    function updateGutterAndCursor() {
      var val = ta.value || "";
      lineCount = lineAt(val, val.length);
      // 다섯 자리부터는 칸을 넓힌다.
      gutter.style.flexBasis = gutter.style.width = Math.max(46, String(lineCount).length * 7 + 12) + "px";
      paintGutter();
      var pos = typeof ta.selectionStart === "number" ? ta.selectionStart : 0;
      var col = pos - (pos ? val.lastIndexOf("\n", pos - 1) : -1);
      cursorInfo.textContent = "Ln " + lineAt(val, pos) + ", Col " + col + " · " + lineCount + (ko ? "줄" : " lines");
    }

    hlPre.addEventListener("scroll", function () { if (hlPre === visibleView()) paintGutter(); });
    // 창 크기를 바꾸면 보이는 줄 수가 달라진다.
    if (window.ResizeObserver) new ResizeObserver(paintGutter).observe(edWrap);

    function makeArea() {
      var area = el("textarea", { class: "connect-mt-textarea", spellcheck: "false" });
      area.addEventListener("scroll", function () { if (area === visibleView()) paintGutter(); });
      area.addEventListener("keyup", updateGutterAndCursor);
      area.addEventListener("click", updateGutterAndCursor);
      area.addEventListener("focus", function () { markFindLine(0); });
      area.addEventListener("input", function () {
        var t = curTab();
        if (!t || t.area !== area || !t.editing) return;
        t.content = area.value;
        var dirty = t.content !== t.origContent;
        // 키마다 창 전체를 다시 그리지 않는다 — 저장 표시가 바뀔 때만 그린다.
        if (dirty === t.dirty) { updateGutterAndCursor(); return; }
        t.dirty = dirty;
        renderActiveTabUi();
      });
      area.addEventListener("keydown", function (ev) {
        var t = curTab();
        if (!t || !t.editing) return;
        if (ev.key === "Tab" && !ev.ctrlKey && !ev.altKey && !ev.metaKey) {
          ev.preventDefault();
          I.editorTab(area, t.relPath || t.name, ev.shiftKey);
        }
      });
      return area;
    }

    // 되돌리기 · 선택 · 스크롤은 그 파일의 칸에 남는다. 디스크에서 다시 읽었거나 밖에서 바꾼 글은 새 칸에 넣는다.
    function areaFor(t) {
      if (!t.area || t.area.value !== t.content) {
        t.area = makeArea();
        t.area.value = t.content;
        t.area.setSelectionRange(t.caret || 0, t.caret || 0);
        I.ownUndo(t.area);
      }
      return t.area;
    }

    function showArea(area) {
      if (area === ta) return;
      var focused = document.activeElement === ta;
      markFindLine(0);
      edWrap.replaceChild(area, ta);
      ta = area;
      if (focused) ta.focus({ preventScroll: true });
      if (findBar.classList.contains("is-open")) countFind();
    }

    function doSave(force) {
      var t = curTab();
      if (!t || !t.editing || t.saving) return;
      t.saving = true;
      t.conflict = false;
      // 응답이 오기 전에 더 입력할 수 있다 — 저장된 것은 지금 보내는 내용까지다.
      t.sentContent = t.content;
      t.saveRequest = {
        type: "desktop:saveFile",
        path: t.path || t.relPath,
        content: t.content,
        mtimeMs: t.mtimeMs,
        diskHash: t.diskHash,
        force: Boolean(force)
      };
      renderActiveTabUi();
      setMtStatus("저장하는 중…", "Saving…");
      post(t.saveRequest);
    }

    // 찾기 / 바꾸기 로직
    var findMatchIdx = -1;
    // 초점이 검색칸에 남으면 textarea 의 선택은 그려지지 않는다 — 찾은 줄에 띠를 깐다(0 = 지움).
    function markFindLine(lineNo) {
      ta.style.backgroundImage = lineNo ? "linear-gradient(rgba(250,204,21,.28),rgba(250,204,21,.28))" : "";
      if (!lineNo) return;
      ta.style.backgroundRepeat = "no-repeat";
      ta.style.backgroundAttachment = "local";
      ta.style.backgroundSize = "100% 18.75px";
      ta.style.backgroundPosition = "0 " + (10 + (lineNo - 1) * 18.75) + "px";
    }
    // 강조 미리보기에서는 textarea 가 숨어 있어 찾은 자리를 보여 줄 수 없다 — 찾기는 원문 보기에서 한다.
    function showPlainText() {
      var t = curTab();
      if (!t || !t.highlight || t.editing) return;
      t.highlight = false;
      renderActiveTabUi();
    }
    function openFind() {
      var t = curTab();
      if (!t || !t.ok || t.image) return;
      showPlainText();
      findBar.classList.add("is-open");
      fIn.focus();
      fIn.select();
    }
    function closeFind() {
      findBar.classList.remove("is-open");
      markFindLine(0);
      ta.focus();
    }
    // 찾기와 바꾸기가 같은 규칙을 쓴다: 대소문자 구분 · 단어 단위 (49차 BUG-060).
    function findPattern() {
      var q = fIn.value;
      var source = q.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      if (fWord.getAttribute("aria-pressed") === "true") {
        var word = "[\\p{L}\\p{N}_]";
        if (new RegExp("^" + word, "u").test(q)) source = "(?<!" + word + ")" + source;
        if (new RegExp(word + "$", "u").test(q)) source += "(?!" + word + ")";
      }
      return new RegExp(source, fCase.getAttribute("aria-pressed") === "true" ? "gu" : "giu");
    }
    function findHits(text) {
      var hits = [], re = findPattern(), m;
      while ((m = re.exec(text))) hits.push([m.index, m.index + m[0].length]);
      return hits;
    }
    // 초점은 옮기지 않는다 — 본문으로 가면 다음 Enter 가 선택한 일치 구간을 줄바꿈으로 바꾼다.
    function runFind(dir) {
      markFindLine(0);
      if (!fIn.value) { fCount.textContent = ""; return; }
      showPlainText();
      var txt = ta.value || "";
      var hits = findHits(txt);
      if (!hits.length) {
        fCount.textContent = ko ? "0건" : "0";
        return;
      }
      if (dir >= 0) findMatchIdx = (findMatchIdx + 1) % hits.length;
      else findMatchIdx = findMatchIdx <= 0 ? hits.length - 1 : findMatchIdx - 1;
      var hit = hits[findMatchIdx % hits.length];
      fCount.textContent = (findMatchIdx % hits.length + 1) + "/" + hits.length;
      ta.setSelectionRange(hit[0], hit[1]);
      var lineNo = lineAt(txt, hit[0]);
      ta.scrollTop = Math.max(0, (lineNo - 4) * 18.75);
      markFindLine(lineNo);
      updateGutterAndCursor();
    }
    // 바꾸기 전에 몇 곳인지 보인다.
    function countFind() {
      findMatchIdx = -1;
      markFindLine(0);
      fCount.textContent = fIn.value ? findHits(ta.value || "").length + (ko ? "건" : "") : "";
    }
    fIn.addEventListener("input", countFind);
    [fCase, fWord].forEach(function (b) {
      b.addEventListener("click", function () {
        var on = b.getAttribute("aria-pressed") !== "true";
        b.setAttribute("aria-pressed", String(on));
        b.classList.toggle("primary", on);
        countFind();
      });
    });
    fIn.addEventListener("keydown", function (ev) {
      if (ev.isComposing || ev.keyCode === 229) return;
      if (ev.key === "Enter") { ev.preventDefault(); runFind(ev.shiftKey ? -1 : 1); }
      if (ev.key === "Escape") closeFind();
    });
    fNext.addEventListener("click", function () { fIn.focus(); runFind(1); });
    fPrev.addEventListener("click", function () { fIn.focus(); runFind(-1); });
    function replaceTarget() {
      var t = curTab();
      if (!t || !fIn.value) return null;
      if (t.editing) return t;
      setMtStatus("✏ 편집을 누른 뒤 바꿀 수 있습니다.", "Press Edit first to replace.");
      return null;
    }
    rOne.addEventListener("click", function () {
      if (!replaceTarget()) return;
      var s = ta.selectionStart, e = ta.selectionEnd;
      if (findHits(ta.value).some(function (hit) { return hit[0] === s && hit[1] === e; })) {
        var top = ta.scrollTop;
        I.replaceRange(ta, s, e, rIn.value);
        ta.scrollTop = top;
        // 바꾼 글 뒤의 것부터 — 바꾼 글에 찾는 말이 들어 있어도 같은 자리를 다시 고르지 않는다.
        var after = s + rIn.value.length;
        findMatchIdx = findHits(ta.value).filter(function (hit) { return hit[0] < after; }).length - 1;
        rOne.focus();
      }
      runFind(1);
    });
    rAll.addEventListener("click", function () {
      if (!replaceTarget()) return;
      // 바꿀 글의 `$` 는 그대로 넣는다(함수 치환).
      var count = 0;
      var next = ta.value.replace(findPattern(), function () {
        count++;
        return rIn.value;
      });
      if (!count) {
        setMtStatus("바꿀 곳이 없습니다.", "Nothing to replace.");
        return;
      }
      markFindLine(0);
      I.replaceText(ta, next);
      // 이어서 Ctrl+Z 를 누를 수 있게 초점은 편집 칸에 둔다.
      ta.focus({ preventScroll: true });
      countFind();
      setMtStatus(count + "곳을 바꿨습니다. (Ctrl+Z 로 되돌립니다)", count + " replaced. (Ctrl+Z undoes it)");
    });
    fClose.addEventListener("click", closeFind);
    findBtn.addEventListener("click", function () {
      if (findBar.classList.contains("is-open")) closeFind();
      else openFind();
    });

    // 단축키는 창 전체에서 받는다 — 검색칸에 초점이 있거나 강조 미리보기를 보고 있어도 동작해야 한다.
    win.addEventListener("keydown", function (ev) {
      if (!(ev.ctrlKey || ev.metaKey)) return;
      var k = String(ev.key || "").toLowerCase();
      if (k === "f" && !ev.shiftKey) {
        ev.preventDefault();
        openFind();
      } else if (k === "s") {
        var t = curTab();
        if (!t || !t.editing) return;
        ev.preventDefault();
        doSave(false);
      } else if ((ev.code === "KeyZ" || ev.code === "KeyY") && !/^(INPUT|TEXTAREA)$/.test(ev.target.tagName)) {
        // 초점이 단추에 있을 때의 Ctrl+Z 도 보고 있는 파일의 것이다.
        var shown = curTab();
        if (!shown || !shown.editing || !ta.__connectUndo) return;
        ev.preventDefault();
        ta.__connectUndo(ev.code === "KeyZ" && !ev.shiftKey);
      }
    });
    // 미리보기를 누르면 초점이 창 안에 남아 Ctrl+F 가 닿는다.
    hlPre.setAttribute("tabindex", "-1");

    hlBtn.addEventListener("click", function () {
      var t = curTab();
      if (!t) return;
      t.highlight = !t.highlight;
      renderActiveTabUi();
    });
    // AI 작업 "되돌리기"와 다른 일이라 이름을 달리하고, 버리기 전에 묻는다 (49차 BUG-059).
    revertBtn.addEventListener("click", function () {
      var t = curTab();
      if (!t || !t.editing) return;
      if (!window.confirm(ko
        ? "'" + t.name + "' 의 저장하지 않은 수정을 버리고 저장된 내용으로 바꿀까요?\n(바꾼 뒤에도 Ctrl+Z 로 다시 살릴 수 있습니다.)"
        : "Discard unsaved changes to '" + t.name + "' and go back to the saved text?\n(Ctrl+Z brings them back.)")) return;
      t.conflict = false;
      I.replaceText(ta, t.origContent);
      setMtStatus("저장된 내용으로 바꿨습니다.", "Restored the saved text.");
      renderActiveTabUi();
    });
    modeBtn.addEventListener("click", function () {
      var t = curTab();
      if (!t || !t.editable) return;
      if (t.editing && t.dirty) {
        if (!window.confirm(ko ? "저장하지 않은 변경을 버리고 미리보기로 전환할까요?" : "Discard changes?")) return;
        t.content = t.origContent;
        t.dirty = false;
      }
      t.editing = !t.editing;
      if (t.editing) t.highlight = false;
      renderActiveTabUi();
      if (t.editing) focusEditor();
    });
    saveBtn.addEventListener("click", function () { doSave(false); });
    forceBtn.addEventListener("click", function () { doSave(true); });
    insBtn.addEventListener("click", function () {
      var t = curTab();
      if (t) I.insertFileIntoChatInput(t.relPath || t.name);
    });
    extReload.addEventListener("click", function () {
      var t = curTab();
      if (!t) return;
      if (t.dirty) {
        if (!window.confirm(ko ? "'" + t.name + "' 의 저장하지 않은 변경을 버리고 다시 불러올까요?" : "Discard unsaved changes to '" + t.name + "' and reload?")) return;
        t.reloadRequested = true;
      }
      t.externalChanged = false;
      post({ type: "desktop:previewFile", path: t.path || t.relPath, edit: t.editing });
    });
    extDismiss.addEventListener("click", function () {
      var t = curTab();
      if (!t) return;
      t.externalChanged = false;
      renderActiveTabUi();
    });

    function closeTab(id) {
      var idx = -1;
      for (var i = 0; i < mtTabs.length; i++) if (mtTabs[i].id === id) { idx = i; break; }
      if (idx < 0) return false;
      if (mtTabs[idx].dirty) {
        if (!window.confirm(ko ? "'" + mtTabs[idx].name + "' 의 저장하지 않은 변경을 버릴까요?" : "Discard unsaved changes?")) return false;
      }
      mtTabs.splice(idx, 1);
      if (!mtTabs.length) {
        persistBounds();
        win.remove();
        mtWin = null;
        mtActiveId = null;
        reportUnsaved();
        return true;
      }
      if (mtActiveId === id) {
        mtActiveId = mtTabs[Math.min(idx, mtTabs.length - 1)].id;
      }
      renderActiveTabUi();
      return true;
    }

    closeAllBtn.addEventListener("click", function () {
      var hasDirty = mtTabs.some(function (t) { return t.dirty; });
      if (hasDirty && !window.confirm(ko ? "저장하지 않은 파일이 있습니다. 창을 닫으시겠습니까?" : "Unsaved files exist. Close window?")) return;
      persistBounds();
      closeEditorWindow();
    });

    // 창을 만든 뒤에 언어가 바뀔 수 있다 — 고정 문구는 그릴 때마다 다시 적는다 (BUG-007).
    function relabelEditor() {
      head.title = ko ? "드래그하여 이동 (더블클릭: 최대화)" : "Drag to move";
      minBtn.title = ko ? "최소화" : "Minimize";
      maxBtn.title = ko ? "최대화 / 복원" : "Maximize";
      closeAllBtn.title = ko ? "창 닫기" : "Close";
      extMsg.textContent = ko ? "⚠ 이 파일이 외부에서 변경되었습니다." : "⚠ File changed externally.";
      extReload.textContent = ko ? "↻ 다시 불러오기" : "↻ Reload";
      extDismiss.textContent = ko ? "무시" : "Dismiss";
      hlBtn.textContent = ko ? "🎨 강조" : "🎨 Highlight";
      revertBtn.textContent = ko ? "↩ 저장된 내용으로" : "↩ Saved text";
      fCase.title = ko ? "대소문자 구분" : "Match case";
      fWord.title = ko ? "단어 단위로만" : "Whole word";
      fWord.textContent = ko ? "단어" : "Word";
      forceBtn.textContent = ko ? "강제 덮어쓰기" : "Force Overwrite";
      saveBtn.textContent = ko ? "💾 저장 (Ctrl+S)" : "💾 Save (Ctrl+S)";
      insBtn.textContent = ko ? "💬 경로 넣기" : "💬 Insert Path";
      fIn.placeholder = ko ? "찾기 (Enter)" : "Find";
      rIn.placeholder = ko ? "바꾸기" : "Replace";
      rOne.textContent = ko ? "바꾸기" : "Replace";
      rAll.textContent = ko ? "모두" : "All";
    }

    // 다시 그려도 탭 줄의 위치를 지키고, 다른 탭을 고르면 그 탭이 보이게 굴린다 (49차 BUG-094).
    var shownActiveId = null;
    function showActiveTab(scrollLeft) {
      tabBar.scrollLeft = scrollLeft;
      var tab = tabBar.querySelector(".is-active");
      if (!tab || shownActiveId === mtActiveId) return;
      shownActiveId = mtActiveId;
      var bar = tabBar.getBoundingClientRect(), box = tab.getBoundingClientRect();
      if (box.left < bar.left) tabBar.scrollLeft -= bar.left - box.left + 8;
      else if (box.right > bar.right) tabBar.scrollLeft += box.right - bar.right + 8;
    }

    var tabNotice = false;
    var shownTab = null; // 본문에 그려져 있는 탭 — 다시 그리기 전에 보던 자리와 커서를 여기 적어 둔다.
    function renderActiveTabUi() {
      // 최소화한 동안에는 스크롤 자리가 0 으로 읽힌다 — 보일 때만 적는다.
      if (shownTab && visibleView().offsetParent) {
        shownTab.viewTop = visibleView().scrollTop;
        shownTab.viewLeft = visibleView().scrollLeft;
      }
      if (shownTab) shownTab.caret = ta.selectionStart;
      shownTab = null;
      reportUnsaved();
      relabelEditor();
      var tabScroll = tabBar.scrollLeft;
      tabBar.innerHTML = "";
      mtTabs.forEach(function (t) {
        var tab = el("div", { class: "connect-mt-tab" + (t.id === mtActiveId ? " is-active" : "") + (t.dirty ? " is-dirty" : ""), title: t.relPath || t.path });
        tab.appendChild(el("span", {}, I.fileIconFor(t.name)));
        tab.appendChild(el("span", { style: "overflow:hidden;text-overflow:ellipsis" }, (t.dirty ? "● " : "") + t.name));
        var x = el("button", { type: "button", class: "connect-mt-tab-x", "aria-label": "close" }, "×");
        x.addEventListener("click", function (ev) { ev.stopPropagation(); closeTab(t.id); });
        tab.appendChild(x);
        tab.addEventListener("click", function () { mtActiveId = t.id; renderActiveTabUi(); });
        tabBar.appendChild(tab);
      });
      showActiveTab(tabScroll);

      var t = curTab();
      if (!t) return;
      titleEl.textContent = (t.dirty ? "● " : "") + (t.relPath || t.name) + (typeof t.size === "number" ? " (" + I.fmtBytes(t.size) + ")" : "");
      pathSpan.textContent = t.path || t.relPath || "";
      pathSpan.title = t.path || "";
      extBanner.classList.toggle("is-show", Boolean(t.externalChanged));
      if (t.deleted) {
        extMsg.textContent = ko
          ? "⚠ 이 파일이 삭제되었거나 이름이 바뀌었습니다. 저장하면 같은 이름으로 다시 만들 수 있습니다."
          : "⚠ This file was deleted or renamed. Saving can create it again under the same name.";
      }
      extReload.style.display = t.deleted ? "none" : "";

      if (!t.ok) {
        imgWrap.style.display = "none";
        edWrap.style.display = "";
        showArea(blankArea);
        ta.value = "";
        ta.readOnly = true;
        ta.style.display = "block";
        hlPre.style.display = "none";
        statusEl.textContent = t.error || (ko ? "파일을 열 수 없습니다." : "Cannot open file.");
        statusEl.classList.add("is-error");
        tabNotice = true;
        saveBtn.style.display = "none";
        modeBtn.style.display = "none";
        revertBtn.style.display = "none";
        hlBtn.style.display = "none";
        findBtn.style.display = "none";
        return;
      }

      if (t.image) {
        edWrap.style.display = "none";
        findBar.classList.remove("is-open");
        imgWrap.style.display = "flex";
        imgEl.src = t.dataUrl || "";
        imgEl.alt = t.name || "";
        modeBadge.textContent = ko ? "🖼 이미지" : "🖼 Image";
        modeBadge.className = "connect-desktop-badge is-muted";
        saveBtn.style.display = "none";
        modeBtn.style.display = "none";
        revertBtn.style.display = "none";
        forceBtn.style.display = "none";
        hlBtn.style.display = "none";
        findBtn.style.display = "none";
        return;
      }
      imgWrap.style.display = "none";
      edWrap.style.display = "";
      findBtn.style.display = "inline-flex";

      showArea(areaFor(t));
      ta.readOnly = !t.editing;
      ta.classList.toggle("is-editing", t.editing);
      var why = "";
      if (t.truncated) {
        why = ko
          ? "512KB 초과 파일은 앞부분만 읽기 전용으로 표시됩니다."
          : "File exceeds 512KB; showing truncated read-only preview.";
      } else if (t.lossy) {
        why = ko
          ? "알 수 없는 바이트가 있어 손상 방지를 위해 읽기 전용으로 열렸습니다."
          : "Opened read-only because undecodable bytes were detected.";
      } else if (t.readonly) {
        why = ko
          ? "읽기 전용 속성이 있는 파일입니다. 속성을 해제한 뒤 탐색기에서 다시 선택하면 편집할 수 있습니다."
          : "This file has the read-only attribute. Clear it, then select the file again to edit.";
      }
      if (why) {
        statusEl.textContent = why;
        statusEl.classList.toggle("is-error", Boolean(t.lossy && !t.truncated));
        tabNotice = true;
      } else if (tabNotice) {
        // 앞 탭의 이유가 남지 않게 지금 상태로 되돌린다.
        tabNotice = false;
        statusEl.textContent = mtStatus ? (ko ? mtStatus[0] : mtStatus[1]) : "";
        statusEl.classList.remove("is-error");
      }
      modeBadge.textContent = t.editing
        ? (t.dirty ? (ko ? "✏ 편집 중 (수정됨)" : "✏ Editing*") : (ko ? "✏ 편집 모드" : "✏ Edit"))
        : (ko ? "👁 미리보기" : "👁 Preview");
      modeBadge.className = "connect-desktop-badge" + (t.editing ? "" : " is-muted");
      modeBtn.style.display = t.editable ? "inline-flex" : "none";
      modeBtn.textContent = t.editing ? (ko ? "👁 미리보기" : "👁 Preview") : (ko ? "✏ 편집" : "✏ Edit");
      revertBtn.style.display = (t.editing && t.dirty) ? "inline-flex" : "none";
      saveBtn.style.display = t.editing ? "inline-flex" : "none";
      saveBtn.disabled = t.saving || (!t.dirty && !t.deleted);
      forceBtn.style.display = t.conflict ? "inline-flex" : "none";

      // 구문 강조 뷰 토글 (미리보기 모드에서 활성)
      var showHl = Boolean(t.highlight && !t.editing);
      hlBtn.style.display = t.editing ? "none" : "inline-flex";
      hlBtn.classList.toggle("primary", showHl);
      if (showHl) {
        hlPre.innerHTML = highlightCode(t.content, t.name);
        ta.style.display = "none";
        hlPre.style.display = "block";
      } else {
        ta.style.display = "block";
        hlPre.style.display = "none";
      }
      // 미리보기 ↔ 편집, 탭을 오가도 보던 줄을 지킨다.
      if (visibleView().scrollTop !== (t.viewTop || 0)) visibleView().scrollTop = t.viewTop || 0;
      if (visibleView().scrollLeft !== (t.viewLeft || 0)) visibleView().scrollLeft = t.viewLeft || 0;
      shownTab = t;
      updateGutterAndCursor();
    }

    mtUi = {
      render: renderActiveTabUi,
      focusEditor: focusEditor,
      statusEl: statusEl,
      jumpToLine: function (lineNo) {
        if (!lineNo || lineNo < 1) return;
        var lines = (ta.value || "").split("\n");
        var pos = 0;
        for (var i = 0; i < Math.min(lineNo - 1, lines.length); i++) pos += lines[i].length + 1;
        var end = pos + (lines[lineNo - 1] || "").length;
        ta.focus();
        ta.setSelectionRange(pos, end);
        ta.scrollTop = Math.max(0, (lineNo - 5) * 18.75);
        updateGutterAndCursor();
      }
    };
    return win;
  }

  function showMultiTabFileEditor(report) {
    report = report || {};
    I.closeContextMenu();
    closeEnhCtx();
    var win = ensureMultiTabWindow();
    win.classList.remove("is-minimized");
    keepEditorInView();
    var id = report.path || report.relPath || ("tab-" + Date.now());
    var existing = null;
    for (var i = 0; i < mtTabs.length; i++) if (mtTabs[i].id === id) { existing = mtTabs[i]; break; }
    var editable = Boolean(report.ok && report.editable !== false && !report.truncated && !report.readonly);
    var reloadError = "";
    var text = String(report.content || "").replace(/\r\n?/g, "\n");
    if (existing) {
      // 저장하지 않은 내용은 사용자가 버리겠다고 했고 새 내용을 실제로 읽었을 때만 바꾼다.
      var discard = Boolean(existing.reloadRequested && report.ok);
      if (existing.reloadRequested && !report.ok) reloadError = report.error || "";
      existing.reloadRequested = false;
      if (!existing.dirty || discard) {
        existing.ok = Boolean(report.ok);
        existing.error = report.error || "";
        existing.origContent = text;
        existing.content = text;
        existing.encoding = report.encoding || existing.encoding;
        existing.lineEnding = report.lineEnding || existing.lineEnding;
        existing.deleted = false;
        existing.mtimeMs = typeof report.mtimeMs === "number" ? report.mtimeMs : existing.mtimeMs;
        existing.diskHash = report.diskHash || null;
        existing.size = typeof report.size === "number" ? report.size : existing.size;
        // 그사이 512KB 를 넘었거나 읽기 전용이 됐을 수 있다 — 잘린 내용을 저장하면 파일이 잘린다.
        existing.editable = editable;
        existing.truncated = Boolean(report.truncated);
        existing.lossy = Boolean(report.lossy);
        existing.readonly = Boolean(report.readonly);
        existing.image = Boolean(report.image);
        existing.dataUrl = report.dataUrl || null;
        if (!editable) existing.editing = false;
        existing.dirty = false;
        existing.conflict = false;
        existing.externalChanged = false;
      }
      if (report.startEdit && editable) {
        existing.editing = true;
        existing.highlight = false;
      }
      mtActiveId = existing.id;
    } else {
      mtTabs.push({
        id: id,
        ok: Boolean(report.ok),
        error: report.error || "",
        name: report.name || report.relPath || "file",
        path: report.path || "",
        relPath: report.relPath || report.name || "",
        size: typeof report.size === "number" ? report.size : null,
        mtimeMs: typeof report.mtimeMs === "number" ? report.mtimeMs : null,
        diskHash: report.diskHash || null,
        editable: editable,
        truncated: Boolean(report.truncated),
        lossy: Boolean(report.lossy),
        readonly: Boolean(report.readonly),
        image: Boolean(report.image),
        dataUrl: report.dataUrl || null,
        editing: Boolean(editable && report.startEdit),
        highlight: !report.startEdit,
        origContent: text,
        content: text,
        encoding: report.encoding || "utf-8",
        lineEnding: report.lineEnding || "lf",
        deleted: false,
        dirty: false,
        saving: false,
        conflict: false,
        externalChanged: false
      });
      mtActiveId = id;
    }
    if (mtUi) {
      setMtStatus(reloadError, reloadError, Boolean(reloadError));
      mtUi.render();
      if (state.pendingJumpLine && (state.pendingJumpLine.path === report.path || state.pendingJumpLine.path === report.relPath)) {
        var ln = state.pendingJumpLine.line;
        state.pendingJumpLine = null;
        setTimeout(function () { mtUi && mtUi.jumpToLine(ln); }, 30);
      } else if (editable && report.startEdit) {
        mtUi.focusEditor();
      }
    }
  }

  function onFileSaved(res) {
    res = res || {};
    var tab = null;
    for (var i = 0; i < mtTabs.length; i++) {
      if (mtTabs[i].path === res.path || mtTabs[i].relPath === res.path) { tab = mtTabs[i]; break; }
    }
    if (!tab) return;
    tab.saving = false;
    if (res.ok) {
      tab.origContent = typeof tab.sentContent === "string" ? tab.sentContent : tab.content;
      tab.dirty = tab.content !== tab.origContent;
      tab.conflict = false;
      tab.externalChanged = false;
      tab.deleted = false;
      if (typeof res.mtimeMs === "number") tab.mtimeMs = res.mtimeMs;
      if (res.diskHash) tab.diskHash = res.diskHash;
      if (typeof res.size === "number") tab.size = res.size;
      if (res.converted) {
        tab.encoding = "utf-8";
        setMtStatus("UTF-8 로 바꿔 저장했습니다.", "Converted to UTF-8 and saved.");
      } else {
        setMtStatus("저장했습니다.", "Saved.");
      }
    } else if (res.needsConversion) {
      setMtStatus(res.error, res.error, true);
      askToSaveAgain(tab, (ko ? "\n\nUTF-8 로 바꿔 저장할까요?" : "\n\nConvert to UTF-8 and save?"), res.error, { convertToUtf8: true });
    } else if (res.missing) {
      tab.deleted = true;
      tab.externalChanged = true;
      setMtStatus(res.error, res.error, true);
      askToSaveAgain(tab, (ko ? "\n\n다시 만들까요?" : "\n\nCreate it again?"), res.error,
        { recreate: true, encoding: tab.encoding, lineEnding: tab.lineEnding });
    } else if (res.conflict) {
      // 탭의 mtimeMs 는 그대로 둔다 — 디스크 시각을 받아 적으면 다음 저장이 묻지 않고 덮어쓴다.
      tab.conflict = true;
      setMtStatus(res.error || "외부 변경 충돌", res.error || "External conflict", true);
    } else {
      setMtStatus(res.error || "저장 실패", res.error || "Save failed", true);
    }
    if (mtUi) mtUi.render();
  }

  // 저장을 거절한 이유를 알리고, 동의하면 같은 내용을 조건을 더해 다시 보낸다.
  function askToSaveAgain(tab, question, reason, extra) {
    setTimeout(function () {
      if (mtTabs.indexOf(tab) < 0 || tab.saving || !tab.saveRequest) return;
      if (!window.confirm(reason + question)) return;
      tab.saveRequest = Object.assign({}, tab.saveRequest, extra);
      tab.saving = true;
      if (mtUi) mtUi.render();
      post(tab.saveRequest);
    }, 0);
  }

  function renderUndoConflictBanner(banner, info) {
    if (!banner) return;
    info = info || {};
    var files = Array.isArray(info.conflictedFiles) ? info.conflictedFiles : [];
    // 잠긴 파일 등 복원 실패 — 강제로도 되지 않으니 "다시 시도" · "건너뛰기" 만 보인다 (49차 BUG-087).
    var restoreFailed = info.restoreFailed === true;
    var redo = info.action === "redo";
    var action = redo ? "desktop:runRedo" : "desktop:runUndo";
    var msg = info.message || (ko ? "외부 변경 충돌로 되돌릴 수 없습니다." : "Undo blocked by external changes.");
    banner.innerHTML = "";
    banner.style.display = "flex";
    var txt = el("div", { style: "font-size:12px;flex:1 1 240px;line-height:1.45" },
      msg + (files.length ? (" [" + files.join(", ") + "]") : "")
    );
    var actRow = el("div", { style: "display:flex;gap:6px;flex-wrap:wrap" });
    var cancelB = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "취소" : "Cancel");
    cancelB.addEventListener("click", function () {
      banner.style.display = "none";
      banner.innerHTML = "";
    });
    var retryB = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "다시 시도" : "Retry");
    retryB.addEventListener("click", function () {
      post({ type: action, checkpointId: info.checkpointId || "", keepDiffOpen: true });
    });
    var skipB = el("button", { type: "button", class: "connect-desktop-btn" },
      restoreFailed || redo ? (ko ? "건너뛰기" : "Skip") : (ko ? "충돌 파일 건너뛰기" : "Skip Conflicted")
    );
    skipB.addEventListener("click", function () {
      post({ type: action, checkpointId: info.checkpointId || "", skip: true, keepDiffOpen: true });
    });
    var forceB = el("button", { type: "button", class: "connect-desktop-btn danger" },
      ko ? "강제 되돌리기 (수정본 백업 후 덮어쓰기)" : "Force Rewind (backup user edits)"
    );
    forceB.addEventListener("click", function () {
      var confirmMsg = ko
        ? ("충돌한 파일(" + (files.join(", ") || "-") + ")의 현재 수정본을 사용자 폴더의 undo-conflict-backup/ 에 백업한 뒤 AI 변경 전 상태로 되돌립니다. 계속할까요?")
        : ("Back up user edits to the user folder undo-conflict-backup/ and overwrite with pre-AI state?");
      if (!window.confirm(confirmMsg)) return;
      post({ type: "desktop:runUndo", checkpointId: info.checkpointId || "", force: true, keepDiffOpen: true });
    });
    actRow.appendChild(cancelB);
    if (restoreFailed) actRow.appendChild(retryB);
    // Y-16: Redo 에는 Redo 를 건너뛰는 버튼을 보낸다(`/redo --skip`). "강제" 는 Undo 체크포인트 전용이다.
    actRow.appendChild(skipB);
    if (!redo) {
      if (!restoreFailed) actRow.appendChild(forceB);
    }
    banner.appendChild(txt);
    banner.appendChild(actRow);
    try { cancelB.focus(); } catch (_) {}
  }

  // ── B-1: 시각적 Diff & 체크포인트 브라우저 모달 ──────────────────────────────
  function openDiffModal(report) {
    report = report || {};
    var shell = I.createModalShell(ko ? "AI 변경 Diff · 체크포인트 브라우저" : "Visual Diff & Checkpoints");
    shell.box.classList.add("connect-vsc-modal");
    var body = el("div", { style: "display:flex;flex-direction:column;flex:1 1 auto;min-height:0;padding:12px 16px;gap:10px;overflow:hidden" });

    // 상단 체크포인트 선택 & Undo/Redo 버튼 (실행 후 모달을 닫지 않고 제자리 갱신)
    var topBar = el("div", { style: "display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:8px" });
    var cpSel = el("select", { class: "connect-desktop-select", style: "max-width:360px" });
    var cps = state.undoStatus.checkpoints || [];
    var rcps = state.undoStatus.redoCheckpoints || [];
    if (!cps.length && !rcps.length) {
      cpSel.appendChild(el("option", { value: "" }, ko ? "(기록된 체크포인트 없음)" : "(No checkpoints)"));
    } else {
      cps.forEach(function (cp, idx) {
        var rawSt = String(cp.status || "");
        var stText = ko
          ? ({ committed: "기록됨", open: "진행 중", redone: "다시 적용됨", undone: "되돌림됨", aborted: "중지됨" }[rawSt] || rawSt)
          : rawSt;
        var label = "#" + (cps.length - idx) + " · " + (cp.fileCount || 0) + (ko ? "개 파일" : " files") + (stText ? (" (" + stText + ")") : "");
        var opt = el("option", { value: cp.id }, label);
        if (cp.id === report.checkpointId) opt.selected = true;
        cpSel.appendChild(opt);
      });
      rcps.forEach(function (cp, idx) {
        var label = "[Redo #" + (idx + 1) + "] · " + (cp.fileCount || 0) + (ko ? "개 파일" : " files") + (ko ? " (되돌림됨)" : " (undone)");
        var opt = el("option", { value: cp.id }, label);
        if (cp.id === report.checkpointId) opt.selected = true;
        cpSel.appendChild(opt);
      });
    }
    cpSel.addEventListener("change", function () {
      post({ type: "desktop:getUndoDiff", checkpointId: cpSel.value });
    });
    // 좁은 옆 막대(VS Code)에서는 "다시 적용"이 다음 줄로 내려가야 잘리지 않는다.
    var btnRow = el("div", { style: "display:flex;flex-wrap:wrap;gap:6px" });
    var uBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "↩ 최근 변경 되돌리기 (Undo)" : "↩ Undo");
    uBtn.disabled = !(state.undoStatus.undoCount > 0);
    uBtn.addEventListener("click", function () {
      post({ type: "desktop:runUndo", checkpointId: cpSel.value || "", keepDiffOpen: true });
    });
    var rBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "↪ 다시 적용 (Redo)" : "↪ Redo");
    rBtn.disabled = !(state.undoStatus.redoCount > 0);
    rBtn.addEventListener("click", function () {
      post({ type: "desktop:runRedo", checkpointId: cpSel.value || "", keepDiffOpen: true });
    });
    btnRow.appendChild(uBtn);
    btnRow.appendChild(rBtn);
    topBar.appendChild(cpSel);
    topBar.appendChild(btnRow);
    body.appendChild(topBar);
    var conflictBanner = el("div", {
      id: "connectUndoConflictBanner",
      style: "display:none;padding:8px 12px;border-radius:6px;border:1px solid var(--bad,#f85149);background:rgba(248,81,73,0.12);gap:8px;align-items:center;justify-content:space-between;flex-wrap:wrap"
    });
    body.appendChild(conflictBanner);
    if (report.actionMessage) {
      body.appendChild(el("div", { class: "connect-desktop-hint", id: "connectUndoActionMessage", role: "status" }, String(report.actionMessage)));
    }
    var pendingConflict = report.blockedInfo || state.pendingUndoBlocked || null;
    if (pendingConflict) {
      state.pendingUndoBlocked = null;
      renderUndoConflictBanner(conflictBanner, pendingConflict);
    }

    var files = Array.isArray(report.files) ? report.files : [];
    if (!report.ok || !files.length) {
      body.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:28px;text-align:center" },
        report.error || (ko ? "AI 가 수정한 파일 체크포인트가 아직 없습니다." : "No file change checkpoints yet.")
      ));
    } else {
      var fileTabs = el("div", { style: "display:flex;gap:6px;flex-wrap:wrap" });
      var diffScroll = el("div", { style: "flex:1 1 auto;min-height:0;overflow:auto;border:1px solid var(--line);border-radius:6px;background:var(--surface-sunken,#0d1015)" });

      function showFileDiff(idx) {
        var f = files[idx];
        Array.prototype.forEach.call(fileTabs.children, function (c, i) {
          c.classList.toggle("primary", i === idx);
        });
        diffScroll.innerHTML = "";
        var tbl = el("table", { class: "connect-diff-table" });
        var tb = el("tbody");
        (f.lines || []).forEach(function (ln) {
          var tr = el("tr", { class: ln.op === "add" ? "connect-diff-row-add" : (ln.op === "del" ? "connect-diff-row-del" : "") });
          tr.appendChild(el("td", { class: "connect-diff-ln" }, ln.oldLine ? String(ln.oldLine) : ""));
          tr.appendChild(el("td", { class: "connect-diff-ln" }, ln.newLine ? String(ln.newLine) : ""));
          tr.appendChild(el("td", { class: "connect-diff-op" }, ln.op === "add" ? "+" : (ln.op === "del" ? "-" : " ")));
          tr.appendChild(el("td", { class: "connect-diff-txt" }, ln.text || ""));
          tb.appendChild(tr);
        });
        tbl.appendChild(tb);
        diffScroll.appendChild(tbl);
      }

      files.forEach(function (f, idx) {
        var b = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:28px;padding:3px 10px;font-size:12px" },
          f.path + " (+" + (f.added || 0) + " / -" + (f.removed || 0) + ")"
        );
        b.addEventListener("click", function () { showFileDiff(idx); });
        fileTabs.appendChild(b);
      });
      body.appendChild(fileTabs);
      body.appendChild(diffScroll);
      showFileDiff(0);
    }

    var foot = el("div", { class: "connect-desktop-actions" });
    var closeBtn = el("button", { type: "button" }, I.TEXT.close);
    closeBtn.addEventListener("click", I.closeModal);
    foot.appendChild(closeBtn);
    body.appendChild(foot);
    shell.box.appendChild(body);
    I.mountModal(shell);
  }

  // ── B-4: 하단 내장 실행 터미널 드로어 ───────────────────────────────────────
  var termDrawer = null;
  var termOut = null;
  var termIn = null;
  var termAskFixBtn = null;
  var lastTermFailure = null;
  var termStopBtn = null;
  var termRunning = null; // 실행 중 표시
  var termTimer = null;

  function renderTerminalRunning(startedAt) {
    clearInterval(termTimer);
    termTimer = null;
    var on = Boolean(startedAt);
    if (termStopBtn) { termStopBtn.style.display = on ? "inline-flex" : "none"; termStopBtn.disabled = false; }
    if (!termRunning) return;
    termRunning.style.display = on ? "inline" : "none";
    if (!on) return;
    var tick = function () {
      var secs = Math.floor((Date.now() - startedAt) / 1000);
      termRunning.textContent = ko ? "⏳ 실행 중 " + secs + "초 / 제한 60초" : "⏳ Running " + secs + "s / limit 60s";
    };
    tick();
    termTimer = setInterval(tick, 500);
  }

  function ensureTerminalDrawer() {
    if (termDrawer) return termDrawer;
    var mainEl = document.querySelector("main.main");
    if (!mainEl) return null;
    ensureEnhancementStyle();

    var drawer = el("section", { class: "connect-term-drawer", id: "connectEnhTermDrawer" });
    var resizerLabel = function () {
      return ko
        ? "터미널 높이 조절 (드래그, 더블클릭 초기화, 위/아래 화살표)"
        : "Resize terminal height (drag, double-click to reset, Up/Down arrows)";
    };
    var resizer = el("div", {
      class: "connect-term-resizer",
      id: "connectEnhTermResizer",
      role: "separator",
      "aria-orientation": "horizontal",
      tabindex: "0",
      "aria-valuemin": "130",
      title: resizerLabel(),
      "aria-label": resizerLabel()
    });
    function clampTermHeight(px) {
      var maxH = Math.max(160, Math.floor((window.innerHeight || 720) * 0.68));
      var n = Math.round(Number(px) || 220);
      return Math.max(130, Math.min(maxH, n));
    }
    function applyTermHeight(px, persist) {
      var h = clampTermHeight(px);
      state.terminalHeight = h;
      drawer.style.height = h + "px";
      resizer.setAttribute("aria-valuenow", String(h));
      resizer.setAttribute("aria-valuemax", String(Math.max(160, Math.floor((window.innerHeight || 720) * 0.68))));
      if (persist) {
        try { window.localStorage.setItem("connectEnhTermHeight", String(h)); } catch (_) {}
      }
    }
    var savedTermH = 220;
    try {
      var rawH = Number(window.localStorage.getItem("connectEnhTermHeight"));
      if (rawH >= 130) savedTermH = rawH;
    } catch (_) {}
    applyTermHeight(savedTermH, false);

    resizer.addEventListener("mousedown", function (ev) {
      if (ev.button !== 0) return;
      ev.preventDefault();
      var startY = ev.clientY;
      var startH = drawer.getBoundingClientRect().height || state.terminalHeight || 220;
      resizer.classList.add("is-dragging");
      function onMove(me) {
        var delta = startY - me.clientY;
        applyTermHeight(startH + delta, false);
      }
      function onUp() {
        resizer.classList.remove("is-dragging");
        document.removeEventListener("mousemove", onMove);
        document.removeEventListener("mouseup", onUp);
        applyTermHeight(state.terminalHeight || 220, true);
      }
      document.addEventListener("mousemove", onMove);
      document.addEventListener("mouseup", onUp);
    });
    resizer.addEventListener("dblclick", function () {
      applyTermHeight(220, true);
    });
    resizer.addEventListener("keydown", function (ev) {
      var cur = state.terminalHeight || 220;
      if (ev.key === "ArrowUp") {
        ev.preventDefault();
        applyTermHeight(cur + 24, true);
      } else if (ev.key === "ArrowDown") {
        ev.preventDefault();
        applyTermHeight(cur - 24, true);
      } else if (ev.key === "Home") {
        ev.preventDefault();
        applyTermHeight(130, true);
      } else if (ev.key === "End") {
        ev.preventDefault();
        applyTermHeight(9999, true);
      }
    });
    window.addEventListener("resize", function () {
      if (state.terminalHeight) applyTermHeight(state.terminalHeight, false);
    });

    var head = el("div", { class: "connect-term-head" });
    var titleSpan = el("span", {}, ko ? ">_ 작업 폴더 내장 터미널 (PowerShell)" : ">_ Integrated Terminal");
    head.appendChild(titleSpan);
    termRunning = el("span", { class: "connect-desktop-hint", id: "connectEnhTermRunning", role: "status", style: "display:none;margin-left:8px;margin-right:auto" }, "");
    head.appendChild(termRunning);
    var hBtns = el("div", { style: "display:flex;align-items:center;gap:6px" });
    termAskFixBtn = el("button", {
      type: "button",
      class: "connect-desktop-btn primary",
      style: "min-height:24px;padding:2px 8px;font-size:11.5px;display:none"
    }, ko ? "🤖 AI에게 오류 수정 요청" : "🤖 Ask AI to Fix Error");
    termAskFixBtn.addEventListener("click", function () {
      if (!lastTermFailure) return;
      putIntoChatInput("터미널에서 `" + lastTermFailure.command + "` 실행이 종료 코드 " + lastTermFailure.exitCode +
        " 로 실패했습니다. 아래 오류 로그를 분석하고 수정해줘:\n\n```\n" +
        (lastTermFailure.stderr || lastTermFailure.stdout || "").slice(0, 3500) + "\n```");
    });
    var clearBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:2px 8px;font-size:11.5px" }, ko ? "지우기" : "Clear");
    clearBtn.addEventListener("click", function () {
      if (termOut) termOut.textContent = "";
      termAskFixBtn.style.display = "none";
    });
    var closeBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:24px;padding:2px 8px;font-size:11.5px" }, "✕");
    closeBtn.addEventListener("click", function () { drawer.classList.remove("is-open"); });
    termStopBtn = el("button", {
      type: "button",
      id: "connectEnhTermStop",
      class: "connect-desktop-btn danger",
      style: "min-height:24px;padding:2px 8px;font-size:11.5px;display:none"
    }, ko ? "■ 중지" : "■ Stop");
    termStopBtn.addEventListener("click", function () {
      termStopBtn.disabled = true;
      post({ type: "desktop:stopTerminalCmd" });
    });
    hBtns.appendChild(termStopBtn);
    hBtns.appendChild(termAskFixBtn);
    hBtns.appendChild(clearBtn);
    hBtns.appendChild(closeBtn);
    head.appendChild(hBtns);

    termOut = el("div", { class: "connect-term-out" }, ko
      ? "작업 폴더에서 명령을 실행합니다. 예: cargo test, npm test, git status\n명령마다 새 셸에서 실행합니다 — cd 한 위치는 유지되고, 환경 변수는 유지되지 않습니다. 제한 시간 60초.\n"
      : "Run commands in the workspace.\nEach command runs in a new shell: the folder set by cd is kept, environment variables are not. 60 second limit.\n");
    var form = el("form", { class: "connect-term-form" });
    form.appendChild(el("span", { style: "color:var(--accent-fg,#28b6a6);font-weight:700;font-family:monospace" }, "$"));
    termIn = textInput("");
    termIn.placeholder = ko ? "명령 입력 후 Enter (↑/↓ 이전 명령)" : "Type command and press Enter";
    var runBtn = el("button", { type: "submit", class: "connect-desktop-btn primary", style: "min-height:30px;padding:4px 12px;font-size:12px" }, ko ? "실행" : "Run");
    termRefs = { titleSpan: titleSpan, askFixBtn: termAskFixBtn, clearBtn: clearBtn, runBtn: runBtn, resizer: resizer };
    form.appendChild(termIn);
    form.appendChild(runBtn);

    termIn.addEventListener("keydown", function (ev) {
      if (ev.key === "ArrowUp" && state.terminalHistory.length) {
        ev.preventDefault();
        state.terminalHistIdx = Math.max(0, state.terminalHistIdx - 1);
        termIn.value = state.terminalHistory[state.terminalHistIdx] || "";
      } else if (ev.key === "ArrowDown" && state.terminalHistory.length) {
        ev.preventDefault();
        state.terminalHistIdx = Math.min(state.terminalHistory.length, state.terminalHistIdx + 1);
        termIn.value = state.terminalHistory[state.terminalHistIdx] || "";
      }
    });

    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var cmd = termIn.value.trim();
      if (!cmd) return;
      if (state.terminalRunning) {
        // 36차 QA BUG-129-005: 무엇을 실행하지 않았는지 보인다. 명령은 입력칸에 그대로 남아 다시 보낼 수 있다.
        termOut.textContent += ko
          ? "\n[실행하지 않음: " + cmd + " — 앞의 명령이 실행 중입니다. 끝나기를 기다리거나 '중지' 를 누른 뒤 다시 실행하세요. 명령은 입력칸에 남겨 두었습니다]\n"
          : "\n[Not run: " + cmd + " — a command is still running. Wait for it or press Stop, then run it again. The command is still in the input box]\n";
        termOut.scrollTop = termOut.scrollHeight;
        return;
      }
      state.terminalRunning = true;
      renderTerminalRunning(Date.now());
      state.terminalHistory.push(cmd);
      state.terminalHistIdx = state.terminalHistory.length;
      termIn.value = "";
      termAskFixBtn.style.display = "none";
      termOut.textContent += "\n" + (state.terminalCwd ? state.terminalCwd + " " : "") + "$ " + cmd + "\n";
      termOut.scrollTop = termOut.scrollHeight;
      post({ type: "desktop:runTerminalCmd", command: cmd });
    });

    drawer.appendChild(resizer);
    drawer.appendChild(head);
    drawer.appendChild(termOut);
    drawer.appendChild(form);
    mainEl.appendChild(drawer);
    termDrawer = drawer;
    return drawer;
  }

  function toggleTerminalDrawer() {
    var d = ensureTerminalDrawer();
    if (!d) return;
    var open = d.classList.toggle("is-open");
    if (open && termIn) termIn.focus();
  }

  function onTerminalResult(res) {
    res = res || {};
    state.terminalRunning = false;
    ensureTerminalDrawer();
    renderTerminalRunning(0);
    if (!termOut) return;
    if (res.cwd) state.terminalCwd = res.cwd;
    if (res.error) termOut.textContent += res.error + "\n";
    if (res.stdout) termOut.textContent += res.stdout;
    if (res.stderr) termOut.textContent += (res.stdout && !res.stdout.endsWith("\n") ? "\n" : "") + res.stderr;
    var ending = res.timedOut ? (ko ? " · 제한 시간 초과로 중단" : " · stopped at the time limit")
      : (res.stopped ? (ko ? " · 사용자가 중지" : " · stopped by you") : "");
    termOut.textContent += "\n[exit " + res.exitCode + " · " + (res.elapsedMs || 0) + "ms" + ending + "]\n";
    termOut.scrollTop = termOut.scrollHeight;
    if (!res.ok && !res.stopped) {
      lastTermFailure = res;
      if (termAskFixBtn) termAskFixBtn.style.display = "inline-flex";
    }
  }

  // ── B-4: 신뢰 규칙(trust.json) 관리 모달 ────────────────────────────────────
  function openTrustRulesModal(report) {
    report = report || {};
    var rules = Array.isArray(report.rules) ? report.rules : [];
    var shell = I.createModalShell(ko ? "권한 신뢰 규칙 관리 (trust.json)" : "Trust Rules Manager");
    var wrap = el("div", { class: "connect-desktop-form" });
    wrap.appendChild(el("div", { class: "connect-desktop-hint" },
      ko ? "'항상 허용' 으로 기억한 도구 목록입니다. 삭제 명령과 작업공간 밖 읽기/쓰기는 규칙과 무관하게 항상 확인합니다."
         : "Tools remembered with 'Always allow'. Destructive commands and outside-workspace reads/writes always ask."
    ));
    if (!rules.length) {
      wrap.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:18px;text-align:center" },
        ko ? "저장된 신뢰 규칙이 없습니다." : "No saved trust rules."
      ));
    } else {
      rules.forEach(function (r) {
        var card = el("div", { class: "connect-desktop-card" });
        var top = el("div", { class: "connect-desktop-card-top" });
        var info = el("div", { class: "connect-desktop-card-info" });
        // `tool:<도구>` 는 그 도구 전체, `tool:<도구>:<대상>` 은 그 대상만이다.
        var scope = /^tool:([^:]+)(?::([\s\S]+))?$/.exec(String(r.scope || ""));
        info.appendChild(el("strong", { style: "font-family:ui-monospace,Consolas,monospace", title: r.scope }, scope ? scope[1] + " — " + (scope[2] || (ko ? "모든 대상" : "any target")) : r.scope));
        // 기록은 초 단위 숫자 글이다.
        var allowedAt = new Date(/^\d+$/.test(String(r.trustedAt)) ? Number(r.trustedAt) * 1000 : r.trustedAt || NaN);
        if (!isNaN(allowedAt)) info.appendChild(el("div", { class: "connect-desktop-hint" }, (ko ? "허용한 때: " : "Allowed at: ") + allowedAt.toLocaleString(ko ? "ko-KR" : "en-US")));
        var del = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "제거" : "Remove");
        del.addEventListener("click", function () { post({ type: "desktop:removeTrustRule", scope: r.scope }); });
        top.appendChild(info);
        top.appendChild(del);
        card.appendChild(top);
        wrap.appendChild(card);
      });
    }
    var acts = el("div", { class: "connect-desktop-actions" });
    if (rules.length) {
      var clr = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "전체 초기화" : "Clear All");
      clr.addEventListener("click", function () {
        if (!window.confirm(ko ? "모든 신뢰 규칙을 초기화하시겠습니까?" : "Clear all trust rules?")) return;
        post({ type: "desktop:clearTrustRules" });
      });
      acts.appendChild(clr);
    }
    var closeB = el("button", { type: "button" }, I.TEXT.close);
    closeB.addEventListener("click", I.closeModal);
    acts.appendChild(closeB);
    wrap.appendChild(acts);
    shell.box.appendChild(wrap);
    I.mountModal(shell);
  }

  /** 실행 이력의 끝난 이유. 모르는 값은 그대로 보인다. */
  function stopReasonLabel(reason) {
    var labels = {
      "completed": ["완료", "completed"],
      "aborted": ["중지됨", "stopped"],
      "error": ["오류", "error"],
      "max-iterations": ["반복 한도", "iteration limit"],
      "incomplete": ["덜 끝남", "incomplete"],
      "empty-response": ["빈 답", "empty reply"],
      "tool-loop": ["도구 반복", "tool loop"],
      "context-blocked": ["대화가 너무 긺", "conversation too long"],
      "budget-exceeded": ["예산 초과", "budget exceeded"],
      "sub-agent-failed": ["하위 에이전트 실패", "sub-agent failed"],
      "workflow-failed": ["작업 흐름 실패", "workflow failed"],
      "command-failed": ["명령 실패", "command failed"],
      "stagnated": ["진전 없음", "no progress"],
      "plan-not-executed": ["계획을 실행하지 않음", "plan not carried out"],
      "failed": ["실패", "failed"],
      "unknown-command": ["없는 명령", "unknown command"]
    };
    var label = labels[reason];
    return label ? label[ko ? 0 : 1] : reason || (ko ? "끝나지 않음" : "unfinished");
  }

  // ── B-5: 커맨드 팔레트 (Ctrl+K) & 빠른 파일 열기 (Ctrl+P) ────────────────────
  var cmdBackdrop = null;
  var cmdKeyHandler = null;
  function closeCommandPalette() {
    if (cmdKeyHandler) {
      document.removeEventListener("keydown", cmdKeyHandler, true);
      cmdKeyHandler = null;
    }
    if (cmdBackdrop) { cmdBackdrop.remove(); cmdBackdrop = null; }
  }

  function openCommandPalette(initialMode) {
    closeCommandPalette();
    ensureEnhancementStyle();
    var mode = initialMode || "commands"; // "commands" | "files"
    var bd = el("div", { class: "connect-cmd-backdrop" });
    var box = el("div", { class: "connect-cmd-box", role: "dialog", "aria-modal": "true" });
    var headRow = el("div", { class: "connect-cmd-head" });
    var input = el("input", {
      type: "text",
      class: "connect-cmd-input",
      placeholder: mode === "files"
        ? (ko ? "작업 폴더 파일 빠른 열기… (ESC 닫기)" : "Quick Open file… (ESC to close)")
        : (ko ? "명령어 또는 슬래시 워크플로 검색… (파일 열기: Ctrl+P · ESC 닫기)" : "Search commands & workflows… (ESC to close)")
    });
    var closeBtn = el("button", {
      type: "button",
      class: "connect-cmd-close",
      title: ko ? "닫기 (ESC)" : "Close (ESC)",
      "aria-label": ko ? "닫기" : "Close"
    }, "✕");
    closeBtn.addEventListener("click", closeCommandPalette);
    headRow.appendChild(input);
    headRow.appendChild(closeBtn);
    var list = el("div", { class: "connect-cmd-list" });
    box.appendChild(headRow);
    box.appendChild(list);
    bd.appendChild(box);
    document.body.appendChild(bd);
    cmdBackdrop = bd;
    bd.addEventListener("mousedown", function (ev) { if (ev.target === bd) closeCommandPalette(); });
    cmdKeyHandler = function (ev) {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        closeCommandPalette();
      }
    };
    document.addEventListener("keydown", cmdKeyHandler, true);

    var baseActions = [
      { title: ko ? "⚙ 설정 열기" : "⚙ Open Settings", kbd: "", run: function () { post({ type: "openSettings" }); } },
      { title: ko ? "🤖 에이전트 · MCP · A2A 관리" : "🤖 Agent · MCP · A2A Manager", kbd: "", run: function () { if (window.__connectAgentManagerUi && window.__connectAgentManagerUi.open) window.__connectAgentManagerUi.open(); } },
      { title: ko ? "🖥 서버 프로필 관리" : "🖥 Server Profiles", kbd: "", run: function () { post({ type: "pickProfile" }); } },
      { title: ko ? "🔗 MCP 서버 대시보드" : "🔗 MCP Server Dashboard", kbd: "", run: function () { post({ type: "desktop:getMcpView" }); } },
      { title: ko ? "🧠 Second Brain 노트 브라우저" : "🧠 Second Brain Notes", kbd: "", run: function () { post({ type: "selectSecondBrainFolder" }); } },
      { title: ko ? "🧩 스킬 관리" : "🧩 Manage Skills", kbd: "", run: function () {
        if (window.__connectDesktop && window.__connectDesktop.showSkillsLoading) window.__connectDesktop.showSkillsLoading();
        post({ type: "manageSkills" });
      } },
      { title: ko ? "± AI 변경 Diff / 체크포인트 보기" : "± Visual Diff Browser", kbd: "", run: function () { post({ type: "desktop:getUndoDiff", checkpointId: "" }); } },
      { title: ko ? "↩ 최근 변경 되돌리기 (Undo)" : "↩ Undo", kbd: "", run: function () { post({ type: "desktop:runUndo" }); } },
      { title: ko ? "↪ 되돌린 변경 다시 적용 (Redo)" : "↪ Redo", kbd: "", run: function () { post({ type: "desktop:runRedo" }); } },
      { title: ko ? ">_ 내장 터미널 열기/닫기" : ">_ Toggle Terminal", kbd: "Ctrl+`", run: toggleTerminalDrawer },
      { title: ko ? "📊 활동 이력 및 성능 대시보드" : "📊 Run History", kbd: "", run: function () { post({ type: "desktop:getRunHistory", limit: 40 }); } },
      { title: ko ? "🛡 권한 신뢰 규칙 관리" : "🛡 Trust Rules", kbd: "", run: function () { post({ type: "desktop:getTrustRules" }); } },
      { title: ko ? "✨ 프롬프트 라이브러리 편집" : "✨ Prompt Library", kbd: "", run: openPromptLibraryModal },
      { title: ko ? "🌓 다크 / 라이트 / 시스템 테마 전환" : "🌓 Toggle Theme", kbd: "", run: function () { applyTheme(state.theme === "dark" ? "light" : (state.theme === "light" ? "system" : "dark"), true); } },
      { title: ko ? "📁 작업 폴더 지정" : "📁 Select Workspace Folder", kbd: "", run: function () { post({ type: "desktop:pickWorkspaceFolder" }); } },
      { title: ko ? "📄 새 파일 만들기" : "📄 New File", kbd: "", run: function () { promptCreateEntry("file", ""); } },
      { title: ko ? "🔍 프로젝트 전체 내용 검색" : "🔍 Search in Workspace", kbd: "Ctrl+Shift+F", run: function () { if (searchPaneDom) { searchPaneDom.tSearch.click(); searchPaneDom.sIn.focus(); } } },
      { title: ko ? "💬 새 대화 시작" : "💬 New Chat", kbd: "", run: function () { post({ type: "newChat" }); } },
      { title: ko ? "💾 현재 대화 Markdown 내보내기" : "💾 Export Chat", kbd: "", run: function () { post({ type: "exportChat" }); } }
    ];
    (state.slashCommands || []).forEach(function (c) {
      baseActions.push({
        title: c.name + " — " + slashDescForUi(c),
        kbd: "slash",
        run: function () {
          var inp = document.getElementById("input");
          if (inp && inp.value.trim() && !window.confirm(ko ? "입력창에 작성 중인 내용이 있습니다. 이 명령으로 덮어쓸까요?" : "Composer already has text. Replace it with this command?")) return;
          putIntoChatInput(c.name + " ", true);
        }
      });
    });

    var shown = [];
    var selIdx = 0;

    function renderList() {
      var q = input.value.trim().toLowerCase();
      if (mode === "files") {
        I.searchFiles(q, 30, function (files) {
          if (input.value.trim().toLowerCase() !== q) return;
          shown = files.map(function (f) {
            return {
              title: I.fileIconFor(f.name) + " " + (f.relPath || f.name),
              kbd: I.fmtBytes(f.size),
              run: function () { post({ type: "desktop:previewFile", path: f.path || f.relPath, edit: true }); }
            };
          });
          paintList();
        });
        return;
      }
      shown = baseActions.filter(function (a) {
        return !q || a.title.toLowerCase().indexOf(q) >= 0;
      }).slice(0, 24);
      paintList();
    }

    function paintList() {
      list.innerHTML = "";
      if (selIdx >= shown.length) selIdx = 0;
      shown.forEach(function (it, i) {
        var btn = el("button", { type: "button", class: "connect-cmd-row" + (i === selIdx ? " is-sel" : "") });
        btn.appendChild(el("span", {}, it.title));
        if (it.kbd) btn.appendChild(el("span", { class: "connect-cmd-kbd" }, it.kbd));
        btn.addEventListener("click", function () { closeCommandPalette(); it.run(); });
        list.appendChild(btn);
      });
    }

    input.addEventListener("input", function () { selIdx = 0; renderList(); });
    input.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") { ev.preventDefault(); closeCommandPalette(); }
      else if (ev.key === "ArrowDown" && shown.length) { ev.preventDefault(); selIdx = (selIdx + 1) % shown.length; paintList(); }
      else if (ev.key === "ArrowUp" && shown.length) { ev.preventDefault(); selIdx = (selIdx - 1 + shown.length) % shown.length; paintList(); }
      else if (ev.key === "Enter" && shown.length) { ev.preventDefault(); var act = shown[selIdx]; closeCommandPalette(); act.run(); }
    });
    renderList();
    input.focus();
  }

  function isVisibleElement(el) {
    if (!el) return false;
    var st = window.getComputedStyle ? window.getComputedStyle(el) : null;
    if (st && (st.display === "none" || st.visibility === "hidden" || Number(st.opacity) === 0)) return false;
    var r = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
    return !!(r && r.width > 0 && r.height > 0);
  }

  function hasBlockingModalOpen() {
    var dialogs = document.querySelectorAll('[role="dialog"][aria-modal="true"]:not(.connect-cmd-box)');
    for (var i = 0; i < dialogs.length; i++) {
      if (isVisibleElement(dialogs[i])) return true;
    }
    var am = document.querySelector(".cc-am-backdrop.is-open");
    if (isVisibleElement(am)) return true;
    return false;
  }

  // 전역 단축키 (Ctrl+K, Ctrl+Shift+P, Ctrl+P, Ctrl+`, Ctrl+Shift+F)
  // VS Code 안에서는 Ctrl+P · Ctrl+Shift+P 가 VS Code 의 창도 함께 연다 — 그 키는 VS Code 에 맡긴다.
  var inVsCode = window.location.protocol === "vscode-webview:";
  document.addEventListener("keydown", function (ev) {
    var k = String(ev.key || "").toLowerCase();
    if (!(ev.ctrlKey || ev.metaKey) || inVsCode && k === "p") return;
    if ((k === "k" || k === "p" || k === "f" || ev.key === "`" || ev.code === "Backquote") && hasBlockingModalOpen()) {
      return;
    }
    if (k === "k") {
      ev.preventDefault();
      openCommandPalette("commands");
    } else if (ev.shiftKey && k === "p") {
      ev.preventDefault();
      openCommandPalette("commands");
    } else if (!ev.shiftKey && k === "p") {
      ev.preventDefault();
      openCommandPalette("files");
    } else if (ev.shiftKey && k === "f") {
      ev.preventDefault();
      if (searchPaneDom) { searchPaneDom.tSearch.click(); searchPaneDom.sIn.focus(); }
    } else if (ev.key === "`" || ev.code === "Backquote") {
      ev.preventDefault();
      toggleTerminalDrawer();
    }
  });

  // ── C-1: MCP 서버 전용 관리 대시보드 모달 ────────────────────────────────────
  function openMcpDashboard(report) {
    report = report || {};
    var servers = Array.isArray(report.servers) ? report.servers : [];
    var shell = I.createModalShell(ko ? "MCP 서버 관리 대시보드" : "MCP Server Dashboard");
    var wrap = el("div", { class: "connect-desktop-form" });

    // 전역 활성화 토글
    var topRow = el("div", { style: "display:flex;align-items:center;justify-content:space-between;padding:8px 10px;border-radius:6px;border:1px solid var(--line);background:var(--panel-2)" });
    var chkLab = el("label", { style: "display:inline-flex;align-items:center;gap:8px;cursor:pointer;font-weight:600" });
    var globChk = el("input", { type: "checkbox" });
    globChk.checked = report.enabled !== false;
    globChk.addEventListener("change", function () {
      post({ type: "desktop:setMcpEnabled", enabled: globChk.checked });
    });
    chkLab.appendChild(globChk);
    chkLab.appendChild(el("span", {}, ko ? "MCP 외부 도구 연동 활성화" : "Enable MCP Integration"));
    topRow.appendChild(chkLab);
    topRow.appendChild(el("span", { class: "connect-desktop-hint" }, servers.length + (ko ? "개 서버 등록됨" : " servers")));
    wrap.appendChild(topRow);

    var statusBox = el("div", { id: "connectMcpStatus", class: "connect-desktop-section" });
    if (report && Array.isArray(report.live)) state.mcpLive = report.live;
    renderMcpStatus(statusBox);
    updateMcpBadge();
    wrap.appendChild(statusBox);
    // 저장 · 켜기 · 끄기 뒤의 화면에는 상태가 실려 오지 않는다 — 바로 다시 묻는다.
    post({ type: "desktop:getMcpStatus" });
    if (servers.length) wrap.appendChild(el("div", { class: "connect-desktop-section-head" }, ko ? "등록된 서버 설정" : "Server settings"));

    var testResultBox = el("div", { class: "connect-desktop-status", style: "white-space:pre-wrap;font-family:ui-monospace,Consolas,monospace;font-size:11.5px" });

    // 서버 목록 카드
    var editingOrig = null;
    var cancelEditB = el("button", { type: "button", style: "display:none" }, ko ? "편집 취소" : "Cancel edit");
    var fName = textInput(""), fTrans = select(["stdio", "http"], "stdio");
    var fCmd = textInput(""), fArgs = textInput(""), fUrl = textInput("");
    var fEnv = el("textarea", { class: "connect-desktop-input", rows: "3", spellcheck: "false", placeholder: "API_KEY=value" });
    var fHeaders = el("textarea", { class: "connect-desktop-input", rows: "3", spellcheck: "false", placeholder: "Authorization: Bearer value" });
    var fTimeout = textInput("");
    fTimeout.setAttribute("inputmode", "numeric");
    var fKeep = el("input", { type: "checkbox", id: "connectMcpKeep" });
    var editingSrv = null;
    // 한 줄에 하나 — `이름=값`(env) 또는 `이름: 값`(headers). 못 읽는 줄이 있으면 null.
    function parsePairs(value, separator) {
      var out = {};
      var lines = value.split("\n");
      for (var i = 0; i < lines.length; i++) {
        var line = lines[i].trim();
        if (!line) continue;
        var at = line.indexOf(separator);
        if (at < 1) return null;
        out[line.slice(0, at).trim()] = line.slice(at + 1).trim();
      }
      return out;
    }
    // `parse_args_text` 의 역 — 공백·따옴표가 든 인자는 감싼다(그냥 이으면 저장할 때 쪼개진다).
    function formatArgs(list) {
      return list.map(function (arg, index) {
        var a = String(arg);
        // 첫 인자가 경로 모양이면 감싼다 — 따옴표가 하나도 없으면 전체를 경로 하나로 읽는다.
        var pathLike = index === 0 && list.length > 1 && /^([\/\\]|[A-Za-z]:)/.test(a);
        if (a !== "" && !pathLike && !/[\s"']/.test(a)) return a;
        if (a.indexOf('"') < 0) return '"' + a + '"';
        if (a.indexOf("'") < 0) return "'" + a + "'";
        return a.split('"').map(function (part) { return '"' + part + '"'; }).join("'\"'");
      }).join(" ");
    }
    function formatPairs(map, separator) {
      return Object.keys(map || {}).map(function (k) { return k + separator + map[k]; }).join("\n");
    }
    var mcpFormErr = el("div", {
      id: "connectMcpFormError",
      class: "connect-desktop-status is-error",
      role: "alert",
      style: "display:none;margin-top:6px"
    });
    // LB-5(코드감사 2026-12-02 2차): 이 인라인 추가/수정 폼에는 closeGuard 가 없어
    // 작성 중 내용이 X/배경클릭/Esc 로 바로 사라졌다 — "서버 프로필" 폼과 같은 패턴.
    function mcpFormState() {
      return [fName.value, fTrans.value, fCmd.value, fArgs.value, fUrl.value, fEnv.value, fHeaders.value, fTimeout.value, fKeep.checked].join("\u0000");
    }
    var openedMcpFormState = mcpFormState();
    var mcpTestReqSeq = state.mcpTestReqSeq || 0;
    function confirmDiscardMcpForm() {
      return mcpFormState() === openedMcpFormState ||
        window.confirm(ko ? "저장하지 않은 MCP 서버 변경사항이 있습니다. 계속할까요?" : "You have unsaved MCP server changes. Continue anyway?");
    }
    function showMcpErr(msg) {
      if (!msg) {
        mcpFormErr.style.display = "none";
        mcpFormErr.textContent = "";
        return;
      }
      mcpFormErr.style.display = "block";
      mcpFormErr.textContent = msg;
      if (typeof mcpFormErr.scrollIntoView === "function") {
        mcpFormErr.scrollIntoView({ behavior: "smooth", block: "nearest" });
      }
    }
    state.mcpFormErrFn = showMcpErr;

    servers.forEach(function (srv) {
      var card = el("div", { class: "connect-desktop-card" + (srv.enabled ? " is-active" : "") });
      var top = el("div", { class: "connect-desktop-card-top" });
      var info = el("div", { class: "connect-desktop-card-info" });
      var trow = el("div", { style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" });
      trow.appendChild(el("strong", {}, srv.name));
      trow.appendChild(el("span", { class: "connect-desktop-badge is-muted" }, srv.transport || "stdio"));
      // plan/41 Q-46: 실시간 연결 상태는 설정 보고서의 `state` 가 아니라 앱이 관리하는 연결(`live`)에 있다.
      var liveEntry = (state.mcpLive || []).filter(function (l) { return l && l.name === srv.name; })[0];
      var isConnected = srv.state === "connected" || (liveEntry && (liveEntry.state === "ready" || liveEntry.state === "connected"));
      var stateBadgeText = srv.enabled
        ? (isConnected ? (ko ? "연결됨" : "connected") : liveEntry && liveEntry.state === "standby" ? (ko ? "대기 중" : "on standby") : (ko ? "활성" : "enabled"))
        : (ko ? "비활성" : "disabled");
      trow.appendChild(el("span", { class: "connect-desktop-badge" + (srv.enabled ? "" : " is-muted") }, stateBadgeText));
      info.appendChild(trow);
      var detail = (srv.transport === "http"
        ? (srv.url || "")
        : ((srv.command || "") + " " + (Array.isArray(srv.args) ? srv.args.join(" ") : ""))).trim();
      info.appendChild(el("div", { class: "connect-desktop-hint connect-mcp-cmd", title: detail }, detail));
      if (srv.error) info.appendChild(el("div", { class: "connect-desktop-status is-error" }, srv.error));
      top.appendChild(info);

      var btns = el("div", { class: "connect-desktop-card-btns" });
      var togBtn = el("button", { type: "button", class: "connect-desktop-btn" }, srv.enabled ? (ko ? "끄기" : "Disable") : (ko ? "켜기" : "Enable"));
      togBtn.addEventListener("click", function () {
        if (!confirmDiscardMcpForm()) return;
        post({ type: "desktop:toggleMcpServer", name: srv.name, enabled: !srv.enabled });
      });
      var testBtn = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "🧪 연결 테스트" : "🧪 Test");
      // 8차 QA(F-2, 2026-12-04): 기본 타임아웃이 150초(`integrations.mcp.defaultRequestTimeoutMs`)라,
      // 응답 없는 서버를 테스트하면 최대 2분 반 동안 "테스트 중…"만 보이고 멈춘 것처럼 보였다 —
      // 취소할 방법이 없었다. 백엔드 스레드를 실제로 끊지는 못하지만(`mcp_test_server`는 cancel
      // token 이 없다), 사용자 쪽은 `state.mcpTestCbs[이름]` 을 비워 늦게 온 결과를 조용히 버리고 즉시
      // 버튼을 되돌려 "멈춤"에서 바로 빠져나오게 한다.
      var cancelTestBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "display:none" }, ko ? "✕ 취소" : "✕ Cancel");
      cancelTestBtn.addEventListener("click", function () {
        delete state.mcpTestCbs[srv.name];
        testBtn.disabled = false;
        cancelTestBtn.style.display = "none";
        testResultBox.className = "connect-desktop-status";
        testResultBox.textContent = ko ? ("'" + srv.name + "' 연결 테스트를 취소했습니다.") : ("Cancelled testing '" + srv.name + "'.");
      });
      testBtn.addEventListener("click", function () {
        var reqId = ++mcpTestReqSeq;
        state.mcpTestReqSeq = mcpTestReqSeq;
        testBtn.disabled = true;
        cancelTestBtn.style.display = "";
        testResultBox.className = "connect-desktop-status";
        testResultBox.textContent = ko ? ("'" + srv.name + "' 서버에 연결하고 도구 목록을 조회하는 중…") : "Testing MCP server…";
        state.mcpTestCbs[srv.name] = {
          reqId: reqId,
          cb: function (res) {
            delete state.mcpTestCbs[srv.name];
            testBtn.disabled = false;
            cancelTestBtn.style.display = "none";
            if (res && res.ok) {
              var tnames = (res.tools || []).map(function (t) { return t.name; }).join(", ");
              testResultBox.style.color = "var(--success-fg,#64d27f)";
              testResultBox.textContent = "✓ [" + res.name + "] " + (ko ? "연결 성공 (" : "Connected (") + res.elapsedMs + "ms · " +
                (ko ? "도구 " : "tools: ") + res.toolCount + (ko ? "개)" : ")") + (tnames ? "\n" + tnames : "");
            } else {
              testResultBox.style.color = "";
              testResultBox.className = "connect-desktop-status is-error";
              testResultBox.textContent = "✗ [" + (res && res.name || srv.name) + "] " + ((res && res.error) || "Failed");
            }
          }
        };
        post({ type: "desktop:testMcpServer", name: srv.name, reqId: reqId });
      });
      var edBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "수정" : "Edit");
      edBtn.addEventListener("click", function () {
        editingOrig = srv.name;
        fName.value = srv.name || "";
        fTrans.value = srv.transport || "stdio";
        fCmd.value = srv.command || "";
        fArgs.value = Array.isArray(srv.args) ? formatArgs(srv.args) : "";
        fUrl.value = srv.url || "";
        editingSrv = srv;
        fEnv.value = formatPairs(srv.env, "=");
        fHeaders.value = formatPairs(srv.headers, ": ");
        fTimeout.value = srv.requestTimeoutMs ? String(srv.requestTimeoutMs) : "";
        fKeep.checked = srv.keepRunning === true;
        cancelEditB.style.display = "";
        fName.focus();
        openedMcpFormState = mcpFormState();
      });
      var delBtn = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "삭제" : "Delete");
      delBtn.addEventListener("click", function () {
        if (!confirmDiscardMcpForm()) return;
        if (!window.confirm(ko ? "'" + srv.name + "' MCP 서버를 삭제할까요?" : "Delete the MCP server '" + srv.name + "'?")) return;
        post({ type: "desktop:deleteMcpServer", name: srv.name });
      });
      // B-4: `.mcp.json` · Claude 호환 서버(`readOnly`)는 이 화면에서 고치거나 지울 수 없다 — 눌러도 아무 일도 없는
      // 단추 대신 읽기 전용 배지를 보인다. 켜기/끄기는 설정 파일 항목에만 적용되므로 함께 뺀다.
      if (srv.readOnly === true) {
        btns.appendChild(el("span", {
          class: "connect-desktop-hint",
          title: srv.sourcePath || ""
        }, ko ? "읽기 전용 (" + (srv.sourcePath ? "파일에서 관리" : "외부 설정") + ")" : "Read-only (" + (srv.sourcePath ? "managed in a file" : "external config") + ")"));
        [testBtn, cancelTestBtn].forEach(function (b) { btns.appendChild(b); });
      } else {
        [togBtn, testBtn, cancelTestBtn, edBtn, delBtn].forEach(function (b) { btns.appendChild(b); });
      }
      top.appendChild(btns);
      card.appendChild(top);
      wrap.appendChild(card);
    });
    wrap.appendChild(testResultBox);

    // 추가 / 수정 폼
    var form = el("form", { class: "connect-desktop-section" });
    form.appendChild(el("div", { class: "connect-desktop-section-head" }, ko ? "MCP 서버 추가 / 수정" : "Add / Edit MCP Server"));
    var g1 = el("div", { class: "connect-desktop-grid-2" });
    g1.appendChild(field("connectMcpName", ko ? "서버 이름" : "Name", fName));
    g1.appendChild(field("connectMcpTrans", ko ? "전송 방식" : "Transport", fTrans));
    form.appendChild(g1);
    var g2 = el("div", { class: "connect-desktop-grid-2" });
    fCmd.placeholder = "npx / python / node";
    fArgs.placeholder = ko ? '-y @playwright/mcp@latest (공백 경로는 "...")' : '-y @playwright/mcp@latest (quote spaced paths)';
    g2.appendChild(field("connectMcpCmd", "Command (stdio)", fCmd));
    g2.appendChild(field("connectMcpArgs", ko ? "Args (공백·따옴표 구분)" : "Args (space/quote split)", fArgs));
    form.appendChild(g2);
    fUrl.placeholder = "http://127.0.0.1:3001/mcp";
    form.appendChild(field("connectMcpUrl", "URL (http)", fUrl));
    var g3 = el("div", { class: "connect-desktop-grid-2" });
    g3.appendChild(field("connectMcpEnv", ko ? "환경 변수 (stdio, 한 줄에 이름=값)" : "Environment (stdio, NAME=value per line)", fEnv));
    g3.appendChild(field("connectMcpHeaders", ko ? "헤더 (http, 한 줄에 이름: 값)" : "Headers (http, Name: value per line)", fHeaders));
    form.appendChild(g3);
    form.appendChild(el("div", { class: "connect-desktop-hint" }, ko
      ? "MCP 서버는 이 PC 의 환경 변수를 물려받습니다. 여기에 적은 값이 우선합니다. 저장된 값은 ******** 로 보이며 그대로 두면 유지됩니다."
      : "MCP servers inherit this PC's environment variables; values written here take precedence. Saved values show as ******** and are kept if left as is."));
    form.appendChild(field("connectMcpTimeout", ko ? "요청 제한 시간 (ms, 비우면 기본값)" : "Request timeout (ms, empty = default)", fTimeout));
    var keepLab = el("label", { class: "connect-desktop-check" });
    keepLab.appendChild(fKeep);
    keepLab.appendChild(el("span", {}, ko
      ? "항상 켜 두기 (stdio) — 앱을 열 때 켜고, 쓰지 않아도 끄지 않습니다"
      : "Always on (stdio) — starts with the app and is not stopped when idle"));
    form.appendChild(keepLab);
    var acts = el("div", { class: "connect-desktop-actions" });
    var closeB = el("button", { type: "button" }, I.TEXT.close);
    closeB.addEventListener("click", I.requestCloseModal || I.closeModal);
    var saveB = el("button", { type: "submit", class: "primary" }, ko ? "서버 저장" : "Save Server");
    // 편집을 그만두지 않으면 새 서버를 적는 것이 고치던 서버를 덮어쓴다.
    cancelEditB.addEventListener("click", function () {
      editingOrig = null;
      editingSrv = null;
      form.reset();
      showMcpErr("");
      cancelEditB.style.display = "none";
      openedMcpFormState = mcpFormState();
      fName.focus();
    });
    acts.appendChild(cancelEditB);
    acts.appendChild(closeB);
    acts.appendChild(saveB);
    form.appendChild(acts);
    form.appendChild(mcpFormErr);
    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var nm = fName.value.trim();
      var tr = fTrans.value;
      var cmd = fCmd.value.trim();
      var url = fUrl.value.trim();
      if (!nm) {
        showMcpErr(ko ? "MCP 서버 이름을 입력하세요." : "Enter an MCP server name.");
        fName.focus();
        return;
      }
      if (tr === "stdio" && !cmd) {
        showMcpErr(ko ? "stdio 방식은 실행 명령(command)을 입력해야 합니다." : "stdio transport requires a command.");
        fCmd.focus();
        return;
      }
      if (tr === "http" && url.indexOf("http://") !== 0 && url.indexOf("https://") !== 0) {
        showMcpErr(ko ? "http 방식은 http:// 또는 https:// URL 을 입력하세요." : "http transport requires http(s):// URL.");
        fUrl.focus();
        return;
      }
      var dup = servers.some(function (s) {
        var existing = String((s && (s.name || s.id)) || "").trim();
        if (!existing) return false;
        if (editingOrig && existing.toLowerCase() === String(editingOrig).toLowerCase()) return false;
        return existing.toLowerCase() === nm.toLowerCase();
      });
      if (dup) {
        showMcpErr(ko
          ? ("이미 같은 이름의 MCP 서버가 존재합니다: '" + nm + "'. 다른 이름을 입력하거나 기존 서버의 [수정] 버튼을 사용하세요.")
          : ("An MCP server named '" + nm + "' already exists."));
        fName.focus();
        return;
      }
      var env = parsePairs(fEnv.value, "=");
      if (!env) {
        showMcpErr(ko ? "환경 변수는 한 줄에 이름=값 으로 적으세요." : "Write environment variables as NAME=value, one per line.");
        fEnv.focus();
        return;
      }
      var headers = parsePairs(fHeaders.value, ":");
      if (!headers) {
        showMcpErr(ko ? "헤더는 한 줄에 이름: 값 으로 적으세요." : "Write headers as Name: value, one per line.");
        fHeaders.focus();
        return;
      }
      var timeout = fTimeout.value.trim();
      if (timeout && !/^[1-9][0-9]*$/.test(timeout)) {
        showMcpErr(ko ? "제한 시간은 밀리초 숫자로 적으세요." : "Enter the timeout in milliseconds.");
        fTimeout.focus();
        return;
      }
      showMcpErr("");
      var message = {
        type: "desktop:saveMcpServer",
        originalName: editingOrig || "",
        name: nm,
        transport: tr,
        command: cmd,
        argsText: fArgs.value.trim(),
        url: url
      };
      // 비어 있고 원래도 없던 칸은 보내지 않는다.
      var had = editingOrig && editingSrv ? editingSrv : {};
      if (Object.keys(env).length || had.env) message.env = env;
      if (Object.keys(headers).length || had.headers) message.headers = headers;
      if (timeout || had.requestTimeoutMs) message.requestTimeoutMs = timeout ? Number(timeout) : null;
      if (fKeep.checked || had.keepRunning) message.keepRunning = fKeep.checked;
      post(message);
    });
    wrap.appendChild(form);
    shell.box.appendChild(wrap);
    I.mountModal(shell);
    if (I.setCloseGuard) {
      I.setCloseGuard(function () {
        return mcpFormState() === openedMcpFormState ||
          window.confirm(ko ? "저장하지 않은 MCP 서버 변경사항이 있습니다. 닫으시겠습니까?" : "You have unsaved MCP server changes. Close anyway?");
      }, function () {
        return mcpFormState() !== openedMcpFormState ? (ko ? "MCP 서버 편집" : "MCP server editor") : "";
      });
    }
  }

  // ── MCP 연결 상태 — 서버는 앱이 켜고 끄며, 상태가 바뀔 때마다 호스트가 보낸다 ──
  var MCP_STATES = {
    ready: { ko: "연결됨", en: "Connected", color: "var(--success-fg,#64d27f)" },
    standby: { ko: "대기 중", en: "On standby", color: "#8fb7e0" },
    waking: { ko: "켜는 중…", en: "Starting…", color: "#d7c56f" },
    connecting: { ko: "연결 중…", en: "Connecting…", color: "#d7c56f" },
    failed: { ko: "연결 실패", en: "Failed", color: "#ff7b72" },
    approval: { ko: "승인 필요", en: "Needs approval", color: "#f2b84b" },
    disabled: { ko: "꺼짐", en: "Off", color: "#7f8da3" }
  };

  function mcpDuration(seconds) {
    if (typeof seconds !== "number") return "";
    if (seconds < 60) return seconds + (ko ? "초" : "s");
    if (seconds < 3600) return Math.floor(seconds / 60) + (ko ? "분" : "m");
    return Math.floor(seconds / 3600) + (ko ? "시간 " : "h ") + Math.floor((seconds % 3600) / 60) + (ko ? "분" : "m");
  }

  function updateMcpBadge() {
    var btn = document.getElementById("connectEnhMcpBtn");
    if (!btn) return;
    var list = state.mcpLive || [];
    var used = list.filter(function (s) { return s.state !== "disabled"; });
    var ready = used.filter(function (s) { return s.state === "ready" || s.state === "standby" || s.state === "waking"; }).length;
    var trouble = used.some(function (s) { return s.state === "failed" || s.state === "approval"; });
    var badge = btn.querySelector(".connect-mcp-count");
    if (!badge) {
      badge = el("span", { class: "connect-mcp-count", style: "position:absolute;top:-6px;right:-6px;padding:0 3px;border-radius:7px;border:1px solid var(--line);background:var(--panel-2);font-size:9px;line-height:13px;font-weight:700;pointer-events:none" }, "");
      btn.appendChild(badge);
    }
    badge.textContent = used.length ? ready + "/" + used.length : "";
    badge.style.color = trouble ? MCP_STATES.failed.color : (ready === used.length ? MCP_STATES.ready.color : MCP_STATES.connecting.color);
    btn.title = (ko ? "MCP 서버 상태 · 관리" : "MCP servers: status and settings") +
      (used.length ? (ko ? " — 쓸 수 있음 " : " — available ") + ready + " / " + used.length : "");
  }

  function renderMcpStatus(box) {
    var list = state.mcpLive || [];
    var open = {};
    Array.prototype.forEach.call(box.querySelectorAll("details[open]"), function (d) { open[d.dataset.name] = true; });
    box.innerHTML = "";
    box.appendChild(el("div", { class: "connect-desktop-section-head" }, ko ? "연결 상태" : "Connection status"));
    box.appendChild(el("div", { class: "connect-desktop-hint" }, ko
      ? "'대기 중'인 서버는 메모리를 쓰지 않고 있다가, AI 가 그 도구를 부르면 켜집니다. 한동안 쓰지 않으면 다시 대기합니다. 늘 켜 두려면 그 서버를 '항상 켜 두기'로 저장하세요(읽기 전용 서버는 그 파일의 항목에 \"keepRunning\": true). '다시 연결'을 누르면 도구 목록을 새로 받습니다."
      : "A server on standby uses no memory and starts when the AI calls one of its tools. After a while without use it goes back to standby. To keep one running, save it as 'Always on' (for a read-only server, add \"keepRunning\": true to its entry in the file). 'Reconnect' reads the tool list again."));
    if (!list.length) {
      box.appendChild(el("div", { class: "connect-desktop-hint" }, ko ? "연결할 서버가 없습니다(등록한 서버가 없거나 MCP 가 꺼져 있습니다)." : "No servers to connect (none registered, or MCP is off)."));
      return;
    }
    list.forEach(function (s) {
      var look = MCP_STATES[s.state] || MCP_STATES.disabled;
      var row = el("div", { class: "connect-desktop-card connect-mcp-status-row", "data-name": s.name, "data-state": s.state });
      var top = el("div", { class: "connect-desktop-card-top" });
      var info = el("div", { class: "connect-desktop-card-info" });
      var head = el("div", { style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" });
      head.appendChild(el("span", { style: "color:" + look.color + ";font-size:14px", "aria-hidden": "true" }, "●"));
      head.appendChild(el("strong", {}, s.name));
      head.appendChild(el("span", { class: "connect-desktop-badge connect-mcp-state", style: "background:transparent;border:1px solid " + look.color + ";color:" + look.color }, ko ? look.ko : look.en));
      if (s.state === "ready") {
        head.appendChild(el("span", { class: "connect-desktop-hint" },
          (ko ? "도구 " : "tools ") + s.toolCount + (ko ? "개 · 연결 " : " · up ") + mcpDuration(s.connectedSeconds)));
      } else if (s.state === "standby" || s.state === "waking") {
        head.appendChild(el("span", { class: "connect-desktop-hint" }, (ko ? "도구 " : "tools ") + s.toolCount + (ko ? "개 · 부르면 켜짐" : " · starts when called")));
      }
      info.appendChild(head);
      if (s.detail) info.appendChild(el("div", { class: "connect-desktop-hint connect-mcp-cmd", title: s.detail }, s.detail));
      if (s.error) info.appendChild(el("div", { class: "connect-desktop-status is-error" }, s.error));
      if (s.state === "failed" && s.retryInSeconds != null) {
        info.appendChild(el("div", { class: "connect-desktop-hint" }, ko ? "자동으로 다시 연결을 시도합니다(실패가 이어지면 간격이 늘어납니다, 최대 10분)." : "Retrying automatically (the interval grows while it keeps failing, up to 10 minutes)."));
      }
      if (s.toolCount) {
        var more = el("details", { "data-name": s.name });
        if (open[s.name]) more.open = true;
        more.appendChild(el("summary", { class: "connect-desktop-hint" }, ko ? "도구 목록" : "Tools"));
        (s.tools || []).forEach(function (t) {
          more.appendChild(el("div", { class: "connect-desktop-hint", title: t.description || "" }, "• " + t.name));
        });
        info.appendChild(more);
      }
      top.appendChild(info);
      var btns = el("div", { class: "connect-desktop-card-btns" });
      if (s.state === "approval") {
        var ok = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "승인하고 연결" : "Approve & connect");
        ok.addEventListener("click", function () { post({ type: "desktop:approveMcp", name: s.name }); });
        btns.appendChild(ok);
      } else if (s.state === "ready" || s.state === "standby" || s.state === "failed") {
        var again = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "↻ 다시 연결" : "↻ Reconnect");
        again.addEventListener("click", function () { again.disabled = true; post({ type: "desktop:reconnectMcp", name: s.name }); });
        btns.appendChild(again);
      }
      top.appendChild(btns);
      row.appendChild(top);
      box.appendChild(row);
    });
  }

  function onMcpStatus(payload) {
    state.mcpLive = (payload && payload.servers) || [];
    updateMcpBadge();
    var box = document.getElementById("connectMcpStatus");
    if (box) renderMcpStatus(box);
  }
  // 연결 시간 표시를 갱신한다 — 창이 열려 있을 때만 묻는다.
  setInterval(function () {
    if (document.getElementById("connectMcpStatus")) post({ type: "desktop:getMcpStatus" });
  }, 5000);

  // ── C-3: Second Brain 통합 노트 브라우저 모달 ────────────────────────────────
  function openSecondBrainBrowser(report) {
    report = report || {};
    var shell = I.createModalShell(ko ? "🧠 Second Brain 지식 베이스 브라우저" : "🧠 Second Brain Note Browser");
    shell.box.classList.add("connect-vsc-modal");
    var body = el("div", { style: "display:flex;flex-direction:column;flex:1 1 auto;min-height:0;padding:12px 16px;gap:10px;overflow-x:hidden;overflow-y:auto" });

    // 상단 볼트 경로 설정 바
    var pathForm = el("form", { class: "connect-desktop-row-inline" });
    var pathIn = textInput(report.path || "");
    pathIn.placeholder = report.resolvedRoot || (ko ? "Obsidian/Markdown 볼트 경로 (비우면 사용자 폴더의 이 작업공간 brain)" : "Vault path");
    var savePathBtn = el("button", { type: "submit", class: "connect-desktop-btn" }, ko ? "볼트 경로 저장" : "Save Path");
    var modePill = el("span", { class: "connect-desktop-badge" }, "Mode: " + (report.retrievalMode || "hybrid"));
    pathForm.appendChild(pathIn);
    pathForm.appendChild(savePathBtn);
    pathForm.appendChild(modePill);
    pathForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      // RD5-3(실행 QA 5차 2026-12-03): 경로 저장에 성공하면 호스트가 이 창을 새로 그린다
      // (`openSecondBrain` → `createModalShell` → `close()`) — 그 길은 닫기 가드를 거치지 않아
      // 저장하지 않은 노트가 말없이 사라졌다. 닫기 · 새 노트와 같은 확인을 먼저 받는다.
      if (noteDirty && !window.confirm(ko ? "저장하지 않은 노트 변경사항이 있습니다. 볼트 경로를 저장하면 사라집니다. 계속할까요?" : "You have unsaved note changes. Saving the vault path will discard them. Continue?")) {
        return;
      }
      // RD5-4(실행 QA 5차 2026-12-03): 실패 사유는 이 창의 상태 줄에 쓴다. 공용
      // `settingsSaved` 는 전역 `statusEl` 에만 쓰는데 이 창은 그것을 쓰지 않아 실패가
      // 아무 데도 보이지 않았다.
      bStatus.textContent = "";
      bStatus.classList.remove("is-error");
      state.brainPathErrCb = function (err) {
        bStatus.textContent = (ko ? "볼트 경로를 저장하지 못했습니다: " : "Vault path not saved: ") + err;
        bStatus.classList.add("is-error");
      };
      post({ type: "desktop:saveSecondBrain", path: pathIn.value.trim() });
    });
    body.appendChild(pathForm);

    // 검색 & 새 노트 바
    var toolRow = el("div", { class: "connect-desktop-row-inline" });
    var qIn = textInput("");
    qIn.placeholder = ko ? "🔍 노트 제목 · 태그 · 내용 하이브리드 검색…" : "🔍 Search notes…";
    var qBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "검색" : "Search");
    var newBtn = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "+ 새 노트" : "+ New Note");
    toolRow.appendChild(qIn);
    toolRow.appendChild(qBtn);
    toolRow.appendChild(newBtn);
    body.appendChild(toolRow);

    // 좌측 목록 + 우측 편집기 분할
    var split = el("div", { class: "connect-brain-split" });
    var listEl = el("div", { class: "connect-brain-list" });
    var editorPane = el("div", { style: "display:flex;flex-direction:column;gap:6px;min-height:0" });
    var noteTitleIn = textInput("");
    noteTitleIn.placeholder = ko ? "노트 제목 또는 상대 경로 (예: architecture.md)" : "Note title / filename";
    var noteBody = el("textarea", { class: "connect-desktop-input", style: "flex:1 1 auto;min-height:40px;resize:none" });
    noteBody.placeholder = ko ? "좌측 노트를 선택하거나 '+ 새 노트' 로 지식 노트를 작성하세요…" : "Select a note or create a new one…";
    var edFoot = el("div", { style: "display:flex;align-items:center;justify-content:space-between;gap:8px" });
    var bStatus = el("div", { class: "connect-desktop-status" });
    var saveNoteBtn = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "💾 노트 저장" : "💾 Save Note");
    var delNoteBtn = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "🗑 삭제" : "🗑 Delete");
    edFoot.appendChild(bStatus);
    edFoot.appendChild(delNoteBtn);
    edFoot.appendChild(saveNoteBtn);
    // 다른 곳에서 바뀐 노트를 저장하려 할 때의 선택(49차 BUG-004).
    var conflictBar = el("div", { class: "connect-desktop-actions", role: "alert", style: "display:none;margin-top:0" });
    var keepMineBtn = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "내 내용으로 덮어쓰기" : "Keep mine");
    var loadOtherBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "바뀐 내용 불러오기" : "Load the other");
    var cancelSaveBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "취소" : "Cancel");
    conflictBar.appendChild(keepMineBtn);
    conflictBar.appendChild(loadOtherBtn);
    conflictBar.appendChild(cancelSaveBtn);
    editorPane.appendChild(noteTitleIn);
    editorPane.appendChild(noteBody);
    editorPane.appendChild(conflictBar);
    editorPane.appendChild(edFoot);
    split.appendChild(listEl);
    split.appendChild(editorPane);
    body.appendChild(split);

    // 편집 칸의 노트. `savedTitle` 은 열거나 저장한 때의 제목 칸 글자 — 그대로면 같은 노트를 고치고, 바꿨으면 새 이름으로
    // 저장한다(DT-05). 노트를 바꿔 열면 새 객체가 되어, 늦게 온 저장 · 읽기의 답이 다른 노트에 닿지 않는다.
    // `loaded` 가 거짓이면(읽는 중 · 읽기 실패) 저장하지 않는다 — 편집 칸의 글이 그 노트의 글이 아니다.
    function openedNote(relPath, title, loaded) {
      return { relPath: relPath, savedTitle: title, loaded: loaded, saving: false, saveAgain: false };
    }
    var note = openedNote("", "", true);
    var noteDirty = false;
    var edits = 0;
    var searches = 0;
    var lastTruncated = report;
    [noteTitleIn, noteBody].forEach(function (inp) {
      inp.addEventListener("input", function () { noteDirty = true; edits += 1; });
    });

    // RD5-5(실행 QA 5차 2026-12-03): 스캔 상한(깊이 · 개수)에 걸려 빠진 노트가 있으면
    // 말없이 빼지 않고 목록 위에 알린다.
    function truncationHint(info) {
      if (!info || !info.truncated) return null;
      var parts = [];
      if (info.depthLimited) parts.push(ko ? ("폴더 깊이 " + info.maxDepth + "단계보다 깊은 노트") : ("notes deeper than " + info.maxDepth + " folder levels"));
      if (info.countLimited) parts.push(ko ? ("처음 " + info.maxNotes + "개 이후의 노트") : ("notes after the first " + info.maxNotes));
      if (info.timeLimited) parts.push(ko ? "시간 안에 훑지 못한 노트" : "notes not scanned within the time limit");
      return el("div", { class: "connect-desktop-hint is-error", role: "status", style: "padding:6px 8px" },
        ko ? ("⚠ 표시되지 않은 노트가 더 있습니다 — " + parts.join(", ") + ". 검색어로 좁혀 보세요.")
          : ("⚠ Some notes are not shown — " + parts.join(", ") + ". Narrow it down with a search."));
    }

    function renderNotes(notes) {
      listEl.innerHTML = "";
      var hint = truncationHint(lastTruncated);
      if (hint) listEl.appendChild(hint);
      if (!notes || !notes.length) {
        listEl.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:14px;text-align:center" }, ko ? "표시할 노트가 없습니다." : "No notes found."));
        return;
      }
      notes.forEach(function (n) {
        var btn = el("button", { type: "button", class: "connect-brain-item" + (n.relPath === note.relPath ? " is-active" : "") });
        btn.appendChild(el("div", { style: "font-weight:600" }, (n.kind === "vault" ? "🧠 " : "📝 ") + (n.title || n.relPath)));
        if (n.excerpt) btn.appendChild(el("div", { class: "connect-desktop-hint", style: "margin-top:2px" }, n.excerpt));
        btn.addEventListener("click", function () {
          if (noteDirty && !window.confirm(ko ? "저장하지 않은 노트 변경사항이 있습니다. 다른 노트로 전환할까요?" : "You have unsaved note changes. Switch anyway?")) {
            return;
          }
          noteDirty = false;
          // RD5-2(실행 QA 5차 2026-12-03): vault 노트의 `relPath` 는 `vault:<id>` 라는 경로
          // 표식이다 — 그것을 제목 칸에 넣으면 저장 때 새 제목이 되어 원래 제목이 사라졌다.
          // vault 노트는 실제 제목을 보이고, 어느 노트인지는 `note.relPath` 로만 기억한다.
          noteTitleIn.value = n.kind === "vault" ? (n.title || "") : (n.relPath || n.title || "");
          var opened = openedNote(n.relPath || "", noteTitleIn.value, typeof n.body === "string");
          note = opened;
          noteBody.value = opened.loaded ? n.body : "";
          opened.base = opened.loaded ? noteBody.value : null;
          conflictBar.style.display = "none";
          setStatus("", false);
          if (!opened.loaded) {
            state.brainReadCb = function (r) {
              if (note !== opened || (r && r.relPath && r.relPath !== opened.relPath)) return;
              if (r && r.ok) {
                noteBody.value = r.content || "";
                opened.base = noteBody.value;
                opened.loaded = true;
              } else {
                setStatus((r && r.error) || "Read error", true);
              }
              noteDirty = false;
            };
            post({ type: "desktop:readBrainNote", relPath: n.relPath });
          }
          renderNotes(notes);
        });
        listEl.appendChild(btn);
      });
    }

    function setStatus(text, failed) {
      bStatus.textContent = text;
      bStatus.classList.toggle("is-error", failed);
    }

    renderNotes(report.notes || []);
    function doSearch() {
      searches += 1;
      state.brainListCb = function (r) { lastTruncated = r; renderNotes((r && r.notes) || []); };
      post({ type: "desktop:getBrainNotes", query: qIn.value.trim() });
    }
    qBtn.addEventListener("click", doSearch);
    qIn.addEventListener("keydown", function (ev) { if (ev.key === "Enter") { ev.preventDefault(); doSearch(); } });
    newBtn.addEventListener("click", function () {
      if (noteDirty && !window.confirm(ko ? "저장하지 않은 노트 변경사항이 있습니다. 새 노트를 만들까요?" : "You have unsaved note changes. Start a new note?")) {
        return;
      }
      noteDirty = false;
      note = openedNote("", "", true);
      conflictBar.style.display = "none";
      setStatus("", false);
      noteTitleIn.value = "";
      noteBody.value = "# \n\n";
      noteTitleIn.focus();
    });
    function saveNote(overwrite) {
      var target = note;
      var sentTitle = noteTitleIn.value;
      var sentEdits = edits;
      var sentSearches = searches;
      var rel = sentTitle.trim();
      if (!rel && !noteBody.value.trim()) return;
      if (!target.loaded) {
        setStatus(ko ? "노트를 읽지 못해 저장하지 않았습니다. 목록에서 다시 여세요." : "Not saved: this note was not read. Open it again from the list.", true);
        return;
      }
      // 새 노트의 경로는 답이 와야 안다 — 답이 오기 전에 또 보내면 같은 노트가 두 개 생긴다. 답을 받은 뒤 다시 저장한다.
      if (target.saving) {
        target.saveAgain = true;
        return;
      }
      target.saving = true;
      setStatus(ko ? "저장하는 중…" : "Saving…", false);
      var reqId = ++state.brainSaveSeq;
      state.brainSaveCbs[reqId] = function (r) {
        target.saving = false;
        if (r.saveError) {
          target.saveAgain = false;
          setStatus((ko ? "저장하지 못했습니다: " : "Not saved: ") + r.saveError, true);
          return;
        }
        if (r.conflict) {
          target.saveAgain = false;
          if (note !== target) return;
          conflictBar.style.display = "flex";
          loadOtherBtn.textContent = r.gone ? (ko ? "목록으로 돌아가기" : "Discard mine") : (ko ? "바뀐 내용 불러오기" : "Load the other");
          keepMineBtn.textContent = r.gone ? (ko ? "내 내용으로 다시 만들기" : "Create it again") : (ko ? "내 내용으로 덮어쓰기" : "Keep mine");
          setStatus(r.gone
            ? (ko ? "저장하지 않았습니다. 연 뒤에 이 노트가 지워졌습니다." : "Not saved: this note was deleted after you opened it.")
            : (ko ? "저장하지 않았습니다. 연 뒤에 다른 곳에서 이 노트가 바뀌었습니다." : "Not saved: this note was changed elsewhere after you opened it."), true);
          target.other = r.gone ? null : r.current;
          return;
        }
        conflictBar.style.display = "none";
        target.relPath = r.savedRelPath || target.relPath;
        // 호스트는 제목 줄을 붙이거나 고쳐 적을 수 있다 — 편집 칸과 비교 기준을 실제로 적은 글에 맞춘다.
        if (note === target && edits === sentEdits) {
          if (typeof r.savedContent === "string" && noteBody.value !== r.savedContent.replace(/\r\n?/g, "\n")) noteBody.value = r.savedContent;
          if (moving) noteTitleIn.value = sentTitle = r.savedRelPath;
        }
        target.base = typeof r.savedContent === "string" ? r.savedContent : sentContent;
        target.savedTitle = sentTitle;
        // 보낸 뒤에 더 고쳤으면 아직 저장하지 않은 글이 있다.
        if (note === target) noteDirty = edits !== sentEdits;
        setStatus((ko ? "노트를 저장했습니다: " : "Note saved: ") + target.relPath +
          (r.linked ? (ko ? (" — 다른 노트 " + r.linked + "개의 링크는 예전 이름을 가리킵니다. 직접 고쳐 주세요.") : (" — " + r.linked + " other note(s) still link to the old name; please update them.")) : ""), false);
        // 그 사이 검색했으면 검색 결과를 전체 목록으로 덮지 않는다.
        if (searches === sentSearches) {
          lastTruncated = r;
          renderNotes(r.notes || []);
        }
        var again = target.saveAgain && note === target && noteDirty;
        target.saveAgain = false;
        if (again) saveNote();
      };
      var sentContent = noteBody.value;
      // RD5-2: vault 노트는 제목 칸이 제목이다 — 경로는 고르던 노트의 `vault:<id>` 그대로 보낸다.
      var editingVault = target.relPath.indexOf("vault:") === 0;
      // M-6 · DT-05: 고치는 노트는 `target.relPath` 를 그대로 보낸다. "+ 새 노트" 와 제목을 바꾼 저장은 제목만
      // 보낸다 — 경로를 함께 보내면 "이 파일을 고친다" 로 보고 같은 이름의 노트를 번호 보호 없이 덮어쓴다.
      // 이 노트의 파일 이름을 적은 제목은 같은 노트다 — 새 이름으로 보면 사본이 생긴다. 대소문자만 바꾼 것은 이름 바꾸기다.
      var stem = function (s) { return s.trim().replace(/\\/g, "/").replace(/\.md$/i, ""); };
      var renamed = rel !== "" && stem(rel) !== stem(target.savedTitle) && stem(rel) !== stem(target.relPath);
      // 연 노트의 제목을 바꾼 저장은 사본이 아니라 파일 이름 바꾸기다(49차 BUG-092).
      var moving = renamed && !editingVault && target.relPath !== "";
      if (moving && !overwrite && !window.confirm(ko
        ? "제목을 바꿨습니다. 노트 '" + target.relPath + "' 의 이름을 '" + rel + "' (으)로 바꿀까요?"
        : "The title changed. Rename the note '" + target.relPath + "' to '" + rel + "'?")) {
        target.saving = false;
        delete state.brainSaveCbs[reqId];
        setStatus(ko ? "저장하지 않았습니다." : "Not saved.", false);
        return;
      }
      post({
        type: "desktop:saveBrainNote",
        reqId: reqId,
        relPath: editingVault || !renamed ? target.relPath : "",
        renameFrom: moving ? target.relPath : "",
        base: target.base,
        overwrite: overwrite === true,
        // 사용자가 본 다른 쪽 내용(지워졌으면 null) — 그 뒤에 또 바뀌었으면 호스트가 다시 묻는다.
        seen: overwrite === true ? target.other : undefined,
        title: editingVault || moving ? rel : rel.replace(/\.md$/i, ""),
        content: sentContent
      });
    }
    saveNoteBtn.addEventListener("click", function () { saveNote(false); });
    keepMineBtn.addEventListener("click", function () { conflictBar.style.display = "none"; saveNote(true); });
    cancelSaveBtn.addEventListener("click", function () { conflictBar.style.display = "none"; setStatus(ko ? "저장하지 않았습니다. 편집 중인 글은 그대로입니다." : "Not saved. Your text is still here.", false); });
    loadOtherBtn.addEventListener("click", function () {
      conflictBar.style.display = "none";
      noteDirty = false;
      if (typeof note.other === "string") {
        noteBody.value = note.other;
        note.base = noteBody.value;
        setStatus(ko ? "바뀐 내용을 불러왔습니다." : "Loaded the changed text.", false);
      } else {
        note = openedNote("", "", true);
        noteTitleIn.value = "";
        noteBody.value = "";
        setStatus("", false);
        doSearch();
      }
    });
    delNoteBtn.addEventListener("click", function () {
      var target = note;
      if (!target.relPath) {
        setStatus(ko ? "지울 노트를 목록에서 먼저 고르세요." : "Pick the note to delete in the list first.", true);
        return;
      }
      if (!window.confirm(ko ? "이 노트를 지울까요? " + (noteTitleIn.value || target.relPath) : "Delete the note '" + (noteTitleIn.value || target.relPath) + "'?")) return;
      var reqId = ++state.brainSaveSeq;
      state.brainSaveCbs[reqId] = function (r) {
        if (r.saveError) {
          setStatus((ko ? "지우지 못했습니다: " : "Not deleted: ") + r.saveError, true);
          return;
        }
        if (note === target) {
          note = openedNote("", "", true);
          noteDirty = false;
          conflictBar.style.display = "none";
          noteTitleIn.value = "";
          noteBody.value = "";
        }
        setStatus(r.deleted, false);
        lastTruncated = r;
        renderNotes(r.notes || []);
      };
      post({ type: "desktop:deleteBrainNote", reqId: reqId, relPath: target.relPath });
    });

    var foot = el("div", { class: "connect-desktop-actions" });
    var closeB = el("button", { type: "button" }, I.TEXT.close);
    closeB.addEventListener("click", I.requestCloseModal || I.closeModal);
    foot.appendChild(closeB);
    body.appendChild(foot);
    shell.box.appendChild(body);
    I.mountModal(shell);
    if (typeof I.setCloseGuard === "function") {
      I.setCloseGuard(
        function () {
          if (!noteDirty) return true;
          return window.confirm(ko ? "저장하지 않은 Second Brain 노트가 있습니다. 닫으시겠습니까?" : "You have unsaved Second Brain edits. Close anyway?");
        },
        function () {
          return noteDirty ? (ko ? "Second Brain 편집기" : "Second Brain editor") : "";
        }
      );
    }
  }

  // ── C-5: 실행 활동 이력 & 성능(tok/s) 대시보드 ──────────────────────────────
  function openRunHistoryModal(report) {
    report = report || {};
    var runs = Array.isArray(report.runs) ? report.runs : [];
    var shell = I.createModalShell(ko ? "📊 실행 활동 이력 및 성능 대시보드" : "📊 Run History & Analytics");
    var wrap = el("div", { class: "connect-desktop-form" });

    var grid = el("div", { class: "connect-kpi-grid" });
    var kpis = [
      { v: String(report.totalRuns || 0), l: ko ? "총 실행 횟수" : "Total Runs" },
      { v: report.totalRuns ? Math.round((report.completedRuns || 0) * 100 / report.totalRuns) + "%" : "-", l: ko ? "완료율" : "Completion" },
      { v: report.avgTokensPerSec ? (report.avgTokensPerSec + " tok/s") : "-", l: ko ? "평균 생성 속도" : "Avg Speed" },
      { v: String(report.totalIterations || 0), l: ko ? "누적 에이전트 턴" : "Total Turns" }
    ];
    kpis.forEach(function (k) {
      var c = el("div", { class: "connect-kpi-card" });
      c.appendChild(el("div", { class: "connect-kpi-val" }, k.v));
      c.appendChild(el("div", { class: "connect-kpi-lbl" }, k.l));
      grid.appendChild(c);
    });
    wrap.appendChild(grid);

    if (!runs.length) {
      wrap.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:18px;text-align:center" },
        ko ? "아직 기록된 실행 이력(LOG/run-history.jsonl)이 없습니다." : "No recorded runs yet."
      ));
    } else {
      runs.forEach(function (r) {
        var card = el("div", { class: "connect-desktop-card" });
        var head = el("div", { style: "display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap" });
        head.appendChild(el("strong", { style: "font-size:12.5px" }, (r.request || "(no prompt)").slice(0, 72)));
        var meta = [];
        if (r.model) meta.push(r.model);
        if (r.tokensPerSec) meta.push("⚡ " + r.tokensPerSec + " tok/s");
        if (typeof r.ttftMs === "number") meta.push("TTFT " + (r.ttftMs / 1000).toFixed(2) + "s");
        if (r.iterations) meta.push(ko ? r.iterations + "턴" : r.iterations + (r.iterations === 1 ? " turn" : " turns"));
        // 멈춘 실행은 멈췄다고 말한다. 이유 없는 기록은 끝을 적지 못한 실행이다(49차 BUG-057).
        meta.push(stopReasonLabel(r.stop_reason));
        head.appendChild(el("span", { class: "connect-desktop-badge is-muted", style: "font-size:10.5px" }, meta.join(" · ")));
        card.appendChild(head);
        if (r.final_text) {
          card.appendChild(el("div", { class: "connect-desktop-hint", style: "margin-top:4px" }, r.final_text.slice(0, 140)));
        }
        wrap.appendChild(card);
      });
    }

    var acts = el("div", { class: "connect-desktop-actions" });
    var closeB = el("button", { type: "button" }, I.TEXT.close);
    closeB.addEventListener("click", I.closeModal);
    acts.appendChild(closeB);
    wrap.appendChild(acts);
    shell.box.appendChild(wrap);
    I.mountModal(shell);
    // 27차 QA(2026-12-06, UX-06): 이 대시보드는 `aria-modal="true"` 뿐 실제 포커스트랩이
    // 없어, 열려 있는 동안에도 채팅 입력이 뒤에서 그대로 전송됐다(실측: 모달이 뜬 채
    // #input에 타이핑+Enter → 정상 전송). 전체 모달 프레임워크를 손대는 대신 이 대시보드
    // 하나에만 한정해 — 공용 `webview/` 자산은 그대로 두고 — 열려 있는 동안만 채팅
    // 입력·전송 버튼을 비활성화한다.
    guardChatInputWhileModalOpen(shell.backdrop);
  }

  // 전달된 모달 노드가 문서에서 사라질 때까지 채팅 입력(#input)·전송 버튼(#sendButton)을
  // 막는다 — 이미 다른 이유로 비활성화돼 있었으면(예: 응답 스트리밍 중) 그 상태를 그대로
  // 되돌린다. overlay.js 의 공용 모달 종료 경로(Esc·X·배경 클릭·명시적 close)를 전부
  // 동일하게 잡기 위해, 그 경로들을 각각 가로채는 대신 DOM 제거를 직접 감시한다.
  function guardChatInputWhileModalOpen(modalNode) {
    var inputEl = document.getElementById("input");
    var sendBtn = document.getElementById("sendButton");
    var prevInputDisabled = inputEl ? inputEl.disabled : false;
    var prevSendDisabled = sendBtn ? sendBtn.disabled : false;
    if (inputEl) inputEl.disabled = true;
    if (sendBtn) sendBtn.disabled = true;
    var restored = false;
    function restore() {
      if (restored) return;
      restored = true;
      if (inputEl) inputEl.disabled = prevInputDisabled;
      if (sendBtn) sendBtn.disabled = prevSendDisabled;
      obs.disconnect();
    }
    var obs = new MutationObserver(function () {
      if (!document.body.contains(modalNode)) restore();
    });
    obs.observe(document.body, { childList: true, subtree: true });
  }

  // ── C-5: 응답 말풍선 하단에 실시간 tok/s · TTFT 배지 부착 ───────────────────
  function attachSpeedBadgeToLastAssistant(metrics) {
    if (!metrics) return;
    if (!metrics.tokensPerSec && typeof metrics.ttftMs !== "number") return;
    // BUG-004: 원본 main.js 어시스턴트 출력 요소는 .assistant-inline-output 이다.
    var msgs = document.querySelectorAll(".assistant-inline-output, .message.assistant, .msg-assistant, [data-role='assistant']");
    var last = msgs.length ? msgs[msgs.length - 1] : null;
    if (!last) return;
    var parts = [];
    if (metrics.tokensPerSec) parts.push("⚡ " + metrics.tokensPerSec + " tok/s");
    if (typeof metrics.ttftMs === "number") parts.push("TTFT " + (metrics.ttftMs / 1000).toFixed(2) + "s");
    if (typeof metrics.inputTokens === "number" && metrics.inputTokens > 0) parts.push((ko ? "입력 " : "in ") + metrics.inputTokens);
    if (metrics.outputTokens) parts.push((ko ? "출력 " : "out ") + metrics.outputTokens + " tok");
    if (metrics.model) parts.push(metrics.model);
    if (!parts.length) return;
    var existing = last.querySelector(".connect-perf-badge");
    if (existing) {
      existing.textContent = parts.join(" · ");
      return;
    }
    last.appendChild(el("div", { class: "connect-perf-badge" }, parts.join(" · ")));
  }

  // 중지 뒤 늦게 도착하는 실행 메시지 — 화면은 중지 버튼을 누르는 즉시 응답을 마감하지만, 호스트가
  // 엔진을 끊기 전까지 이미 나온 조각이 몇 개 더 온다. 그것을 그리면 마감된 답 아래에 커서가 깜박이는
  // 새 "응답" 블록이 생긴다 (QA 2026-11-21 BUG-025). 다음 실행의 streamStart 까지 버린다.
  var STALE_AFTER_STOP = {
    streamChunk: 1, reasoningChunk: 1, finalAnswer: 1, toolStart: 1, toolEnd: 1, toolProgress: 1,
    usage: 1, contextWindow: 1, streamEnd: 1, permissionPreparing: 1, permissionRequest: 1, userQuestion: 1
  };
  function setRunningIndicator(running) {
    state.isRunning = Boolean(running);
    var chip = document.getElementById("connectEnhRunningChip");
    var txt = document.getElementById("connectEnhRunText");
    var runLabel = ko ? "실행 중" : "Running";
    if (txt) {
      var qn = state.isRunning ? (state.pendingQueue || []).length : 0;
      txt.textContent = qn > 0 ? (runLabel + " (" + qn + ")") : runLabel;
    }
    if (!chip) return;
    if (state.isRunning) {
      chip.classList.add("is-running");
    } else {
      chip.classList.remove("is-running");
    }
  }

  document.addEventListener("click", function (ev) {
    var t = ev.target;
    if (!t || !t.closest) return;
    if (t.closest("#stopButton")) {
      state.dropStreamAfterStop = true;
      // plan/43 R-06: 중지 뒤의 `streamEnd` 는 아래 게이트가 삼키므로 화면 제어 표시를 여기서 끈다.
      setDesktopSession(false);
      setRunningIndicator(false);
    } else if (t.closest("#sendButton")) {
      var inp = document.getElementById("input");
      if (inp && inp.value && inp.value.trim()) {
        setTimeout(function () {
          var after = document.getElementById("input");
          if (after && !after.value.trim()) setRunningIndicator(true);
        }, 0);
      }
    }
  }, true);

  document.addEventListener("keydown", function (ev) {
    var t = ev.target;
    if (t && t.id === "input" && ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
      if (acPopup && acPopup.classList.contains("is-open")) return;
      if (t.value && t.value.trim()) {
        setTimeout(function () {
          var after = document.getElementById("input");
          if (after && !after.value.trim()) setRunningIndicator(true);
        }, 0);
      }
    }
  }, true);

  // 36차 QA: 답마다 붙던 토큰 사용량 카드(제목 + 출력 줄)는 늘 접는다 — 같은 숫자는 답 아래 속도 줄
  // ("입력 N · 출력 M tok")에 싣는다. 예전엔 제목 글자("Usage check")로 찾고 `showToolOutput`(기본 켜짐)에
  // 묶여 있어 실제로는 접히지 않았다. 제목이 번역되므로 카드 종류(`_cardKind`)로 찾는다.
  function hideUsageCheckCards() {
    var entries = document.querySelectorAll(".task-entry:not(.connect-enh-hide-usage)");
    for (var i = 0; i < entries.length; i++) {
      if (entries[i]._cardKind === "usage") entries[i].classList.add("connect-enh-hide-usage");
    }
    var outputs = document.querySelectorAll(".usage-output:not(.connect-enh-hide-usage)");
    for (var j = 0; j < outputs.length; j++) outputs[j].classList.add("connect-enh-hide-usage");
  }

  function renderCorruptConfigBanner() {
    var existing = document.getElementById("connectCorruptConfigBanner");
    if (existing) existing.remove();
    var info = state.corruptConfig;
    if (!info || !info.error) return;
    var host = document.querySelector("main.main");
    if (!host) return;
    var wrap = el("div", { id: "connectCorruptConfigBanner", class: "connect-corrupt-banner", role: "alert" });
    var msg = el("span", {},
      (ko ? "⚠ 설정 파일(config.json)이 손상되어 기본값으로 시작했습니다: " : "⚠ config.json is corrupt and could not be parsed: ") +
      String(info.error).slice(0, 140)
    );
    var btns = el("div", { style: "display:flex;align-items:center;gap:6px;flex:0 0 auto" });
    var recBtn = el("button", { type: "button", class: "connect-desktop-btn primary", style: "min-height:26px;padding:3px 9px;font-size:11.5px" },
      ko ? "백업(.bak) 후 기본값 복구" : "Backup & Reset Config"
    );
    recBtn.addEventListener("click", function () {
      post({ type: "desktop:recoverCorruptConfig" });
    });
    var disBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:3px 8px;font-size:11.5px" }, "✕");
    disBtn.addEventListener("click", function () {
      // 닫으면 손상 사실은 위쪽 안내가 계속 알린다 — 여기서 지운 내용이 사라지지 않게 그쪽을 다시 그린다.
      state.corruptConfig = null;
      renderCorruptConfigBanner();
      renderOnboardingBanner();
    });
    btns.appendChild(recBtn);
    btns.appendChild(disBtn);
    wrap.appendChild(msg);
    wrap.appendChild(btns);
    // 채팅창 바로 위에 둔다 — 첫 자식 뒤에 넣으면 온보딩 배너가 없을 때 `#chat` 아래(입력창 위)로 밀렸다(plan/43 R-20).
    var chatEl = document.getElementById("chat");
    host.insertBefore(wrap, chatEl && chatEl.parentNode === host ? chatEl : host.firstChild);
  }

  var lastEnhLocale = null;
  function applyEnhancementLanguage(locale) {
    if (!locale) return;
    lastEnhLocale = locale;
    ko = String(locale).toLowerCase().indexOf("ko") === 0;
    if (I.applyLanguage) I.applyLanguage(locale);
    if (document.getElementById("connectEnhPromptBar")) renderPromptLibraryBar(); // 템플릿 단추도 바로 새 언어로 (49차 BUG-085).
    if (toolbarRefs) {
      toolbarRefs.undoBtn.title = ko ? "최근 AI 파일 변경 되돌리기 (Undo) — 작업 폴더 기준이라 대화를 바꿔도 유지됩니다" : "Undo last AI file changes (per work folder; kept across chats)";
      toolbarRefs.undoBtn.setAttribute("aria-label", toolbarRefs.undoBtn.title);
      toolbarRefs.redoBtn.title = ko ? "되돌린 변경 다시 적용 (Redo)" : "Redo last undone file changes";
      toolbarRefs.redoBtn.setAttribute("aria-label", toolbarRefs.redoBtn.title);
      toolbarRefs.diffBtn.title = ko ? "AI 파일 변경 Diff 및 체크포인트 브라우저" : "Visual Diff & Checkpoint Browser";
      toolbarRefs.diffBtn.setAttribute("aria-label", toolbarRefs.diffBtn.title);
      toolbarRefs.termBtn.title = ko ? "내장 실행 터미널 토글 (Ctrl+`)" : "Toggle Integrated Terminal (Ctrl+`)";
      toolbarRefs.termBtn.setAttribute("aria-label", toolbarRefs.termBtn.title);
      toolbarRefs.agentsBtn.title = ko ? "에이전트 관리 모드 (멀티에이전트 · 개별 서버 · Skills)" : "Agent Management Mode";
      toolbarRefs.agentsBtn.setAttribute("aria-label", toolbarRefs.agentsBtn.title);
      toolbarRefs.amLiveChip.title = ko ? "실행 중인 멀티에이전트 상태 보기" : "View active multi-agent status";
      toolbarRefs.mcpBtn.title = ko ? "MCP 서버 관리 대시보드" : "MCP Server Dashboard";
      toolbarRefs.mcpBtn.setAttribute("aria-label", toolbarRefs.mcpBtn.title);
      toolbarRefs.moreBtn.title = ko ? "도구 더보기 (이력 · 신뢰 규칙 · Second Brain · 커맨드)" : "More Tools (History · Trust · Second Brain · Commands)";
      toolbarRefs.moreBtn.setAttribute("aria-label", toolbarRefs.moreBtn.title);
      toolbarRefs.histBtn.textContent = ko ? "📊 실행 이력 · 성능" : "📊 Run History";
      toolbarRefs.histBtn.title = ko ? "실행 활동 이력 및 성능(tok/s) 대시보드" : "Run History & Speed Analytics";
      toolbarRefs.histBtn.setAttribute("aria-label", toolbarRefs.histBtn.title);
      toolbarRefs.trustBtn.textContent = ko ? "🛡 신뢰 규칙 관리" : "🛡 Trust Rules";
      toolbarRefs.trustBtn.title = ko ? "신뢰 규칙(trust.json) 관리" : "Manage Trust Rules";
      toolbarRefs.trustBtn.setAttribute("aria-label", toolbarRefs.trustBtn.title);
      toolbarRefs.brainBtn.textContent = ko ? "🧠 Second Brain 노트" : "🧠 Second Brain";
      toolbarRefs.brainBtn.title = ko ? "Second Brain 지식 베이스 브라우저" : "Second Brain Note Browser";
      toolbarRefs.brainBtn.setAttribute("aria-label", toolbarRefs.brainBtn.title);
      toolbarRefs.cmdBtn.textContent = ko ? "⌘ 커맨드 팔레트 (Ctrl+K)" : "⌘ Command Palette (Ctrl+K)";
      toolbarRefs.cmdBtn.title = ko ? "커맨드 팔레트 (Ctrl+K) / 파일 열기 (Ctrl+P)" : "Command Palette (Ctrl+K)";
      toolbarRefs.cmdBtn.setAttribute("aria-label", toolbarRefs.cmdBtn.title);
      toolbarRefs.themeBtn.title = ko ? "다크/라이트 테마 전환" : "Toggle Dark/Light Theme";
      toolbarRefs.themeBtn.setAttribute("aria-label", toolbarRefs.themeBtn.title);
      var rcEl = (toolbarRefs && toolbarRefs.runChip) || document.getElementById("connectEnhRunningChip");
      if (rcEl) {
        rcEl.title = ko ? "AI 응답 및 명령 실행 중" : "Running AI task";
      }
      setRunningIndicator(state.isRunning);
    }
    enhanceRegenButtons(true);
    if (explorerEnhRefs) {
      explorerEnhRefs.newFileBtn.title = ko ? "새 파일 만들기" : "New File";
      explorerEnhRefs.newDirBtn.title = ko ? "새 폴더 만들기" : "New Folder";
      explorerEnhRefs.revealBtn.title = ko ? "Windows 탐색기에서 열기" : "Reveal in OS Explorer";
      explorerEnhRefs.tTree.textContent = ko ? "🌲 파일 트리" : "🌲 Tree";
      explorerEnhRefs.tSearch.textContent = ko ? "🔍 내용 검색" : "🔍 Search";
      explorerEnhRefs.sIn.placeholder = ko ? "전체 파일 텍스트 검색…" : "Search across files…";
    }
    if (termRefs) {
      termRefs.titleSpan.textContent = ko ? ">_ 작업 폴더 내장 터미널 (PowerShell)" : ">_ Integrated Terminal";
      termRefs.askFixBtn.textContent = ko ? "🤖 AI에게 오류 수정 요청" : "🤖 Ask AI to Fix Error";
      termRefs.clearBtn.textContent = ko ? "지우기" : "Clear";
      termRefs.runBtn.textContent = ko ? "실행" : "Run";
      if (termRefs.resizer) {
        var rLbl = ko
          ? "터미널 높이 조절 (드래그, 더블클릭 초기화, 위/아래 화살표)"
          : "Resize terminal height (drag, double-click to reset, Up/Down arrows)";
        termRefs.resizer.title = rLbl;
        termRefs.resizer.setAttribute("aria-label", rLbl);
      }
      if (termIn) termIn.placeholder = ko ? "명령 입력 후 Enter (↑/↓ 이전 명령)" : "Type command and press Enter";
    }
    renderConnectionChip();
    renderOnboardingBanner();
    renderPromptLibraryBar();
    renderPendingQueueBar();
    renderCorruptConfigBanner();
    var draftBanner = document.getElementById("connectDraftRestoreBanner");
    if (draftBanner) {
      var dClose = draftBanner.querySelector(".connect-onboard-close");
      if (dClose) dClose.setAttribute("aria-label", ko ? "복원 안내 닫기" : "Dismiss restored draft notice");
      var dSpan = draftBanner.querySelector("span");
      if (dSpan) {
        dSpan.textContent = "↺ " + (ko ? "이전 실행이 중단되어 미완료 입력을 입력창에 복원했습니다." : "Restored interrupted prompt draft.");
      }
    }
    if (window.__connectAgentManagerUi && typeof window.__connectAgentManagerUi.applyLanguage === "function") {
      window.__connectAgentManagerUi.applyLanguage(locale);
    }
    if (mtUi && mtWin && mtWin.isConnected) {
      if (mtStatus) mtUi.statusEl.textContent = ko ? mtStatus[0] : mtStatus[1];
      mtUi.render();
    }
  }

  window.addEventListener("message", function (ev) {
    var d = ev && ev.data;
    if (typeof d === "string") {
      try { d = JSON.parse(d); } catch (_e) { d = null; }
    }
    if (d && d.type === "i18n:update") {
      var loc = d.locale || (d.bundle && d.bundle.locale) || window.__connectLocale;
      if (loc) applyEnhancementLanguage(loc);
    }
  });

  // 답을 기다리는 승인 · 질문 카드 — 요청 id → 공용 화면이 그 카드를 "취소됨" 으로 닫는 메시지.
  function trackOpenCard(msg) {
    var open = state.openCards || (state.openCards = {});
    if (msg.type === "permissionRequest" && msg.request) open[msg.request.requestId] = "permissionCanceled";
    else if (msg.type === "userQuestion" && msg.event && msg.event.status !== "answered" && msg.event.status !== "canceled") open[msg.event.requestId] = "userQuestionCanceled";
    else if (msg.type === "userQuestion" && msg.event) delete open[msg.event.requestId];
    else if (msg.type === "permissionResolved" || msg.type === "permissionCanceled" || msg.type === "userQuestionCanceled") delete open[msg.requestId];
    else if (msg.type === "clearChat" || msg.type === "restoreMessages") state.openCards = {};
  }

  // 엔진이 끝나 답을 받을 곳이 없어진 카드를 닫는다 — 눌러도 아무 일도 없는 단추를 남기지 않는다.
  function closeLeftCards() {
    var open = state.openCards || {};
    state.openCards = {};
    Object.keys(open).forEach(function (id) { window.__onMessage({ type: open[id], requestId: id }); });
  }

  function wrapOnMessageOnce() {
    if (typeof window.__onMessage !== "function" || window.__onMessage.__connectEnhWrapped) return;
    var orig = window.__onMessage;
    var wrapped = function (raw) {
      var peek = null;
      try { peek = typeof raw === "string" ? JSON.parse(raw) : raw; } catch (_p) { peek = null; }
      if (peek && peek.type) {
        trackOpenCard(peek);
        if (peek.type === "i18n:update") {
          var loc = peek.locale || (peek.bundle && peek.bundle.locale) || window.__connectLocale;
          if (loc) applyEnhancementLanguage(loc);
        } else if (peek.type === "outputVisibility" && peek.value) {
          hideUsageCheckCards();
        } else if (peek.type === "streamStart") {
          state.dropStreamAfterStop = false;
          state.lastUsageMetrics = null; // 새 실행의 답에 앞 실행의 속도를 붙이지 않는다 (49차 BUG-080).
          hideEmergencyBanner();
          setRunningIndicator(true);
        } else if (peek.type === "clearChat" || peek.type === "sessionRestored" || peek.type === "restoreMessages") {
          // SH-11: `restoreMessages`(작업공간 전환·새 세션 등)도 "이전 스트림은 끝났다"는
          // 뜻이다 — 여기 끼지 않으면 복원된 메시지들을 보여 준 뒤에도 게이트가 계속 켜져
          // 있을 수 있다.
          state.dropStreamAfterStop = false;
          state.pendingQueue = [];
          setDesktopSession(false);
          hideEmergencyBanner();
          setRunningIndicator(false);
          setTimeout(renderPendingQueueBar, 0);
        } else if (peek.type === "queue") {
          var qRunning = Boolean(peek.running || (Number(peek.queued) > 0 && !peek.driveEnded));
          // SH-11(코드감사 2026-12-01): `dropStreamAfterStop`은 `streamStart`/`clearChat`/
          // `sessionRestored`에서만 풀렸다 — 엔진이 streamEnd 없이 죽어 그 세 가지가 전혀
          // 안 오는 경로(복구는 "queue" 로만 idle을 알린다)에서는 영원히 켜진 채로 남아
          // 다음 턴의 정상 조각까지 계속 삼켰다. 호스트가 "아무것도 안 돈다"(running:false)
          // 고 말하면 그 자체가 진실이므로 여기서도 같이 꺼 둔다(`runInFlight`와 같은 규칙).
          if (!qRunning) { state.dropStreamAfterStop = false; setDesktopSession(false); }
          setRunningIndicator(qRunning);
        } else if (state.dropStreamAfterStop && STALE_AFTER_STOP[peek.type]) {
          return undefined;
        }
      }
      var forwardArgs = arguments;
      if (peek && peek.type === "agentStatus") {
        // Agent Manager UI 는 원본 agentId 로 내부 카드 상태를 추적하고, 채팅 영역에는 사람이 읽기 좋은 이름을 표시한다.
        try {
          if (window.__connectAgentManagerUi && typeof window.__connectAgentManagerUi.onAgentStatus === "function") {
            window.__connectAgentManagerUi.onAgentStatus(peek);
          }
        } catch (_amErr) {}
        var inner = (peek.event && typeof peek.event === "object") ? peek.event : peek;
        var displayName = (typeof inner.name === "string" && inner.name.trim()) ? inner.name.trim() : inner.agentId;
        var rawSt = String(inner.status || "").toLowerCase();
        var mappedSt = rawSt === "running"
          ? (ko ? "실행 중" : "Running")
          : (rawSt === "done" || rawSt === "ok"
            ? (ko ? "완료" : "Done")
            : (rawSt === "error"
              ? (ko ? "오류" : "Error")
              : (inner.status || "")));
        var displayDetail = (typeof inner.detail === "string" && inner.detail.trim())
          ? inner.detail
          : ((typeof inner.message === "string" && inner.message.trim()) ? inner.message : mappedSt);
        var mappedInner = Object.assign({}, inner, {
          agentId: displayName,
          detail: displayDetail
        });
        var fwd = (peek.event && typeof peek.event === "object")
          ? Object.assign({}, peek, { event: mappedInner, __amHandled: true })
          : Object.assign({}, mappedInner, { event: mappedInner, __amHandled: true });
        var cloned = Array.prototype.slice.call(arguments);
        cloned[0] = (typeof raw === "string") ? JSON.stringify(fwd) : fwd;
        forwardArgs = cloned;
      }
      var res = orig.apply(this, forwardArgs);
      try {
        var obj = peek;
        if (obj && obj.type === "sessionList" && Array.isArray(obj.sessions)) {
          var pmap = {};
          obj.sessions.forEach(function (s) { if (s && s.id) pmap[s.id] = Boolean(s.pinned); });
          state.sessionPinnedMap = pmap;
        } else if (obj && obj.type === "usage") {
          state.lastUsageMetrics = obj.value || obj;
          setTimeout(function () { attachSpeedBadgeToLastAssistant(state.lastUsageMetrics); }, 60);
        } else if (obj && obj.type === "streamEnd") {
          // 실행이 끝났으면 화면을 제어하는 쪽은 없다 — Esc·중지로 끝나 `desktopSession:false` 를 못 받았어도 표시를 끈다(plan/41 Q-34).
          if (!obj.continues) setDesktopSession(false);
          setRunningIndicator((state.pendingQueue || []).length > 0);
          setTimeout(enhanceRegenButtons, 0);
          if (state.lastUsageMetrics) {
            var m = state.lastUsageMetrics;
            setTimeout(function () { attachSpeedBadgeToLastAssistant(m); }, 60);
          }
        } else if (obj && obj.type === "modelsList") {
          var mcount = Array.isArray(obj.value) ? obj.value.length : (Array.isArray(obj.models) ? obj.models.length : 0);
          state.connection.modelsCount = mcount;
          if (mcount > 0) state.connection.ok = true;
          keepUnlistedModel(obj.value, obj.selected);
          syncEmptyModelPlaceholder();
        } else if (obj && obj.type === "desktopSession") {
          setDesktopSession(Boolean(obj.active), obj.background);
        } else if (obj && obj.type === "desktopDryRunPreview") {
          showDryRunPreview(obj);
        } else if (obj && obj.type === "desktopEmergencyStop") {
          showEmergencyBanner(Boolean(obj.hooksLost));
        } else if (obj && obj.type === "permissionRequest" && obj.request && obj.request.requestId) {
          ensurePermissionAllowForRunButton(obj.request);
        } else if (obj && obj.type === "permissionResolved" && obj.requestId) {
          var escRid = String(obj.requestId).replace(/"/g, '\\"');
          var resolvedCard = document.querySelector('.permission-output[data-request-id="' + escRid + '"], .permission-output[data-cc-rid="' + escRid + '"]');
          if (resolvedCard) {
            Array.prototype.forEach.call(resolvedCard.querySelectorAll("button"), function (b) { b.disabled = true; });
          }
        }
      } catch (_e) {}
      return res;
    };
    wrapped.__connectEnhWrapped = true;
    window.__onMessage = wrapped;
  }

  // ── 데스크톱 제어 (plan_skydive P2c) ─────────────────────────────────────────
  // 화면 제어 중 표시 — 엔진이 `desktopSession` 을 보낸다. 호스트는 같은 때 창을 캡처에서 빼고 Esc 중지를 켠다.
  function setDesktopSession(active, background) {
    var chip = document.getElementById("connectEnhDesktopChip");
    if (!chip) return;
    if (active) {
      chip.textContent = background
        ? (ko ? "백그라운드 제어 중: " + background + " · Esc 두 번 비상 정지" : "Controlling in the background: " + background + " · Esc twice: emergency stop")
        : (ko ? "화면 제어 중 · Esc 1회 중단 / Esc 두 번 비상 정지" : "Controlling the screen · Esc: stop this step / Esc twice: emergency stop");
      chip.classList.add("is-active");
    } else {
      chip.textContent = "";
      chip.classList.remove("is-active");
    }
  }

  // 비상 정지 알림(P4-4) — 다음 실행이 시작되면 사라진다. 열려 있던 승인 카드는 누를 수 없게 한다.
  function showEmergencyBanner(hooksLost) {
    setDesktopSession(false);
    Array.prototype.forEach.call(document.querySelectorAll(".permission-output button"), function (b) { b.disabled = true; });
    var chat = document.getElementById("chat");
    if (!chat || !chat.parentNode) return;
    var banner = document.getElementById("connectEnhEmergencyBanner");
    if (!banner) {
      banner = el("div", { id: "connectEnhEmergencyBanner", class: "connect-enh-emergency", role: "alert" });
      banner.addEventListener("click", hideEmergencyBanner);
      chat.parentNode.insertBefore(banner, chat);
    }
    banner.textContent = hooksLost
      ? (ko ? "비상 정지를 감시할 수 없게 되어 화면 제어를 중단했습니다. 더 보내는 입력은 없습니다." : "The emergency stop could no longer be watched, so screen control was stopped. No more input is sent.")
      : (ko ? "비상 정지되었습니다 (Esc 두 번). 모든 입력과 화면 공유를 중단했습니다." : "Emergency stop (Esc twice). All input and screen sharing have stopped.");
  }

  function hideEmergencyBanner() {
    var banner = document.getElementById("connectEnhEmergencyBanner");
    if (banner && banner.parentNode) banner.parentNode.removeChild(banner);
  }

  // 화면 전송 동의 카드 — 허용은 이번 실행 동안 유지되므로 버튼 하나에 그렇게 적고, 내용이 없는 입력 상자(`{}`)는 감춘다.
  function relabelRunScopedCard(rid) {
    var escRid = rid.replace(/"/g, '\\"');
    var attempts = 0;
    (function attach() {
      var card = document.querySelector('.permission-output[data-cc-rid="' + escRid + '"]');
      if (!card) {
        var unstamped = document.querySelectorAll(".permission-output:not([data-cc-rid]):not([data-request-id])");
        card = unstamped.length ? unstamped[unstamped.length - 1] : null;
      }
      if (!card) {
        attempts += 1;
        if (attempts < 4) setTimeout(attach, attempts === 1 ? 0 : 40);
        return;
      }
      card.setAttribute("data-cc-rid", rid);
      var detail = card.querySelector(".permission-detail");
      if (detail && detail.textContent.trim() === "{}") detail.style.display = "none";
      var once = card.querySelector(".allow-once");
      if (once) once.textContent = ko ? "이번 실행 동안 허용" : "Allow for this run";
    })();
  }

  // 대상 창 · 단계 목록 · 미리보기 — 승인 카드와 Dry-run 미리보기가 같이 쓴다. 모든 글자는 textContent 로만 넣는다.
  function desktopPlanBox(desk) {
    var box = el("div", { class: "cc-desktop-card" });
    var win = desk.window || {};
    var winText = String(win.title || "") + (win.exe ? " (" + String(win.exe) + ")" : "");
    box.appendChild(el("div", { class: "cc-desktop-window" }, (ko ? "대상 창: " : "Target window: ") + (winText || (ko ? "없음" : "none"))));
    if (Array.isArray(desk.why) && desk.why.length) {
      var why = el("div", { class: "cc-desktop-why", role: "note" });
      desk.why.forEach(function (w) { why.appendChild(el("span", { class: "cc-desktop-chip" }, String(w))); });
      box.appendChild(why);
    }
    var list = el("ol", { class: "cc-desktop-steps" });
    (Array.isArray(desk.steps) ? desk.steps : []).forEach(function (st) {
      var li = el("li", { value: String(Number(st.index) || 0) });
      li.appendChild(el("strong", {}, String(st.label || "")));
      // 입력할 글은 줄바꿈을 유지해 그대로 보인다 — `<pre>` 에 textContent 로만.
      li.appendChild(el("pre", { class: "cc-desktop-detail" }, String(st.detail || "")));
      if (st.kind) li.classList.add("is-risky");
      list.appendChild(li);
    });
    box.appendChild(list);
    // 미리보기는 엔진이 만든 PNG 데이터 주소만 받는다.
    if (typeof desk.preview === "string" && desk.preview.indexOf("data:image/png;base64,") === 0) {
      var img = el("img", { class: "cc-desktop-preview", alt: ko ? "누를 위치 주변 미리보기" : "Preview around the click point" });
      img.src = desk.preview;
      box.appendChild(img);
    }
    return box;
  }

  // Dry-run 미리보기(P4-9) — 누를 것이 없는 읽기 전용 카드.
  function showDryRunPreview(obj) {
    var chat = document.getElementById("chat");
    if (!chat) return;
    var card = el("div", { class: "cc-desktop-dryrun", role: "group", "aria-label": ko ? "Dry-run 미리보기" : "Dry-run preview" });
    card.appendChild(el("div", { class: "cc-desktop-dryrun-badge" }, ko ? "Dry-run · 입력을 보내지 않았습니다" : "Dry-run · nothing was sent"));
    card.appendChild(desktopPlanBox((obj && obj.desktop) || {}));
    if (obj && obj.wouldNeedApproval) {
      card.appendChild(el("div", { class: "cc-desktop-dryrun-note" }, ko ? "실제 모드였다면 승인이 필요합니다." : "A real run would ask for approval."));
    }
    // 지금 그리는 답 묶음 안에 넣는다 — 바깥에 붙이면 뒤이은 답이 미리보기 위에 쌓인다. 내용이 없는 묶음은 다음 지시의 자리다.
    var groups = Array.prototype.filter.call(chat.querySelectorAll(".output-sequence"), function (g) { return g.childElementCount > 0; });
    (groups[groups.length - 1] || chat).appendChild(card);
    chat.scrollTop = chat.scrollHeight;
  }

  // 데스크톱 입력 승인 카드 — 공용 카드(JSON 덤프)를 단계 목록·대상 창·미리보기로 바꾼다.
  // 모든 글자는 textContent 로만 넣는다(창 제목·입력 글자는 신뢰할 수 없는 문자열이다). HTML 로 해석하지 않는다.
  function enhanceDesktopPermissionCard(request) {
    var rid = String((request && request.requestId) || "");
    var desk = (request && request.desktop) || {};
    var escRid = rid.replace(/"/g, '\\"');
    // 공용 카드가 늦게 그려져도(무거운 대화·느린 PC) 놓치지 않는다 — 시간 제한 있는 재시도가 아니라 화면 변화를 지켜본다(MutationObserver).
    // 끝내 못 찾으면(상한: 카드 대기 시간, 최대 30 초) 입력 내용을 못 보여 준 채 허용되는 길을 닫으려고 거부로 답한다.
    var GIVE_UP_MS = Math.min(30000, Number(request && request.timeoutMs) || 30000);
    var finished = false;
    var observer = null;
    var giveUpTimer = null;
    // 보강이 실패하면 허용 버튼을 잠근 채 둔다(fail-closed): 입력 내용을 못 본 채 허용되는 길을 열어 두지 않는다.
    function failClosed(card, once, dump) {
      if (once) {
        once.disabled = true;
        once.setAttribute("data-cc-locked", "1");
      }
      if (dump) dump.style.display = "";
      if (!card.querySelector(".cc-desktop-failed")) {
        var msg = el("div", { class: "cc-desktop-failed", role: "alert" },
          ko ? "입력 내용을 표시하지 못했습니다 — 안전을 위해 허용할 수 없습니다. 거부하세요." : "Could not show what would be sent, so this cannot be allowed. Deny it.");
        var anchor = card.querySelector(".permission-actions");
        if (anchor) card.insertBefore(msg, anchor); else card.appendChild(msg);
      }
      var deny = card.querySelector(".deny");
      if (deny) { try { deny.focus(); } catch (_f) {} }
    }
    // 이 요청의 공용 카드 — 표식이 있으면 그것, 없으면 표식 없는 카드 중 **사유 문구가 같은** 것(여러 카드가 동시에 있어도 섞이지 않게).
    function findCard() {
      var stamped = document.querySelector('.permission-output[data-cc-rid="' + escRid + '"]');
      if (stamped) return stamped;
      var unstamped = document.querySelectorAll(".permission-output:not([data-cc-rid]):not([data-request-id])");
      var reason = String((request && request.reason) || "");
      for (var i = unstamped.length - 1; i >= 0; i--) {
        if (!reason) return unstamped[i];
        var r = unstamped[i].querySelector(".permission-reason");
        if (r && r.textContent === reason) return unstamped[i];
      }
      return null;
    }
    function stopWatching() {
      finished = true;
      if (observer) { try { observer.disconnect(); } catch (_o) {} observer = null; }
      if (giveUpTimer) { clearTimeout(giveUpTimer); giveUpTimer = null; }
    }
    function giveUp() {
      if (finished) return;
      stopWatching();
      post({ type: "permissionDecision", requestId: rid, decision: "deny",
        note: ko ? "승인 카드를 표시하지 못해 거부했습니다." : "The approval card could not be shown, so it was denied." });
    }
    function attach() {
      if (finished) return;
      var card = findCard();
      if (!card) return;
      stopWatching();
      card.setAttribute("data-cc-rid", rid);
      if (card.querySelector(".cc-desktop-card")) return;
      // 보강이 끝나기 전에는 허용을 누를 수 없다. 끝까지 잘 되면 아래에서 0.4초 뒤 풀린다.
      var onceEarly = card.querySelector(".allow-once");
      if (onceEarly) onceEarly.disabled = true;
      try {
        build(card);
      } catch (_e) {
        failClosed(card, card.querySelector(".allow-once"), card.querySelector(".permission-detail"));
      }
    }
    function start() {
      attach();
      if (finished) return;
      if (typeof MutationObserver === "function" && document.body) {
        observer = new MutationObserver(attach);
        observer.observe(document.body, { childList: true, subtree: true });
      } else {
        // 관찰할 수 없는 화면이면 50 ms 간격으로 상한까지 다시 본다.
        var poll = setInterval(function () { if (finished) { clearInterval(poll); } else { attach(); } }, 50);
      }
      giveUpTimer = setTimeout(giveUp, GIVE_UP_MS);
    }
    function build(card) {
      card.classList.add("cc-desktop-permission");
      card.setAttribute("role", "group");
      card.setAttribute("aria-label", ko ? "데스크톱 입력 승인" : "Approve desktop input");
      var dump = card.querySelector(".permission-detail");
      if (dump) dump.style.display = "none";
      Array.prototype.forEach.call(card.querySelectorAll(".allow-run, .allow-always, .permission-scope"), function (n) { n.remove(); });

      var box = desktopPlanBox(desk);
      var note = card.querySelector(".permission-note");
      if (note) card.insertBefore(box, note); else card.appendChild(box);

      var once = card.querySelector(".allow-once");
      var deny = card.querySelector(".deny");
      if (once) {
        once.textContent = ko ? "이 입력 허용" : "Allow this input";
        once.setAttribute("aria-label", (ko ? "이 입력만 허용 — 다음 입력은 다시 묻습니다" : "Allow only this input — the next one asks again"));
        // 카드가 뜨자마자 눌리는 것을 막는다 (400ms).
        once.disabled = true;
        setTimeout(function () {
          if (card.classList.contains("paused") && !once.getAttribute("data-cc-locked")) once.disabled = false;
        }, 400);
      }
      if (deny) {
        deny.setAttribute("aria-label", ko ? "거부 — 아무것도 보내지 않습니다" : "Deny — nothing is sent");
        try { deny.focus(); } catch (_f) {}
      }
      // Esc 는 거부다.
      card.addEventListener("keydown", function (ev) {
        if (ev.key === "Escape" && deny && !deny.disabled) {
          ev.preventDefault();
          deny.click();
        }
      });
    }
    start();
  }

  // critical/외부 경로 승인 카드에서도 "이번 실행만 허용" (force-all) 버튼을 보장한다.
  // 참고: 공용 webview/main.js 는 `.permission-output` 에 `data-request-id` 를 붙이지 않으므로
  // `data-cc-rid` 로 최근 미표식 카드를 식별하고 DOM 비동기 렌더를 고려해 재시도한다.
  function ensurePermissionAllowForRunButton(request) {
    var rid = String((request && request.requestId) || "");
    if (!rid) return;
    // plan_skydive: 데스크톱 입력 카드는 "이번 실행만 허용"을 절대 만들지 않는다 — 묶음마다 새로 묻는다.
    if (request && request.desktop) {
      enhanceDesktopPermissionCard(request);
      return;
    }
    if (request && request.runScoped) {
      relabelRunScopedCard(rid);
      return;
    }
    var escRid = rid.replace(/"/g, '\\"');
    var attempts = 0;

    function attach() {
      var card = document.querySelector(
        '.permission-output[data-request-id="' + escRid + '"], .permission-output[data-cc-rid="' + escRid + '"]'
      );
      if (!card) {
        var unstamped = document.querySelectorAll(".permission-output:not([data-cc-rid]):not([data-request-id])");
        if (unstamped.length > 0) {
          card = unstamped[unstamped.length - 1];
        }
      }
      if (!card) {
        attempts += 1;
        if (attempts < 4) {
          setTimeout(attach, attempts === 1 ? 0 : 40);
        }
        return;
      }
      card.setAttribute("data-cc-rid", rid);
      if (card.querySelector(".allow-run")) return;
      var actions = card.querySelector(".permission-actions");
      if (!actions) return;
      var labelText = String(request.allowForRunLabel || (ko ? "이번 실행 동안 모두 허용" : "Allow everything for this run"));
      var allowRunBtn = el("button", { type: "button", class: "permission-button allow-run" }, labelText);
      var allowOnceBtn = actions.querySelector(".allow-once");
      if (allowOnceBtn && allowOnceBtn.nextSibling) {
        actions.insertBefore(allowRunBtn, allowOnceBtn.nextSibling);
      } else {
        actions.appendChild(allowRunBtn);
      }
      allowRunBtn.addEventListener("click", function () {
        Array.prototype.forEach.call(card.querySelectorAll("button"), function (b) { b.disabled = true; });
        var stEl = card.querySelector(".permission-status");
        if (stEl) {
          stEl.textContent = (ko ? "" : "Output: ") + (ko ? "선택 내용을 보냈습니다. 멈춘 작업이 이어지길 기다리는 중입니다." : "Selection sent. Waiting for the paused task to resume.");
        }
        var noteEl = card.querySelector(".permission-note");
        post({
          type: "permissionDecision",
          requestId: rid,
          decision: "allowForRun",
          note: noteEl ? noteEl.value : ""
        });
      });
    }

    attach();
  }

  // ── 대기 중인 명령어 인라인 제어 & 대기열 바 (취소 · 바로 실행) ────────────────
  function enhanceQueuedBubbles() {
    var chat = document.getElementById("chat");
    if (!chat) return;
    var bubbles = chat.querySelectorAll(".msg-user.msg-queued");
    bubbles.forEach(function (bubble) {
      var tag = bubble.querySelector(".msg-queued-tag");
      if (!tag || tag.querySelector(".connect-pq-inline-actions")) return;
      var pid = bubble._promptId;
      if (!pid) return;
      var actions = el("span", { class: "connect-pq-inline-actions" });
      var runBtn = el("button", {
        type: "button",
        class: "connect-pq-btn is-run",
        title: ko ? "현재 작업을 중단하고 이 명령을 바로 실행합니다" : "Interrupt current run and execute now"
      }, ko ? "▶ 바로 실행" : "▶ Run now");
      runBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        state.dropStreamAfterStop = false;
        post({ type: "desktop:runQueuedNow", promptId: pid });
      });
      var cancelBtn = el("button", {
        type: "button",
        class: "connect-pq-btn is-cancel",
        title: ko ? "대기 중인 이 명령을 취소합니다" : "Cancel this queued command"
      }, ko ? "✕ 취소" : "✕ Cancel");
      cancelBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        post({ type: "desktop:cancelQueuedPrompt", promptId: pid, restoreToInput: false });
      });
      actions.appendChild(runBtn);
      actions.appendChild(cancelBtn);
      tag.appendChild(actions);
    });
  }

  function renderPendingQueueBar() {
    var composer = document.querySelector(".composer");
    if (!composer || !composer.parentNode) return;
    var bar = document.getElementById("connectPendingQueueBar");
    if (!bar) {
      bar = el("div", { id: "connectPendingQueueBar", class: "connect-pq-bar" });
      composer.parentNode.insertBefore(bar, composer);
    }
    var items = state.pendingQueue || [];
    // 위로 올려 읽는 중이면 끌어내리지 않는다 — 바가 자리를 차지하기 전에 잰다.
    var chat = document.getElementById("chat");
    var atBottom = Boolean(chat) && chat.scrollHeight - chat.scrollTop - chat.clientHeight < 40;
    if (!items.length) {
      bar.classList.remove("is-show");
      bar.innerHTML = "";
      return;
    }
    bar.classList.add("is-show");
    bar.innerHTML = "";

    var head = el("div", { class: "connect-pq-bar-head" });
    head.appendChild(el("span", {}, ko ? ("⏳ 대기 중인 명령 " + items.length + "개") : ("⏳ Queued commands (" + items.length + ")")));
    var clearAllBtn = el("button", {
      type: "button",
      class: "connect-pq-btn is-cancel",
      title: ko ? "대기 중인 명령을 모두 취소합니다" : "Cancel all queued commands"
    }, ko ? "전체 취소" : "Cancel all");
    clearAllBtn.addEventListener("click", function () {
      post({ type: "desktop:cancelQueuedPrompt", all: true, restoreToInput: false });
    });
    head.appendChild(clearAllBtn);
    bar.appendChild(head);

    items.forEach(function (item, idx) {
      var row = el("div", { class: "connect-pq-row" });
      row.appendChild(el("span", { class: "connect-pq-idx" }, "#" + (idx + 1)));
      row.appendChild(el("span", { class: "connect-pq-text", title: item.text || "" }, item.text || ""));
      var runBtn = el("button", {
        type: "button",
        class: "connect-pq-btn is-run",
        title: ko ? "현재 작업을 중단하고 이 명령을 바로 실행" : "Run now"
      }, ko ? "▶ 바로 실행" : "▶ Run now");
      runBtn.addEventListener("click", function () {
        state.dropStreamAfterStop = false;
        post({ type: "desktop:runQueuedNow", promptId: item.id });
      });
      var cancelBtn = el("button", {
        type: "button",
        class: "connect-pq-btn is-cancel",
        title: ko ? "대기 중인 이 명령 취소" : "Cancel"
      }, ko ? "✕ 취소" : "✕ Cancel");
      cancelBtn.addEventListener("click", function () {
        post({ type: "desktop:cancelQueuedPrompt", promptId: item.id, restoreToInput: false });
      });
      row.appendChild(runBtn);
      row.appendChild(cancelBtn);
      bar.appendChild(row);
    });
    enhanceQueuedBubbles();
    if (atBottom) requestAnimationFrame(function () {
      chat.scrollTop = chat.scrollHeight;
    });
  }

  function removeQueuedBubblesFromDom(payload) {
    payload = payload || {};
    var ids = Array.isArray(payload.promptIds) ? payload.promptIds : [];
    var chat = document.getElementById("chat");
    if (chat && ids.length) {
      var bubbles = chat.querySelectorAll(".msg-user");
      bubbles.forEach(function (bubble) {
        if (bubble._promptId && ids.indexOf(bubble._promptId) >= 0) {
          var next = bubble.nextElementSibling;
          if (next && next._ownerBubble === bubble) {
            var seq = next.querySelector(".output-sequence");
            if (!seq || seq.childElementCount === 0) next.remove();
          }
          bubble.remove();
        }
      });
    }
    if (payload.restoreText) {
      var inp = document.getElementById("input");
      if (inp) {
        inp.value = inp.value.trim() ? (payload.restoreText + "\n\n" + inp.value) : payload.restoreText;
        inp.dispatchEvent(new Event("input", { bubbles: true }));
      }
    }
  }

  // ── Esc: 도구 메뉴와 터미널 서랍 ──────────────────────────────────────────────
  document.addEventListener("keydown", function (ev) {
    if (ev.key !== "Escape" || ev.defaultPrevented) return;
    var menu = document.getElementById("connectEnhMoreMenu");
    if (menu && menu.classList.contains("is-open")) {
      ev.preventDefault();
      menu.classList.remove("is-open");
      return;
    }
    if (!termDrawer || !termDrawer.classList.contains("is-open")) return;
    // 다른 창이 위에 있거나 다른 입력에 있을 때의 Esc 는 그쪽 것이다.
    if (document.querySelector(".session-modal, .connect-cmd-backdrop")) return;
    if (ev.target !== document.body && !termDrawer.contains(ev.target)) return;
    ev.preventDefault();
    termDrawer.classList.remove("is-open");
  });

  // ── 바깥 링크 — 화면은 이동하지 않고 호스트가 확인한 뒤 기본 브라우저로 연다 ──
  function interceptLink(ev) {
    var a = ev.target && ev.target.closest ? ev.target.closest("a[href]") : null;
    if (!a || a.hasAttribute("download") || !/^https?:$/.test(a.protocol) || a.origin === location.origin) return;
    ev.preventDefault();
    if (ev.type === "click") post({ type: "desktop:openLink", url: a.href });
  }
  // 가운데 버튼과 끌기는 이동만 막는다.
  ["click", "auxclick", "dragstart"].forEach(function (kind) {
    document.addEventListener(kind, interceptLink, true);
  });

  // ── 보내지 않은 입력 초안 — 호스트가 작업 폴더별 파일로 보관한다 ───────────────
  var draft = { workspace: "", saved: "", timer: null };
  function saveDraft() {
    var inp = document.getElementById("input");
    if (!draft.workspace || !inp) return;
    var text = inp.value.trim() ? inp.value : "";
    if (text === draft.saved) return;
    draft.saved = text;
    post({ type: "desktop:draft", workspace: draft.workspace, text: text });
  }
  function useDraft(payload) {
    var inp = document.getElementById("input");
    if (!inp || !payload || !payload.workspace) return;
    var switched = Boolean(draft.workspace) && draft.workspace !== payload.workspace;
    // 폴더를 옮기면 입력칸을 새 폴더의 초안으로 바꾼다. 앞 폴더의 글은 입력 때와 0.5초 주기 저장으로 이미 적혔다.
    // (Y-07) 호스트는 이미 새 폴더로 바뀐 상태라, 여기서 앞 폴더 이름으로 다시 보내도 호스트가 버린다 — 보내지 않는다.
    draft.workspace = payload.workspace;
    draft.saved = payload.text || "";
    // 처음 열 때는 이미 치고 있던 글을 덮지 않는다.
    var replace = switched ? inp.value !== draft.saved : Boolean(draft.saved) && !inp.value.trim();
    if (replace) {
      inp.value = draft.saved;
      inp.dispatchEvent(new Event("input", { bubbles: true }));
    }
    saveDraft();
  }
  // 치는 동안에는 0.25초에 한 번.
  document.addEventListener("input", function (ev) {
    if (!ev.target || ev.target.id !== "input" || draft.timer) return;
    saveDraft();
    draft.timer = setTimeout(function () { draft.timer = null; saveDraft(); }, 250);
  }, true);
  // 보내기는 입력칸을 이벤트 없이 비운다.
  document.addEventListener("click", function (ev) {
    if (ev.target && ev.target.closest && ev.target.closest("#sendButton")) setTimeout(saveDraft, 0);
  }, true);
  document.addEventListener("keydown", function (ev) {
    if (ev.target && ev.target.id === "input" && ev.key === "Enter") setTimeout(saveDraft, 0);
  }, true);
  setInterval(saveDraft, 500);

  // ── DOM 감시 & 부트스트랩 ────────────────────────────────────────────────────
  function bootstrap() {
    ensureEnhancementStyle();
    ensureToolbarWidgets();
    if (state.mcpLive) updateMcpBadge();
    ensureExplorerEnhancements();
    bindInputAutocomplete();
    renderOnboardingBanner();
    syncEmptyModelPlaceholder();
    enhanceRegenButtons();
    renderPromptLibraryBar();
    renderPendingQueueBar();
    enhanceQueuedBubbles();
    hideUsageCheckCards();
    wrapOnMessageOnce();
  }

  var bodyObserver = null;
  function startObservers() {
    if (bodyObserver || !document.body) return;
    bodyObserver = new MutationObserver(function (mutations) {
      wrapOnMessageOnce();
      ensureToolbarWidgets();
      ensureExplorerEnhancements();
      bindInputAutocomplete();
      syncEmptyModelPlaceholder();
      enhanceRegenButtons();
      enhanceQueuedBubbles();
      hideUsageCheckCards();
      for (var i = 0; i < mutations.length; i++) {
        var added = mutations[i].addedNodes;
        for (var j = 0; j < added.length; j++) {
          var node = added[j];
          if (node && node.nodeType === 1) {
            if (node.classList && node.classList.contains("session-modal")) {
              enhanceSessionModal(node);
            } else if (node.querySelector) {
              var sm = node.querySelector(".session-modal");
              if (sm) enhanceSessionModal(sm);
            }
          }
        }
      }
    });
    bodyObserver.observe(document.body, { childList: true, subtree: true });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", function () { bootstrap(); startObservers(); });
  } else {
    bootstrap();
    startObservers();
  }
  setTimeout(function () { bootstrap(); startObservers(); }, 350);

  // ── 외부 공개 API (Rust → WebView eval_call) ────────────────────────────────
  window.__connectDesktopEnhancements = {
    // 화면 제어 중 접힌 띠(P4-7) — 창 크기는 호스트가 바꾼다.
    setCompact: function (on) {
      var strip = document.getElementById("connectEnhCompactStrip");
      if (!on) {
        if (strip && strip.parentNode) strip.parentNode.removeChild(strip);
        return;
      }
      if (strip) return;
      strip = el("div", { id: "connectEnhCompactStrip", class: "connect-enh-compact", role: "status" });
      strip.appendChild(el("span", {}, ko ? "화면 제어 중 · Esc 두 번 비상 정지" : "Controlling the screen · Esc twice to stop"));
      var stop = el("button", { type: "button" }, ko ? "중지" : "Stop");
      stop.addEventListener("click", function () {
        var button = document.getElementById("stopButton");
        if (button) button.click();
      });
      strip.appendChild(stop);
      document.body.appendChild(strip);
    },
    setSlashCommands: function (cmds) {
      // BUG-005: SlashCommandRegistry::quickpicks() 는 { commands: [...] } 객체를 반환하므로 배열과 객체 둘 다 수용한다.
      if (Array.isArray(cmds)) {
        state.slashCommands = cmds;
      } else if (cmds && Array.isArray(cmds.commands)) {
        state.slashCommands = cmds.commands;
      } else {
        state.slashCommands = [];
      }
    },
    applyUiState: function (ui) {
      ui = ui || {};
      if (ui.theme) applyTheme(ui.theme, false);
      if (ui.floatBounds && I.setFloatBounds) I.setFloatBounds(ui.floatBounds);
      var dom = I.getExplorerDom ? I.getExplorerDom() : null;
      // 좁은 화면(IDE 사이드바)에서는 저장된 "펼침" 을 복원하지 않는다 — 탐색기가 대화를 가린다.
      var narrow = Boolean(window.matchMedia && window.matchMedia("(max-width: 640px)").matches);
      if (dom && dom.aside && typeof ui.sidebarCollapsed === "boolean" && !(narrow && !ui.sidebarCollapsed)) {
        dom.aside.classList.toggle("is-collapsed", ui.sidebarCollapsed);
        var btn = dom.aside.querySelector(".connect-dt-exp-head .connect-dt-exp-iconbtn");
        if (btn) btn.textContent = ui.sidebarCollapsed ? "📁" : "◀";
      }
    },
    updateConnectionStatus: function (info) {
      state.connection = Object.assign({}, state.connection, info || {});
      ensureToolbarWidgets();
      renderConnectionChip();
      renderOnboardingBanner();
      syncEmptyModelPlaceholder();
    },
    restoreInterruptedDraft: function (payload) {
      payload = payload || {};
      var text = typeof payload.text === "string" ? payload.text : "";
      if (!text.trim()) return;
      var inp = document.getElementById("input");
      if (inp) {
        inp.value = inp.value.trim() ? (text + "\n\n" + inp.value) : text;
        inp.dispatchEvent(new Event("input", { bubbles: true }));
        try { inp.focus(); } catch (_f) {}
      }
      var msgText = typeof payload.notice === "string" && payload.notice.trim()
        ? payload.notice.trim()
        : (ko ? "이전 실행이 중단되어 미완료 입력을 입력창에 복원했습니다." : "Restored interrupted prompt draft.");
      var old = document.getElementById("connectDraftRestoreBanner");
      if (old) old.remove();
      var composer = document.querySelector(".composer");
      var host = composer && composer.parentElement ? composer.parentElement : document.querySelector("main.main");
      if (host) {
        var b = el("div", {
          id: "connectDraftRestoreBanner",
          class: "connect-enh-draft-banner",
          role: "status"
        });
        b.appendChild(el("span", {}, "↺ " + msgText));
        var closeBtn = el("button", {
          type: "button",
          class: "connect-onboard-close",
          "aria-label": ko ? "복원 안내 닫기" : "Dismiss restored draft notice"
        }, "✕");
        closeBtn.addEventListener("click", function () { b.remove(); });
        b.appendChild(closeBtn);
        if (composer && composer.parentElement === host) {
          host.insertBefore(b, composer);
        } else {
          host.appendChild(b);
        }
      }
    },
    updateUndoStatus: function (status) {
      state.undoStatus = status || { undoCount: 0, redoCount: 0, checkpoints: [] };
      ensureToolbarWidgets();
      renderUndoToolbar();
    },
    onUndoBlocked: function (info) {
      info = info || {};
      var banner = document.getElementById("connectUndoConflictBanner");
      if (banner) {
        renderUndoConflictBanner(banner, info);
        return;
      }
      state.pendingUndoBlocked = info;
      post({ type: "desktop:getUndoDiff", checkpointId: info.checkpointId || "" });
    },
    onMcpSaveError: function (res) {
      if (typeof state.mcpFormErrFn === "function" && res && res.error) {
        state.mcpFormErrFn(res.error);
      }
    },
    openDiffModal: openDiffModal,
    openTrustRules: openTrustRulesModal,
    openMcpDashboard: openMcpDashboard,
    onMcpTestResult: function (res) {
      var entry = res && state.mcpTestCbs[res.name];
      if (!entry) return;
      if (typeof entry === "function") {
        entry(res);
        return;
      }
      if (res.reqId != null && entry.reqId !== res.reqId) return;
      if (typeof entry.cb === "function") entry.cb(res);
    },
    onMcpStatus: onMcpStatus,
    openSecondBrainBrowser: openSecondBrainBrowser,
    onBrainNoteRead: function (res) { if (typeof state.brainReadCb === "function") state.brainReadCb(res); },
    onBrainNotesList: function (res) {
      var saved = res && res.reqId != null && state.brainSaveCbs[res.reqId];
      if (saved) {
        delete state.brainSaveCbs[res.reqId];
        saved(res);
      } else if (typeof state.brainListCb === "function") {
        state.brainListCb(res);
      }
    },
    // RD5-4: 볼트 경로 저장 실패 — 노트 브라우저의 상태 줄로 보낸다.
    onSecondBrainPathError: function (res) {
      var err = (res && res.error) || "";
      if (typeof state.brainPathErrCb === "function") state.brainPathErrCb(err);
    },
    openRunHistory: openRunHistoryModal,
    setPromptLibrary: function (report) {
      state.promptLibrary = (report && Array.isArray(report.items)) ? report.items : [];
      renderPromptLibraryBar();
      if (typeof state.promptLibraryResync === "function") state.promptLibraryResync();
    },
    onSearchWorkspaceResults: function (res) { if (typeof state.searchWorkspaceCb === "function") state.searchWorkspaceCb(res); },
    onSessionSearchResults: function (res) { if (typeof state.sessionSearchCb === "function") state.sessionSearchCb(res); },
    onTerminalResult: onTerminalResult,
    openEntryContextMenu: openEntryContextMenu,
    showMultiTabFileEditor: showMultiTabFileEditor,
    onFileSaved: onFileSaved,
    onExplorerOpResult: onExplorerOpResult,
    onEntryRenamed: onEntryRenamed,
    onEntryDeleted: onEntryDeleted,
    closeEditor: closeEditor,
    useDraft: useDraft,
    onWorkspaceTreeUpdated: function (report) {
      ensureExplorerEnhancements();
      var brEl = document.getElementById("connectEnhGitBranch");
      if (brEl) {
        if (report && report.gitBranch) {
          brEl.textContent = "🌿 " + report.gitBranch;
          brEl.style.display = "inline-flex";
        } else {
          brEl.style.display = "none";
        }
      }
    },
    notifyExternalFileChange: function (changes) {
      if (!Array.isArray(changes) || !changes.length || !mtTabs.length) return;
      var changed = false;
      mtTabs.forEach(function (t) {
        changes.forEach(function (c) {
          if (!c || c.path !== t.relPath) return;
          // 탭이 이미 담고 있는 판(방금 저장했거나 방금 읽은 것)이면 외부 변경이 아니다.
          t.deleted = Boolean(c.deleted);
          t.externalChanged = t.deleted || !(c.mtimeMs === t.mtimeMs && c.size === t.size);
          changed = true;
        });
      });
      if (changed && mtUi) mtUi.render();
    },
    onPendingQueueUpdated: function (items) {
      state.pendingQueue = Array.isArray(items) ? items : [];
      renderPendingQueueBar();
      if (state.isRunning) setRunningIndicator(true);
    },
    setRunningIndicator: setRunningIndicator,
    removeQueuedBubbles: removeQueuedBubblesFromDom,
    closeLeftCards: closeLeftCards,
    resetStopDrop: function () {
      state.dropStreamAfterStop = false;
    },
    onConfigCorrupt: function (info) {
      state.corruptConfig = info || null;
      renderCorruptConfigBanner();
      renderOnboardingBanner();
    },
    applyLanguage: applyEnhancementLanguage
  };
})();
