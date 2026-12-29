// Connect Code — 에이전트 관리 모드 (Single-Window 3-Pane Modal UI).
// Desktop WebView2 · VS Code · VS 2022 공용 구조(호스트 브리지 자동 감지).
// 버튼 클릭 시 모달 설정 창으로만 열리므로 기존 채팅 UI · 하네스 46/46 에 영향을 주지 않는다.
(function () {
  "use strict";
  if (window.__connectAgentManagerUi) return;

  function toKo(locale) {
    return /^ko/i.test(String(locale || ""));
  }
  // 호스트가 고정한 로캘(`window.__connectLocale`, 설정 `language`)이 우선이고, 없으면(auto) OS 로캘을 따른다.
  function detectKo() {
    if (window.__connectLocale) return toKo(window.__connectLocale);
    return toKo(navigator.language || "ko");
  }
  var ko = detectKo();

  // 화면 언어가 바뀌면(설정 `language` 변경 → `i18n:update`) 열려 있는 창과 툴바 라벨을 즉시 새 언어로 다시 그린다.
  function relabel() {
    var title = ko ? "에이전트 · MCP · A2A 관리 (멀티에이전트 · 개별 서버 · Skills · MCP · A2A)" : "Agent · MCP · A2A Manager";
    var bd = document.getElementById("connectAgentManagerModal");
    if (bd) bd.setAttribute("aria-label", ko ? "에이전트 · MCP · A2A 관리" : "Agent · MCP · A2A Manager");
    ["connectEnhAgentsBtn", "agentManagerButton"].forEach(function (id) {
      var b = document.getElementById(id);
      if (b) { b.title = title; b.setAttribute("aria-label", title); }
    });
    var chip = document.getElementById("ccAmLiveChip");
    if (chip) chip.title = ko ? "실행 중인 멀티에이전트 상태 보기" : "View active multi-agent status";
  }

  function applyLanguage(locale) {
    if (!locale) return; // 로캘을 안 실은 메시지는 무시 — 추정값을 덮어쓰지 않는다.
    window.__connectLocale = locale;
    var next = toKo(locale);
    var changed = next !== ko;
    ko = next;
    relabel();
    if (changed) {
      if (state.open) render();
      else {
        var bd = document.getElementById("connectAgentManagerModal");
        if (bd) bd.innerHTML = "";
      }
    }
  }

  function postHost(msg) {
    if (window.__connectDesktopInternal && typeof window.__connectDesktopInternal.post === "function") {
      window.__connectDesktopInternal.post(msg);
      return;
    }
    if (window.__connectVscodeApi && typeof window.__connectVscodeApi.postMessage === "function") {
      window.__connectVscodeApi.postMessage(msg);
      return;
    }
    if (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === "function") {
      window.chrome.webview.postMessage(msg);
      return;
    }
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(msg));
    }
  }

  function esc(str) {
    return String(str == null ? "" : str)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function deepClone(obj) {
    return JSON.parse(JSON.stringify(obj));
  }

  var state = {
    open: false,
    loading: false,
    dirty: false,
    configPath: "",
    config: null,
    availableSkills: [],
    appServer: null,
    profiles: [],
    availableMcpServers: [],
    builtins: [],        // 기본 하위 에이전트 정의 — 지운 것을 되살릴 때 쓴다
    invalid: {},         // 범위를 벗어나게 친 숫자 칸 — 탭이나 에이전트를 옮겨도 남고, 고치기 전에는 저장하지 않는다
    lateLoad: null,      // 칸에 초점이 있을 때 온 설정 응답 — 칸을 벗어난 뒤에 반영한다
    loadWarning: null,
    localA2aServer: null,
    agentCards: {},
    recentA2aTasks: [],
    a2aDiscover: {},
    a2aVerify: {},
    runs: [],            // 하위 에이전트 실행 (최근 것이 앞)
    selectedRunId: "",
    runsOpen: false,     // 편집 칸을 가리지 않게 한 줄로 두고, 누르면 펼친다. 고른 것은 앱을 끌 때까지 남는다
    selectedId: "main_agent",
    activeTab: "server", // server | skills | mcp | a2a | prompt
    mobilePane: "list",  // list | map | inspector
    nodeStatus: {},      // agentId -> { status, latencyMs, stage, message }
    connTest: {},        // agentId -> { testing, ok, status, latencyMs, models, message }
    modelsCache: {},     // agentId -> [modelId, ...]
    skillFilter: "",
    keyDrafts: {},       // agentId -> 아직 저장하지 않은 API 키 (메모리에만, 다시 그려도 남게)
    toast: null,
    dragSkillIdx: -1,
    focusSel: false,      // 키보드 이동 뒤 다시 그린 목록에서 선택 카드에 포커스를 돌려준다
    pendingDraft: null,
    reqSeq: 0,
    saving: null,         // 저장을 보낸 순간의 설정(JSON 글) — 응답 전에는 다시 저장하지 않는다
    latestConnSeq: {},
    listOnlySeq: {},     // agentId -> 시험하는 동안 모델 이름만 고친 연결 시험 번호. 그 답에서는 모델 목록만 받는다
    latestDiscoverSeq: {},
    latestVerifySeq: {}
  };

  // 파일에 `server` 가 없거나 칸이 빠진 에이전트에 엔진이 쓰는 값(AgentServerConfig::default) — 시험이 엔진과 견준다.
  var ENGINE_SERVER = {
    "provider_type": "openai_compatible", "base_url": "http://127.0.0.1:11434/v1", "api_key_ref": "", "model_id": "",
    "temperature": 0.2, "top_p": 1.0, "top_k": 0, "max_tokens": 4096, "context_window": 32768, "timeout_sec": 60,
    "inherit_main": false, "profile": "", "image_size": "",
    "launch": { "enabled": false, "program": "", "args": "", "env": "", "idle_sec": 60, "startup_timeout_sec": 180 }
  };

  function ensureConfigShape(cfg) {
    if (!cfg || typeof cfg !== "object") return cfg;
    cfg.a2a = Object.assign({
      enabled: true,
      verify_cards_before_dispatch: false,
      local_server_enabled: false,
      local_server_port: 18790,
      record_task_log: true,
      require_token: true
    }, cfg.a2a || {});
    if (cfg.main_agent) {
      // 메인은 주소가 비어 있어야 앱 서버를 따른다.
      if (!cfg.main_agent.server) cfg.main_agent.server = Object.assign({}, ENGINE_SERVER, { base_url: "" });
      cfg.main_agent.role = cfg.main_agent.role || "";
      cfg.main_agent.description = cfg.main_agent.description || "";
      if (!Array.isArray(cfg.main_agent.skills)) cfg.main_agent.skills = [];
      if (!Array.isArray(cfg.main_agent.mcp_bindings)) cfg.main_agent.mcp_bindings = [];
      cfg.main_agent.a2a = Object.assign({
        enabled: true,
        transport: "a2a_local",
        endpoint_url: "",
        protocol_binding: "JSONRPC",
        agent_card_url: "",
        auth_ref: "",
        verify_card_on_call: false
      }, cfg.main_agent.a2a || {});
    }
    if (!Array.isArray(cfg.sub_agents)) cfg.sub_agents = [];
    cfg.sub_agents.forEach(function (sub) {
      sub.role = sub.role || "";
      if (!sub.server || typeof sub.server !== "object") sub.server = {};
      Object.keys(ENGINE_SERVER).forEach(function (k) { if (sub.server[k] == null) sub.server[k] = ENGINE_SERVER[k]; });
      sub.server.inherit_main = sub.server.inherit_main === true;
      sub.server.launch = Object.assign({}, ENGINE_SERVER.launch, sub.server.launch);
      if (!Array.isArray(sub.skills)) sub.skills = [];
      if (!Array.isArray(sub.mcp_bindings)) sub.mcp_bindings = [];
      sub.a2a = Object.assign({
        enabled: true,
        transport: "a2a_local",
        endpoint_url: "",
        protocol_binding: "JSONRPC",
        agent_card_url: "",
        auth_ref: "",
        verify_card_on_call: false
      }, sub.a2a || {});
    });
    return cfg;
  }

  function ensureStyle() {
    if (document.getElementById("connectAgentManagerStyle") || !document.head) return;
    var s = document.createElement("style");
    s.id = "connectAgentManagerStyle";
    s.textContent =
      ".cc-am-backdrop{position:fixed;inset:0;z-index:12500;background:rgba(4,8,15,.68);backdrop-filter:blur(4px);display:none;align-items:center;justify-content:center;padding:14px;box-sizing:border-box}" +
      ".cc-am-backdrop.is-open{display:flex}" +
      ".cc-am-win{width:min(1260px,96vw);height:min(840px,92vh);display:flex;flex-direction:column;border-radius:12px;border:1px solid var(--line,#2a3240);background:var(--panel,#141922);color:var(--text,#e6edf3);box-shadow:0 24px 64px rgba(0,0,0,.6);overflow:hidden;font-family:inherit;font-size:12.5px}" +
      "body.vscode-light .cc-am-win{background:var(--panel,#ffffff);color:var(--text,#1e293b);box-shadow:0 20px 52px rgba(15,23,42,.25)}" +
      /* 색 글은 밝은 바탕에서 4.5:1 이 되는 색으로 바꾼다 — 아래 규칙은 var(--cc-…, 어두운 색) 를 쓴다 (49차 BUG-107). */
      "body.vscode-light .cc-am-win{--cc-warn:#7c4f00;--cc-info:#1e40af;--cc-note:#1e40af;--cc-ok:#04603f;--cc-err:#a50011;--cc-teal:#0b5d56;--cc-off:#374151}" +
      ".cc-am-ask{width:min(480px,94vw);height:auto;padding:16px;gap:12px;line-height:1.55}" +
      ".cc-am-ask ul{margin:0;padding-left:18px;display:flex;flex-direction:column;gap:6px}" +
      /* Header */
      ".cc-am-head{display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:8px;padding:10px 14px;background:var(--panel-2,#1b2230);border-bottom:1px solid var(--line,#2a3240);flex:0 0 auto}" +
      ".cc-am-title-wrap{display:flex;align-items:center;gap:10px;flex-wrap:wrap}" +
      ".cc-am-title{font-size:14px;font-weight:700;display:flex;align-items:center;gap:6px}" +
      ".cc-am-toggle{display:inline-flex;align-items:center;gap:6px;padding:3px 9px;border-radius:14px;border:1px solid var(--line,#2a3240);background:rgba(128,128,128,.08);cursor:pointer;font-size:11.5px;font-weight:600;user-select:none}" +
      ".cc-am-toggle.is-on{border-color:#10b981;background:rgba(16,185,129,.16);color:var(--cc-ok,#34d399)}" +
      ".cc-am-actions{display:flex;align-items:center;gap:6px;flex-wrap:wrap}" +
      ".cc-am-btn{display:inline-flex;align-items:center;gap:5px;padding:5px 10px;border-radius:6px;border:1px solid var(--line,#2a3240);background:var(--panel,#141922);color:var(--text,#e6edf3);font:inherit;font-size:12px;font-weight:600;cursor:pointer}" +
      ".cc-am-btn:hover{border-color:var(--accent,#28b6a6)}" +
      ".cc-am-btn.is-primary{background:var(--accent,#28b6a6);border-color:var(--accent,#28b6a6);color:#041a18}" +
      ".cc-am-btn.is-primary:hover{filter:brightness(1.06)}" +
      ".cc-am-btn.is-danger{color:var(--cc-err,#f87171);border-color:rgba(248,113,113,.45)}" +
      ".cc-am-btn.is-danger:hover{background:rgba(248,113,113,.14)}" +
      ".cc-am-btn:disabled{opacity:.45;cursor:not-allowed}" +
      /* Policy Strip */
      ".cc-am-policy{display:flex;flex-wrap:wrap;align-items:center;gap:12px;padding:7px 14px;background:rgba(128,128,128,.05);border-bottom:1px solid var(--line,#2a3240);font-size:11.5px;flex:0 0 auto}" +
      ".cc-am-policy label{display:inline-flex;align-items:center;gap:5px;color:var(--muted,#94a3b8)}" +
      ".cc-am-policy input[type='number']{width:54px;padding:2px 6px;border-radius:4px;border:1px solid var(--line,#2a3240);background:var(--panel,#141922);color:var(--text,#e6edf3);font:inherit}" +
      ".cc-am-toast{margin-left:auto;padding:2px 9px;border-radius:10px;font-size:11px;font-weight:600}" +
      ".cc-am-toast.is-ok{background:rgba(16,185,129,.18);color:var(--cc-ok,#34d399)}" +
      ".cc-am-toast.is-err{background:rgba(248,113,113,.18);color:var(--cc-err,#fca5a5)}" +
      /* Mobile view tabs (<780px) */
      ".cc-am-mobile-tabs{display:none;gap:4px;padding:6px 10px;background:var(--panel-2,#1b2230);border-bottom:1px solid var(--line,#2a3240);flex:0 0 auto}" +
      ".cc-am-mtab{flex:1;padding:6px;border-radius:6px;border:1px solid var(--line,#2a3240);background:transparent;color:var(--muted,#94a3b8);font:inherit;font-size:12px;font-weight:600;cursor:pointer}" +
      ".cc-am-mtab.is-active{background:rgba(40,182,166,.18);border-color:var(--accent,#28b6a6);color:var(--text,#e6edf3)}" +
      /* 3-Pane Grid */
      ".cc-am-body{flex:1 1 auto;min-height:0;display:grid;grid-template-columns:25% 35% 40%;overflow:hidden}" +
      "@media (max-width:780px){.cc-am-mobile-tabs{display:flex}.cc-am-body{grid-template-columns:1fr}.cc-am-pane{display:none!important}.cc-am-pane.is-mobile-active{display:flex!important}}" +
      ".cc-am-pane{display:flex;flex-direction:column;min-width:0;min-height:0;overflow:hidden}" +
      ".cc-am-left{border-right:1px solid var(--line,#2a3240);background:var(--surface-sunken,#0f141c)}" +
      "body.vscode-light .cc-am-left{background:var(--surface-sunken,#f8fafc)}" +
      ".cc-am-center{border-right:1px solid var(--line,#2a3240);background:var(--panel,#141922);position:relative}" +
      ".cc-am-right{background:var(--panel,#141922)}" +
      ".cc-am-pane-head{padding:8px 12px;font-size:11.5px;font-weight:700;color:var(--muted,#94a3b8);border-bottom:1px solid var(--line,#2a3240);display:flex;align-items:center;justify-content:space-between;flex:0 0 auto}" +
      ".cc-am-scroll{flex:1 1 auto;min-height:0;overflow-y:auto;padding:10px;display:flex;flex-direction:column;gap:8px}" +
      /* 아래에 더 있으면 흐려지는 끝단으로 알린다 — 입력칸이 반토막 난 것처럼 보이지 않게 (BUG-009). */
      ".cc-am-right .cc-am-scroll::after{content:\"\";flex:0 0 28px;position:sticky;bottom:-10px;margin-bottom:-10px;pointer-events:none;background:linear-gradient(transparent,var(--panel,#141922))}" +
      /* Left Pane Cards */
      ".cc-am-card{padding:9px 10px;border-radius:8px;border:1px solid var(--line,#2a3240);background:var(--panel,#141922);cursor:pointer;display:flex;flex-direction:column;gap:4px;transition:border-color .12s,background .12s}" +
      ".cc-am-card:hover{border-color:var(--accent,#28b6a6)}" +
      ".cc-am-card.is-sel{border-color:var(--accent,#28b6a6);background:rgba(40,182,166,.12)}" +
      ".cc-am-card.is-disabled{opacity:.75}body.vscode-light .cc-am-card.is-disabled{opacity:.85}" +
      ".cc-am-card:focus-visible{outline:2px solid #28b6a6;outline-offset:1px}" +
      ".cc-am-card-top{display:flex;align-items:center;justify-content:space-between;gap:6px}" +
      ".cc-am-card-name{font-weight:700;font-size:12.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;display:flex;align-items:center;gap:6px}" +
      ".cc-am-dot{width:8px;height:8px;border-radius:50%;flex:0 0 8px;background:#64748b}" +
      ".cc-am-dot.st-running{background:#38bdf8;box-shadow:0 0 8px #38bdf8}" +
      ".cc-am-dot.st-done,.cc-am-dot.st-ok{background:#10b981}" +
      ".cc-am-dot.st-fallback{background:#f59e0b}" +
      ".cc-am-dot.st-error{background:#ef4444}" +
      ".cc-am-badge{padding:1px 6px;border-radius:10px;font-size:10px;font-weight:700;white-space:nowrap}" +
      ".cc-am-badge.m-main{background:rgba(40,182,166,.2);color:var(--cc-teal,#2dd4bf)}" +
      ".cc-am-badge.m-on{background:rgba(16,185,129,.2);color:var(--cc-ok,#34d399)}" +
      ".cc-am-badge.m-auto{background:rgba(59,130,246,.2);color:var(--cc-info,#7db8fc)}" +
      ".cc-am-badge.m-off{background:rgba(107,114,128,.22);color:var(--cc-off,#b6bdc9)}" +
      ".cc-am-card-meta{font-size:11px;color:var(--muted,#94a3b8);display:flex;align-items:center;justify-content:space-between;gap:6px}" +
      ".cc-am-div{font-size:10.5px;font-weight:700;text-transform:uppercase;letter-spacing:.04em;color:var(--muted,#94a3b8);padding:4px 2px 2px;border-bottom:1px dashed var(--line,#2a3240)}" +
      /* Center Pane Graph */
      ".cc-am-map-wrap{flex:1 1 auto;min-height:0;overflow:auto;display:flex;flex-direction:column;padding:10px;gap:8px}" +
      ".cc-am-svg{width:100%;min-height:280px;flex:1 1 auto;border-radius:8px;border:1px solid var(--line,#2a3240);background:radial-gradient(circle at 50% 18%,rgba(40,182,166,.08),transparent 62%),var(--surface-sunken,#0f141c)}" +
      "body.vscode-light .cc-am-svg{background:radial-gradient(circle at 50% 18%,rgba(40,182,166,.08),transparent 62%),#f8fafc}" +
      ".cc-am-warn{padding:8px 10px;border-radius:8px;border:1px solid rgba(245,158,11,.5);background:rgba(245,158,11,.12);color:var(--cc-warn,#fbbf24);font-size:11.5px;line-height:1.45}" +
      ".cc-am-legend{display:flex;flex-wrap:wrap;gap:10px;font-size:11px;color:var(--muted,#94a3b8);padding:2px 4px}" +
      /* Right Inspector */
      ".cc-am-insp-head{padding:10px 12px;border-bottom:1px solid var(--line,#2a3240);display:flex;flex-direction:column;gap:8px;flex:0 0 auto}" +
      ".cc-am-row{display:flex;align-items:center;gap:8px}" +
      ".cc-am-row > .cc-am-input,.cc-am-row > .cc-am-select{flex:1 1 auto;min-width:0}" +
      ".cc-am-input,.cc-am-select,.cc-am-textarea{width:100%;min-width:0;max-width:100%;box-sizing:border-box;padding:6px 8px;border-radius:6px;border:1px solid var(--line,#2a3240);background:var(--surface-sunken,#0f141c);color:var(--text,#e6edf3);font:inherit;font-size:12px}" +
      "body.vscode-light .cc-am-input,body.vscode-light .cc-am-select,body.vscode-light .cc-am-textarea{background:#ffffff;color:#0f172a}" +
      ".cc-am-textarea{font-family:ui-monospace,Consolas,monospace;min-height:170px;max-height:none;resize:vertical;line-height:1.45}" +
      ".cc-am-desc-ta{min-height:44px;max-height:96px;resize:vertical;line-height:1.4;font-family:inherit}" +
      ".cc-am-seg{display:grid;grid-template-columns:repeat(3,1fr);gap:4px;padding:3px;border-radius:8px;background:var(--surface-sunken,#0f141c);border:1px solid var(--line,#2a3240)}" +
      "body.vscode-light .cc-am-seg{background:#f1f5f9}" +
      ".cc-am-seg-btn{padding:6px 4px;border-radius:6px;border:none;background:transparent;color:var(--muted,#94a3b8);font:inherit;font-size:11.5px;font-weight:700;cursor:pointer}" +
      ".cc-am-seg-btn.is-on{background:rgba(16,185,129,.22);color:var(--cc-ok,#34d399)}" +
      ".cc-am-seg-btn.is-auto{background:rgba(59,130,246,.22);color:var(--cc-info,#7db8fc)}" +
      ".cc-am-seg-btn.is-off{background:rgba(107,114,128,.26);color:var(--text,#e6edf3)}" +
      ".cc-am-tabs{display:flex;gap:4px;padding:6px 12px 0;border-bottom:1px solid var(--line,#2a3240);flex:0 0 auto}" +
      ".cc-am-tab{padding:6px 10px;border:none;border-bottom:2px solid transparent;background:transparent;color:var(--muted,#94a3b8);font:inherit;font-size:12px;font-weight:600;cursor:pointer;white-space:nowrap;flex:0 0 auto}" +
      ".cc-am-tab.is-active{color:var(--accent-fg,#28b6a6);border-bottom-color:var(--accent,#28b6a6)}" +
      ".cc-am-grid2{display:grid;grid-template-columns:1fr 1fr;gap:8px}" +
      ".cc-am-grid2 > *{min-width:0}" +
      ".cc-am-field{display:flex;flex-direction:column;gap:4px;min-width:0}" +
      ".cc-am-field-err{color:var(--cc-err,var(--danger-fg,#ff5c6c));font-size:11px;line-height:1.35}" +
      "input[type=number][aria-invalid]{border-color:var(--danger,#ff5c6c)!important}" +
      ".cc-am-label{font-size:11px;font-weight:600;color:var(--muted,#94a3b8)}" +
      ".cc-am-test-box{padding:8px 10px;border-radius:6px;border:1px solid var(--line,#2a3240);background:var(--surface-sunken,#0f141c);font-size:11.5px;display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap}" +
      "body.vscode-light .cc-am-test-box{background:#f8fafc}" +
      /* Skills DnD & Library */
      ".cc-am-skill-item{display:flex;align-items:center;gap:8px;padding:7px 9px;border-radius:6px;border:1px solid var(--line,#2a3240);background:var(--surface-sunken,#0f141c);font-size:11.5px}" +
      "body.vscode-light .cc-am-skill-item{background:#f8fafc}" +
      ".cc-am-skill-item.is-drag-over{border-color:var(--accent,#28b6a6);background:rgba(40,182,166,.12)}" +
      ".cc-am-drag-handle{cursor:grab;color:var(--muted,#94a3b8);user-select:none;font-weight:700}" +
      ".cc-am-skill-info{flex:1 1 auto;min-width:0}" +
      ".cc-am-skill-name{font-weight:700;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".cc-am-skill-desc{font-size:10.5px;color:var(--muted,#94a3b8);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".cc-am-mini-btn{padding:2px 6px;border-radius:4px;border:1px solid var(--line,#2a3240);background:transparent;color:var(--text,#e6edf3);font-size:11px;cursor:pointer}" +
      ".cc-am-mini-btn:hover{border-color:var(--accent,#28b6a6)}" +
      /* Live multi-agent status chip in chat bar */
      ".cc-am-live-chip{display:none;align-items:center;gap:6px;padding:3px 9px;border-radius:12px;border:1px solid var(--accent,#28b6a6)!important;background:rgba(16,42,40,.92)!important;color:#e6edf3!important;font-size:11px;font-weight:600;cursor:pointer;white-space:nowrap}" +
      "body.vscode-light .cc-am-live-chip{background:rgba(240,253,250,.96)!important;color:#0f172a!important}" +
      ".cc-am-live-chip.is-show{display:inline-flex}" +
      ".cc-am-runs{flex:0 0 auto;display:flex;flex-direction:column;max-height:max(140px,min(46%,calc(100% - 420px)));overflow-y:auto;min-height:0;border-top:1px solid var(--line,#2a3240)}" +
      ".cc-am-run-bar{flex:0 0 auto;text-align:left;padding:7px 14px;background:rgba(128,128,128,.08);border:0;color:var(--text,#e6edf3);font:inherit;font-weight:700;cursor:pointer}" +
      ".cc-am-run-list{flex:0 1 auto;max-height:120px;min-height:34px;overflow-y:auto}" +
      ".cc-am-run-row{display:flex;gap:10px;align-items:center;width:100%;padding:5px 14px;background:transparent;border:0;border-bottom:1px solid rgba(128,128,128,.14);color:var(--text,#e6edf3);font:inherit;font-size:11.5px;text-align:left;cursor:pointer}" +
      ".cc-am-run-row:hover{background:var(--surface-hover,rgba(128,128,128,.1))}" +
      ".cc-am-run-row.is-active{background:rgba(40,182,166,.16)}" +
      ".cc-am-run-st{flex:0 0 72px;font-weight:700}" +
      ".cc-am-run-row.is-running .cc-am-run-st{color:var(--cc-info,#38bdf8)}.cc-am-run-row.is-done .cc-am-run-st{color:var(--cc-ok,#34d399)}.cc-am-run-row.is-error .cc-am-run-st{color:var(--cc-err,#f87171)}" +
      ".cc-am-run-name{flex:0 0 150px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".cc-am-run-model{flex:0 0 130px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--muted,#94a3b8)}" +
      ".cc-am-run-last{flex:1 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--muted,#94a3b8)}" +
      ".cc-am-run-time{flex:0 0 auto;font-variant-numeric:tabular-nums}" +
      ".cc-am-run-detail{flex:1 1 180px;min-height:90px;overflow-y:auto;padding:8px 14px;background:var(--surface-sunken,#0f141c)}" +
      "body.vscode-light .cc-am-run-detail{background:#f8fafc}" +
      ".cc-am-run-meta{font-size:11px;color:var(--muted,#94a3b8)}" +
      ".cc-am-run-h{margin-top:8px;font-size:11px;font-weight:700;color:var(--muted,#94a3b8)}" +
      ".cc-am-run-pre{margin:3px 0 0;white-space:pre-wrap;overflow-wrap:anywhere;font-family:inherit;font-size:12px;user-select:text}" +
      ".cc-am-run-pre.is-err{color:var(--cc-err,#f87171)}" +
      ".cc-am-run-empty{padding:8px 14px;color:var(--muted,#94a3b8);font-size:11.5px}";
    document.head.appendChild(s);
  }

  // 도구 라운드 칸: 빈 칸 · 0 · 글자는 "정하지 않음"(0).
  function toolRounds(value) {
    return Math.max(0, Math.min(100, parseInt(value, 10) || 0));
  }

  // 메인 에이전트는 항상 앱의 활성 프로필을 쓴다. 하위 에이전트는 메인 · 프로필 · 직접 입력 중 하나다.
  function findProfile(name) {
    return (state.profiles || []).filter(function (p) { return p.name === name; })[0] || null;
  }
  function appModel() { return (state.appServer && state.appServer.model) || ""; }
  function appServerText() {
    var a = state.appServer || {};
    return [a.model, a.baseUrl].filter(Boolean).join(" · ") || (ko ? "앱 설정의 서버" : "the app's server");
  }
  // 프로필은 채팅 서버다 — 이미지 생성 서버 에이전트에는 적용하지 않는다(엔진과 같은 규칙).
  function isImageServer(server) { return !!server && server.provider_type === "openai_images"; }
  function shownModel(agent, isMain) {
    if (isMain) return appModel();
    var server = agent.server || {};
    if (server.inherit_main) return appModel();
    var p = (server.profile && !isImageServer(server)) ? findProfile(server.profile) : null;
    return (p && p.model) || server.model_id || "";
  }
  function modelOptionsHtml(models, current) {
    return '<option value="">' + esc(ko ? "-- 모델 선택 또는 아래 입력 --" : "-- Select model or enter below --") + '</option>' +
      models.map(function (m) {
        return '<option value="' + esc(m) + '"' + (current === m ? " selected" : "") + '>' + esc(m) + '</option>';
      }).join("");
  }
  function testBadgeHtml(testInfo) {
    if (!testInfo) return '<span style="color:var(--muted,#94a3b8)">' + esc(ko ? "연결 테스트로 지연시간과 모델 목록을 확인하세요." : "Run Connection Test to probe latency & models.") + '</span>';
    if (testInfo.testing) return '<span>⏳ ' + esc(ko ? "연결 확인 중..." : "Testing connection...") + '</span>';
    return '<span style="color:' + (testInfo.ok ? "var(--cc-ok,#34d399)" : "var(--cc-err,#f87171)") + ';font-weight:700">' +
      (testInfo.ok ? "● " : "✕ ") + esc(testInfo.message || testInfo.status) +
      (testInfo.latencyMs != null ? (" (" + testInfo.latencyMs + "ms)") : "") + '</span>';
  }
  // 연결 정보를 고치면 앞의 "정상 연결"과 모델 목록은 다른 서버의 것이다. 창을 다시 그리면 치던 칸이 사라지므로
  // 보이는 자리만 고친다. 모델만 바꿨을 때는(`keepList`) 서버가 그대로이므로 받아 둔 모델 목록도 그대로 쓴다.
  function forgetConnection(agentId, keepList) {
    var tested = (state.connTest[agentId] || {}).models;
    if (keepList && (state.connTest[agentId] || {}).testing) state.listOnlySeq[agentId] = state.latestConnSeq[agentId];
    else if (!keepList) delete state.listOnlySeq[agentId];
    if (!keepList) delete state.modelsCache[agentId];
    else if (!state.modelsCache[agentId] && tested && tested.length) state.modelsCache[agentId] = tested;
    delete state.connTest[agentId];
    state.latestConnSeq[agentId] = ++state.reqSeq; // 아직 오지 않은 답도 옛 서버의 것이다
    if (state.selectedId !== agentId) return;
    var badge = document.getElementById("ccAmTestBadge");
    var list = document.getElementById("ccAmModelSelect");
    if (badge) badge.innerHTML = testBadgeHtml(null);
    if (list && !keepList) list.innerHTML = modelOptionsHtml([], "");
  }
  // 고른 프로필의 연결 정보를 칸에도 적어 둔다 — 프로필이 지워지면 이 값이 쓰인다.
  function applyProfile(server, name) {
    if (isImageServer(server)) return;
    server.profile = name || "";
    var p = name ? findProfile(name) : null;
    if (!p) return;
    server.provider_type = p.engine === "anthropic" ? "anthropic" : "openai_compatible";
    if (p.baseUrl) server.base_url = p.baseUrl;
    if (p.model) server.model_id = p.model;
    server.api_key_ref = "";
  }

  function getSelectedAgent() {
    if (!state.config) return null;
    if (state.selectedId === state.config.main_agent.id || state.selectedId === "main_agent") {
      state.selectedId = state.config.main_agent.id; // 잘못 친 값은 실제 id 로 기억한다
      return { isMain: true, agent: state.config.main_agent };
    }
    var subs = state.config.sub_agents || [];
    for (var i = 0; i < subs.length; i++) {
      if (subs[i].id === state.selectedId) {
        return { isMain: false, index: i, agent: subs[i] };
      }
    }
    state.selectedId = state.config.main_agent.id;
    return { isMain: true, agent: state.config.main_agent };
  }

  function toastHtml() {
    return state.toast ? '<span class="cc-am-toast ' + (state.toast.isErr ? "is-err" : "is-ok") + '">' + esc(state.toast.text) + '</span>' : "";
  }
  // 알림은 그 자리만 바꾼다 — 창을 통째로 다시 그리면 입력 중인 글이 사라졌다 (49차 BUG-048).
  function paintToast() {
    var slot = document.getElementById("ccAmToastSlot");
    if (slot) slot.innerHTML = toastHtml();
  }
  function showToast(text, isErr) {
    var shown = state.toast = { text: text, isErr: !!isErr };
    paintToast();
    setTimeout(function () {
      if (state.toast === shown) { // 같은 글을 다시 띄우면 앞의 타이머가 지우지 않는다
        state.toast = null;
        paintToast();
      }
    }, 3500);
  }

  // 입력 칸을 쓰는 중인가. 그동안에는 저절로 다시 그리지 않는다.
  // 끝점 주소가 비었거나 http 로 시작하지 않으면 통신 라이브러리는 "builder error" 라고만 한다 (49차 BUG-106).
  function plainA2aError(message) {
    var text = String(message || "");
    if (!/builder error|URL is empty/i.test(text)) return text;
    return ko ? "끝점 주소가 비어 있거나 http:// · https:// 로 시작하지 않습니다. 주소를 확인해 주세요."
      : "The endpoint address is empty or does not start with http:// or https://. Check the address.";
  }

  // 메인 대화는 에이전트의 컨텍스트 창을 읽지 않는다 — 앱 설정의 값(없으면 서버가 알려 주는 값)을 보이기만 한다.
  function contextWindowField(isMain, srv) {
    var label = '<div class="cc-am-field"><span class="cc-am-label">Context Window</span><input class="cc-am-input" id="ccAmCtxWin" type="number" min="1024" max="2000000" ';
    if (!isMain) return label + 'value="' + esc(srv.context_window != null ? srv.context_window : 32768) + '"/></div>';
    var used = (state.appServer && state.appServer.contextWindow) || "";
    return label + 'value="' + esc(used) + '" placeholder="' + esc(ko ? "서버가 알려 주는 값" : "Reported by the server") + '" disabled title="' +
      esc(ko ? "설정의 '컨텍스트 창 최대 토큰'에서 바꿉니다." : "Change it in Settings, 'Context Window Max Tokens'.") + '"/></div>';
  }

  var DIRTY_MARK = '<span style="color:var(--cc-warn,#fbbf24);font-size:11px">●</span>';
  // 초점이 있는 칸은 바꾸지 않는다 — 아직 치지 않았어도 골라 둔 칸이 새 것으로 바뀌면 치는 글이 옛 값 뒤에 붙는다.
  function fieldHasFocus() {
    var bd = document.getElementById("connectAgentManagerModal");
    var a = document.activeElement;
    return Boolean(bd && a && bd.contains(a) &&
      a.matches("textarea, select, input:not([type=checkbox]):not([type=radio]):not([type=button]):not([type=file])"));
  }
  // 다시 그리기를 미루는 동안에도 머리말(저장 단추 · 저장 안 됨 표시)은 맞춰 둔다 — 안 그러면 저장 응답 뒤에도 단추가 눌리지 않는다.
  function refreshHead() {
    var bd = document.getElementById("connectAgentManagerModal");
    var btn = bd && bd.querySelector("#ccAmSaveBtn");
    var title = bd && bd.querySelector(".cc-am-title");
    if (btn) btn.disabled = Boolean(state.saving);
    if (!title) return;
    var mark = title.querySelector("span");
    if (!state.dirty) { if (mark) mark.remove(); }
    else if (!mark) title.insertAdjacentHTML("beforeend", " " + DIRTY_MARK);
  }
  // 사용자가 누른 것이 아닌 다시 그리기(실행 상태 · 늦게 온 응답)는 칸을 벗어난 뒤에 한다.
  function redraw() {
    if (!state.open) return;
    if (fieldHasFocus()) { state.redrawPending = true; refreshHead(); return; }
    render();
  }

  function addSubAgent() {
    if (!state.config) return;
    var n = (state.config.sub_agents || []).length + 1;
    var id = "sub_agent_" + Date.now().toString(36).slice(-5);
    var app = state.appServer || {};
    var sub = {
      id: id,
      name: (ko ? "서브 에이전트 " : "Sub-Agent ") + n,
      role: ko ? "전담 분석 및 실행" : "Specialized execution",
      description: ko ? "특정 도메인 작업을 전담 처리합니다." : "Handles specialized domain tasks.",
      execution_mode: "AUTO",
      execution_stage: "PARALLEL",
      server: {
        provider_type: app.provider || "openai_compatible",
        base_url: app.baseUrl || "http://127.0.0.1:8000/v1",
        api_key_ref: "",
        model_id: app.model || "",
        temperature: 0.2,
        top_p: 0.9,
        top_k: 0,
        max_tokens: 2048,
        context_window: 32768,
        timeout_sec: 60,
        // 새 하위 에이전트는 메인과 같은 서버를 쓴다 — 다른 서버가 필요하면 서버 탭에서 체크를 끈다.
        inherit_main: true
      },
      skills: [],
      mcp_bindings: [],
      a2a: {
        enabled: true,
        transport: "a2a_local",
        endpoint_url: "",
        protocol_binding: "JSONRPC",
        agent_card_url: "",
        auth_ref: "",
        verify_card_on_call: false
      },
      system_prompt: "",
      max_retries: 2
    };
    // 하위 에이전트를 처음 만드는 사람은 쓰려는 것이다 — 꺼진 채 두면 저장해도 아무 일도 없다.
    if (!state.config.sub_agents.length) state.config.enabled = true;
    state.config.sub_agents.push(sub);
    state.selectedId = id;
    state.mobilePane = "inspector";
    state.dirty = true;
    render();
  }

  function duplicateSubAgent(idx) {
    if (!state.config || !state.config.sub_agents[idx]) return;
    var copy = deepClone(state.config.sub_agents[idx]);
    copy.id = "sub_agent_" + Date.now().toString(36).slice(-5);
    copy.name = copy.name + (ko ? " (복사본)" : " (Copy)");
    state.config.sub_agents.splice(idx + 1, 0, copy);
    state.selectedId = copy.id;
    state.dirty = true;
    render();
  }

  function sameId(a, b) { return String(a || "").toLowerCase() === String(b || "").toLowerCase(); }

  // `agent` 가 쓰는 저장된 키(또는 이 에이전트 이름으로 저장된 키)를 함께 가리키는 다른 에이전트들의 이름.
  function othersUsingKey(agent) {
    var keys = [agent.server.api_key_ref, "keychain:" + agent.id].filter(function (ref) { return /^keychain:/.test(ref || ""); });
    return [state.config.main_agent].concat(state.config.sub_agents || []).filter(function (other) {
      if (other === agent) return false;
      return [other.server && other.server.api_key_ref, other.a2a && other.a2a.auth_ref].some(function (ref) { return keys.indexOf(ref) >= 0; });
    }).map(function (other) { return other.name || other.id; });
  }

  // 목록에 없는 기본 에이전트.
  function missingBuiltins() {
    var subs = (state.config && state.config.sub_agents) || [];
    return state.builtins.filter(function (b) { return !subs.some(function (s) { return sameId(s.id, b.id); }); });
  }

  // 같은 스킬을 다시 올리면 있던 자리에 새 것을 넣는다 — 순서와 켬/끔은 그대로다.
  function putSkill(list, skill, added) {
    var old = list.filter(function (s) { return sameId(s.skill_id, skill.skill_id); })[0];
    if (old) Object.assign(old, skill);
    else list.push(Object.assign({}, skill, added));
  }

  function restoreBuiltins() {
    var missing = missingBuiltins();
    if (!missing.length) return;
    missing.forEach(function (agent) { state.config.sub_agents.push(deepClone(agent)); });
    state.selectedId = missing[0].id;
    state.dirty = true;
    render();
    showToast(ko ? ("기본 에이전트 " + missing.length + "개를 다시 넣었습니다. [저장]을 눌러야 반영됩니다.") : ("Restored " + missing.length + " built-in agent(s). Click Save to apply."), false);
  }

  // 파일 가져오기 — 지금 목록에 있는 것이 파일에 없으면 말없이 지우지 않고, 더할지 통째로 바꿀지 묻는다 (49차 BUG-099).
  function importConfig(parsed) {
    if (!parsed || !parsed.main_agent) throw new Error("main_agent missing");
    var file = ensureConfigShape(deepClone(parsed));
    var lost = state.config.sub_agents.filter(function (s) { return !file.sub_agents.some(function (n) { return sameId(n.id, s.id); }); });
    if (!lost.length) { replaceWithFile(file); return; }
    askImport(file, lost.length);
  }

  function imported(message) {
    state.dirty = true;
    render();
    showToast(message, false);
  }

  function replaceWithFile(file) {
    file.savedRevision = state.config.savedRevision;
    state.config = file;
    state.invalid = {};
    state.selectedId = file.main_agent.id || "main_agent";
    imported(ko ? "설정을 불러왔습니다. [저장]을 눌러 적용하세요." : "Imported config. Click Save to apply.");
  }

  function addFromFile(file) {
    var current = state.config.sub_agents;
    var incoming = file.sub_agents;
    var added = 0;
    incoming.forEach(function (agent) {
      for (var i = 0; i < current.length; i++) if (sameId(current[i].id, agent.id)) { current[i] = agent; return; }
      current.push(agent);
      added++;
    });
    if (incoming.length) state.selectedId = incoming[0].id;
    imported(ko
      ? added + "개를 더하고 " + (incoming.length - added) + "개를 바꿨습니다. [저장]을 눌러 적용하세요."
      : "Added " + added + ", replaced " + (incoming.length - added) + ". Click Save to apply.");
  }

  // 물음이 떠 있으면 그것을 취소하는 함수 — Esc 는 관리 창보다 물음을 먼저 닫는다.
  var cancelImport = null;

  // 확인 창을 잇달아 띄우지 않는다: VS Code 의 확인은 물음 하나만 기억해서 둘째 물음의 답에 닿지 못했다.
  // 관리 창과 같은 바탕(cc-am-backdrop)을 body 에 따로 두어, 뒤의 창을 다시 그려도 남고 초점도 installDialogFocus 가 가둔다.
  function askImport(file, lost) {
    if (cancelImport) cancelImport();
    var ask = document.createElement("div");
    ask.id = "connectAgentImportAsk";
    ask.className = "cc-am-backdrop is-open";
    ask.setAttribute("role", "dialog");
    ask.setAttribute("aria-modal", "true");
    ask.setAttribute("aria-labelledby", "ccAmAskTitle");
    ask.innerHTML =
      '<div class="cc-am-win cc-am-ask">' +
      '  <div class="cc-am-title" id="ccAmAskTitle">' + esc(ko ? "가져온 설정을 어떻게 넣을까요?" : "How should the file be imported?") + '</div>' +
      '  <div>' + esc(ko
        ? "파일의 하위 에이전트는 " + file.sub_agents.length + "개이고, 지금 목록의 " + lost + "개는 파일에 없습니다."
        : "The file has " + file.sub_agents.length + " sub-agent(s). " + lost + " in your list are not in the file.") + '</div>' +
      '  <ul>' +
      '    <li><strong>' + esc(ko ? "더하기" : "Add") + '</strong> — ' + esc(ko
        ? "지금 목록에 더합니다. 같은 id 는 파일 것으로 바꾸고, 나머지 에이전트와 공통 설정은 그대로 둡니다."
        : "Adds them to your list. Agents with the same id are replaced; the others and the common settings stay.") + '</li>' +
      '    <li><strong>' + esc(ko ? "바꾸기" : "Replace") + '</strong> — ' + esc(ko
        ? "공통 설정까지 모두 파일 내용으로 바꿉니다. 파일에 없는 에이전트 " + lost + "개가 사라집니다."
        : "Replaces everything with the file, common settings included. " + lost + " agent(s) not in the file are removed.") + '</li>' +
      '  </ul>' +
      '  <div class="cc-am-actions" style="justify-content:flex-end">' +
      '    <button type="button" class="cc-am-btn is-primary" data-import="add">' + esc(ko ? "더하기" : "Add") + '</button>' +
      '    <button type="button" class="cc-am-btn is-danger" data-import="replace">' + esc(ko ? "바꾸기" : "Replace") + '</button>' +
      '    <button type="button" class="cc-am-btn" data-import="cancel">' + esc(ko ? "취소" : "Cancel") + '</button>' +
      '  </div>' +
      '</div>';
    function close() { ask.remove(); cancelImport = null; }
    cancelImport = function () {
      close();
      showToast(ko ? "가져오지 않았습니다." : "Nothing was imported.", false);
    };
    ask.querySelector('[data-import="add"]').addEventListener("click", function () { close(); addFromFile(file); });
    ask.querySelector('[data-import="replace"]').addEventListener("click", function () { close(); replaceWithFile(file); });
    ask.querySelector('[data-import="cancel"]').addEventListener("click", cancelImport);
    document.body.appendChild(ask);
    ask.querySelector("button").focus();
  }

  function deleteSubAgent(idx) {
    if (!state.config || !state.config.sub_agents[idx]) return;
    var gone = state.config.sub_agents[idx];
    var builtin = state.builtins.some(function (b) { return sameId(b.id, gone.id); });
    if (!window.confirm(ko
      ? "'" + (gone.name || gone.id) + "' 에이전트를 삭제할까요? 저장해야 반영됩니다." + (builtin ? "\n기본 에이전트는 '기본 에이전트 되살리기'로 다시 넣을 수 있습니다." : "")
      : "Delete the agent '" + (gone.name || gone.id) + "'? It takes effect when you save." + (builtin ? "\nA built-in agent can be brought back with 'Restore built-in agents'." : ""))) return;
    state.config.sub_agents.splice(idx, 1);
    state.selectedId = state.config.main_agent.id;
    state.dirty = true;
    render();
  }

  // 전체 설정 칸은 어느 에이전트를 보든 같은 칸이다.
  function numberKey(input) {
    return (/^ccAmPol/.test(input.id) ? "" : state.selectedId) + "|" + input.id;
  }

  // 칸의 min · max 가 곧 설명한 범위다. 벗어나면 칸 옆에 알리고 true. step 에 소수점이 없으면 정수 칸이고,
  // placeholder 가 있는 칸은 비워 둘 수 있다(공통값). `held` 는 앞서 잘못 친 값을 다시 보이는 중.
  function checkNumber(input, edited, held) {
    if (!input || !input.matches || !input.matches("input[type=number]")) return false;
    var raw = input.value.trim(), value = Number(raw);
    var min = Number(input.min), max = Number(input.max), whole = String(input.step).indexOf(".") < 0;
    var bad = held || input.validity.badInput || (!raw && !input.placeholder) ||
      (raw !== "" && (value < min || value > max || (whole && !Number.isInteger(value))));
    var note = input.nextElementSibling && input.nextElementSibling.classList.contains("cc-am-field-err") ? input.nextElementSibling : null;
    if (!bad) {
      if (edited) delete state.invalid[numberKey(input)];
      input.removeAttribute("aria-invalid");
      if (note) note.remove();
      return false;
    }
    input.setAttribute("aria-invalid", "true");
    if (edited) state.invalid[numberKey(input)] = { raw: input.value, id: input.id, agent: state.selectedId, tab: state.activeTab };
    if (!note) {
      note = document.createElement("span");
      note.className = "cc-am-field-err";
      note.setAttribute("role", "alert");
      input.parentNode.insertBefore(note, input.nextSibling);
    }
    note.textContent = ko
      ? min + " ~ " + max + " 사이의 " + (whole ? "정수" : "수") + "를 넣어 주세요."
      : "Enter a " + (whole ? "whole number" : "number") + " from " + min + " to " + max + ".";
    return true;
  }

  function ensureModalDom() {
    ensureStyle();
    var bd = document.getElementById("connectAgentManagerModal");
    if (bd) return bd;
    bd = document.createElement("div");
    bd.id = "connectAgentManagerModal";
    bd.className = "cc-am-backdrop";
    bd.setAttribute("role", "dialog");
    bd.setAttribute("aria-modal", "true");
    bd.setAttribute("aria-label", ko ? "에이전트 관리 모드" : "Agent Management Mode");
    bd.addEventListener("click", function (ev) {
      if (ev.target === bd) closeModal();
    });
    document.body.appendChild(bd);

    // 미뤄 둔 다시 그리기 — 마우스로 누르는 중에는 그리지 않는다(누르던 단추가 사라진다).
    var pressing = false;
    function flush() {
      if (pressing || fieldHasFocus()) return;
      var late = state.lateLoad;
      if (late) { state.lateLoad = null; window.__connectAgentManagerUi.onConfigLoaded(late); }
      else if (state.redrawPending) redraw();
    }
    bd.addEventListener("focusout", function () { setTimeout(flush, 0); });
    document.addEventListener("mousedown", function () { pressing = true; }, true);
    document.addEventListener("mouseup", function () { pressing = false; setTimeout(flush, 0); }, true);

    // 숫자 칸의 범위를 벗어난 값은 칸의 처리기가 받기 전에 여기서 막는다 (49차 BUG-097).
    bd.addEventListener("input", function (ev) { if (checkNumber(ev.target, true)) state.dirty = true; }, true);
    bd.addEventListener("change", function (ev) { if (checkNumber(ev.target, true)) ev.stopPropagation(); }, true);

    document.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape" && state.open) {
        if (document.querySelector(".connect-cmd-backdrop")) return;
        ev.preventDefault();
        ev.stopImmediatePropagation();
        if (cancelImport) cancelImport(); else closeModal();
      }
    }, true);
    return bd;
  }

  function openModal(initialDraft) {
    ensureModalDom();
    state.pendingDraft = (initialDraft && typeof initialDraft === "object") ? deepClone(initialDraft) : null;
    if (state.pendingDraft) {
      state.config = ensureConfigShape(state.pendingDraft);
      state.dirty = true;
    }
    state.open = true;
    state.loading = !state.config;
    render();
    focusClose();
    postHost({ type: "agentManager:get" });
  }

  // 여는 순간 초점이 칸에 있으면 곧 오는 응답을 보이지 못한다.
  function focusClose() {
    var close = document.querySelector("#connectAgentManagerModal #ccAmCloseBtn");
    if (close) close.focus({ preventScroll: true });
  }

  function openForAgent(agentId, tab, initialDraft) {
    ensureModalDom();
    if (agentId) state.selectedId = String(agentId);
    if (tab) state.activeTab = String(tab);
    state.pendingDraft = (initialDraft && typeof initialDraft === "object") ? deepClone(initialDraft) : null;
    if (state.pendingDraft) {
      state.config = ensureConfigShape(state.pendingDraft);
      state.dirty = true;
    }
    state.mobilePane = "inspector";
    state.open = true;
    state.loading = !state.config;
    render();
    focusClose();
    postHost({ type: "agentManager:get" });
  }

  (window.__connectUnsavedWindows = window.__connectUnsavedWindows || []).push(function () {
    return state.open && state.dirty ? (ko ? "에이전트 · MCP · A2A 관리 창" : "Agent · MCP · A2A window") : "";
  });

  function closeModal() {
    if (state.dirty) {
      var msg = ko ? "저장하지 않은 에이전트/MCP 변경 사항이 있습니다. 저장하지 않고 닫을까요?" : "You have unsaved Agent/MCP changes. Discard and close?";
      if (!window.confirm(msg)) return;
      state.dirty = false;
      // 버린 편집본을 남기면 다시 열어 파일을 읽기 전에 저장할 때 그 편집까지 저장된다. 시험 결과도 버린 주소의 것이다.
      state.config = null;
      Object.keys(state.latestConnSeq).forEach(function (id) { forgetConnection(id); });
    }
    state.open = false;
    state.pendingDraft = null;
    state.lateLoad = null;
    state.invalid = {};
    state.keyDrafts = {};
    var bd = document.getElementById("connectAgentManagerModal");
    if (bd) bd.classList.remove("is-open");
  }

  function buildGraphSvg() {
    if (!state.config) return "";
    var main = state.config.main_agent;
    var subs = state.config.sub_agents || [];
    var w = 420;
    var rowCount = Math.max(1, subs.length);
    var h = Math.max(300, 145 + Math.ceil(rowCount / 2) * 102);
    var mainX = w / 2;
    var mainY = 58;
    var mainSt = (state.nodeStatus[main.id] || {}).status || "idle";
    var mainRing = mainSt === "running" ? "#38bdf8" : (mainSt === "error" ? "#ef4444" : "#28b6a6");

    var edges = [];
    var nodes = [];

    var isLight = document.body && document.body.classList.contains("vscode-light");
    var nodeFillDefault = isLight ? "rgba(255,255,255,0.96)" : "rgba(30,41,59,0.88)";
    var subFillDefault = isLight ? "rgba(255,255,255,0.94)" : "rgba(30,41,59,0.86)";
    var subTextColor = isLight ? "#475569" : "#94a3b8";

    // Main Node
    var mainSelected = state.selectedId === main.id;
    nodes.push(
      '<g class="cc-am-gnode" data-agent-id="' + esc(main.id) + '" style="cursor:pointer">' +
      '<rect x="' + (mainX - 115) + '" y="' + (mainY - 30) + '" width="230" height="60" rx="10" fill="' +
      (mainSelected ? "rgba(40,182,166,0.22)" : nodeFillDefault) +
      '" stroke="' + mainRing + '" stroke-width="' + (mainSelected ? "2.4" : "1.5") + '"/>' +
      '<circle cx="' + (mainX - 96) + '" cy="' + (mainY - 8) + '" r="5" fill="' + mainRing + '"/>' +
      '<text x="' + (mainX - 84) + '" y="' + (mainY - 4) + '" fill="currentColor" font-size="12" font-weight="700">' + esc((main.name || "Main").slice(0, 22)) + '</text>' +
      '<text x="' + (mainX - 96) + '" y="' + (mainY + 15) + '" fill="' + subTextColor + '" font-size="10">' + esc(shownModel(main, true) || "Default Model") + ' · ' + esc(mainSt) + '</text>' +
      '</g>'
    );

    if (subs.length === 0) {
      nodes.push(
        '<text x="' + mainX + '" y="' + (mainY + 110) + '" text-anchor="middle" fill="' + subTextColor + '" font-size="12">' +
        esc(ko ? "하위 에이전트가 없습니다. [+ 하위 에이전트 추가]로 생성하세요." : "No sub-agents yet. Click [+ Add Sub-Agent].") +
        '</text>'
      );
    } else {
      subs.forEach(function (sub, i) {
        var col = subs.length === 1 ? 0.5 : (i % 2 === 0 ? 0 : 1);
        var row = Math.floor(i / 2);
        var nx = subs.length === 1 ? w / 2 : (col === 0 ? 112 : w - 112);
        var ny = 178 + row * 98;
        var mode = sub.execution_mode || "AUTO";
        var edgeColor = mode === "ALWAYS_ON" ? "#10b981" : (mode === "AUTO" ? "#3b82f6" : "#64748b");
        var dash = mode === "ALWAYS_ON" ? "" : (mode === "AUTO" ? ' stroke-dasharray="6 4"' : ' stroke-dasharray="2 5"');
        var opacity = mode === "DISABLED" ? "0.35" : "0.9";
        var midY = (mainY + 30 + ny - 30) / 2;
        edges.push(
          '<path d="M ' + mainX + ' ' + (mainY + 30) + ' C ' + mainX + ' ' + midY + ', ' + nx + ' ' + midY + ', ' + nx + ' ' + (ny - 30) +
          '" fill="none" stroke="' + edgeColor + '" stroke-width="1.8"' + dash + ' opacity="' + opacity + '"/>'
        );
        var labelTxt = mode === "ALWAYS_ON" ? (sub.execution_stage || "PRE") : (mode === "AUTO" ? "AUTO" : "OFF");
        edges.push(
          '<text x="' + ((mainX + nx) / 2) + '" y="' + (midY - 3) + '" text-anchor="middle" fill="' + edgeColor + '" font-size="9.5" font-weight="700" opacity="' + opacity + '">' + esc(labelTxt) + '</text>'
        );

        var st = state.nodeStatus[sub.id] || {};
        var stName = st.status || "idle";
        var stColor = stName === "running" ? "#38bdf8" : (stName === "done" ? "#10b981" : (stName === "fallback" ? "#f59e0b" : (stName === "error" ? "#ef4444" : edgeColor)));
        var isSel = state.selectedId === sub.id;
        var stSuffix = st.latencyMs != null ? (" " + st.latencyMs + "ms") : "";
        nodes.push(
          '<g class="cc-am-gnode" data-agent-id="' + esc(sub.id) + '" style="cursor:pointer" opacity="' + (mode === "DISABLED" ? "0.55" : "1") + '">' +
          '<rect x="' + (nx - 92) + '" y="' + (ny - 28) + '" width="184" height="56" rx="9" fill="' +
          (isSel ? "rgba(40,182,166,0.22)" : subFillDefault) +
          '" stroke="' + stColor + '" stroke-width="' + (isSel ? "2.4" : "1.5") + '"/>' +
          '<circle cx="' + (nx - 76) + '" cy="' + (ny - 8) + '" r="4.5" fill="' + stColor + '"/>' +
          '<text x="' + (nx - 66) + '" y="' + (ny - 4) + '" fill="currentColor" font-size="11.5" font-weight="700">' + esc((sub.name || sub.id).slice(0, 18)) + '</text>' +
          '<text x="' + (nx - 76) + '" y="' + (ny + 14) + '" fill="' + subTextColor + '" font-size="9.5">' + esc((shownModel(sub, false) || "model").slice(0, 18)) + ' · ' + esc(stName + stSuffix) + '</text>' +
          '</g>'
        );
      });
    }

    return '<svg class="cc-am-svg" viewBox="0 0 ' + w + ' ' + h + '" preserveAspectRatio="xMidYMin meet">' + edges.join("") + nodes.join("") + '</svg>';
  }

  function filteredSkills() {
    var filterLower = (state.skillFilter || "").trim().toLowerCase();
    return (state.availableSkills || []).filter(function (m) {
      if (!filterLower) return true;
      return (m.name || "").toLowerCase().indexOf(filterLower) >= 0 ||
             (m.skill_id || "").toLowerCase().indexOf(filterLower) >= 0 ||
             (m.description || "").toLowerCase().indexOf(filterLower) >= 0;
    });
  }

  function skillLibraryHtml(agent) {
    var boundPaths = {};
    (agent.skills || []).forEach(function (b) { boundPaths[(b.source_path || "").toLowerCase()] = true; boundPaths[(b.skill_id || "").toLowerCase()] = true; });
    var libFiltered = filteredSkills();
    return libFiltered.length === 0
      ? '<div style="color:var(--muted,#94a3b8);padding:8px">' + esc(ko ? "발견된 스킬이 없습니다." : "No skills discovered.") + '</div>'
      : libFiltered.map(function (m, i) {
          var isBound = !!(boundPaths[(m.source_path || "").toLowerCase()] || boundPaths[(m.skill_id || "").toLowerCase()]);
          var trig = (m.triggers && m.triggers.length) ? (" · triggers: " + m.triggers.slice(0, 3).join(", ")) : "";
          return (
            '<label class="cc-am-skill-item" style="cursor:pointer">' +
            '  <input type="checkbox" class="cc-am-lib-chk" data-lib-idx="' + i + '"' + (isBound ? " checked" : "") + '/>' +
            '  <div class="cc-am-skill-info">' +
            '    <div class="cc-am-skill-name">' + esc(m.name || m.skill_id) + ' <span style="font-weight:400;color:var(--muted,#94a3b8)">(' + esc(m.skill_id) + ')</span></div>' +
            '    <div class="cc-am-skill-desc">' + esc((m.description || m.source_path) + trig) + '</div>' +
            '  </div>' +
            '</label>'
          );
        }).join("");
  }

  function render() {
    var bd = document.getElementById("connectAgentManagerModal");
    if (!bd) return;
    state.redrawPending = false;
    if (!state.open) {
      bd.classList.remove("is-open");
      return;
    }
    bd.classList.add("is-open");

    if (state.loading || !state.config) {
      bd.innerHTML =
        '<div class="cc-am-win"><div class="cc-am-head"><div class="cc-am-title">🤖 ' +
        esc(ko ? "에이전트 관리 모드" : "Agent Management Mode") +
        '</div><button type="button" class="cc-am-btn" id="ccAmCloseBtn">✕</button></div>' +
        '<div style="padding:36px;text-align:center;color:var(--muted,#94a3b8)">' +
        esc(ko ? "에이전트 설정을 불러오는 중..." : "Loading agents configuration...") +
        '</div></div>';
      var cb0 = bd.querySelector("#ccAmCloseBtn");
      if (cb0) cb0.addEventListener("click", closeModal);
      return;
    }

    var cfg = ensureConfigShape(state.config);
    var pol = cfg.routing_policy || {};
    var a2aGlobal = cfg.a2a || {};
    var sel = getSelectedAgent();
    var agent = sel.agent;
    var isMain = sel.isMain;
    var srv = agent.server || {};
    var agentA2a = agent.a2a || { transport: "a2a_local", protocol_binding: "JSONRPC" };
    var testInfo = state.connTest[agent.id] || null;
    var discInfo = state.a2aDiscover[agent.id] || null;
    var verInfo = state.a2aVerify[agent.id] || null;
    var modelsList = state.modelsCache[agent.id] || (testInfo && testInfo.models) || [];

    // Left pane list HTML
    var mainSt = (state.nodeStatus[cfg.main_agent.id] || {}).status || "idle";
    var mainSkCount = (cfg.main_agent.skills || []).filter(function (k) { return k.enabled !== false; }).length;
    var mainMcpCount = (cfg.main_agent.mcp_bindings || []).filter(function (k) { return k.enabled !== false; }).length;
    var leftHtml =
      '<div role="listbox" aria-label="' + esc(ko ? "에이전트 목록" : "Agents") + '">' +
      '<div class="cc-am-card' + (state.selectedId === cfg.main_agent.id ? " is-sel" : "") + '" data-select-id="' + esc(cfg.main_agent.id) + '" role="option" tabindex="' + (state.selectedId === cfg.main_agent.id ? "0" : "-1") + '" aria-selected="' + (state.selectedId === cfg.main_agent.id ? "true" : "false") + '">' +
      '  <div class="cc-am-card-top">' +
      '    <span class="cc-am-card-name"><span class="cc-am-dot st-' + esc(mainSt) + '"></span>' + esc(cfg.main_agent.name || "Main Orchestrator") + '</span>' +
      '    <span class="cc-am-badge m-main">MAIN</span>' +
      '  </div>' +
      (cfg.main_agent.role ? '<div style="font-size:10.5px;color:var(--cc-teal,#2dd4bf);overflow:hidden;text-overflow:ellipsis;white-space:nowrap">' + esc(cfg.main_agent.role) + '</div>' : "") +
      '  <div class="cc-am-card-meta"><span>' + esc(shownModel(cfg.main_agent, true) || (ko ? "기본 모델" : "Default")) + '</span><span>S:' + mainSkCount + ' · M:' + mainMcpCount + '</span></div>' +
      '</div>' +
      '<div class="cc-am-div" role="presentation">' + esc(ko ? ("하위 에이전트 (" + cfg.sub_agents.length + ")") : ("Sub-Agents (" + cfg.sub_agents.length + ")")) + '</div>';

    cfg.sub_agents.forEach(function (sub) {
      var mode = sub.execution_mode || "AUTO";
      var bCls = mode === "ALWAYS_ON" ? "m-on" : (mode === "AUTO" ? "m-auto" : "m-off");
      var bLbl = mode === "ALWAYS_ON" ? (ko ? "사용" : "ON") : (mode === "AUTO" ? (ko ? "자동" : "AUTO") : (ko ? "비사용" : "OFF"));
      var st = (state.nodeStatus[sub.id] || {}).status || "idle";
      var skCount = (sub.skills || []).filter(function (k) { return k.enabled !== false; }).length;
      var mcpCount = (sub.mcp_bindings || []).filter(function (k) { return k.enabled !== false; }).length;
      var a2aTag = (sub.a2a && sub.a2a.transport === "a2a_remote") ? "A2A-R" : "A2A";
      var stageTag = mode === "ALWAYS_ON" ? (" · " + (sub.execution_stage || "PRE_PROCESS").replace("_PROCESS", "")) : "";
      var modelOrEp = (sub.a2a && sub.a2a.transport === "a2a_remote")
        ? (sub.a2a.endpoint_url || "remote-a2a")
        : ((sub.server && sub.server.inherit_main) ? (ko ? "메인 서버" : "main server") : (shownModel(sub, false) || "-"));
      leftHtml +=
        '<div class="cc-am-card' + (state.selectedId === sub.id ? " is-sel" : "") + (mode === "DISABLED" ? " is-disabled" : "") + '" data-select-id="' + esc(sub.id) + '" role="option" tabindex="' + (state.selectedId === sub.id ? "0" : "-1") + '" aria-selected="' + (state.selectedId === sub.id ? "true" : "false") + '">' +
        '  <div class="cc-am-card-top">' +
        '    <span class="cc-am-card-name"><span class="cc-am-dot st-' + esc(st) + '"></span>' + esc(sub.name || sub.id) + '</span>' +
        '    <span class="cc-am-badge ' + bCls + '">' + esc(bLbl) + '</span>' +
        '  </div>' +
        (sub.role ? '<div style="font-size:10.5px;color:var(--cc-info,#60a5fa);overflow:hidden;text-overflow:ellipsis;white-space:nowrap">' + esc(sub.role) + '</div>' : "") +
        '  <div class="cc-am-card-meta"><span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">' + esc(modelOrEp) + esc(stageTag) + '</span><span style="white-space:nowrap">' + esc(a2aTag) + ' · S:' + skCount + ' · M:' + mcpCount + '</span></div>' +
        '</div>';
    });

    leftHtml += '</div><button type="button" class="cc-am-btn is-primary" id="ccAmAddSubLeft" style="justify-content:center;margin-top:4px">+ ' + esc(ko ? "하위 에이전트 추가" : "Add Sub-Agent") + '</button>';
    var missing = missingBuiltins().length;
    if (missing) {
      leftHtml += '<button type="button" class="cc-am-btn" id="ccAmRestoreBuiltins" style="justify-content:center;margin-top:4px">↺ ' +
        esc(ko ? "기본 에이전트 되살리기 (" + missing + ")" : "Restore built-in agents (" + missing + ")") + '</button>';
    }

    // Right inspector tab body
    var rightTabBody = "";
    var blueNote = function (text) {
      return '<div class="cc-am-warn" style="border-color:rgba(59,130,246,.5);background:rgba(59,130,246,.12);color:var(--cc-note,#93c5fd)">' + esc(text) + '</div>';
    };
    if (state.activeTab === "server") {
      var remoteBanner = (!isMain && agentA2a.transport === "a2a_remote")
        ? '<div class="cc-am-warn" style="border-color:rgba(59,130,246,.5);background:rgba(59,130,246,.12);color:var(--cc-note,#93c5fd)">' +
          esc(ko ? "현재 이 에이전트는 [외부 A2A 서버(a2a_remote)] 모드로 설정되어 있습니다. 실제 호출은 [A2A 통신] 탭의 Endpoint URL로 전송됩니다." : "Remote A2A transport is active. Calls route to the Endpoint URL in the [A2A] tab.") +
          '</div>'
        : "";

      // 하위 에이전트는 기본으로 메인 에이전트와 같은 서버를 쓴다. 체크를 끄면 아래 연결 칸으로 따로 지정한다.
      var inherit = !isMain && srv.inherit_main === true && srv.provider_type !== "openai_images";
      var inheritBox = isMain ? "" :
        '<label class="cc-am-field" style="flex-direction:row;align-items:center;gap:8px;cursor:pointer">' +
        '  <input type="checkbox" id="ccAmInherit"' + (inherit ? " checked" : "") + '/>' +
        '  <span class="cc-am-label" style="margin:0">' + esc(ko ? "메인 에이전트와 같은 서버 · 모델 사용" : "Use the main agent's server and model") + '</span>' +
        '</label>';
      var inheritNote = blueNote((ko ? "메인 에이전트(활성 프로필)의 서버를 그대로 씁니다: " : "Uses the main agent's (active profile's) server: ") + appServerText() +
        (ko ? ". 다른 모델이 필요하면 위 체크를 끄세요. 아래 값(온도·Top P·Top K·최대 토큰·컨텍스트)은 이 에이전트 전용입니다." : ". Uncheck above to pick another model. The values below (temperature, Top P, Top K, max tokens, context) belong to this agent."));

      // 메인 에이전트: 연결은 고를 수 없다 — 앱의 활성 프로필을 그대로 보여 준다.
      var mainNote = !isMain ? "" : blueNote(
        (ko ? "메인 에이전트는 항상 앱의 활성 프로필을 씁니다" : "The main agent always uses the app's active profile") +
        ((state.appServer && state.appServer.profile) ? " (" + state.appServer.profile + ")" : "") + ": " + appServerText() +
        (ko ? ". 바꾸려면 설정의 서버 프로필에서 고르세요." : ". Change it in the server profile settings."));

      // 하위 에이전트: 프로필의 모델 중에서 고르거나 직접 적는다.
      var picked = (!isMain && srv.profile && !isImageServer(srv)) ? findProfile(srv.profile) : null;
      var profileSelect = (isMain || inherit || isImageServer(srv)) ? "" :
        '<div class="cc-am-field">' +
        '  <span class="cc-am-label">' + esc(ko ? "모델 (서버 프로필에서 선택)" : "Model (from a server profile)") + '</span>' +
        '  <select class="cc-am-select" id="ccAmProfile">' +
        '    <option value="">' + esc(ko ? "직접 입력" : "Enter manually") + '</option>' +
        (state.profiles || []).map(function (p) {
          var label = p.name + " — " + (p.model || (ko ? "모델 없음" : "no model")) + (p.baseUrl ? " · " + p.baseUrl : "");
          return '<option value="' + esc(p.name) + '"' + (srv.profile === p.name ? " selected" : "") + (p.model ? "" : " disabled") + '>' + esc(label) + '</option>';
        }).join("") +
        ((srv.profile && !picked) ? '<option value="' + esc(srv.profile) + '" selected>' + esc((ko ? "없는 프로필: " : "Missing profile: ") + srv.profile) + '</option>' : "") +
        '  </select>' +
        '</div>';
      var profileNote = !picked ? "" : blueNote((ko ? "프로필의 값을 실행 때마다 따라갑니다: " : "Follows the profile at run time: ") +
        [picked.model, picked.baseUrl].filter(Boolean).join(" · ") +
        (ko ? ". 다른 서버의 프로필은 그 프로필에 저장한 전용 API 키를 씁니다." : ". A profile on another server uses the API key saved for that profile."));
      var missingNote = (!isMain && !inherit && !isImageServer(srv) && srv.profile && !picked)
        ? '<div class="cc-am-warn">' + esc(ko ? "고른 프로필이 없어졌습니다. 아래에 저장해 둔 연결 정보를 씁니다." : "The chosen profile no longer exists. The connection fields below are used.") + '</div>'
        : "";
      var connectionHidden = isMain || inherit || !!picked;

      // 필요할 때 켜고 다 쓰면 끄는 서버 — 메인 서버를 따르는 에이전트에는 해당하지 않는다.
      var launch = srv.launch || {};
      var launchBox = (isMain || inherit) ? "" :
        '<label class="cc-am-field" style="flex-direction:row;align-items:center;gap:8px;cursor:pointer">' +
        '  <input type="checkbox" id="ccAmLaunchOn"' + (launch.enabled ? " checked" : "") + '/>' +
        '  <span class="cc-am-label" style="margin:0">' + esc(ko ? "이 서버를 필요할 때 켜고 다 쓰면 끄기" : "Start this server when needed and stop it after use") + '</span>' +
        '</label>' +
        (!launch.enabled ? "" :
          blueNote(ko
            ? "이 에이전트를 부를 때 아래 프로그램을 켜고, 마지막 사용 뒤 유휴 시간이 지나면 끕니다. Base URL 은 이 PC 주소(예: http://127.0.0.1:8018/v1)여야 합니다. 이미 켜져 있는 서버는 그대로 쓰고 끄지 않습니다. 처음 한 번 실행 승인을 묻습니다."
            : "The program below is started when this agent is called and stopped once it has been idle. The Base URL must be on this PC (for example http://127.0.0.1:8018/v1). A server that is already running is used as is and never stopped. You are asked to approve it once.") +
          '<div class="cc-am-field">' +
          '  <span class="cc-am-label">' + esc(ko ? "실행 파일 (전체 경로)" : "Program (full path)") + '</span>' +
          '  <input class="cc-am-input" id="ccAmLaunchProgram" type="text" spellcheck="false" placeholder="D:\\llama.cpp\\llama-server.exe" value="' + esc(launch.program || "") + '"/>' +
          '</div>' +
          '<div class="cc-am-field">' +
          '  <span class="cc-am-label">' + esc(ko ? "실행 인자 (공백이 든 값은 \"…\" 로, {port} 는 Base URL 의 포트)" : "Arguments (quote values with spaces; {port} is the Base URL port)") + '</span>' +
          '  <textarea class="cc-am-input" id="ccAmLaunchArgs" rows="3" spellcheck="false" placeholder="-m &quot;D:\\models\\small.gguf&quot; --host 127.0.0.1 --port {port} -c 16384">' + esc(launch.args || "") + '</textarea>' +
          '</div>' +
          '<div class="cc-am-field">' +
          '  <span class="cc-am-label">' + esc(ko ? "환경 변수 (한 줄에 하나씩 이름=값, 비워도 됨)" : "Environment variables (NAME=value, one per line; optional)") + '</span>' +
          '  <textarea class="cc-am-input" id="ccAmLaunchEnv" rows="2" spellcheck="false" placeholder="GGML_VK_VISIBLE_DEVICES=0">' + esc(launch.env || "") + '</textarea>' +
          '</div>' +
          '<div class="cc-am-grid2">' +
          '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "유휴 후 끄기 (초, 0 = 바로)" : "Stop after idle (sec, 0 = at once)") + '</span><input class="cc-am-input" id="ccAmLaunchIdle" type="number" min="0" max="86400" value="' + esc(launch.idle_sec != null ? launch.idle_sec : 60) + '"/></div>' +
          '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "켜기 제한 시간 (초)" : "Startup limit (sec)") + '</span><input class="cc-am-input" id="ccAmLaunchStart" type="number" min="5" max="1800" value="' + esc(launch.startup_timeout_sec != null ? launch.startup_timeout_sec : 180) + '"/></div>' +
          '</div>');

      rightTabBody =
        remoteBanner +
        mainNote +
        inheritBox +
        (inherit ? inheritNote : "") +
        profileSelect +
        profileNote +
        missingNote +
        (connectionHidden ? "" : (
        '<div class="cc-am-field">' +
        '  <span class="cc-am-label">' + esc(ko ? "프로바이더 (Provider Type)" : "Provider Type") + '</span>' +
        '  <select class="cc-am-select" id="ccAmProvider">' +
        '    <option value="openai_compatible"' + (srv.provider_type === "openai_compatible" ? " selected" : "") + '>OpenAI-Compatible (vLLM / LM Studio / llama.cpp)</option>' +
        '    <option value="ollama_native"' + (srv.provider_type === "ollama_native" ? " selected" : "") + '>Ollama Native (/api/chat · /api/tags)</option>' +
        '    <option value="anthropic"' + (srv.provider_type === "anthropic" ? " selected" : "") + '>Anthropic (/v1/messages)</option>' +
        '    <option value="gemini"' + (srv.provider_type === "gemini" ? " selected" : "") + '>Google Gemini</option>' +
        '    <option value="openai_images"' + (srv.provider_type === "openai_images" ? " selected" : "") + '>' + esc(ko ? "이미지 생성 서버 (OpenAI Images · /images/generations · /images/edits)" : "Image generation server (OpenAI Images · /images/generations · /images/edits)") + '</option>' +
        '  </select>' +
        '</div>' +
        '<div class="cc-am-field">' +
        '  <span class="cc-am-label">Base URL</span>' +
        '  <input class="cc-am-input" id="ccAmBaseUrl" type="text" placeholder="http://127.0.0.1:8000/v1" value="' + esc(srv.base_url || "") + '"/>' +
        '</div>' +
        '<div class="cc-am-field">' +
        '  <span class="cc-am-label">' + esc(ko ? "API Key 참조 (JSON에는 키체인/환경변수 참조만 저장)" : "API Key Ref (Keychain / env:VAR only)") + '</span>' +
        '  <input class="cc-am-input" id="ccAmKeyRef" type="text" placeholder="' + esc(ko ? "keychain:agent_id 또는 env:OPENAI_API_KEY (로컬은 비움)" : "keychain:agent_id or env:OPENAI_API_KEY (empty for local)") + '" value="' + esc(srv.api_key_ref || "") + '"/>' +
        // 비밀번호 칸은 <form> 안에 둔다 — 밖에 두면 브라우저가 그릴 때마다 "[DOM] Password field is not
        // contained in a form" 콘솔 메시지를 남기고, 그 메시지가 이 칸을 붙잡아 다시 그린 패널 한 벌
        // (약 400 노드)이 계속 남았다 (37차 QA BUG-1210-004).
        // 숨긴 사용자 이름 칸 — 없으면 "Password forms should have ... username fields" 안내가 같은 식으로 붙잡는다.
        '  <form class="cc-am-row" id="ccAmKeyForm" autocomplete="off" style="margin:4px 0 0 0">' +
        '    <input type="text" autocomplete="username" value="connect-code-agent" tabindex="-1" aria-hidden="true" style="display:none"/>' +
        '    <input class="cc-am-input" id="ccAmKeyRaw" type="password" autocomplete="new-password" placeholder="' + esc(ko ? "새 API 키 입력 (키체인 저장)" : "Enter API key & Save Secret") + '"/>' +
        '    <button type="button" class="cc-am-btn" id="ccAmSaveSecretBtn" style="white-space:nowrap">🔐 ' + esc(ko ? "키체인 저장" : "Save Secret") + '</button>' +
        '  </form>' +
        '</div>' +
        '<div class="cc-am-field">' +
        '  <span class="cc-am-label">Model ID</span>' +
        '  <div class="cc-am-row">' +
        '    <select class="cc-am-select" id="ccAmModelSelect" style="flex:1">' + modelOptionsHtml(modelsList, srv.model_id) + '</select>' +
        '    <button type="button" class="cc-am-btn" id="ccAmFetchModelsBtn" style="white-space:nowrap">↻ ' + esc(ko ? "모델 조회" : "Models") + '</button>' +
        '  </div>' +
        '  <input class="cc-am-input" id="ccAmModelInput" type="text" placeholder="qwen2.5-coder:14b / gpt-4o" value="' + esc(srv.model_id || "") + '"/>' +
        '</div>' +
        '')) +
        launchBox +
        '<div class="cc-am-grid2">' +
        '  <div class="cc-am-field"><span class="cc-am-label">Temperature (0~2)</span><input class="cc-am-input" id="ccAmTemp" type="number" step="0.05" min="0" max="2" value="' + esc(srv.temperature != null ? srv.temperature : 0.2) + '"/></div>' +
        '  <div class="cc-am-field"><span class="cc-am-label">Top P (0~1)</span><input class="cc-am-input" id="ccAmTopP" type="number" step="0.05" min="0" max="1" value="' + esc(srv.top_p != null ? srv.top_p : 0.9) + '"/></div>' +
        '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "Top K (0 = 서버 기본)" : "Top K (0 = server default)") + '</span><input class="cc-am-input" id="ccAmTopK" type="number" step="1" min="0" max="1000" value="' + esc(srv.top_k != null ? srv.top_k : 0) + '"/></div>' +
        '  <div class="cc-am-field"><span class="cc-am-label">Max Tokens</span><input class="cc-am-input" id="ccAmMaxTok" type="number" min="64" max="' + (isMain ? 2000000 : 200000) + '" value="' + esc(srv.max_tokens != null ? srv.max_tokens : 2048) + '"/></div>' +
        contextWindowField(isMain, srv) +
        '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "이미지 크기 (이미지 서버 전용 · 비우면 새로 그릴 땐 512x512, 이미지를 고칠 땐 입력 크기)" : "Image size (image server only; empty = 512x512 for new pictures, the input size when editing)") + '</span><input class="cc-am-input" id="ccAmImgSize" type="text" placeholder="512x512" value="' + esc(srv.image_size || "") + '"/></div>' +
        '</div>' +
        '<div class="cc-am-test-box">' +
        '  <div id="ccAmTestBadge" style="flex:1;min-width:140px">' + testBadgeHtml(testInfo) + '</div>' +
        '  <button type="button" class="cc-am-btn is-primary" id="ccAmTestConnBtn">⚡ ' + esc(ko ? "연결 테스트" : "Test Connection") + '</button>' +
        '</div>';
    } else if (state.activeTab === "skills") {
      if (Array.isArray(agent.skills)) {
        agent.skills.sort(function (a, b) { return (a.priority || 0) - (b.priority || 0); });
      }
      var bound = agent.skills || [];

      var boundHtml = bound.length === 0
        ? '<div style="padding:10px;border:1px dashed var(--line,#2a3240);border-radius:6px;color:var(--muted,#94a3b8);text-align:center">' + esc(ko ? "장착된 스킬이 없습니다. 아래 라이브러리에서 체크하거나 .md 파일을 업로드하세요." : "No bound skills. Check skills below or upload a .md file.") + '</div>'
        : bound.map(function (sk, idx) {
            return (
              '<div class="cc-am-skill-item" draggable="true" data-skill-idx="' + idx + '">' +
              '  <span class="cc-am-drag-handle" title="Drag to reorder">☰</span>' +
              '  <input type="checkbox" class="cc-am-sk-en" data-skill-idx="' + idx + '"' + (sk.enabled !== false ? " checked" : "") + '/>' +
              '  <div class="cc-am-skill-info">' +
              '    <div class="cc-am-skill-name">#' + (idx + 1) + ' ' + esc(sk.skill_id) + '</div>' +
              '    <div class="cc-am-skill-desc">' + esc(sk.source_path) + '</div>' +
              '  </div>' +
              '  <button type="button" class="cc-am-mini-btn cc-am-sk-up" data-skill-idx="' + idx + '"' + (idx === 0 ? " disabled" : "") + '>↑</button>' +
              '  <button type="button" class="cc-am-mini-btn cc-am-sk-dn" data-skill-idx="' + idx + '"' + (idx === bound.length - 1 ? " disabled" : "") + '>↓</button>' +
              '  <button type="button" class="cc-am-mini-btn cc-am-sk-rm" data-skill-idx="' + idx + '">✕</button>' +
              '</div>'
            );
          }).join("");

      rightTabBody =
        '<div class="cc-am-row" style="justify-content:space-between">' +
        '  <span class="cc-am-label">' + esc(ko ? "장착된 Skills (드래그 또는 ↑↓로 우선순위 정렬)" : "Bound Skills (Drag or ↑↓ to reorder priority)") + '</span>' +
        '  <button type="button" class="cc-am-btn" id="ccAmUploadSkillBtn">+ ' + esc(ko ? ".md 스킬 업로드" : "Upload .md Skill") + '</button>' +
        '  <input type="file" id="ccAmSkillFileInput" accept=".md,text/markdown" style="display:none"/>' +
        '</div>' +
        '<div style="display:flex;flex-direction:column;gap:5px" id="ccAmBoundSkillsList">' + boundHtml + '</div>' +
        '<div class="cc-am-div" style="margin-top:6px">' + esc(ko ? "스킬 라이브러리 (" + state.availableSkills.length + ")" : "Skill Library (" + state.availableSkills.length + ")") + '</div>' +
        '<input class="cc-am-input" id="ccAmSkillSearch" type="text" placeholder="' + esc(ko ? "스킬 검색..." : "Search skills...") + '" value="' + esc(state.skillFilter) + '"/>' +
        '<div style="display:flex;flex-direction:column;gap:5px" id="ccAmSkillLib">' + skillLibraryHtml(agent) + '</div>';
    } else if (state.activeTab === "mcp") {
      // Tab 3: Per-Function MCP Bindings
      var mcpList = Array.isArray(agent.mcp_bindings) ? agent.mcp_bindings : [];
      var availMcps = Array.isArray(state.availableMcpServers) ? state.availableMcpServers : [];
      var mcpCardsHtml = mcpList.length === 0
        ? '<div style="padding:12px;border:1px dashed var(--line,#2a3240);border-radius:8px;color:var(--muted,#94a3b8);text-align:center">' +
          esc(ko ? "이 에이전트에 연결된 MCP 서버가 없습니다. [+ MCP 기능 매핑 추가] 또는 아래 등록된 MCP 서버를 클릭해 기능별로 연결하세요." : "No MCP servers bound to this agent yet. Add a mapping or click a configured server below.") +
          '</div>'
        : mcpList.map(function (mb, idx) {
            var hasPreset = availMcps.some(function (s) { return (s.name || "") === (mb.server_name || ""); });
            var srvOpts = '<option value="">' + esc(ko ? "-- 등록된 MCP 서버 선택 --" : "-- Select configured MCP --") + '</option>';
            availMcps.forEach(function (s) {
              var nm = s.name || s.id || "";
              if (!nm) return;
              srvOpts += '<option value="' + esc(nm) + '"' + (nm === mb.server_name ? " selected" : "") + '>' + esc(nm + " (" + (s.transport || "stdio") + ")") + '</option>';
            });
            srvOpts += '<option value="__custom__"' + (!hasPreset && mb.server_name ? " selected" : "") + '>' + esc(ko ? "직접 입력..." : "Custom...") + '</option>';
            var toolsStr = Array.isArray(mb.allowed_tools) ? mb.allowed_tools.join(", ") : "";
            return (
              '<div class="cc-am-test-box" style="flex-direction:column;align-items:stretch;gap:7px">' +
              '  <div class="cc-am-row" style="justify-content:space-between">' +
              '    <label style="display:inline-flex;align-items:center;gap:6px;font-weight:700">' +
              '      <input type="checkbox" class="cc-am-mcp-en" data-mcp-idx="' + idx + '"' + (mb.enabled !== false ? " checked" : "") + '/> #' + (idx + 1) + ' MCP' +
              '    </label>' +
              '    <button type="button" class="cc-am-mini-btn cc-am-mcp-rm" data-mcp-idx="' + idx + '" title="' + esc(ko ? "삭제" : "Remove") + '">✕</button>' +
              '  </div>' +
              '  <div class="cc-am-grid2">' +
              '    <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "MCP 서버" : "MCP Server") + '</span>' +
              '      <select class="cc-am-select cc-am-mcp-sel" data-mcp-idx="' + idx + '">' + srvOpts + '</select>' +
              '      <input class="cc-am-input cc-am-mcp-name" data-mcp-idx="' + idx + '" type="text" placeholder="server-name" value="' + esc(mb.server_name || "") + '" style="margin-top:4px"/>' +
              '    </div>' +
              '    <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "어떤 기능에 사용하나요? (Purpose)" : "Function / Purpose") + '</span>' +
              '      <input class="cc-am-input cc-am-mcp-purpose" data-mcp-idx="' + idx + '" type="text" placeholder="' + esc(ko ? "예: GitHub PR 리뷰 · DB 스키마 조회" : "e.g. PR review, DB schema inspect") + '" value="' + esc(mb.purpose || "") + '"/>' +
              '    </div>' +
              '  </div>' +
              '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "허용 도구 필터 (쉼표 구분, 비우면 서버 전체 도구 허용)" : "Allowed Tools (comma-separated, empty = all tools)") + '</span>' +
              '    <input class="cc-am-input cc-am-mcp-tools" data-mcp-idx="' + idx + '" type="text" placeholder="query, describe_table" value="' + esc(toolsStr) + '"/>' +
              '  </div>' +
              '</div>'
            );
          }).join("");

      var quickChips = availMcps.length === 0
        ? '<span style="color:var(--muted,#94a3b8);font-size:11px">' + esc(ko ? "config.json / .mcp.json에 등록된 MCP 서버가 없습니다. 설정 → 통합 · MCP 서버에서 추가하세요." : "No configured MCP servers found in config.json / .mcp.json.") + '</span>'
        : availMcps.map(function (s) {
            var nm = s.name || s.id || "";
            if (!nm) return "";
            var st = s.state || "configured";
            return '<button type="button" class="cc-am-btn cc-am-mcp-quick" data-mcp-srv="' + esc(nm) + '">+ ' + esc(nm) + ' <span style="opacity:.65;font-size:10px">(' + esc(st) + ')</span></button>';
          }).join("");

      rightTabBody =
        '<div class="cc-am-row" style="justify-content:space-between">' +
        '  <span class="cc-am-label">' + esc(ko ? "기능별 MCP 서버 바인딩 (이 에이전트가 어떤 기능에 어떤 MCP를 쓰는지 지정)" : "Per-Function MCP Bindings") + '</span>' +
        '  <button type="button" class="cc-am-btn is-primary" id="ccAmAddMcpBtn">+ ' + esc(ko ? "MCP 기능 매핑 추가" : "Add MCP Binding") + '</button>' +
        '</div>' +
        '<div style="display:flex;flex-direction:column;gap:8px">' + mcpCardsHtml + '</div>' +
        '<div class="cc-am-div" style="margin-top:6px">' + esc(ko ? "워크스페이스 / 전역 MCP 서버 빠른 연결 (" + availMcps.length + ")" : "Quick Bind Configured MCP Servers (" + availMcps.length + ")") + '</div>' +
        '<div style="display:flex;flex-wrap:wrap;gap:6px">' + quickChips + '</div>';
    } else if (state.activeTab === "a2a") {
      // Tab 4: A2A Protocol Communication, AgentCard & Verification
      var pickLatestA2a = (discInfo && (!verInfo || (discInfo.seq || 0) > (verInfo.seq || 0) || ((discInfo.seq || 0) === (verInfo.seq || 0) && (discInfo.ts || 0) >= (verInfo.ts || 0)))) ? discInfo : verInfo;
      var cardObj = (pickLatestA2a && pickLatestA2a.card) || (discInfo && discInfo.card) || (verInfo && verInfo.card) || (state.agentCards && state.agentCards[agent.id]) || null;
      var verBadge = '<span style="color:var(--muted,#94a3b8)">' + esc(ko ? "AgentCard 및 A2A 통신을 확인하세요." : "Discover or verify A2A endpoint & AgentCard.") + '</span>';
      var activeCheck = pickLatestA2a;
      if (activeCheck) {
        if (activeCheck.pending) {
          verBadge = '<span>⏳ ' + esc(ko ? "A2A 프로토콜 확인 중..." : "Checking A2A endpoint...") + '</span>';
        } else {
          var vCol = activeCheck.ok ? "var(--cc-ok,#34d399)" : "var(--cc-err,#f87171)";
          verBadge = '<span style="color:' + vCol + ';font-weight:700">' +
            (activeCheck.ok ? "● " : "✕ ") + esc(activeCheck.message || "") +
            (activeCheck.latencyMs != null ? (" (" + activeCheck.latencyMs + "ms)") : "") + '</span>';
        }
      }
      var localSrvHtml = "";
      if (state.localA2aServer) {
        var ls = state.localA2aServer;
        // BUG-114: "설정 → 에이전트 · A2A에서 켜기"로 다른 창을 가리키던 자리 — 위 정책 줄에 직접
        // 토글이 생겼으니 더는 다른 창을 가리키지 않는다.
        var lsText = ls.running
          ? ("● " + (ko ? "로컬 A2A 서버 실행 중: " : "Local A2A Server running: ") + ls.url)
          : (ls.error
            ? ("✕ " + (ko ? "로컬 A2A 서버 오류: " : "Local A2A Server error: ") + ls.error)
            : (ko ? "로컬 A2A 서버 중지됨 (위에서 켜기)" : "Local A2A Server stopped (turn it on above)"));
        localSrvHtml = '<div class="cc-am-test-box" style="margin-bottom:4px">' +
          '<span style="font-weight:600;color:' + (ls.running ? "var(--cc-ok,#34d399)" : (ls.error ? "var(--cc-err,#f87171)" : "var(--muted,#94a3b8)")) + '">' + esc(lsText) + '</span>' +
          (ls.running && ls.token
            ? '<div style="display:flex;align-items:center;gap:6px;margin-top:6px">' +
              '<span style="color:var(--muted,#94a3b8)">' + esc(ko ? "토큰(신뢰하는 원격 에이전트에 똑같이 설정):" : "Token (set the same value on a trusted remote agent):") + '</span>' +
              '<input type="text" readonly id="ccAmLocalSrvToken" value="' + esc(ls.token) + '" style="flex:1 1 160px;font-family:monospace;min-height:24px;padding:2px 6px"/>' +
              '<button type="button" class="cc-am-btn" id="ccAmCopyTokenBtn">' + esc(ko ? "복사" : "Copy") + '</button>' +
              '</div>'
            : "") +
          '</div>';
      }
      var tasksHtml = (state.recentA2aTasks || []).slice(0, 8).map(function (t) {
        var stCol = t.ok ? "var(--cc-ok,#34d399)" : "var(--cc-err,#f87171)";
        return (
          '<div class="cc-am-skill-item" style="justify-content:space-between">' +
          '  <div class="cc-am-skill-info">' +
          '    <div class="cc-am-skill-name"><span style="color:' + stCol + '">' + (t.ok ? "●" : "✕") + '</span> ' + esc(t.fromAgent || "main") + ' → ' + esc(t.toName || t.toAgent) + ' <span style="opacity:.65">[' + esc(t.stage) + ' · ' + esc(t.transport) + ']</span></div>' +
          '    <div class="cc-am-skill-desc">' + esc(t.state) + ' · ' + esc(t.latencyMs) + 'ms · ' + esc(t.summary || t.error || "") + '</div>' +
          '  </div>' +
          '</div>'
        );
      }).join("");
      if (!tasksHtml) {
        tasksHtml = '<div style="color:var(--muted,#94a3b8);font-size:11px;padding:4px">' + esc(ko ? "기록된 A2A 태스크가 없습니다." : "No recent A2A tasks logged.") + '</div>';
      }

      var bindingField =
        '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "프로토콜 바인딩" : "Protocol Binding") + '</span>' +
        '    <select class="cc-am-select" id="ccAmA2aBinding">' +
        '      <option value="JSONRPC"' + (agentA2a.protocol_binding !== "HTTP+JSON" ? " selected" : "") + '>JSONRPC (POST / · message/send)</option>' +
        '      <option value="HTTP+JSON"' + (agentA2a.protocol_binding === "HTTP+JSON" ? " selected" : "") + '>HTTP+JSON (REST · /message:send)</option>' +
        '    </select>' +
        '  </div>';
      // 메인 대화는 저장된 전송 방식을 읽지 않는다 — 고를 수 있게 두면 원격으로 도는 것처럼 보인다. 저장된 값은 건드리지 않는다.
      // 바인딩은 메인의 AgentCard 에도 적히므로 남긴다.
      var transportFields = isMain
        ? blueNote(ko ? "메인 에이전트는 항상 이 앱에서 실행됩니다. 원격 A2A 서버 호출은 하위 에이전트에서만 고를 수 있습니다." : "The main agent always runs in this app. Only sub-agents can call a remote A2A server.") +
          bindingField
        :
        '<div class="cc-am-grid2">' +
        '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "A2A 전송 방식" : "A2A Transport") + '</span>' +
        '    <select class="cc-am-select" id="ccAmA2aTransport">' +
        '      <option value="a2a_local"' + (agentA2a.transport !== "a2a_remote" ? " selected" : "") + '>' + esc(ko ? "로컬 A2A 버스 (자체 LLM + MCP)" : "Local A2A Bus (LLM + MCP)") + '</option>' +
        '      <option value="a2a_remote"' + (agentA2a.transport === "a2a_remote" ? " selected" : "") + '>' + esc(ko ? "원격 A2A 서버 직접 호출 (a2a_remote)" : "Remote A2A Server (a2a_remote)") + '</option>' +
        '    </select>' +
        '  </div>' +
        bindingField +
        '</div>' +
        '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "원격 A2A Endpoint URL (a2a_remote 또는 스텁 a2a-stub://label)" : "Remote A2A Endpoint URL (http(s)://... or a2a-stub://...)") + '</span>' +
        '  <input class="cc-am-input" id="ccAmA2aEndpoint" type="text" placeholder="https://agent.example.com/a2a" value="' + esc(agentA2a.endpoint_url || "") + '"/>' +
        '</div>' +
        '<div class="cc-am-grid2">' +
        '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "AgentCard URL (비우면 /.well-known/agent-card.json)" : "AgentCard URL Override") + '</span>' +
        '    <input class="cc-am-input" id="ccAmA2aCardUrl" type="text" placeholder="/.well-known/agent-card.json" value="' + esc(agentA2a.agent_card_url || "") + '"/>' +
        '  </div>' +
        '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "A2A 인증 참조 (env:VAR / keychain:ID)" : "A2A Auth Ref") + '</span>' +
        '    <input class="cc-am-input" id="ccAmA2aAuthRef" type="text" placeholder="env:A2A_TOKEN" value="' + esc(agentA2a.auth_ref || "") + '"/>' +
        '  </div>' +
        '</div>';

      rightTabBody =
        localSrvHtml +
        transportFields +
        '<div class="cc-am-row" style="flex-wrap:wrap">' +
        // 에이전트별 스위치는 원격 호출만 막는다(엔진) — 로컬·메인에는 두지 않는다.
        (!isMain && agentA2a.transport === "a2a_remote"
          ? '  <label style="display:inline-flex;align-items:center;gap:6px"><input type="checkbox" id="ccAmA2aAgentOn"' + (agentA2a.enabled !== false ? " checked" : "") + '/> ' + esc(ko ? "이 에이전트의 원격 A2A 호출 사용" : "Allow remote A2A calls for this agent") + '</label>'
          : "") +
        (isMain ? "" : '  <label style="display:inline-flex;align-items:center;gap:6px"><input type="checkbox" id="ccAmA2aVerifyCall"' + (agentA2a.verify_card_on_call ? " checked" : "") + '/> ' + esc(ko ? "호출 전 AgentCard 검증" : "Verify AgentCard before call") + '</label>') +
        '  <label style="display:inline-flex;align-items:center;gap:6px"><input type="checkbox" id="ccAmA2aGlobalLog"' + (a2aGlobal.record_task_log !== false ? " checked" : "") + '/> ' + esc(ko ? "A2A 태스크 로그 기록 (a2a-tasks.jsonl)" : "Log A2A tasks") + '</label>' +
        '</div>' +
        '<div class="cc-am-test-box">' +
        '  <div style="flex:1;min-width:140px">' + verBadge + '</div>' +
        '  <div class="cc-am-row" style="gap:6px">' +
        '    <button type="button" class="cc-am-btn" id="ccAmA2aDiscoverBtn">🔍 ' + esc(ko ? "Card 탐색" : "Discover Card") + '</button>' +
        '    <button type="button" class="cc-am-btn is-primary" id="ccAmA2aVerifyBtn">✓ ' + esc(ko ? "A2A 통신 확인" : "Verify A2A") + '</button>' +
        '  </div>' +
        '</div>' +
        '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "A2A AgentCard 미리보기 (/.well-known/agent-card.json 규격)" : "AgentCard Preview (A2A v1)") + '</span>' +
        '  <textarea class="cc-am-textarea" id="ccAmA2aCardJson" readonly style="min-height:130px">' + esc(cardObj ? JSON.stringify(cardObj, null, 2) : "{}") + '</textarea>' +
        '</div>' +
        '<div class="cc-am-row" style="justify-content:space-between;margin-top:4px">' +
        '  <span class="cc-am-label">' + esc(ko ? "최근 A2A 통신/검증 태스크" : "Recent A2A Tasks") + '</span>' +
        '  <button type="button" class="cc-am-mini-btn" id="ccAmA2aRefreshTasks">↻ ' + esc(ko ? "새로고침" : "Refresh") + '</button>' +
        '</div>' +
        '<div style="display:flex;flex-direction:column;gap:5px">' + tasksHtml + '</div>';
    } else {
      // Tab 5: System Prompt & Constraints
      var reqTools = [];
      var bSet = {};
      (agent.skills || []).forEach(function (sk) {
        if (sk.enabled === false) return;
        (state.availableSkills || []).forEach(function (m) {
          if (m.skill_id === sk.skill_id || m.source_path === sk.source_path) {
            (m.required_tools || []).forEach(function (t) {
              if (!bSet[t]) { bSet[t] = true; reqTools.push(t); }
            });
          }
        });
      });
      rightTabBody =
        '<div class="cc-am-field">' +
        '  <span class="cc-am-label">' + esc(ko ? "시스템 프롬프트 / 페르소나 지시문" : "System Prompt / Persona Instructions") + '</span>' +
        '  <textarea class="cc-am-textarea" id="ccAmSysPrompt" placeholder="' + esc(ko ? "이 에이전트의 역할, 제약, 출력 형식을 지시합니다..." : "Define persona, constraints, and output format...") + '">' + esc(agent.system_prompt || "") + '</textarea>' +
        '</div>' +
        '<div class="cc-am-grid2">' +
        '  <div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "타임아웃 (초)" : "Timeout (sec)") + '</span><input class="cc-am-input" id="ccAmTimeout" type="number" min="5" max="' + (isMain ? 86400 : 600) + '" value="' + esc(srv.timeout_sec != null ? srv.timeout_sec : 60) + '"/></div>' +
        (!isMain
          ? '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "최대 재시도 (Max Retries)" : "Max Retries") + '</span><input class="cc-am-input" id="ccAmRetries" type="number" min="0" max="5" value="' + esc(agent.max_retries != null ? agent.max_retries : 2) + '"/></div>'
          : '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "기본 역할" : "Role") + '</span><input class="cc-am-input" type="text" value="Orchestrator (Main)" disabled/></div>') +
        '</div>' +
        (!isMain ? toolAccessFieldHtml(agent, ko) : "") +
        (!isMain ? '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "최대 도구 라운드 (1~100, 비우면 공통값)" : "Max tool rounds (1-100, empty = common value)") + '</span><input class="cc-am-input" id="ccAmRounds" type="number" min="1" max="100" placeholder="' + esc(String((cfg.routing_policy || {}).sub_agent_max_tool_rounds || 30)) + '" value="' + esc(agent.max_tool_rounds ? agent.max_tool_rounds : "") + '"/></div>' : "") +
        '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "바인딩 스킬이 선언한 도구 (참고용 — 강제되지 않음. 하위 에이전트의 도구는 위의 작업 권한과 MCP 바인딩이 정합니다)" : "Tools declared by bound skills (informational, not enforced — a sub-agent's tools come from the work access above and its MCP bindings)") + '</span>' +
        '<div class="cc-am-test-box">' + esc(reqTools.length ? reqTools.join(", ") : (ko ? "없음 (순수 텍스트/MCP 위임 실행)" : "None (text / bound MCP execution)")) + '</div></div>';
    }

    // 하위 에이전트의 작업 폴더 권한 등급 — 엔진이 등급별로 도구를 준다(`ToolAccess`).
    // 작업 폴더 도구는 로컬 OpenAI 호환 서버의 에이전트만 받는다(엔진 `sub_agent_reads_workspace`). 메인 서버를 따르면 메인의 종류를 모른다.
    function noWorkspaceTools(agent) {
      var srv = agent.server || {};
      var remote = agent.a2a && String(agent.a2a.transport || "").toLowerCase() === "a2a_remote";
      return remote || (!srv.inherit_main && srv.provider_type && srv.provider_type !== "openai_compatible");
    }

    function toolAccessFieldHtml(agent, ko) {
      var cur = agent.tool_access || "READ";
      var opts = [
        ["READ", ko ? "읽기 전용 (파일 읽기 · git diff)" : "Read-only (read files, git diff)"],
        ["READ_DOCS", ko ? "읽기 + 새 문서·계획 파일 쓰기" : "Read + write NEW doc/plan files"],
        ["READ_EXEC", ko ? "읽기 + 허용된 빌드·테스트 명령 실행" : "Read + run allow-listed build/test commands"],
        ["READ_WRITE", ko ? "격리 워크트리에서 파일 수정 (메인이 병합해야 반영)" : "Edit files in an isolated worktree (main merges)"]
      ];
      return '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "작업 폴더 권한" : "Work access") + '</span>' +
        '<select class="cc-am-select" id="ccAmToolAccess">' +
        opts.map(function (o) { return '<option value="' + o[0] + '"' + (cur === o[0] ? " selected" : "") + '>' + esc(o[1]) + '</option>'; }).join("") +
        '</select>' +
        (noWorkspaceTools(agent) ? '<span class="cc-am-hint" style="font-size:11px;color:var(--cc-warn,#fbbf24)">' + esc(ko ? "이 에이전트의 서버(OpenAI 호환이 아님)에서는 작업 폴더 도구가 없어 위 권한이 적용되지 않습니다." : "This agent's server is not OpenAI-compatible, so it gets no workspace tools and the access above has no effect.") + '</span>' : "") +
        '<span class="cc-am-hint" style="font-size:11px;opacity:.75">' + esc(ko ? "쓰기·실행은 승인 없이 도는 모드(AUTO·전체 권한)에서만 동작하고, 읽기 전용·계획 모드에서는 읽기만 됩니다. 수정 권한은 메인과 같은 서버를 쓰는 에이전트만 적용됩니다." : "Writing and running only work in modes that run without approval (AUTO / full access); read-only and plan modes allow reading only. Edit access applies to agents that share the main server.") + '</span></div>';
    }

    // Mode segment (Sub-agent only)
    var modeHtml = "";
    if (!isMain) {
      var m = agent.execution_mode || "AUTO";
      var stg = agent.execution_stage || "PRE_PROCESS";
      modeHtml =
        '<div class="cc-am-seg" role="radiogroup" aria-label="Execution Mode">' +
        '  <button type="button" class="cc-am-seg-btn' + (m === "ALWAYS_ON" ? " is-on" : "") + '" data-set-mode="ALWAYS_ON">' + esc(ko ? "사용 (ON)" : "ALWAYS ON") + '</button>' +
        '  <button type="button" class="cc-am-seg-btn' + (m === "AUTO" ? " is-auto" : "") + '" data-set-mode="AUTO">' + esc(ko ? "자동선택 (AUTO)" : "AUTO") + '</button>' +
        '  <button type="button" class="cc-am-seg-btn' + (m === "DISABLED" ? " is-off" : "") + '" data-set-mode="DISABLED">' + esc(ko ? "비사용 (OFF)" : "DISABLED") + '</button>' +
        '</div>' +
        (m === "ALWAYS_ON"
          ? '<div class="cc-am-row"><span class="cc-am-label" style="white-space:nowrap">' + esc(ko ? "실행 단계" : "Stage") + '</span>' +
            '<select class="cc-am-select" id="ccAmStageSelect">' +
            '  <option value="PRE_PROCESS"' + (stg === "PRE_PROCESS" ? " selected" : "") + '>' + esc(ko ? "PRE_PROCESS — 메인 호출 전 사전 처리" : "PRE_PROCESS — Before main") + '</option>' +
            '  <option value="PARALLEL"' + (stg === "PARALLEL" ? " selected" : "") + '>' + esc(ko ? "PARALLEL — 메인과 동시 병렬 실행" : "PARALLEL — Concurrent with main") + '</option>' +
            '  <option value="POST_PROCESS"' + (stg === "POST_PROCESS" ? " selected" : "") + '>' + esc(ko ? "POST_PROCESS — 메인 초안 사후 검증" : "POST_PROCESS — Post-verify draft") + '</option>' +
            '</select></div>'
          : "");
    }

    var skEnabledN = (agent.skills || []).filter(function (x) { return x.enabled !== false; }).length;
    var mcpEnabledN = (agent.mcp_bindings || []).filter(function (x) { return x.enabled !== false; }).length;

    var keptView = captureView(bd);
    bd.innerHTML =
      '<div class="cc-am-win">' +
      '  <div class="cc-am-head">' +
      '    <div class="cc-am-title-wrap">' +
      '      <span class="cc-am-title">🤖 ' + esc(ko ? "에이전트 · MCP · A2A 관리" : "Agent · MCP · A2A Manager") + (state.dirty ? " " + DIRTY_MARK : "") + '</span>' +
      '      <label class="cc-am-toggle' + (cfg.enabled ? " is-on" : "") + '" id="ccAmMasterToggle">' +
      '        <input type="checkbox" id="ccAmEnabledChk"' + (cfg.enabled ? " checked" : "") + ' style="margin:0"/>' +
      '        <span>' + esc(cfg.enabled ? (ko ? "멀티에이전트 활성" : "Multi-Agent ON") : (ko ? "비활성 (단일 모드)" : "Disabled (Single)")) + '</span>' +
      '      </label>' +
      '    </div>' +
      '    <div class="cc-am-actions">' +
      '      <button type="button" class="cc-am-btn" id="ccAmAddSubTop">+ ' + esc(ko ? "하위 에이전트 추가" : "Add Sub-Agent") + '</button>' +
      '      <button type="button" class="cc-am-btn" id="ccAmImportBtn">' + esc(ko ? "불러오기" : "Import") + '</button>' +
      '      <input type="file" id="ccAmImportInput" accept=".json,application/json" style="display:none"/>' +
      '      <button type="button" class="cc-am-btn" id="ccAmExportBtn">' + esc(ko ? "내보내기" : "Export") + '</button>' +
      '      <button type="button" class="cc-am-btn is-primary" id="ccAmSaveBtn"' + (state.saving ? " disabled" : "") + '>💾 ' + esc(ko ? "저장" : "Save") + '</button>' +
      '      <button type="button" class="cc-am-btn" id="ccAmCloseBtn" title="ESC">✕</button>' +
      '    </div>' +
      '  </div>' +
      '  <div class="cc-am-policy">' +
      '    <label>' + esc(ko ? "최대 병렬" : "Max Parallel") + ' <input type="number" id="ccAmPolPar" min="1" max="16" value="' + esc(pol.max_parallel_sub_agents || 3) + '"/></label>' +
      '    <label>' + esc(ko ? "기본 타임아웃(초)" : "Default Timeout(s)") + ' <input type="number" id="ccAmPolTo" min="5" max="600" value="' + esc(pol.sub_agent_timeout_sec || 60) + '"/></label>' +
      '    <label>' + esc(ko ? "도구 라운드" : "Tool rounds") + ' <input type="number" id="ccAmPolRounds" min="1" max="100" placeholder="30" value="' + esc(pol.sub_agent_max_tool_rounds || "") + '" style="width:64px"/></label>' +
      '    <label><input type="checkbox" id="ccAmPolFb"' + (pol.fallback_to_main_on_sub_error !== false ? " checked" : "") + '/> ' + esc(ko ? "서브 오류 시 메인 폴백" : "Fallback to Main") + '</label>' +
      '    <label><input type="checkbox" id="ccAmPolA2aVerify"' + (a2aGlobal.verify_cards_before_dispatch ? " checked" : "") + '/> ' + esc(ko ? "A2A 사전 검증" : "A2A Pre-Verify") + '</label>' +
      '    <label><input type="checkbox" id="ccAmPolLocalSrv"' + (a2aGlobal.local_server_enabled ? " checked" : "") + '/> ' + esc(ko ? "로컬 A2A HTTP 서버 (하위 에이전트 id 로만 호출 가능)" : "Local A2A HTTP Server (sub-agents only, addressed by id)") + '</label>' +
      '    <label>' + esc(ko ? "포트" : "Port") + ' <input type="number" id="ccAmPolLocalPort" min="1024" max="65535" value="' + esc(a2aGlobal.local_server_port || 18790) + '" style="width:72px"/></label>' +
      '    <label><input type="checkbox" id="ccAmPolRecordLog"' + (a2aGlobal.record_task_log !== false ? " checked" : "") + '/> ' + esc(ko ? "A2A 통신 이력 기록" : "Record A2A Task Log") + '</label>' +
      '    <label><input type="checkbox" id="ccAmPolToken"' + (a2aGlobal.require_token ? " checked" : "") + '/> ' + esc(ko ? "다른 프로그램의 접근을 토큰으로 제한" : "Restrict access with a token") + '</label>' +
      '<span id="ccAmToastSlot" style="display:contents">' + toastHtml() + '</span>' +
      '  </div>' +
      (state.loadWarning
        ? '<div class="cc-am-policy" style="background:rgba(248,113,113,.12);color:var(--cc-err,#fca5a5);border-bottom-color:rgba(248,113,113,.35)">⚠ ' + esc(state.loadWarning) + '</div>'
        : "") +
      '  <div class="cc-am-mobile-tabs">' +
      '    <button type="button" class="cc-am-mtab' + (state.mobilePane === "list" ? " is-active" : "") + '" data-mpane="list">' + esc(ko ? "목록" : "List") + '</button>' +
      '    <button type="button" class="cc-am-mtab' + (state.mobilePane === "map" ? " is-active" : "") + '" data-mpane="map">' + esc(ko ? "연결 맵" : "Graph") + '</button>' +
      '    <button type="button" class="cc-am-mtab' + (state.mobilePane === "inspector" ? " is-active" : "") + '" data-mpane="inspector">' + esc(ko ? "상세 설정" : "Inspector") + '</button>' +
      '  </div>' +
      '  <div class="cc-am-body">' +
      '    <section class="cc-am-pane cc-am-left' + (state.mobilePane === "list" ? " is-mobile-active" : "") + '">' +
      '      <div class="cc-am-pane-head"><span>' + esc(ko ? "에이전트 계층 트리" : "Agent Hierarchy") + '</span></div>' +
      '      <div class="cc-am-scroll">' + leftHtml + '</div>' +
      '    </section>' +
      '    <section class="cc-am-pane cc-am-center' + (state.mobilePane === "map" ? " is-mobile-active" : "") + '">' +
      '      <div class="cc-am-pane-head"><span>' + esc(ko ? "비주얼 연결 맵 · 실시간 A2A 상태" : "Visual Map · A2A Status") + '</span><span style="font-weight:400">' + esc(ko ? "노드 클릭 시 편집" : "Click node to edit") + '</span></div>' +
      '      <div class="cc-am-map-wrap">' +
      buildGraphSvg() +
      '        <div class="cc-am-legend">' +
      '          <span><strong style="color:#10b981">━━</strong> ' + esc(ko ? "사용(ON)" : "ALWAYS ON") + '</span>' +
      '          <span><strong style="color:#3b82f6">╌╌</strong> ' + esc(ko ? "자동선택(AUTO)" : "AUTO") + '</span>' +
      '          <span><strong style="color:#64748b">···</strong> ' + esc(ko ? "비사용(OFF · 토큰 0)" : "DISABLED") + '</span>' +
      '        </div>' +
      '      </div>' +
      '    </section>' +
      '    <section class="cc-am-pane cc-am-right' + (state.mobilePane === "inspector" ? " is-mobile-active" : "") + '">' +
      '      <div class="cc-am-insp-head">' +
      '        <div class="cc-am-row">' +
      '          <input class="cc-am-input" id="ccAmAgentName" type="text" style="font-weight:700" value="' + esc(agent.name || "") + '" placeholder="' + esc(ko ? "에이전트 이름" : "Agent Name") + '"/>' +
      (!isMain
        ? '<button type="button" class="cc-am-btn" id="ccAmDupBtn" title="' + esc(ko ? "복제" : "Duplicate") + '">⧉</button>' +
          '<button type="button" class="cc-am-btn is-danger" id="ccAmDelBtn" title="' + esc(ko ? "삭제" : "Delete") + '">🗑</button>'
        : '<span class="cc-am-badge m-main" style="padding:4px 8px">MAIN</span>') +
      '        </div>' +
      '        <input class="cc-am-input" id="ccAmAgentRole" type="text" value="' + esc(agent.role || "") + '" placeholder="' + esc(ko ? "역할 / 수행 기능 (예: 보안 패치 검증 · DB 스키마 분석)" : "Role / Responsibility (e.g. Security audit, DB inspection)") + '"/>' +
      '        <textarea class="cc-am-input cc-am-desc-ta" id="ccAmAgentDesc" rows="2" placeholder="' + esc(ko ? "상세 설명 (AUTO 라우팅 및 A2A AgentCard 설명에 사용)" : "Detailed description (used for AUTO routing & A2A AgentCard)") + '">' + esc(agent.description || "") + '</textarea>' +
      modeHtml +
      '      </div>' +
      '      <div class="cc-am-tabs" style="overflow-x:auto">' +
      '        <button type="button" class="cc-am-tab' + (state.activeTab === "server" ? " is-active" : "") + '" data-tab="server">' + esc(ko ? "서버 · 모델" : "Server") + '</button>' +
      '        <button type="button" class="cc-am-tab' + (state.activeTab === "skills" ? " is-active" : "") + '" data-tab="skills">' + esc(ko ? "스킬" : "Skills") + ' (' + skEnabledN + ')</button>' +
      '        <button type="button" class="cc-am-tab' + (state.activeTab === "mcp" ? " is-active" : "") + '" data-tab="mcp">MCP (' + mcpEnabledN + ')</button>' +
      '        <button type="button" class="cc-am-tab' + (state.activeTab === "a2a" ? " is-active" : "") + '" data-tab="a2a">' + esc(ko ? "A2A 통신" : "A2A") + '</button>' +
      '        <button type="button" class="cc-am-tab' + (state.activeTab === "prompt" ? " is-active" : "") + '" data-tab="prompt">' + esc(ko ? "프롬프트" : "Prompt") + '</button>' +
      '      </div>' +
      '      <div class="cc-am-scroll">' + rightTabBody + '</div>' +
      '    </section>' +
      '  </div>' +
      '  <div class="cc-am-runs" id="ccAmRuns">' + runsPanelHtml() + '</div>' +
      '</div>';

    bindEvents(bd, sel);
    Array.prototype.forEach.call(bd.querySelectorAll("input[type=number]"), function (input) {
      var held = state.invalid[numberKey(input)];
      if (held) input.value = held.raw;
      checkNumber(input, Boolean(held), Boolean(held));
    });
    var runsBox = bd.querySelector("#ccAmRuns");
    if (runsBox) bindRunsPanel(runsBox);
    restoreView(bd, keptView);
  }

  // 체크박스 · 버튼 하나를 눌러도 창 전체를 다시 그린다 — 보던 위치(스크롤)와 포커스를 이어 받는다.
  // 에이전트 · 탭 · 모바일 화면이 바뀐 경우는 새 화면이므로 맨 위에서 시작한다.
  var lastViewKey = "";
  function viewKey() {
    return [state.selectedId, state.activeTab, state.mobilePane].join("|");
  }
  function focusSelector(node) {
    if (!node || node === document.body || !node.tagName) return "";
    if (node.id) return "#" + node.id;
    var sel = node.tagName.toLowerCase();
    var cls = (node.getAttribute("class") || "").split(/\s+/).filter(Boolean)[0];
    if (cls) sel += "." + cls;
    var attrs = node.attributes || [];
    for (var i = 0; i < attrs.length; i++) {
      if (/^data-/.test(attrs[i].name)) sel += "[" + attrs[i].name + '="' + String(attrs[i].value).replace(/"/g, '\\"') + '"]';
    }
    return sel;
  }
  function captureView(bd) {
    var key = viewKey();
    var view = { same: key === lastViewKey, scrolls: [], focus: "", sel: null };
    lastViewKey = key;
    if (view.same) Array.prototype.forEach.call(bd.querySelectorAll(".cc-am-scroll"), function (node) { view.scrolls.push(node.scrollTop); });
    var active = document.activeElement;
    if (active && bd.contains(active)) {
      view.focus = focusSelector(active);
      if (view.same && typeof active.selectionStart === "number") view.sel = [active.selectionStart, active.selectionEnd];
    }
    return view;
  }
  function restoreView(bd, view) {
    if (!view) return;
    Array.prototype.forEach.call(bd.querySelectorAll(".cc-am-scroll"), function (node, i) {
      if (view.scrolls[i]) node.scrollTo({ top: view.scrolls[i], behavior: "instant" });
    });
    if (!view.focus) return;
    var target = null;
    try { target = bd.querySelector(view.focus); } catch (e) { target = null; }
    if (!target) return;
    try { target.focus({ preventScroll: true }); } catch (e) { /* 포커스를 못 옮겨도 화면은 그대로다 */ }
    if (view.sel && typeof target.setSelectionRange === "function") {
      try { target.setSelectionRange(view.sel[0], view.sel[1]); } catch (e) { /* 선택 범위가 없는 입력 */ }
    }
  }

  function bindEvents(bd, sel) {
    var cfg = state.config;
    var agent = sel.agent;
    var isMain = sel.isMain;

    var closeBtn = bd.querySelector("#ccAmCloseBtn");
    if (closeBtn) closeBtn.addEventListener("click", closeModal);

    var enChk = bd.querySelector("#ccAmEnabledChk");
    if (enChk) enChk.addEventListener("change", function () {
      cfg.enabled = !!enChk.checked;
      state.dirty = true;
      render();
    });

    var restoreBtn = bd.querySelector("#ccAmRestoreBuiltins");
    if (restoreBtn) restoreBtn.addEventListener("click", restoreBuiltins);

    ["#ccAmAddSubTop", "#ccAmAddSubLeft"].forEach(function (q) {
      var b = bd.querySelector(q);
      if (b) b.addEventListener("click", addSubAgent);
    });

    var saveBtn = bd.querySelector("#ccAmSaveBtn");
    if (saveBtn) saveBtn.addEventListener("click", function () {
      if (state.saving) return;
      var wrong = Object.keys(state.invalid).map(function (key) { return state.invalid[key]; }).filter(function (v) {
        return /^ccAmPol/.test(v.id) || v.agent === cfg.main_agent.id || (cfg.sub_agents || []).some(function (s) { return sameId(s.id, v.agent); });
      })[0];
      if (wrong) {
        // 다른 탭 · 에이전트의 칸이면 그리로 가서 보인다.
        state.selectedId = wrong.agent;
        state.activeTab = wrong.tab;
        state.mobilePane = "inspector";
        render();
        var field = document.querySelector("#connectAgentManagerModal #" + wrong.id);
        if (!field) {
          // 그사이 없어진 칸(켜기 설정을 끔 등)은 잊고 저장한다.
          delete state.invalid[numberKey(wrong)];
          document.querySelector("#connectAgentManagerModal #ccAmSaveBtn").click();
          return;
        }
        field.focus();
        showToast(ko ? "범위를 벗어난 칸이 있어 저장하지 않았습니다. 그 칸을 고쳐 주세요." : "Not saved: a number is out of range. Fix that field first.", true);
        return;
      }
      // 저장 응답이 새 설정을 싣고 오므로, 그 전에 온 응답은 버린다.
      state.lateLoad = null;
      var sent = JSON.stringify(cfg);
      state.saving = sent;
      saveBtn.disabled = true;
      postHost({ type: "agentManager:save", config: cfg });
      // 응답이 끝내 오지 않아도 단추는 다시 눌려야 한다.
      setTimeout(function () {
        if (state.saving === sent) { state.saving = null; redraw(); }
      }, 15000);
    });

    var exportBtn = bd.querySelector("#ccAmExportBtn");
    if (exportBtn) exportBtn.addEventListener("click", function () {
      var blob = new Blob([JSON.stringify(Object.assign({}, cfg, { savedRevision: undefined }), null, 2)], { type: "application/json" });
      var url = URL.createObjectURL(blob);
      var a = document.createElement("a");
      a.href = url;
      a.download = "agents_config.json";
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      setTimeout(function () { URL.revokeObjectURL(url); }, 1000);
      showToast(ko ? "내보냈습니다. API 키는 참조만 들어가고, 모델 서버의 실행 인자와 환경 변수는 적힌 그대로 들어갑니다."
        : "Exported. API keys are references only; model server arguments and environment variables are included as written.", false);
    });

    var impBtn = bd.querySelector("#ccAmImportBtn");
    var impIn = bd.querySelector("#ccAmImportInput");
    if (impBtn && impIn) {
      impBtn.addEventListener("click", function () { impIn.click(); });
      impIn.addEventListener("change", function () {
        var f = impIn.files && impIn.files[0];
        if (!f) return;
        var reader = new FileReader();
        reader.onload = function () {
          try {
            importConfig(JSON.parse(String(reader.result || "{}")));
          } catch (e) {
            showToast((ko ? "JSON 불러오기 실패: " : "Import failed: ") + e.message, true);
          }
        };
        reader.readAsText(f);
        impIn.value = ""; // 같은 파일을 다시 골라도 읽는다
      });
    }

    // Policy controls
    var pPar = bd.querySelector("#ccAmPolPar");
    var pTo = bd.querySelector("#ccAmPolTo");
    var pFb = bd.querySelector("#ccAmPolFb");
    var pRounds = bd.querySelector("#ccAmPolRounds");
    if (pRounds) pRounds.addEventListener("change", function () { cfg.routing_policy = cfg.routing_policy || {}; cfg.routing_policy.sub_agent_max_tool_rounds = toolRounds(pRounds.value); pRounds.value = cfg.routing_policy.sub_agent_max_tool_rounds || ""; state.dirty = true; });
    if (pPar) pPar.addEventListener("change", function () { cfg.routing_policy = cfg.routing_policy || {}; cfg.routing_policy.max_parallel_sub_agents = Math.max(1, Math.min(16, parseInt(pPar.value, 10) || 3)); state.dirty = true; });
    if (pTo) pTo.addEventListener("change", function () { cfg.routing_policy = cfg.routing_policy || {}; cfg.routing_policy.sub_agent_timeout_sec = Math.max(5, Math.min(600, parseInt(pTo.value, 10) || 60)); state.dirty = true; });
    if (pFb) pFb.addEventListener("change", function () { cfg.routing_policy = cfg.routing_policy || {}; cfg.routing_policy.fallback_to_main_on_sub_error = !!pFb.checked; state.dirty = true; });

    // 목록 키보드 접근성 — ArrowUp/Down/Home/End 로 이동, Enter/Space 로 선택(role="listbox").
    var kbIds = [cfg.main_agent.id].concat((cfg.sub_agents || []).map(function (s) { return s.id; }));
    bd.querySelectorAll(".cc-am-card[data-select-id]").forEach(function (card) {
      if (state.focusSel && card.getAttribute("data-select-id") === state.selectedId) {
        state.focusSel = false;
        card.focus();
      }
      card.addEventListener("keydown", function (ev) {
        var cur = kbIds.indexOf(card.getAttribute("data-select-id"));
        var nxt = -1;
        if (ev.key === "ArrowDown") nxt = Math.min(kbIds.length - 1, cur + 1);
        else if (ev.key === "ArrowUp") nxt = Math.max(0, cur - 1);
        else if (ev.key === "Home") nxt = 0;
        else if (ev.key === "End") nxt = kbIds.length - 1;
        if (nxt >= 0) {
          ev.preventDefault();
          if (nxt !== cur) {
            state.selectedId = kbIds[nxt];
            state.focusSel = true;
            render();
          }
        } else if (ev.key === "Enter" || ev.key === " ") {
          ev.preventDefault();
          card.click();
        }
      });
    });
    // Mobile pane tabs
    bd.querySelectorAll("[data-mpane]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        state.mobilePane = btn.getAttribute("data-mpane") || "list";
        render();
      });
    });

    // Select agent from cards or SVG nodes
    bd.querySelectorAll("[data-select-id], .cc-am-gnode").forEach(function (elNode) {
      elNode.addEventListener("click", function () {
        var id = elNode.getAttribute("data-select-id") || elNode.getAttribute("data-agent-id");
        if (id) {
          state.selectedId = id;
          state.mobilePane = "inspector";
          render();
        }
      });
    });

    // Policy A2A pre-verify checkbox
    var pA2aVer = bd.querySelector("#ccAmPolA2aVerify");
    if (pA2aVer) pA2aVer.addEventListener("change", function () {
      cfg.a2a.verify_cards_before_dispatch = !!pA2aVer.checked;
      state.dirty = true;
    });

    // BUG-114: 전역 A2A 정책 중 로컬 서버·토큰 보호는 이 창에 없고 ⚙ 설정 → "에이전트 · A2A" 탭에만
    // 있어, 이 전용 창만 쓰는 사용자는 그 기능이 있는지조차 모를 수 있었다 — 여기에도 직접 둔다.
    var pLocalSrv = bd.querySelector("#ccAmPolLocalSrv");
    if (pLocalSrv) pLocalSrv.addEventListener("change", function () { cfg.a2a.local_server_enabled = !!pLocalSrv.checked; state.dirty = true; });
    var pLocalPort = bd.querySelector("#ccAmPolLocalPort");
    if (pLocalPort) pLocalPort.addEventListener("change", function () { cfg.a2a.local_server_port = Math.max(1024, Math.min(65535, parseInt(pLocalPort.value, 10) || 18790)); state.dirty = true; });
    var pRecordLog = bd.querySelector("#ccAmPolRecordLog");
    if (pRecordLog) pRecordLog.addEventListener("change", function () { cfg.a2a.record_task_log = !!pRecordLog.checked; state.dirty = true; });
    var pToken = bd.querySelector("#ccAmPolToken");
    if (pToken) pToken.addEventListener("change", function () { cfg.a2a.require_token = !!pToken.checked; state.dirty = true; });
    var copyTokenBtn = bd.querySelector("#ccAmCopyTokenBtn");
    if (copyTokenBtn) copyTokenBtn.addEventListener("click", function () {
      var tokenIn = bd.querySelector("#ccAmLocalSrvToken");
      if (tokenIn) postHost({ type: "desktop:copyText", text: tokenIn.value });
    });

    // Inspector header inputs (Name, Role, Description)
    var nameIn = bd.querySelector("#ccAmAgentName");
    if (nameIn) nameIn.addEventListener("input", function () { agent.name = nameIn.value; state.dirty = true; });
    var roleIn = bd.querySelector("#ccAmAgentRole");
    if (roleIn) roleIn.addEventListener("input", function () { agent.role = roleIn.value; state.dirty = true; });
    var descIn = bd.querySelector("#ccAmAgentDesc");
    if (descIn) descIn.addEventListener("input", function () { agent.description = descIn.value; state.dirty = true; });

    var dupBtn = bd.querySelector("#ccAmDupBtn");
    if (dupBtn && !isMain) dupBtn.addEventListener("click", function () { duplicateSubAgent(sel.index); });
    var delBtn = bd.querySelector("#ccAmDelBtn");
    if (delBtn && !isMain) delBtn.addEventListener("click", function () { deleteSubAgent(sel.index); });

    // Mode segment buttons
    bd.querySelectorAll("[data-set-mode]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        agent.execution_mode = btn.getAttribute("data-set-mode");
        state.dirty = true;
        render();
      });
    });
    var stgSel = bd.querySelector("#ccAmStageSelect");
    if (stgSel) stgSel.addEventListener("change", function () {
      agent.execution_stage = stgSel.value;
      state.dirty = true;
      render();
    });

    // Inspector tabs
    bd.querySelectorAll("[data-tab]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        state.activeTab = btn.getAttribute("data-tab") || "server";
        render();
      });
    });

    // Tab 1: Server
    var prov = bd.querySelector("#ccAmProvider");
    var burl = bd.querySelector("#ccAmBaseUrl");
    var kref = bd.querySelector("#ccAmKeyRef");
    var kraw = bd.querySelector("#ccAmKeyRaw");
    var saveSecBtn = bd.querySelector("#ccAmSaveSecretBtn");
    var msel = bd.querySelector("#ccAmModelSelect");
    var minp = bd.querySelector("#ccAmModelInput");
    var temp = bd.querySelector("#ccAmTemp");
    var topp = bd.querySelector("#ccAmTopP");
    var maxt = bd.querySelector("#ccAmMaxTok");
    var ctxw = bd.querySelector("#ccAmCtxWin");
    var topk = bd.querySelector("#ccAmTopK");
    var imgsz = bd.querySelector("#ccAmImgSize");
    var inh = bd.querySelector("#ccAmInherit");
    if (inh) inh.addEventListener("change", function () {
      // 이미지 생성 서버는 채팅 서버를 따를 수 없다 — 켜도 엔진이 무시하므로 화면에서도 끈 채로 둔다.
      agent.server.inherit_main = inh.checked && agent.server.provider_type !== "openai_images";
      if (!inh.checked) {
        // 끄는 순간에는 메인이 쓰는 활성 프로필을 고른 상태로 시작한다. 프로필 목록에 없으면 앱 서버 값을 채워 둔다.
        var app = state.appServer || {};
        if (app.profile && findProfile(app.profile) && findProfile(app.profile).model) {
          applyProfile(agent.server, app.profile);
        } else if (!agent.server.base_url) {
          agent.server.provider_type = app.provider || agent.server.provider_type;
          agent.server.base_url = app.baseUrl || "";
          agent.server.model_id = app.model || agent.server.model_id;
        }
      }
      forgetConnection(agent.id);
      state.dirty = true;
      render();
    });
    var profSel = bd.querySelector("#ccAmProfile");
    if (profSel && !isMain) profSel.addEventListener("change", function () {
      applyProfile(agent.server, profSel.value);
      forgetConnection(agent.id);
      state.dirty = true;
      render();
    });
    var testBtn = bd.querySelector("#ccAmTestConnBtn");
    var fetchBtn = bd.querySelector("#ccAmFetchModelsBtn");

    if (prov) prov.addEventListener("change", function () { agent.server.provider_type = prov.value; forgetConnection(agent.id); state.dirty = true; });
    if (burl) burl.addEventListener("input", function () { agent.server.base_url = burl.value.trim(); forgetConnection(agent.id); state.dirty = true; });
    if (kref) kref.addEventListener("input", function () { agent.server.api_key_ref = kref.value.trim(); forgetConnection(agent.id); state.dirty = true; });
    // 창을 다시 그리면(알림이 사라질 때 · 실행 상태) 칸이 새로 만들어진다 — 치던 키를 되살린다.
    if (kraw) {
      kraw.value = state.keyDrafts[agent.id] || "";
      kraw.addEventListener("input", function () { state.keyDrafts[agent.id] = kraw.value; });
    }
    if (saveSecBtn && kraw) saveSecBtn.addEventListener("click", function () {
      var rawVal = kraw.value.trim();
      // 복제한 에이전트는 원본의 키를 함께 가리킨다 — 지우면 다른 쪽도 키를 잃으므로 여기서만 떼어 낸다.
      var sharing = rawVal ? [] : othersUsingKey(agent);
      if (sharing.length) {
        if (!window.confirm(ko
          ? "이 키는 다른 에이전트도 씁니다: " + sharing.join(", ") + "\n저장된 키는 두고 이 에이전트에서만 떼어 낼까요?"
          : "Other agents use this key too: " + sharing.join(", ") + "\nKeep the stored key and detach it from this agent only?")) return;
        agent.server.api_key_ref = "";
        forgetConnection(agent.id);
        state.dirty = true;
        render();
        showToast(ko ? "이 에이전트에서 키를 떼어 냈습니다. [저장]을 눌러 적용하세요." : "Key detached from this agent. Click Save to apply.", false);
        return;
      }
      // 빈 값 저장은 저장해 둔 키를 지운다 — 묻고 나서 보낸다.
      if (!rawVal && !window.confirm(ko ? "입력한 키가 없습니다. 저장해 둔 API 키를 삭제할까요?" : "No key entered. Delete the stored API key?")) return;
      postHost({ type: "agentManager:saveSecret", agentId: agent.id, apiKey: rawVal });
      delete state.keyDrafts[agent.id];
      kraw.value = "";
    });
    // 키 칸에서 Enter 는 [키체인 저장] 과 같다 — 폼 제출(페이지 이동)은 막는다.
    var keyForm = bd.querySelector("#ccAmKeyForm");
    if (keyForm) keyForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      if (saveSecBtn && kraw && kraw.value.trim()) saveSecBtn.click();
    });
    if (msel && minp) {
      msel.addEventListener("change", function () {
        if (msel.value) {
          agent.server.model_id = msel.value;
          minp.value = msel.value;
          forgetConnection(agent.id, true);
          state.dirty = true;
        }
      });
      minp.addEventListener("input", function () { agent.server.model_id = minp.value.trim(); forgetConnection(agent.id, true); state.dirty = true; });
    }
    // RD5-7(실행 QA 5차 2026-12-03): `parseFloat(...) || 기본값` 은 올바른 값 0 도 거짓으로 보고
    // 기본값(0.2 · 0.9)으로 바꿔 저장했다. 숫자가 아닐 때(NaN)만 기본값을 쓴다.
    // 메인의 생성 값을 고치면 "따로 정한 값" 표시를 남긴다 — 연결 자체는 항상 활성 프로필이다.
    // 주소는 이 표시를 모르는 이전 버전이 보는 칸이다.
    function markMainEdited() {
      var app = state.appServer;
      if (!isMain) return;
      agent.server.own_values = true;
      if (!app || !app.baseUrl) return;
      agent.server.provider_type = app.provider || agent.server.provider_type;
      agent.server.base_url = app.baseUrl;
      agent.server.model_id = app.model || "";
      agent.server.api_key_ref = "";
    }
    function numberOr(raw, fallback) {
      var v = parseFloat(raw);
      return Number.isNaN(v) ? fallback : v;
    }
    if (temp) temp.addEventListener("change", function () { agent.server.temperature = numberOr(temp.value, 0.2); markMainEdited(); state.dirty = true; });
    if (topp) topp.addEventListener("change", function () { agent.server.top_p = numberOr(topp.value, 0.9); markMainEdited(); state.dirty = true; });
    if (maxt) maxt.addEventListener("change", function () { agent.server.max_tokens = parseInt(maxt.value, 10) || 2048; markMainEdited(); state.dirty = true; });
    if (topk) topk.addEventListener("change", function () { agent.server.top_k = Math.max(0, parseInt(topk.value, 10) || 0); markMainEdited(); state.dirty = true; });
    if (ctxw) ctxw.addEventListener("change", function () { agent.server.context_window = parseInt(ctxw.value, 10) || 32768; markMainEdited(); state.dirty = true; });
    var launchOn = bd.querySelector("#ccAmLaunchOn");
    if (launchOn) {
      var launchCfg = agent.server.launch = agent.server.launch || {};
      launchOn.addEventListener("change", function () { launchCfg.enabled = launchOn.checked; state.dirty = true; render(); });
      [["#ccAmLaunchProgram", "program"], ["#ccAmLaunchArgs", "args"], ["#ccAmLaunchEnv", "env"]].forEach(function (f) {
        var el = bd.querySelector(f[0]);
        if (el) el.addEventListener("input", function () { launchCfg[f[1]] = el.value.trim(); state.dirty = true; });
      });
      [["#ccAmLaunchIdle", "idle_sec", 0, 86400, 60], ["#ccAmLaunchStart", "startup_timeout_sec", 5, 1800, 180]].forEach(function (f) {
        var el = bd.querySelector(f[0]);
        if (el) el.addEventListener("change", function () {
          launchCfg[f[1]] = Math.round(Math.max(f[2], Math.min(f[3], numberOr(el.value, f[4]))));
          state.dirty = true;
        });
      });
    }
    if (imgsz) imgsz.addEventListener("input", function () { agent.server.image_size = imgsz.value.trim(); state.dirty = true; });

    function triggerProbe() {
      var seq = ++state.reqSeq;
      state.latestConnSeq[agent.id] = seq;
      state.connTest[agent.id] = { testing: true, seq: seq };
      render();
      var probeServer = agent.server;
      var app = state.appServer || {};
      if (isMain || (agent.server && agent.server.inherit_main === true)) {
        // 메인과, 메인을 따르는 에이전트는 활성 프로필의 서버로 시험한다.
        probeServer = Object.assign({}, agent.server, {
          provider_type: app.provider || agent.server.provider_type,
          base_url: app.baseUrl || agent.server.base_url,
          api_key_ref: "",
          model_id: app.model || agent.server.model_id
        });
      }
      postHost({ type: "agentManager:testConnection", agentId: agent.id, server: probeServer, requestSeq: seq });
    }
    if (testBtn) testBtn.addEventListener("click", triggerProbe);
    if (fetchBtn) fetchBtn.addEventListener("click", triggerProbe);

    // Tab 2: Skills
    var upBtn = bd.querySelector("#ccAmUploadSkillBtn");
    var upIn = bd.querySelector("#ccAmSkillFileInput");
    if (upBtn && upIn) {
      upBtn.addEventListener("click", function () { upIn.click(); });
      upIn.addEventListener("change", function () {
        var f = upIn.files && upIn.files[0];
        if (!f) return;
        var reader = new FileReader();
        reader.onload = function () {
          postHost({
            type: "agentManager:importSkill",
            agentId: agent.id,
            fileName: f.name,
            content: String(reader.result || "")
          });
        };
        reader.readAsText(f);
        upIn.value = ""; // 고친 파일을 같은 이름으로 다시 골라도 읽는다
      });
    }

    // 검색칸을 새로 만들면 한글 조합이 깨지고 커서가 끝으로 간다 — 목록만 다시 그린다.
    var skSearch = bd.querySelector("#ccAmSkillSearch");
    if (skSearch) skSearch.addEventListener("input", function () {
      state.skillFilter = skSearch.value;
      var lib = bd.querySelector("#ccAmSkillLib");
      if (!lib) return;
      lib.innerHTML = skillLibraryHtml(agent);
      bindSkillLibrary();
    });

    function normalizePriorities() {
      agent.skills.forEach(function (s, i) { s.priority = i + 1; });
      state.dirty = true;
    }

    bd.querySelectorAll(".cc-am-sk-en").forEach(function (chk) {
      chk.addEventListener("change", function () {
        var i = parseInt(chk.getAttribute("data-skill-idx"), 10);
        if (agent.skills[i]) { agent.skills[i].enabled = !!chk.checked; state.dirty = true; render(); }
      });
    });
    bd.querySelectorAll(".cc-am-sk-up").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var i = parseInt(btn.getAttribute("data-skill-idx"), 10);
        if (i > 0) {
          var tmp = agent.skills[i - 1];
          agent.skills[i - 1] = agent.skills[i];
          agent.skills[i] = tmp;
          normalizePriorities();
          render();
        }
      });
    });
    bd.querySelectorAll(".cc-am-sk-dn").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var i = parseInt(btn.getAttribute("data-skill-idx"), 10);
        if (i < agent.skills.length - 1) {
          var tmp = agent.skills[i + 1];
          agent.skills[i + 1] = agent.skills[i];
          agent.skills[i] = tmp;
          normalizePriorities();
          render();
        }
      });
    });
    bd.querySelectorAll(".cc-am-sk-rm").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var i = parseInt(btn.getAttribute("data-skill-idx"), 10);
        agent.skills.splice(i, 1);
        normalizePriorities();
        render();
      });
    });

    // HTML5 Drag & Drop skill priority reordering
    bd.querySelectorAll("#ccAmBoundSkillsList .cc-am-skill-item").forEach(function (item) {
      item.addEventListener("dragstart", function () {
        state.dragSkillIdx = parseInt(item.getAttribute("data-skill-idx"), 10);
      });
      item.addEventListener("dragover", function (ev) {
        ev.preventDefault();
        item.classList.add("is-drag-over");
      });
      item.addEventListener("dragleave", function () {
        item.classList.remove("is-drag-over");
      });
      item.addEventListener("drop", function (ev) {
        ev.preventDefault();
        item.classList.remove("is-drag-over");
        var toIdx = parseInt(item.getAttribute("data-skill-idx"), 10);
        if (state.dragSkillIdx >= 0 && state.dragSkillIdx !== toIdx) {
          var moved = agent.skills.splice(state.dragSkillIdx, 1)[0];
          agent.skills.splice(toIdx, 0, moved);
          normalizePriorities();
          render();
        }
        state.dragSkillIdx = -1;
      });
    });

    // Library checkboxes
    function bindSkillLibrary() {
      var libFiltered = filteredSkills();
      bd.querySelectorAll(".cc-am-lib-chk").forEach(function (chk) {
        chk.addEventListener("change", function () {
          var li = parseInt(chk.getAttribute("data-lib-idx"), 10);
          var meta = libFiltered[li];
          if (!meta) return;
          if (chk.checked) {
            agent.skills.push({
              skill_id: meta.skill_id,
              source_path: meta.source_path,
              priority: agent.skills.length + 1,
              enabled: true
            });
          } else {
            agent.skills = agent.skills.filter(function (s) {
              return s.skill_id !== meta.skill_id && s.source_path !== meta.source_path;
            });
          }
          normalizePriorities();
          render();
        });
      });
    }
    bindSkillLibrary();

    // Tab 3: MCP 기능 매핑
    var addMcpBtn = bd.querySelector("#ccAmAddMcpBtn");
    if (addMcpBtn) addMcpBtn.addEventListener("click", function () {
      if (!Array.isArray(agent.mcp_bindings)) agent.mcp_bindings = [];
      agent.mcp_bindings.push({ server_name: "", purpose: "", allowed_tools: [], enabled: true });
      state.dirty = true;
      render();
    });
    bd.querySelectorAll(".cc-am-mcp-quick").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var srvName = btn.getAttribute("data-mcp-srv") || "";
        if (!srvName) return;
        if (!Array.isArray(agent.mcp_bindings)) agent.mcp_bindings = [];
        var exists = agent.mcp_bindings.some(function (b) { return (b.server_name || "").toLowerCase() === srvName.toLowerCase(); });
        if (!exists) {
          agent.mcp_bindings.push({ server_name: srvName, purpose: "", allowed_tools: [], enabled: true });
          state.dirty = true;
          render();
        }
      });
    });
    bd.querySelectorAll(".cc-am-mcp-en").forEach(function (chk) {
      chk.addEventListener("change", function () {
        var idx = parseInt(chk.getAttribute("data-mcp-idx"), 10);
        if (agent.mcp_bindings[idx]) { agent.mcp_bindings[idx].enabled = !!chk.checked; state.dirty = true; render(); }
      });
    });
    bd.querySelectorAll(".cc-am-mcp-sel").forEach(function (selEl) {
      selEl.addEventListener("change", function () {
        var idx = parseInt(selEl.getAttribute("data-mcp-idx"), 10);
        if (!agent.mcp_bindings[idx]) return;
        if (selEl.value && selEl.value !== "__custom__") {
          agent.mcp_bindings[idx].server_name = selEl.value;
          state.dirty = true;
          render();
        }
      });
    });
    bd.querySelectorAll(".cc-am-mcp-name").forEach(function (inp) {
      inp.addEventListener("input", function () {
        var idx = parseInt(inp.getAttribute("data-mcp-idx"), 10);
        if (agent.mcp_bindings[idx]) { agent.mcp_bindings[idx].server_name = inp.value.trim(); state.dirty = true; }
      });
    });
    bd.querySelectorAll(".cc-am-mcp-purpose").forEach(function (inp) {
      inp.addEventListener("input", function () {
        var idx = parseInt(inp.getAttribute("data-mcp-idx"), 10);
        if (agent.mcp_bindings[idx]) { agent.mcp_bindings[idx].purpose = inp.value; state.dirty = true; }
      });
    });
    bd.querySelectorAll(".cc-am-mcp-tools").forEach(function (inp) {
      inp.addEventListener("input", function () {
        var idx = parseInt(inp.getAttribute("data-mcp-idx"), 10);
        if (agent.mcp_bindings[idx]) {
          agent.mcp_bindings[idx].allowed_tools = inp.value.split(",").map(function (s) { return s.trim(); }).filter(Boolean);
          state.dirty = true;
        }
      });
    });
    bd.querySelectorAll(".cc-am-mcp-rm").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var idx = parseInt(btn.getAttribute("data-mcp-idx"), 10);
        agent.mcp_bindings.splice(idx, 1);
        state.dirty = true;
        render();
      });
    });

    // Tab 4: A2A 통신
    var a2aTr = bd.querySelector("#ccAmA2aTransport");
    var a2aPb = bd.querySelector("#ccAmA2aBinding");
    var a2aEp = bd.querySelector("#ccAmA2aEndpoint");
    var a2aCu = bd.querySelector("#ccAmA2aCardUrl");
    var a2aAu = bd.querySelector("#ccAmA2aAuthRef");
    var a2aVc = bd.querySelector("#ccAmA2aVerifyCall");
    var a2aLog = bd.querySelector("#ccAmA2aGlobalLog");
    var a2aDiscBtn = bd.querySelector("#ccAmA2aDiscoverBtn");
    var a2aVerBtn = bd.querySelector("#ccAmA2aVerifyBtn");
    var a2aRefBtn = bd.querySelector("#ccAmA2aRefreshTasks");

    if (a2aTr) a2aTr.addEventListener("change", function () { agent.a2a.transport = a2aTr.value; state.dirty = true; render(); });
    if (a2aPb) a2aPb.addEventListener("change", function () { agent.a2a.protocol_binding = a2aPb.value; state.dirty = true; });
    if (a2aEp) a2aEp.addEventListener("input", function () { agent.a2a.endpoint_url = a2aEp.value.trim(); state.dirty = true; });
    if (a2aCu) a2aCu.addEventListener("input", function () { agent.a2a.agent_card_url = a2aCu.value.trim(); state.dirty = true; });
    if (a2aAu) a2aAu.addEventListener("input", function () { agent.a2a.auth_ref = a2aAu.value.trim(); state.dirty = true; });
    var a2aOn = bd.querySelector("#ccAmA2aAgentOn");
    if (a2aOn) a2aOn.addEventListener("change", function () { agent.a2a.enabled = !!a2aOn.checked; state.dirty = true; });
    if (a2aVc) a2aVc.addEventListener("change", function () { agent.a2a.verify_card_on_call = !!a2aVc.checked; state.dirty = true; });
    if (a2aLog) a2aLog.addEventListener("change", function () { cfg.a2a.record_task_log = !!a2aLog.checked; state.dirty = true; });

    if (a2aDiscBtn) a2aDiscBtn.addEventListener("click", function () {
      var seq = ++state.reqSeq;
      state.latestDiscoverSeq[agent.id] = seq;
      state.a2aDiscover[agent.id] = { pending: true, ts: Date.now(), seq: seq };
      render();
      postHost({
        type: "agentManager:discoverA2a",
        agentId: agent.id,
        requestSeq: seq,
        endpointUrl: (agent.a2a && agent.a2a.endpoint_url) || "",
        agentCardUrl: (agent.a2a && agent.a2a.agent_card_url) || "",
        authRef: (agent.a2a && agent.a2a.auth_ref) || "",
        config: cfg
      });
    });
    if (a2aVerBtn) a2aVerBtn.addEventListener("click", function () {
      var seq = ++state.reqSeq;
      state.latestVerifySeq[agent.id] = seq;
      state.a2aVerify[agent.id] = { pending: true, ts: Date.now(), seq: seq };
      render();
      postHost({
        type: "agentManager:verifyA2a",
        agentId: agent.id,
        requestSeq: seq,
        config: cfg
      });
    });
    if (a2aRefBtn) a2aRefBtn.addEventListener("click", function () {
      postHost({ type: "agentManager:getA2aTasks", limit: 25 });
    });

    // Tab 5: Prompt & Limits
    var sysP = bd.querySelector("#ccAmSysPrompt");
    if (sysP) sysP.addEventListener("input", function () { agent.system_prompt = sysP.value; state.dirty = true; });
    var toIn = bd.querySelector("#ccAmTimeout");
    if (toIn) toIn.addEventListener("change", function () { agent.server.timeout_sec = parseInt(toIn.value, 10) || 60; markMainEdited(); state.dirty = true; });
    var accIn = bd.querySelector("#ccAmToolAccess");
    if (accIn && !isMain) accIn.addEventListener("change", function () { agent.tool_access = accIn.value; state.dirty = true; });
    var retIn = bd.querySelector("#ccAmRetries");
    var roundsIn = bd.querySelector("#ccAmRounds");
    if (roundsIn && !isMain) roundsIn.addEventListener("change", function () { agent.max_tool_rounds = toolRounds(roundsIn.value); roundsIn.value = agent.max_tool_rounds || ""; state.dirty = true; });
    if (retIn && !isMain) retIn.addEventListener("change", function () { agent.max_retries = Math.max(0, Math.min(5, parseInt(retIn.value, 10) || 0)); state.dirty = true; });
  }

  function updateLiveStatusChip() {
    var chip = document.getElementById("ccAmLiveChip");
    if (!chip) return;
    var running = [];
    Object.keys(state.nodeStatus).forEach(function (id) {
      if (state.nodeStatus[id] && state.nodeStatus[id].status === "running") {
        running.push(state.nodeStatus[id].name || id);
      }
    });
    if (running.length > 0) {
      chip.classList.add("is-show");
      chip.textContent = "🤖 " + running.slice(0, 2).join(", ") + (running.length > 2 ? (" +" + (running.length - 2)) : "");
    } else {
      chip.classList.remove("is-show");
    }
  }

  // ── 실행 현황: 엔진의 `agentRun` 이벤트를 모아 목록 + 상세로 보여 준다 ──
  var runTimer = null;

  function runLabel(status) {
    var map = ko
      ? { running: "● 실행 중", done: "✓ 완료", error: "✕ 실패", cancelled: "■ 중지됨" }
      : { running: "● Running", done: "✓ Done", error: "✕ Failed", cancelled: "■ Stopped" };
    return map[status] || status;
  }

  function runSeconds(run) {
    var ms = run.status === "running" ? Date.now() - run.startedAt : run.elapsedMs;
    return Math.max(0, Math.round((ms || 0) / 1000)) + (ko ? "초" : "s");
  }

  function handleAgentRun(msg) {
    if (!msg || !msg.runId) return;
    var run = state.runs.filter(function (r) { return r.runId === msg.runId; })[0];
    if (!run) {
      run = { runId: msg.runId, startedAt: Date.now() - (msg.elapsedMs || 0) };
      state.runs.unshift(run);
      if (state.runs.length > 50) state.runs.pop();
      // 보고 있던 것이 끝난 실행이면 새 실행으로 옮긴다.
      var shown = state.runs.filter(function (r) { return r.runId === state.selectedRunId; })[0];
      if (!shown || shown.status !== "running") state.selectedRunId = run.runId;
    }
    for (var key in msg) if (key !== "type") run[key] = msg[key];
    updateRunsPanel();
  }

  // 중지 버튼은 엔진을 끝내므로 끝 이벤트가 오지 않는다 — 턴이 끝났으면 "실행 중" 을 남기지 않는다.
  // 뒤에서 도는 위임(`background`)은 턴이 끝나도 계속 돈다 — 엔진이 끝났을 때(`engineGone`)만 닫는다.
  function closeOpenRuns(engineGone) {
    var changed = false;
    state.runs.forEach(function (r) {
      if (r.status === "running" && (engineGone || !r.background)) { r.status = "cancelled"; r.elapsedMs = Date.now() - r.startedAt; changed = true; }
    });
    if (changed) updateRunsPanel();
    // 중지·조기 종료에는 'done' 상태도 오지 않는다 — 툴바 칩과 그래프의 running 을 함께 닫는다.
    var stuck = false;
    Object.keys(state.nodeStatus).forEach(function (id) {
      if (state.nodeStatus[id].status === "running") { state.nodeStatus[id].status = "idle"; stuck = true; }
    });
    if (stuck) {
      updateLiveStatusChip();
      redraw();
    }
  }

  function runSection(title, text, cls) {
    if (!text) return "";
    return '<div class="cc-am-run-h">' + esc(title) + '</div><pre class="cc-am-run-pre' + (cls || "") + '">' + esc(text) + '</pre>';
  }

  function runDetailHtml(run) {
    if (!run) return '<div class="cc-am-run-empty">' + esc(ko ? "위 목록에서 실행을 누르면 진행 내용이 여기에 나옵니다." : "Click a run above to see what it is doing.") + '</div>';
    var meta = [runLabel(run.status), run.model || "-", run.server || "-", run.stage || "", runSeconds(run)];
    if (run.images) meta.push((ko ? "이미지 " : "images ") + run.images);
    var live = run.status === "running"
      ? runSection(run.phase === "thinking" ? (ko ? "진행 중 — 생각" : "In progress — thinking") : (ko ? "진행 중 — 답 작성" : "In progress — writing"), run.activity) ||
        '<div class="cc-am-run-empty">' + esc(ko ? "요청을 보냈고 모델의 첫 응답을 기다리는 중입니다…" : "Request sent; waiting for the model's first reply…") + '</div>'
      : "";
    return '<div class="cc-am-run-meta">' + esc(meta.filter(Boolean).join("  ·  ")) + '</div>' +
      runSection(ko ? "지시" : "Task", run.objective) +
      runSection(ko ? "전달한 배경" : "Context", run.context) +
      runSection(ko ? "사용한 도구" : "Tools", (run.tools || []).join("\n")) +
      live +
      runSection(ko ? "결과 (메인 에이전트에게 전달됨)" : "Result (returned to the main agent)", run.status === "done" ? run.output : "") +
      runSection(ko ? "실패 사유" : "Error", run.status === "error" ? run.error + (run.fallback && run.stage !== "PARALLEL" && run.stage !== "POST_PROCESS" ? (ko ? "\n→ 메인 에이전트가 대신 처리합니다." : "\n→ The main agent takes over.") : "") : "", " is-err");
  }

  function runsPanelHtml() {
    var running = state.runs.filter(function (r) { return r.status === "running"; }).length;
    var head = '<button type="button" class="cc-am-run-bar" id="ccAmRunsToggle" aria-expanded="' + (state.runsOpen ? "true" : "false") + '">' +
      esc((state.runsOpen ? "▾ " : "▸ ") + (ko ? "하위 에이전트 실행 현황" : "Sub-agent runs") + "  (" + state.runs.length + (ko ? "건 · 실행 중 " : " · running ") + running + ")") + '</button>';
    if (!state.runsOpen) return head;
    if (!state.runs.length) {
      return head + '<div class="cc-am-run-empty">' + esc(ko ? "아직 실행한 하위 에이전트가 없습니다. 채팅에서 하위 에이전트가 호출되면 여기에 표시됩니다." : "No sub-agent has run yet. Runs appear here when the chat calls one.") + '</div>';
    }
    var rows = state.runs.map(function (r) {
      var last = r.status === "error" ? r.error : (r.status === "done" ? r.output : (r.activity || r.objective));
      return '<button type="button" class="cc-am-run-row is-' + esc(r.status) + (r.runId === state.selectedRunId ? " is-active" : "") + '" data-run-id="' + esc(r.runId) + '">' +
        '<span class="cc-am-run-st">' + esc(runLabel(r.status)) + '</span>' +
        '<span class="cc-am-run-name">' + esc(r.name || r.agentId) + '</span>' +
        '<span class="cc-am-run-model">' + esc(r.model || "") + '</span>' +
        '<span class="cc-am-run-last">' + esc(String(last || "").replace(/\s+/g, " ").slice(-120)) + '</span>' +
        '<span class="cc-am-run-time">' + esc(runSeconds(r)) + '</span></button>';
    }).join("");
    var selected = state.runs.filter(function (r) { return r.runId === state.selectedRunId; })[0];
    return head + '<div class="cc-am-run-list">' + rows + '</div><div class="cc-am-run-detail">' + runDetailHtml(selected) + '</div>';
  }

  function bindRunsPanel(box) {
    var toggle = box.querySelector("#ccAmRunsToggle");
    if (toggle) toggle.addEventListener("click", function () { state.runsOpen = !state.runsOpen; updateRunsPanel(); });
    Array.prototype.forEach.call(box.querySelectorAll("[data-run-id]"), function (row) {
      row.addEventListener("click", function () { state.selectedRunId = row.getAttribute("data-run-id"); updateRunsPanel(); });
    });
  }

  // 편집 중인 입력칸이 초점을 잃지 않게 이 영역만 다시 그린다.
  function updateRunsPanel() {
    var running = state.runs.some(function (r) { return r.status === "running"; });
    if (running && !runTimer) runTimer = setInterval(updateRunsPanel, 1000);
    if (!running && runTimer) { clearInterval(runTimer); runTimer = null; }
    var box = document.getElementById("ccAmRuns");
    if (!box || !state.open) return;
    var detail = box.querySelector(".cc-am-run-detail");
    var list = box.querySelector(".cc-am-run-list");
    var listTop = list ? list.scrollTop : 0;
    var top = detail ? detail.scrollTop : 0;
    var atEnd = detail ? detail.scrollHeight - detail.scrollTop - detail.clientHeight < 12 : false;
    var shownBefore = box.getAttribute("data-shown");
    box.innerHTML = runsPanelHtml();
    box.setAttribute("data-shown", state.selectedRunId);
    var next = box.querySelector(".cc-am-run-detail");
    if (next && shownBefore === state.selectedRunId) next.scrollTop = atEnd ? next.scrollHeight : top;
    var nextList = box.querySelector(".cc-am-run-list");
    if (nextList) nextList.scrollTop = listTop;
    bindRunsPanel(box);
  }

  function handleAgentStatusEvent(ev) {
    if (!ev) return;
    var id = ev.agentId || (ev.event && ev.event.agentId);
    if (!id) return;
    var payload = ev.agentId ? ev : ev.event;
    state.nodeStatus[id] = {
      name: payload.name || id,
      stage: payload.stage || "",
      status: payload.status || "idle",
      latencyMs: payload.latencyMs != null ? payload.latencyMs : null,
      message: payload.message || ""
    };
    updateLiveStatusChip();
    redraw();
  }

  // Host response handlers
  window.__connectAgentManagerUi = {
    open: openModal,
    openForAgent: openForAgent,
    close: closeModal,
    applyLanguage: applyLanguage,
    onEngineExit: function () { closeOpenRuns(true); },
    onConfigLoaded: function (data) {
      // 칸에 초점이 있으면 객체도 화면도 바꾸지 않는다 — 벗어난 뒤에 반영한다.
      if (fieldHasFocus()) { state.lateLoad = data; return; }
      state.loading = false;
      if (data && data.config) {
        if (state.pendingDraft) {
          state.config = ensureConfigShape(state.pendingDraft);
          state.dirty = true;
          state.pendingDraft = null;
        } else if (state.dirty && state.config) {
          // Y-19: 편집 중에 늦게 도착한 응답(창을 연 직후 · 다른 화면의 새로고침)이 저장하지 않은 편집을 덮지 않는다.
          // 아래의 보조 정보(스킬 목록 · 카드 · 서버 상태)만 새로 받는다. 메인의 생성 값을 따로 정하지 않았으면
          // 그 값은 앱 설정의 것이므로 그 칸들만 새로 받는다 — 서버 객체를 통째로 바꾸면 다른 칸의 편집이 사라진다.
          var mine = state.config.main_agent && state.config.main_agent.server;
          var theirs = data.config.main_agent && data.config.main_agent.server;
          if (mine && theirs && !mine.base_url && !mine.own_values) {
            ["temperature", "top_p", "top_k", "max_tokens", "timeout_sec"].forEach(function (k) { mine[k] = theirs[k]; });
          }
        } else {
          state.config = ensureConfigShape(data.config);
          state.dirty = false;
        }
        state.availableSkills = Array.isArray(data.availableSkills) ? data.availableSkills : [];
        state.appServer = data.appServer && typeof data.appServer === "object" ? data.appServer : null;
        state.profiles = Array.isArray(data.profiles) ? data.profiles : [];
        state.availableMcpServers = Array.isArray(data.availableMcpServers) ? data.availableMcpServers : [];
        state.builtins = Array.isArray(data.builtinAgents) ? data.builtinAgents : [];
        state.loadWarning = data.loadWarning || null;
        state.localA2aServer = data.localA2aServer || null;
        state.agentCards = (data.agentCards && typeof data.agentCards === "object") ? data.agentCards : {};
        state.recentA2aTasks = Array.isArray(data.recentA2aTasks) ? data.recentA2aTasks : [];
        state.configPath = data.configPath || "";
        if (!getSelectedAgent()) state.selectedId = state.config.main_agent.id;
      }
      redraw();
    },
    onConfigSaved: function (res) {
      // 응답을 기다리는 동안 고친 내용이 있으면 화면을 덮지 않는다.
      var edited = !!state.saving && !!state.config && JSON.stringify(state.config) !== state.saving;
      state.saving = null;
      // 저장한 파일을 가리키는 값. 거절된 저장도 새 값을 받아, 한 번 더 누르면 덮어쓴다.
      var revision = res && (res.ok ? res.config && res.config.savedRevision : res.savedRevision);
      if (state.config && typeof revision === "string") state.config.savedRevision = revision;
      if (res && res.ok) {
        if (res.config && (!state.config || (!edited && !fieldHasFocus()))) state.config = ensureConfigShape(res.config);
        if (res.agentCards && typeof res.agentCards === "object") state.agentCards = res.agentCards;
        if (res.localA2aServer !== undefined) state.localA2aServer = res.localA2aServer;
        state.loadWarning = null;
        state.dirty = edited;
        if (edited) {
          showToast(ko ? "저장했습니다. 저장을 누른 뒤에 고친 내용은 아직 저장되지 않았습니다." : "Saved. Changes made after you pressed Save are not saved yet.", true);
        } else if (!state.config.enabled && (state.config.sub_agents || []).length) {
          showToast(ko ? "저장했지만 멀티에이전트가 꺼져 있어 하위 에이전트는 실행되지 않습니다. 왼쪽 위 스위치를 켜고 다시 저장하세요." : "Saved, but Multi-Agent is off, so sub-agents will not run. Turn the switch on and save again.", true);
        } else {
          showToast(ko ? "에이전트 · MCP · A2A 설정이 저장되었습니다." : "Agents & A2A configuration saved.", false);
        }
      } else {
        showToast((ko ? "저장 실패: " : "Save failed: ") + ((res && (res.message || (res.errors && res.errors.join(", ")))) || "error"), true);
      }
      redraw();
    },
    onSecretSaved: function (res) {
      if (res && res.ok && state.config) {
        var targetId = res.agentId || state.selectedId;
        var tgt = targetId === state.config.main_agent.id
          ? state.config.main_agent
          : (state.config.sub_agents || []).find(function (s) { return s.id === targetId; });
        if (tgt && tgt.server) {
          tgt.server.api_key_ref = res.apiKeyRef || "";
          forgetConnection(tgt.id);
          state.dirty = true;
        }
        showToast(res.apiKeyRef ? (ko ? "OS 키체인에 안전하게 저장되었습니다 (" + res.apiKeyRef + ")" : "Saved to keychain (" + res.apiKeyRef + ")") : (ko ? "키체인에서 키를 제거했습니다." : "Secret cleared."), false);
        redraw();
      } else if (!res || !res.ok) {
        showToast((ko ? "키체인 저장 실패: " : "Secret save failed: ") + ((res && res.message) || "error"), true);
      }
    },
    onTestConnectionResult: function (res) {
      if (!res) return;
      var id = res.agentId || state.selectedId;
      if (typeof res.requestSeq === "number" && state.latestConnSeq[id] && res.requestSeq < state.latestConnSeq[id]) {
        var late = res.result || res;
        if (res.requestSeq === state.listOnlySeq[id] && Array.isArray(late.models) && late.models.length > 0) {
          state.modelsCache[id] = late.models;
          redraw();
        }
        return;
      }
      var r = res.result || res;
      state.connTest[id] = {
        testing: false,
        seq: res.requestSeq || state.latestConnSeq[id] || 0,
        ok: !!r.ok,
        status: r.status || (r.ok ? "ok" : "error"),
        latencyMs: r.latencyMs != null ? r.latencyMs : r.latency_ms,
        models: Array.isArray(r.models) ? r.models : [],
        message: r.message || ""
      };
      if (Array.isArray(r.models) && r.models.length > 0) {
        state.modelsCache[id] = r.models;
      }
      redraw();
    },
    onSkillImported: function (res) {
      if (res && res.ok && res.skill) {
        putSkill(state.availableSkills, res.skill);
        // 가져오기를 누른 에이전트에 붙인다 — 그 사이 다른 에이전트를 골라도 바뀌지 않는다.
        var target = res.agentId && state.config
          ? (res.agentId === state.config.main_agent.id ? state.config.main_agent
            : (state.config.sub_agents || []).find(function (a) { return a.id === res.agentId; }))
          : null;
        var sel = res.agentId ? (target ? { agent: target } : null) : getSelectedAgent();
        if (sel) {
          if (!Array.isArray(sel.agent.skills)) sel.agent.skills = [];
          putSkill(sel.agent.skills, { skill_id: res.skill.skill_id, source_path: res.skill.source_path },
            { priority: sel.agent.skills.length + 1, enabled: true });
          state.dirty = true;
        }
        showToast(ko ? ("스킬 업로드 완료: " + res.skill.name) : ("Skill imported: " + res.skill.name), false);
        redraw();
      } else {
        showToast((ko ? "스킬 업로드 실패: " : "Skill import failed: ") + ((res && res.message) || "error"), true);
      }
    },
    onA2aDiscoverResult: function (res) {
      if (!res) return;
      var id = res.agentId || state.selectedId;
      if (typeof res.requestSeq === "number" && state.latestDiscoverSeq[id] && res.requestSeq < state.latestDiscoverSeq[id]) {
        return;
      }
      var r = res.result || res;
      state.a2aDiscover[id] = {
        pending: false,
        ts: Date.now(),
        seq: res.requestSeq || state.latestDiscoverSeq[id] || 0,
        ok: !!r.ok,
        latencyMs: r.latencyMs != null ? r.latencyMs : r.latency_ms,
        card: r.card || res.card || null,
        message: plainA2aError(r.message || res.message)
      };
      redraw();
    },
    onA2aVerifyResult: function (res) {
      if (!res) return;
      var id = res.agentId || state.selectedId;
      if (Array.isArray(res.recentA2aTasks)) {
        state.recentA2aTasks = res.recentA2aTasks;
      }
      if (typeof res.requestSeq === "number" && state.latestVerifySeq[id] && res.requestSeq < state.latestVerifySeq[id]) {
        return;
      }
      var r = res.result || res;
      state.a2aVerify[id] = {
        pending: false,
        ts: Date.now(),
        seq: res.requestSeq || state.latestVerifySeq[id] || 0,
        ok: !!r.ok,
        latencyMs: r.latencyMs != null ? r.latencyMs : r.latency_ms,
        card: r.card || res.card || null,
        message: plainA2aError(r.message || res.message)
      };
      redraw();
    },
    onA2aTasksLoaded: function (res) {
      if (res && Array.isArray(res.tasks)) {
        state.recentA2aTasks = res.tasks;
        redraw();
      }
    },
    onAgentStatus: handleAgentStatusEvent
  };

  // Listen for standard webview window messages (VS Code / VS 2022)
  window.addEventListener("message", function (ev) {
    var msg = ev && ev.data;
    if (!msg || typeof msg !== "object" || !msg.type) return;
    if (msg.type === "i18n:update") {
      applyLanguage(msg.locale);
    } else if (msg.type === "agentManager:state") {
      window.__connectAgentManagerUi.onConfigLoaded(msg);
    } else if (msg.type === "agentManager:saved") {
      window.__connectAgentManagerUi.onConfigSaved(msg);
    } else if (msg.type === "agentManager:secretSaved") {
      window.__connectAgentManagerUi.onSecretSaved(msg);
    } else if (msg.type === "agentManager:testResult") {
      window.__connectAgentManagerUi.onTestConnectionResult(msg);
    } else if (msg.type === "agentManager:skillImported") {
      window.__connectAgentManagerUi.onSkillImported(msg);
    } else if (msg.type === "agentManager:a2aDiscoverResult") {
      window.__connectAgentManagerUi.onA2aDiscoverResult(msg);
    } else if (msg.type === "agentManager:a2aVerifyResult") {
      window.__connectAgentManagerUi.onA2aVerifyResult(msg);
    } else if (msg.type === "agentManager:a2aTasks") {
      window.__connectAgentManagerUi.onA2aTasksLoaded(msg);
    } else if (msg.type === "agentStatus" && !msg.__amHandled) {
      handleAgentStatusEvent(msg);
    } else if (msg.type === "agentRun") {
      handleAgentRun(msg);
    } else if (msg.type === "streamEnd" || (msg.type === "queue" && msg.running === false)) {
      closeOpenRuns();
    }
  });

  // 툴바 버튼은 다른 스크립트가 늦게 만들 수 있다 — 첫 그리기 뒤에도 한 번 더 맞춘다.
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", relabel);
  else relabel();
  setTimeout(relabel, 500);
})();
