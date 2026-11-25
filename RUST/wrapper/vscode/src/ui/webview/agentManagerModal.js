// Connect Code — 에이전트 관리 모드 (Single-Window 3-Pane Modal UI for VS Code & VS 2022 Webview).
// 버튼(#agentManagerButton) 클릭 시 모달 설정 창으로 열려 기존 채팅 UI·하네스·다른 기능과 완전히 격리된다.
(function () {
  "use strict";
  if (window.__connectAgentManagerUi) return;

  function toKo(locale) {
    return /^ko/i.test(String(locale || ""));
  }
  // 초기값은 추정일 뿐이다 — 호스트의 `i18n:update`(설정 `language` 를 해석한 로캘)가 오면 바뀐다.
  var ko = toKo(document.documentElement.lang || navigator.language || "ko");

  // 화면 언어가 바뀌면(설정 `language` 변경 → `i18n:update`) 열려 있는 창과 툴바 라벨을 즉시 새 언어로 다시 그린다.
  function relabel() {
    var title = ko ? "에이전트 관리 모드 (멀티에이전트 · 개별 서버 · Skills)" : "Agent Management Mode";
    var bd = document.getElementById("connectAgentManagerModal");
    if (bd) bd.setAttribute("aria-label", ko ? "에이전트 관리 모드" : "Agent Management Mode");
    ["connectEnhAgentsBtn", "agentManagerButton"].forEach(function (id) {
      var b = document.getElementById(id);
      if (b) { b.title = title; b.setAttribute("aria-label", title); }
    });
    var chip = document.getElementById("ccAmLiveChip");
    if (chip) chip.title = ko ? "실행 중인 멀티에이전트 상태 보기" : "View active multi-agent status";
  }

  function applyLanguage(locale) {
    if (!locale) return; // 로캘을 안 실은 메시지는 무시 — 추정값을 덮어쓰지 않는다.
    var next = toKo(locale);
    var changed = next !== ko;
    ko = next;
    relabel();
    if (changed && state.open) render();
  }

  function postHost(msg) {
    if (window.ConnectMessaging && typeof window.ConnectMessaging.post === "function") {
      var type = msg.type;
      var payload = Object.assign({}, msg);
      delete payload.type;
      window.ConnectMessaging.post(type, payload);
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
    vramConflicts: [],
    selectedId: "main_agent",
    activeTab: "server",
    mobilePane: "list",
    nodeStatus: {},
    connTest: {},
    modelsCache: {},
    skillFilter: "",
    toast: null,
    dragSkillIdx: -1,
    focusSel: false      // 키보드 이동 뒤 다시 그린 목록에서 선택 카드에 포커스를 돌려준다
  };

  function ensureStyle() {
    if (document.getElementById("connectAgentManagerStyle") || !document.head) return;
    var s = document.createElement("style");
    s.id = "connectAgentManagerStyle";
    s.textContent =
      ".cc-am-backdrop{position:fixed;inset:0;z-index:12500;background:rgba(4,8,15,.68);backdrop-filter:blur(4px);display:none;align-items:center;justify-content:center;padding:10px;box-sizing:border-box}" +
      ".cc-am-backdrop.is-open{display:flex}" +
      ".cc-am-win{width:min(1200px,97vw);height:min(820px,93vh);display:flex;flex-direction:column;border-radius:10px;border:1px solid var(--vscode-sideBar-border,#2a3240);background:var(--vscode-editor-background,#141922);color:var(--vscode-foreground,#e6edf3);box-shadow:0 22px 60px rgba(0,0,0,.6);overflow:hidden;font-family:inherit;font-size:12.5px}" +
      ".cc-am-head{display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:8px;padding:9px 12px;background:var(--vscode-sideBar-background,#1b2230);border-bottom:1px solid var(--vscode-sideBar-border,#2a3240);flex:0 0 auto}" +
      ".cc-am-title-wrap{display:flex;align-items:center;gap:8px;flex-wrap:wrap}" +
      ".cc-am-title{font-size:13.5px;font-weight:700;display:flex;align-items:center;gap:6px}" +
      ".cc-am-toggle{display:inline-flex;align-items:center;gap:5px;padding:3px 9px;border-radius:14px;border:1px solid var(--vscode-input-border,#2a3240);background:rgba(128,128,128,.08);cursor:pointer;font-size:11px;font-weight:600;user-select:none}" +
      ".cc-am-toggle.is-on{border-color:#10b981;background:rgba(16,185,129,.16);color:#34d399}" +
      ".cc-am-actions{display:flex;align-items:center;gap:5px;flex-wrap:wrap}" +
      ".cc-am-btn{display:inline-flex;align-items:center;gap:4px;padding:4px 9px;border-radius:6px;border:1px solid var(--vscode-button-border,#2a3240);background:var(--vscode-button-secondaryBackground,#20252e);color:var(--vscode-button-secondaryForeground,#e6edf3);font:inherit;font-size:11.5px;font-weight:600;cursor:pointer}" +
      ".cc-am-btn:hover{border-color:#28b6a6}" +
      ".cc-am-btn.is-primary{background:#28b6a6;border-color:#28b6a6;color:#041a18}" +
      ".cc-am-btn.is-danger{color:#f87171;border-color:rgba(248,113,113,.45)}" +
      ".cc-am-btn:disabled{opacity:.45;cursor:not-allowed}" +
      ".cc-am-policy{display:flex;flex-wrap:wrap;align-items:center;gap:10px;padding:6px 12px;background:rgba(128,128,128,.05);border-bottom:1px solid var(--vscode-sideBar-border,#2a3240);font-size:11px;flex:0 0 auto}" +
      ".cc-am-policy label{display:inline-flex;align-items:center;gap:4px;color:var(--vscode-descriptionForeground,#94a3b8)}" +
      ".cc-am-policy input[type='number']{width:50px;padding:2px 5px;border-radius:4px;border:1px solid var(--vscode-input-border,#2a3240);background:var(--vscode-input-background,#141922);color:var(--vscode-input-foreground,#e6edf3);font:inherit}" +
      ".cc-am-toast{margin-left:auto;padding:2px 8px;border-radius:10px;font-size:11px;font-weight:600}" +
      ".cc-am-toast.is-ok{background:rgba(16,185,129,.18);color:#34d399}" +
      ".cc-am-toast.is-err{background:rgba(248,113,113,.18);color:#f87171}" +
      ".cc-am-mobile-tabs{display:none;gap:4px;padding:6px 10px;background:var(--vscode-sideBar-background,#1b2230);border-bottom:1px solid var(--vscode-sideBar-border,#2a3240);flex:0 0 auto}" +
      ".cc-am-mtab{flex:1;padding:5px;border-radius:6px;border:1px solid var(--vscode-input-border,#2a3240);background:transparent;color:var(--vscode-descriptionForeground,#94a3b8);font:inherit;font-size:11.5px;font-weight:600;cursor:pointer}" +
      ".cc-am-mtab.is-active{background:rgba(40,182,166,.18);border-color:#28b6a6;color:var(--vscode-foreground,#e6edf3)}" +
      ".cc-am-body{flex:1 1 auto;min-height:0;display:grid;grid-template-columns:25% 35% 40%;overflow:hidden}" +
      "@media (max-width:740px){.cc-am-mobile-tabs{display:flex}.cc-am-body{grid-template-columns:1fr}.cc-am-pane{display:none!important}.cc-am-pane.is-mobile-active{display:flex!important}}" +
      ".cc-am-pane{display:flex;flex-direction:column;min-width:0;min-height:0;overflow:hidden}" +
      ".cc-am-left{border-right:1px solid var(--vscode-sideBar-border,#2a3240);background:var(--vscode-sideBar-background,#0f141c)}" +
      ".cc-am-center{border-right:1px solid var(--vscode-sideBar-border,#2a3240)}" +
      ".cc-am-pane-head{padding:7px 10px;font-size:11px;font-weight:700;color:var(--vscode-descriptionForeground,#94a3b8);border-bottom:1px solid var(--vscode-sideBar-border,#2a3240);display:flex;align-items:center;justify-content:space-between;flex:0 0 auto}" +
      ".cc-am-scroll{flex:1 1 auto;min-height:0;overflow-y:auto;padding:9px;display:flex;flex-direction:column;gap:7px}" +
      ".cc-am-card{padding:8px 9px;border-radius:7px;border:1px solid var(--vscode-input-border,#2a3240);background:var(--vscode-editor-background,#141922);cursor:pointer;display:flex;flex-direction:column;gap:4px}" +
      ".cc-am-card:hover,.cc-am-card.is-sel{border-color:#28b6a6}" +
      ".cc-am-card.is-sel{background:rgba(40,182,166,.12)}" +
      ".cc-am-card.is-disabled{opacity:.58}" +
      ".cc-am-card:focus-visible{outline:2px solid #28b6a6;outline-offset:1px}" +
      ".cc-am-card-top{display:flex;align-items:center;justify-content:space-between;gap:5px}" +
      ".cc-am-card-name{font-weight:700;font-size:12px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;display:flex;align-items:center;gap:5px}" +
      ".cc-am-dot{width:8px;height:8px;border-radius:50%;flex:0 0 8px;background:#64748b}" +
      ".cc-am-dot.st-running{background:#38bdf8;box-shadow:0 0 8px #38bdf8}" +
      ".cc-am-dot.st-done,.cc-am-dot.st-ok{background:#10b981}" +
      ".cc-am-dot.st-fallback{background:#f59e0b}" +
      ".cc-am-dot.st-error{background:#ef4444}" +
      ".cc-am-badge{padding:1px 6px;border-radius:10px;font-size:10px;font-weight:700;white-space:nowrap}" +
      ".cc-am-badge.m-main{background:rgba(40,182,166,.2);color:#2dd4bf}" +
      ".cc-am-badge.m-on{background:rgba(16,185,129,.2);color:#34d399}" +
      ".cc-am-badge.m-auto{background:rgba(59,130,246,.2);color:#60a5fa}" +
      ".cc-am-badge.m-off{background:rgba(107,114,128,.22);color:#9ca3af}" +
      ".cc-am-card-meta{font-size:10.5px;color:var(--vscode-descriptionForeground,#94a3b8);display:flex;align-items:center;justify-content:space-between;gap:5px}" +
      ".cc-am-div{font-size:10px;font-weight:700;text-transform:uppercase;color:var(--vscode-descriptionForeground,#94a3b8);padding:4px 2px 2px;border-bottom:1px dashed var(--vscode-sideBar-border,#2a3240)}" +
      ".cc-am-map-wrap{flex:1 1 auto;min-height:0;overflow:auto;display:flex;flex-direction:column;padding:9px;gap:8px}" +
      ".cc-am-svg{width:100%;min-height:260px;flex:1 1 auto;border-radius:8px;border:1px solid var(--vscode-sideBar-border,#2a3240);background:radial-gradient(circle at 50% 18%,rgba(40,182,166,.08),transparent 62%),var(--vscode-sideBar-background,#0f141c)}" +
      ".cc-am-vram-warn{padding:8px 10px;border-radius:7px;border:1px solid rgba(245,158,11,.5);background:rgba(245,158,11,.12);color:#fbbf24;font-size:11px;line-height:1.45}" +
      ".cc-am-legend{display:flex;flex-wrap:wrap;gap:9px;font-size:10.5px;color:var(--vscode-descriptionForeground,#94a3b8)}" +
      ".cc-am-insp-head{padding:9px 11px;border-bottom:1px solid var(--vscode-sideBar-border,#2a3240);display:flex;flex-direction:column;gap:7px;flex:0 0 auto}" +
      ".cc-am-row{display:flex;align-items:center;gap:6px}" +
      ".cc-am-input,.cc-am-select,.cc-am-textarea{width:100%;box-sizing:border-box;padding:5px 7px;border-radius:5px;border:1px solid var(--vscode-input-border,#2a3240);background:var(--vscode-input-background,#0f141c);color:var(--vscode-input-foreground,#e6edf3);font:inherit;font-size:12px}" +
      ".cc-am-textarea{font-family:ui-monospace,Consolas,monospace;min-height:150px;resize:vertical;line-height:1.45}" +
      ".cc-am-seg{display:grid;grid-template-columns:repeat(3,1fr);gap:4px;padding:3px;border-radius:7px;background:var(--vscode-input-background,#0f141c);border:1px solid var(--vscode-input-border,#2a3240)}" +
      ".cc-am-seg-btn{padding:5px 3px;border-radius:5px;border:none;background:transparent;color:var(--vscode-descriptionForeground,#94a3b8);font:inherit;font-size:11px;font-weight:700;cursor:pointer}" +
      ".cc-am-seg-btn.is-on{background:rgba(16,185,129,.22);color:#34d399}" +
      ".cc-am-seg-btn.is-auto{background:rgba(59,130,246,.22);color:#60a5fa}" +
      ".cc-am-seg-btn.is-off{background:rgba(107,114,128,.26);color:var(--vscode-foreground,#e6edf3)}" +
      ".cc-am-tabs{display:flex;gap:4px;padding:5px 10px 0;border-bottom:1px solid var(--vscode-sideBar-border,#2a3240);flex:0 0 auto}" +
      ".cc-am-tab{padding:5px 9px;border:none;border-bottom:2px solid transparent;background:transparent;color:var(--vscode-descriptionForeground,#94a3b8);font:inherit;font-size:11.5px;font-weight:600;cursor:pointer}" +
      ".cc-am-tab.is-active{color:#28b6a6;border-bottom-color:#28b6a6}" +
      ".cc-am-grid2{display:grid;grid-template-columns:1fr 1fr;gap:7px}" +
      ".cc-am-field{display:flex;flex-direction:column;gap:3px}" +
      ".cc-am-label{font-size:10.5px;font-weight:600;color:var(--vscode-descriptionForeground,#94a3b8)}" +
      ".cc-am-test-box{padding:7px 9px;border-radius:6px;border:1px solid var(--vscode-input-border,#2a3240);background:var(--vscode-input-background,#0f141c);font-size:11px;display:flex;align-items:center;justify-content:space-between;gap:7px;flex-wrap:wrap}" +
      ".cc-am-skill-item{display:flex;align-items:center;gap:7px;padding:6px 8px;border-radius:6px;border:1px solid var(--vscode-input-border,#2a3240);background:var(--vscode-input-background,#0f141c);font-size:11px}" +
      ".cc-am-skill-item.is-drag-over{border-color:#28b6a6;background:rgba(40,182,166,.12)}" +
      ".cc-am-drag-handle{cursor:grab;color:var(--vscode-descriptionForeground,#94a3b8);user-select:none;font-weight:700}" +
      ".cc-am-skill-info{flex:1 1 auto;min-width:0}" +
      ".cc-am-skill-name{font-weight:700;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".cc-am-skill-desc{font-size:10px;color:var(--vscode-descriptionForeground,#94a3b8);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".cc-am-mini-btn{padding:2px 5px;border-radius:4px;border:1px solid var(--vscode-input-border,#2a3240);background:transparent;color:var(--vscode-foreground,#e6edf3);font-size:10.5px;cursor:pointer}";
    document.head.appendChild(s);
  }

  function ensureToolbarButton() {
    var btn = document.getElementById("agentManagerButton");
    if (!btn) {
      var toolbar = document.querySelector(".toolbar");
      if (!toolbar) return;
      btn = document.createElement("button");
      btn.id = "agentManagerButton";
      btn.type = "button";
      btn.className = "icon-button";
      btn.title = ko ? "에이전트 관리 모드 (멀티에이전트 · 개별 서버 · Skills)" : "Agent Management Mode";
      btn.setAttribute("aria-label", btn.title);
      btn.textContent = "🤖";
      var skillsBtn = document.getElementById("skillsButton");
      if (skillsBtn && skillsBtn.parentNode === toolbar) {
        toolbar.insertBefore(btn, skillsBtn.nextSibling);
      } else {
        toolbar.appendChild(btn);
      }
    }
    if (!btn.__ccAmBound) {
      btn.__ccAmBound = true;
      btn.addEventListener("click", openModal);
    }
  }

  function getSelectedAgent() {
    if (!state.config) return null;
    if (state.selectedId === state.config.main_agent.id || state.selectedId === "main_agent") {
      return { isMain: true, agent: state.config.main_agent };
    }
    var subs = state.config.sub_agents || [];
    for (var i = 0; i < subs.length; i++) {
      if (subs[i].id === state.selectedId) return { isMain: false, index: i, agent: subs[i] };
    }
    state.selectedId = state.config.main_agent.id;
    return { isMain: true, agent: state.config.main_agent };
  }

  function showToast(text, isErr) {
    state.toast = { text: text, isErr: !!isErr };
    render();
    setTimeout(function () {
      if (state.toast && state.toast.text === text) {
        state.toast = null;
        render();
      }
    }, 3500);
  }

  function addSubAgent() {
    if (!state.config) return;
    var n = (state.config.sub_agents || []).length + 1;
    var id = "sub_agent_" + Date.now().toString(36).slice(-5);
    var mainSrv = (state.config.main_agent && state.config.main_agent.server) || {};
    state.config.sub_agents.push({
      id: id,
      name: (ko ? "서브 에이전트 " : "Sub-Agent ") + n,
      description: ko ? "특정 도메인 작업을 전담 처리합니다." : "Handles specialized domain tasks.",
      execution_mode: "AUTO",
      execution_stage: "PARALLEL",
      server: {
        provider_type: mainSrv.provider_type || "openai_compatible",
        base_url: mainSrv.base_url || "http://127.0.0.1:8000/v1",
        api_key_ref: "",
        model_id: mainSrv.model_id || "",
        temperature: 0.2,
        top_p: 0.9,
        max_tokens: 2048,
        context_window: 32768,
        timeout_sec: 60
      },
      skills: [],
      system_prompt: "",
      max_retries: 2
    });
    state.selectedId = id;
    state.mobilePane = "inspector";
    state.dirty = true;
    render();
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
    bd.addEventListener("click", function (ev) { if (ev.target === bd) closeModal(); });
    document.body.appendChild(bd);
    document.addEventListener("keydown", function (ev) { if (ev.key === "Escape" && state.open) closeModal(); });
    return bd;
  }

  function openModal() {
    ensureModalDom();
    state.open = true;
    state.loading = true;
    render();
    postHost({ type: "agentManager:get" });
  }

  function closeModal() {
    state.open = false;
    var bd = document.getElementById("connectAgentManagerModal");
    if (bd) bd.classList.remove("is-open");
  }

  function buildGraphSvg() {
    if (!state.config) return "";
    var main = state.config.main_agent;
    var subs = state.config.sub_agents || [];
    var w = 420;
    var h = Math.max(280, 145 + Math.ceil(Math.max(1, subs.length) / 2) * 100);
    var mainX = w / 2, mainY = 56;
    var mainSt = (state.nodeStatus[main.id] || {}).status || "idle";
    var mainRing = mainSt === "running" ? "#38bdf8" : (mainSt === "error" ? "#ef4444" : "#28b6a6");
    var edges = [], nodes = [];
    var mainSel = state.selectedId === main.id;
    nodes.push(
      '<g class="cc-am-gnode" data-agent-id="' + esc(main.id) + '" style="cursor:pointer">' +
      '<rect x="' + (mainX - 112) + '" y="' + (mainY - 28) + '" width="224" height="56" rx="10" fill="' + (mainSel ? "rgba(40,182,166,0.22)" : "rgba(30,41,59,0.88)") + '" stroke="' + mainRing + '" stroke-width="' + (mainSel ? "2.4" : "1.5") + '"/>' +
      '<circle cx="' + (mainX - 94) + '" cy="' + (mainY - 7) + '" r="5" fill="' + mainRing + '"/>' +
      '<text x="' + (mainX - 82) + '" y="' + (mainY - 3) + '" fill="currentColor" font-size="11.5" font-weight="700">' + esc((main.name || "Main").slice(0, 22)) + '</text>' +
      '<text x="' + (mainX - 94) + '" y="' + (mainY + 14) + '" fill="#94a3b8" font-size="9.5">' + esc((main.server && main.server.model_id) || "Default Model") + ' · ' + esc(mainSt) + '</text>' +
      '</g>'
    );
    if (subs.length === 0) {
      nodes.push('<text x="' + mainX + '" y="' + (mainY + 104) + '" text-anchor="middle" fill="#94a3b8" font-size="11.5">' + esc(ko ? "하위 에이전트가 없습니다. [+ 하위 에이전트 추가]로 생성하세요." : "No sub-agents yet.") + '</text>');
    } else {
      subs.forEach(function (sub, i) {
        var col = subs.length === 1 ? 0.5 : (i % 2 === 0 ? 0 : 1);
        var row = Math.floor(i / 2);
        var nx = subs.length === 1 ? w / 2 : (col === 0 ? 112 : w - 112);
        var ny = 172 + row * 96;
        var mode = sub.execution_mode || "AUTO";
        var edgeColor = mode === "ALWAYS_ON" ? "#10b981" : (mode === "AUTO" ? "#3b82f6" : "#64748b");
        var dash = mode === "ALWAYS_ON" ? "" : (mode === "AUTO" ? ' stroke-dasharray="6 4"' : ' stroke-dasharray="2 5"');
        var opacity = mode === "DISABLED" ? "0.35" : "0.9";
        var midY = (mainY + 28 + ny - 28) / 2;
        edges.push('<path d="M ' + mainX + ' ' + (mainY + 28) + ' C ' + mainX + ' ' + midY + ', ' + nx + ' ' + midY + ', ' + nx + ' ' + (ny - 28) + '" fill="none" stroke="' + edgeColor + '" stroke-width="1.8"' + dash + ' opacity="' + opacity + '"/>');
        var lbl = mode === "ALWAYS_ON" ? (sub.execution_stage || "PRE") : (mode === "AUTO" ? "AUTO" : "OFF");
        edges.push('<text x="' + ((mainX + nx) / 2) + '" y="' + (midY - 3) + '" text-anchor="middle" fill="' + edgeColor + '" font-size="9" font-weight="700" opacity="' + opacity + '">' + esc(lbl) + '</text>');
        var st = state.nodeStatus[sub.id] || {};
        var stName = st.status || "idle";
        var stCol = stName === "running" ? "#38bdf8" : (stName === "done" ? "#10b981" : (stName === "fallback" ? "#f59e0b" : (stName === "error" ? "#ef4444" : edgeColor)));
        var isSel = state.selectedId === sub.id;
        nodes.push(
          '<g class="cc-am-gnode" data-agent-id="' + esc(sub.id) + '" style="cursor:pointer" opacity="' + (mode === "DISABLED" ? "0.55" : "1") + '">' +
          '<rect x="' + (nx - 92) + '" y="' + (ny - 26) + '" width="184" height="52" rx="9" fill="' + (isSel ? "rgba(40,182,166,0.22)" : "rgba(30,41,59,0.86)") + '" stroke="' + stCol + '" stroke-width="' + (isSel ? "2.4" : "1.5") + '"/>' +
          '<circle cx="' + (nx - 76) + '" cy="' + (ny - 7) + '" r="4.5" fill="' + stCol + '"/>' +
          '<text x="' + (nx - 66) + '" y="' + (ny - 3) + '" fill="currentColor" font-size="11" font-weight="700">' + esc((sub.name || sub.id).slice(0, 18)) + '</text>' +
          '<text x="' + (nx - 76) + '" y="' + (ny + 13) + '" fill="#94a3b8" font-size="9.5">' + esc(((sub.server && sub.server.model_id) || "model").slice(0, 18)) + ' · ' + esc(stName) + '</text>' +
          '</g>'
        );
      });
    }
    return '<svg class="cc-am-svg" viewBox="0 0 ' + w + ' ' + h + '" preserveAspectRatio="xMidYMin meet">' + edges.join("") + nodes.join("") + '</svg>';
  }

  function render() {
    var bd = document.getElementById("connectAgentManagerModal");
    if (!bd) return;
    if (!state.open) { bd.classList.remove("is-open"); return; }
    bd.classList.add("is-open");
    if (state.loading || !state.config) {
      bd.innerHTML = '<div class="cc-am-win"><div class="cc-am-head"><div class="cc-am-title">🤖 ' + esc(ko ? "에이전트 관리 모드" : "Agent Management Mode") + '</div><button type="button" class="cc-am-btn" id="ccAmCloseBtn">✕</button></div><div style="padding:36px;text-align:center;color:var(--vscode-descriptionForeground,#94a3b8)">' + esc(ko ? "에이전트 설정을 불러오는 중..." : "Loading agents configuration...") + '</div></div>';
      var cb0 = bd.querySelector("#ccAmCloseBtn");
      if (cb0) cb0.addEventListener("click", closeModal);
      return;
    }

    var cfg = state.config, pol = cfg.routing_policy || {};
    var sel = getSelectedAgent(), agent = sel.agent, isMain = sel.isMain, srv = agent.server || {};
    var testInfo = state.connTest[agent.id] || null;
    var modelsList = state.modelsCache[agent.id] || (testInfo && testInfo.models) || [];

    var mainSt = (state.nodeStatus[cfg.main_agent.id] || {}).status || "idle";
    var leftHtml =
      '<div role="listbox" aria-label="' + esc(ko ? "에이전트 목록" : "Agents") + '">' +
      '<div class="cc-am-card' + (state.selectedId === cfg.main_agent.id ? " is-sel" : "") + '" data-select-id="' + esc(cfg.main_agent.id) + '" role="option" tabindex="' + (state.selectedId === cfg.main_agent.id ? "0" : "-1") + '" aria-selected="' + (state.selectedId === cfg.main_agent.id ? "true" : "false") + '">' +
      '  <div class="cc-am-card-top"><span class="cc-am-card-name"><span class="cc-am-dot st-' + esc(mainSt) + '"></span>' + esc(cfg.main_agent.name || "Main") + '</span><span class="cc-am-badge m-main">MAIN</span></div>' +
      '  <div class="cc-am-card-meta"><span>' + esc((cfg.main_agent.server && cfg.main_agent.server.model_id) || "Default") + '</span><span>' + esc(ko ? "고정" : "Fixed") + '</span></div>' +
      '</div><div class="cc-am-div">' + esc(ko ? ("하위 에이전트 (" + cfg.sub_agents.length + ")") : ("Sub-Agents (" + cfg.sub_agents.length + ")")) + '</div>';

    cfg.sub_agents.forEach(function (sub) {
      var mode = sub.execution_mode || "AUTO";
      var bCls = mode === "ALWAYS_ON" ? "m-on" : (mode === "AUTO" ? "m-auto" : "m-off");
      var bLbl = mode === "ALWAYS_ON" ? (ko ? "사용" : "ON") : (mode === "AUTO" ? (ko ? "자동" : "AUTO") : (ko ? "비사용" : "OFF"));
      var st = (state.nodeStatus[sub.id] || {}).status || "idle";
      var skCount = (sub.skills || []).filter(function (k) { return k.enabled !== false; }).length;
      leftHtml +=
        '<div class="cc-am-card' + (state.selectedId === sub.id ? " is-sel" : "") + (mode === "DISABLED" ? " is-disabled" : "") + '" data-select-id="' + esc(sub.id) + '" role="option" tabindex="' + (state.selectedId === sub.id ? "0" : "-1") + '" aria-selected="' + (state.selectedId === sub.id ? "true" : "false") + '">' +
        '  <div class="cc-am-card-top"><span class="cc-am-card-name"><span class="cc-am-dot st-' + esc(st) + '"></span>' + esc(sub.name || sub.id) + '</span><span class="cc-am-badge ' + bCls + '">' + esc(bLbl) + '</span></div>' +
        '  <div class="cc-am-card-meta"><span>' + esc((sub.server && sub.server.model_id) || "-") + '</span><span>Skills ' + skCount + '</span></div>' +
        '</div>';
    });
    leftHtml += '</div><button type="button" class="cc-am-btn is-primary" id="ccAmAddSubLeft" style="justify-content:center;margin-top:4px">+ ' + esc(ko ? "하위 에이전트 추가" : "Add Sub-Agent") + '</button>';

    var vramHtml = state.vramConflicts && state.vramConflicts.length > 0
      ? '<div class="cc-am-vram-warn"><strong>⚠ ' + esc(ko ? "로컬 VRAM 충돌 감지" : "VRAM Contention") + '</strong><br/>' + state.vramConflicts.map(function (c) { return esc(c.message || c.hostKey); }).join("<br/>") + '</div>'
      : "";

    var rightTabBody = "";
    if (state.activeTab === "server" || (isMain && state.activeTab === "skills")) {
      var modelOpts = '<option value="">' + esc(ko ? "-- 서버 모델 선택 --" : "-- Select model --") + '</option>' +
        modelsList.map(function (m) { return '<option value="' + esc(m) + '"' + (srv.model_id === m ? " selected" : "") + '>' + esc(m) + '</option>'; }).join("");
      var testBadge = testInfo
        ? (testInfo.testing ? '<span>⏳ ' + esc(ko ? "테스트 중..." : "Testing...") + '</span>' : '<span style="color:' + (testInfo.ok ? "#34d399" : "#f87171") + ';font-weight:700">' + (testInfo.ok ? "● " : "✕ ") + esc(testInfo.message || testInfo.status) + (testInfo.latencyMs != null ? (" (" + testInfo.latencyMs + "ms)") : "") + '</span>')
        : '<span style="color:var(--vscode-descriptionForeground,#94a3b8)">' + esc(ko ? "연결 테스트로 지연시간과 모델 목록을 확인하세요." : "Test connection to probe latency & models.") + '</span>';

      rightTabBody =
        '<div class="cc-am-field"><span class="cc-am-label">Provider Type</span><select class="cc-am-select" id="ccAmProvider">' +
        '<option value="openai_compatible"' + (srv.provider_type === "openai_compatible" ? " selected" : "") + '>OpenAI-Compatible (vLLM / LM Studio / llama.cpp / OpenAI)</option>' +
        '<option value="ollama_native"' + (srv.provider_type === "ollama_native" ? " selected" : "") + '>Ollama Native (/api/chat)</option>' +
        '<option value="anthropic"' + (srv.provider_type === "anthropic" ? " selected" : "") + '>Anthropic (/v1/messages)</option>' +
        '<option value="gemini"' + (srv.provider_type === "gemini" ? " selected" : "") + '>Google Gemini</option></select></div>' +
        '<div class="cc-am-field"><span class="cc-am-label">Base URL</span><input class="cc-am-input" id="ccAmBaseUrl" type="text" placeholder="http://127.0.0.1:8000/v1" value="' + esc(srv.base_url || "") + '"/></div>' +
        '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "API Key 참조 (keychain: / env:)" : "API Key Ref") + '</span><input class="cc-am-input" id="ccAmKeyRef" type="text" placeholder="keychain:id 또는 env:API_KEY" value="' + esc(srv.api_key_ref || "") + '"/>' +
        '<div class="cc-am-row" style="margin-top:4px"><input class="cc-am-input" id="ccAmKeyRaw" type="password" placeholder="' + esc(ko ? "API 키 입력 후 키체인 저장" : "Enter API key to save securely") + '"/><button type="button" class="cc-am-btn" id="ccAmSaveSecretBtn" style="white-space:nowrap">🔐 ' + esc(ko ? "키체인 저장" : "Save Key") + '</button></div></div>' +
        '<div class="cc-am-field"><span class="cc-am-label">Model ID</span><div class="cc-am-row"><select class="cc-am-select" id="ccAmModelSelect" style="flex:1">' + modelOpts + '</select><button type="button" class="cc-am-btn" id="ccAmFetchModelsBtn" style="white-space:nowrap">↻</button></div><input class="cc-am-input" id="ccAmModelInput" type="text" value="' + esc(srv.model_id || "") + '"/></div>' +
        '<div class="cc-am-grid2">' +
        '<div class="cc-am-field"><span class="cc-am-label">Temperature</span><input class="cc-am-input" id="ccAmTemp" type="number" step="0.05" min="0" max="2" value="' + esc(srv.temperature != null ? srv.temperature : 0.2) + '"/></div>' +
        '<div class="cc-am-field"><span class="cc-am-label">Top P</span><input class="cc-am-input" id="ccAmTopP" type="number" step="0.05" min="0" max="1" value="' + esc(srv.top_p != null ? srv.top_p : 0.9) + '"/></div>' +
        '<div class="cc-am-field"><span class="cc-am-label">Max Tokens</span><input class="cc-am-input" id="ccAmMaxTok" type="number" min="64" max="200000" value="' + esc(srv.max_tokens != null ? srv.max_tokens : 2048) + '"/></div>' +
        '<div class="cc-am-field"><span class="cc-am-label">Context Window</span><input class="cc-am-input" id="ccAmCtxWin" type="number" min="1024" max="2000000" value="' + esc(srv.context_window != null ? srv.context_window : 32768) + '"/></div></div>' +
        '<div class="cc-am-test-box"><div style="flex:1;min-width:120px">' + testBadge + '</div><button type="button" class="cc-am-btn is-primary" id="ccAmTestConnBtn">⚡ ' + esc(ko ? "연결 테스트" : "Test") + '</button></div>';
    } else if (state.activeTab === "skills" && !isMain) {
      var bound = (agent.skills || []).slice().sort(function (a, b) { return (a.priority || 0) - (b.priority || 0); });
      var boundMap = {};
      bound.forEach(function (b) { boundMap[(b.source_path || "").toLowerCase()] = true; boundMap[(b.skill_id || "").toLowerCase()] = true; });
      var boundHtml = bound.length === 0
        ? '<div style="padding:9px;border:1px dashed var(--vscode-sideBar-border,#2a3240);border-radius:6px;color:var(--vscode-descriptionForeground,#94a3b8);text-align:center">' + esc(ko ? "장착된 스킬이 없습니다." : "No bound skills.") + '</div>'
        : bound.map(function (sk, idx) {
            return '<div class="cc-am-skill-item" draggable="true" data-skill-idx="' + idx + '"><span class="cc-am-drag-handle">☰</span><input type="checkbox" class="cc-am-sk-en" data-skill-idx="' + idx + '"' + (sk.enabled !== false ? " checked" : "") + '/><div class="cc-am-skill-info"><div class="cc-am-skill-name">#' + (idx + 1) + ' ' + esc(sk.skill_id) + '</div><div class="cc-am-skill-desc">' + esc(sk.source_path) + '</div></div><button type="button" class="cc-am-mini-btn cc-am-sk-up" data-skill-idx="' + idx + '"' + (idx === 0 ? " disabled" : "") + '>↑</button><button type="button" class="cc-am-mini-btn cc-am-sk-dn" data-skill-idx="' + idx + '"' + (idx === bound.length - 1 ? " disabled" : "") + '>↓</button><button type="button" class="cc-am-mini-btn cc-am-sk-rm" data-skill-idx="' + idx + '">✕</button></div>';
          }).join("");
      var fl = (state.skillFilter || "").trim().toLowerCase();
      var libF = (state.availableSkills || []).filter(function (m) {
        return !fl || (m.name || "").toLowerCase().indexOf(fl) >= 0 || (m.skill_id || "").toLowerCase().indexOf(fl) >= 0;
      });
      var libHtml = libF.length === 0
        ? '<div style="color:var(--vscode-descriptionForeground,#94a3b8);padding:6px">' + esc(ko ? "발견된 스킬이 없습니다." : "No skills found.") + '</div>'
        : libF.map(function (m, i) {
            var isB = !!(boundMap[(m.source_path || "").toLowerCase()] || boundMap[(m.skill_id || "").toLowerCase()]);
            return '<label class="cc-am-skill-item" style="cursor:pointer"><input type="checkbox" class="cc-am-lib-chk" data-lib-idx="' + i + '"' + (isB ? " checked" : "") + '/><div class="cc-am-skill-info"><div class="cc-am-skill-name">' + esc(m.name || m.skill_id) + '</div><div class="cc-am-skill-desc">' + esc(m.description || m.source_path) + '</div></div></label>';
          }).join("");
      rightTabBody =
        '<div class="cc-am-row" style="justify-content:space-between"><span class="cc-am-label">' + esc(ko ? "장착 Skills (드래그/↑↓ 정렬)" : "Bound Skills") + '</span><button type="button" class="cc-am-btn" id="ccAmUploadSkillBtn">+ .md</button><input type="file" id="ccAmSkillFileInput" accept=".md,text/markdown" style="display:none"/></div>' +
        '<div style="display:flex;flex-direction:column;gap:5px" id="ccAmBoundSkillsList">' + boundHtml + '</div>' +
        '<div class="cc-am-div" role="presentation">' + esc(ko ? ("스킬 라이브러리 (" + state.availableSkills.length + ")") : ("Library (" + state.availableSkills.length + ")")) + '</div>' +
        '<input class="cc-am-input" id="ccAmSkillSearch" type="text" placeholder="' + esc(ko ? "스킬 검색..." : "Search...") + '" value="' + esc(state.skillFilter) + '"/>' +
        '<div style="display:flex;flex-direction:column;gap:5px">' + libHtml + '</div>';
    } else {
      rightTabBody =
        '<div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "시스템 프롬프트" : "System Prompt") + '</span><textarea class="cc-am-textarea" id="ccAmSysPrompt">' + esc(agent.system_prompt || "") + '</textarea></div>' +
        '<div class="cc-am-grid2"><div class="cc-am-field"><span class="cc-am-label">' + esc(ko ? "타임아웃(초)" : "Timeout(s)") + '</span><input class="cc-am-input" id="ccAmTimeout" type="number" min="5" max="600" value="' + esc(srv.timeout_sec != null ? srv.timeout_sec : 60) + '"/></div>' +
        (!isMain ? '<div class="cc-am-field"><span class="cc-am-label">Max Retries</span><input class="cc-am-input" id="ccAmRetries" type="number" min="0" max="5" value="' + esc(agent.max_retries != null ? agent.max_retries : 2) + '"/></div>' : '<div class="cc-am-field"><span class="cc-am-label">Role</span><input class="cc-am-input" value="Orchestrator" disabled/></div>') + '</div>';
    }

    var modeHtml = "";
    if (!isMain) {
      var m = agent.execution_mode || "AUTO", stg = agent.execution_stage || "PARALLEL";
      modeHtml =
        '<div class="cc-am-seg"><button type="button" class="cc-am-seg-btn' + (m === "ALWAYS_ON" ? " is-on" : "") + '" data-set-mode="ALWAYS_ON">' + esc(ko ? "사용 (ON)" : "ON") + '</button><button type="button" class="cc-am-seg-btn' + (m === "AUTO" ? " is-auto" : "") + '" data-set-mode="AUTO">' + esc(ko ? "자동선택" : "AUTO") + '</button><button type="button" class="cc-am-seg-btn' + (m === "DISABLED" ? " is-off" : "") + '" data-set-mode="DISABLED">' + esc(ko ? "비사용" : "OFF") + '</button></div>' +
        (m === "ALWAYS_ON"
          ? '<select class="cc-am-select" id="ccAmStageSelect"><option value="PRE_PROCESS"' + (stg === "PRE_PROCESS" ? " selected" : "") + '>PRE_PROCESS</option><option value="PARALLEL"' + (stg === "PARALLEL" ? " selected" : "") + '>PARALLEL</option><option value="POST_PROCESS"' + (stg === "POST_PROCESS" ? " selected" : "") + '>POST_PROCESS</option></select>'
          : "");
    }

    bd.innerHTML =
      '<div class="cc-am-win">' +
      '  <div class="cc-am-head">' +
      '    <div class="cc-am-title-wrap"><span class="cc-am-title">🤖 ' + esc(ko ? "에이전트 관리 모드" : "Agent Management") + (state.dirty ? ' <span style="color:#fbbf24">●</span>' : "") + '</span><label class="cc-am-toggle' + (cfg.enabled ? " is-on" : "") + '"><input type="checkbox" id="ccAmEnabledChk"' + (cfg.enabled ? " checked" : "") + '/><span>' + esc(cfg.enabled ? (ko ? "활성" : "ON") : (ko ? "비활성" : "OFF")) + '</span></label></div>' +
      '    <div class="cc-am-actions"><button type="button" class="cc-am-btn" id="ccAmAddSubTop">+ ' + esc(ko ? "추가" : "Add") + '</button><button type="button" class="cc-am-btn" id="ccAmImportBtn">' + esc(ko ? "불러오기" : "Import") + '</button><input type="file" id="ccAmImportInput" accept=".json,application/json" style="display:none"/><button type="button" class="cc-am-btn" id="ccAmExportBtn">' + esc(ko ? "내보내기" : "Export") + '</button><button type="button" class="cc-am-btn is-primary" id="ccAmSaveBtn">💾 ' + esc(ko ? "저장" : "Save") + '</button><button type="button" class="cc-am-btn" id="ccAmCloseBtn">✕</button></div>' +
      '  </div>' +
      '  <div class="cc-am-policy">' +
      '    <label>' + esc(ko ? "최대 병렬" : "Parallel") + ' <input type="number" id="ccAmPolPar" min="1" max="16" value="' + esc(pol.max_parallel_sub_agents || 3) + '"/></label>' +
      '    <label>' + esc(ko ? "타임아웃(초)" : "Timeout(s)") + ' <input type="number" id="ccAmPolTo" min="5" max="600" value="' + esc(pol.sub_agent_timeout_sec || 60) + '"/></label>' +
      '    <label><input type="checkbox" id="ccAmPolFb"' + (pol.fallback_to_main_on_sub_error !== false ? " checked" : "") + '/> ' + esc(ko ? "폴백" : "Fallback") + '</label>' +
      '    <label><input type="checkbox" id="ccAmPolVram"' + (pol.serialize_same_host_different_models !== false ? " checked" : "") + '/> ' + esc(ko ? "VRAM 큐" : "VRAM Queue") + '</label>' +
      (state.toast ? '<span class="cc-am-toast ' + (state.toast.isErr ? "is-err" : "is-ok") + '">' + esc(state.toast.text) + '</span>' : "") +
      '  </div>' +
      '  <div class="cc-am-mobile-tabs">' +
      '    <button type="button" class="cc-am-mtab' + (state.mobilePane === "list" ? " is-active" : "") + '" data-mpane="list">' + esc(ko ? "목록" : "List") + '</button>' +
      '    <button type="button" class="cc-am-mtab' + (state.mobilePane === "map" ? " is-active" : "") + '" data-mpane="map">' + esc(ko ? "연결 맵" : "Graph") + '</button>' +
      '    <button type="button" class="cc-am-mtab' + (state.mobilePane === "inspector" ? " is-active" : "") + '" data-mpane="inspector">' + esc(ko ? "상세 설정" : "Inspector") + '</button>' +
      '  </div>' +
      '  <div class="cc-am-body">' +
      '    <section class="cc-am-pane cc-am-left' + (state.mobilePane === "list" ? " is-mobile-active" : "") + '"><div class="cc-am-pane-head"><span>' + esc(ko ? "에이전트 트리" : "Agents") + '</span></div><div class="cc-am-scroll">' + leftHtml + '</div></section>' +
      '    <section class="cc-am-pane cc-am-center' + (state.mobilePane === "map" ? " is-mobile-active" : "") + '"><div class="cc-am-pane-head"><span>' + esc(ko ? "연결 맵 · 상태" : "Connection Map") + '</span></div><div class="cc-am-map-wrap">' + buildGraphSvg() + vramHtml + '<div class="cc-am-legend"><span><strong style="color:#10b981">━━</strong> ON</span><span><strong style="color:#3b82f6">╌╌</strong> AUTO</span><span><strong style="color:#64748b">···</strong> OFF</span></div></div></section>' +
      '    <section class="cc-am-pane cc-am-right' + (state.mobilePane === "inspector" ? " is-mobile-active" : "") + '"><div class="cc-am-insp-head"><div class="cc-am-row"><input class="cc-am-input" id="ccAmAgentName" value="' + esc(agent.name || "") + '" style="font-weight:700"/>' +
      (!isMain ? '<button type="button" class="cc-am-btn" id="ccAmDupBtn">⧉</button><button type="button" class="cc-am-btn is-danger" id="ccAmDelBtn">🗑</button>' : '<span class="cc-am-badge m-main">MAIN</span>') +
      '</div>' + (!isMain ? '<input class="cc-am-input" id="ccAmAgentDesc" value="' + esc(agent.description || "") + '" placeholder="' + esc(ko ? "역할 설명" : "Description") + '"/>' : '') + modeHtml + '</div>' +
      '    <div class="cc-am-tabs"><button type="button" class="cc-am-tab' + (state.activeTab === "server" ? " is-active" : "") + '" data-tab="server">' + esc(ko ? "서버" : "Server") + '</button>' + (!isMain ? '<button type="button" class="cc-am-tab' + (state.activeTab === "skills" ? " is-active" : "") + '" data-tab="skills">Skills</button>' : "") + '<button type="button" class="cc-am-tab' + (state.activeTab === "prompt" ? " is-active" : "") + '" data-tab="prompt">' + esc(ko ? "프롬프트" : "Prompt") + '</button></div>' +
      '    <div class="cc-am-scroll">' + rightTabBody + '</div></section>' +
      '  </div>' +
      '</div>';

    bindEvents(bd, sel);
  }

  function bindEvents(bd, sel) {
    var cfg = state.config, agent = sel.agent, isMain = sel.isMain;
    var q = function (s) { return bd.querySelector(s); };
    if (q("#ccAmCloseBtn")) q("#ccAmCloseBtn").addEventListener("click", closeModal);
    if (q("#ccAmEnabledChk")) q("#ccAmEnabledChk").addEventListener("change", function () { cfg.enabled = !!q("#ccAmEnabledChk").checked; state.dirty = true; render(); });
    ["#ccAmAddSubTop", "#ccAmAddSubLeft"].forEach(function (s) { if (q(s)) q(s).addEventListener("click", addSubAgent); });
    if (q("#ccAmSaveBtn")) q("#ccAmSaveBtn").addEventListener("click", function () { postHost({ type: "agentManager:save", config: cfg }); });
    if (q("#ccAmExportBtn")) q("#ccAmExportBtn").addEventListener("click", function () {
      var blob = new Blob([JSON.stringify(cfg, null, 2)], { type: "application/json" });
      var url = URL.createObjectURL(blob);
      var a = document.createElement("a"); a.href = url; a.download = "agents_config.json";
      document.body.appendChild(a); a.click(); document.body.removeChild(a);
      setTimeout(function () { URL.revokeObjectURL(url); }, 1000);
      showToast(ko ? "agents_config.json 내보내기 완료" : "Exported agents_config.json", false);
    });
    if (q("#ccAmImportBtn") && q("#ccAmImportInput")) {
      q("#ccAmImportBtn").addEventListener("click", function () { q("#ccAmImportInput").click(); });
      q("#ccAmImportInput").addEventListener("change", function () {
        var f = q("#ccAmImportInput").files && q("#ccAmImportInput").files[0]; if (!f) return;
        var r = new FileReader();
        r.onload = function () {
          try {
            var p = JSON.parse(String(r.result || "{}"));
            if (!p || !p.main_agent) throw new Error("main_agent missing");
            state.config = p; state.selectedId = p.main_agent.id || "main_agent"; state.dirty = true;
            showToast(ko ? "불러오기 완료. [저장]을 눌러 적용하세요." : "Imported. Click Save.", false);
          } catch (e) { showToast("Import error: " + e.message, true); }
        };
        r.readAsText(f);
      });
    }
    if (q("#ccAmPolPar")) q("#ccAmPolPar").addEventListener("change", function () { cfg.routing_policy.max_parallel_sub_agents = Math.max(1, Math.min(16, parseInt(q("#ccAmPolPar").value, 10) || 3)); state.dirty = true; });
    if (q("#ccAmPolTo")) q("#ccAmPolTo").addEventListener("change", function () { cfg.routing_policy.sub_agent_timeout_sec = Math.max(5, Math.min(600, parseInt(q("#ccAmPolTo").value, 10) || 60)); state.dirty = true; });
    if (q("#ccAmPolFb")) q("#ccAmPolFb").addEventListener("change", function () { cfg.routing_policy.fallback_to_main_on_sub_error = !!q("#ccAmPolFb").checked; state.dirty = true; });
    if (q("#ccAmPolVram")) q("#ccAmPolVram").addEventListener("change", function () { cfg.routing_policy.serialize_same_host_different_models = !!q("#ccAmPolVram").checked; state.dirty = true; });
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
            if (state.selectedId === cfg.main_agent.id && state.activeTab === "skills") state.activeTab = "server";
            state.focusSel = true;
            render();
          }
        } else if (ev.key === "Enter" || ev.key === " ") {
          ev.preventDefault();
          card.click();
        }
      });
    });
    bd.querySelectorAll("[data-mpane]").forEach(function (b) { b.addEventListener("click", function () { state.mobilePane = b.getAttribute("data-mpane"); render(); }); });
    bd.querySelectorAll("[data-select-id], .cc-am-gnode").forEach(function (n) {
      n.addEventListener("click", function () {
        var id = n.getAttribute("data-select-id") || n.getAttribute("data-agent-id");
        if (id) { state.selectedId = id; if (id === cfg.main_agent.id && state.activeTab === "skills") state.activeTab = "server"; state.mobilePane = "inspector"; render(); }
      });
    });
    if (q("#ccAmAgentName")) q("#ccAmAgentName").addEventListener("input", function () { agent.name = q("#ccAmAgentName").value; state.dirty = true; });
    if (q("#ccAmAgentDesc")) q("#ccAmAgentDesc").addEventListener("input", function () { agent.description = q("#ccAmAgentDesc").value; state.dirty = true; });
    if (q("#ccAmDupBtn") && !isMain) q("#ccAmDupBtn").addEventListener("click", function () {
      var c = deepClone(cfg.sub_agents[sel.index]); c.id = "sub_agent_" + Date.now().toString(36).slice(-5); c.name += ko ? " (복사본)" : " (Copy)";
      cfg.sub_agents.splice(sel.index + 1, 0, c); state.selectedId = c.id; state.dirty = true; render();
    });
    if (q("#ccAmDelBtn") && !isMain) q("#ccAmDelBtn").addEventListener("click", function () {
      cfg.sub_agents.splice(sel.index, 1); state.selectedId = cfg.main_agent.id; state.dirty = true; render();
    });
    bd.querySelectorAll("[data-set-mode]").forEach(function (b) { b.addEventListener("click", function () { agent.execution_mode = b.getAttribute("data-set-mode"); state.dirty = true; render(); }); });
    if (q("#ccAmStageSelect")) q("#ccAmStageSelect").addEventListener("change", function () { agent.execution_stage = q("#ccAmStageSelect").value; state.dirty = true; render(); });
    bd.querySelectorAll("[data-tab]").forEach(function (b) { b.addEventListener("click", function () { state.activeTab = b.getAttribute("data-tab"); render(); }); });

    if (q("#ccAmProvider")) q("#ccAmProvider").addEventListener("change", function () { agent.server.provider_type = q("#ccAmProvider").value; state.dirty = true; });
    if (q("#ccAmBaseUrl")) q("#ccAmBaseUrl").addEventListener("input", function () { agent.server.base_url = q("#ccAmBaseUrl").value.trim(); state.dirty = true; });
    if (q("#ccAmKeyRef")) q("#ccAmKeyRef").addEventListener("input", function () { agent.server.api_key_ref = q("#ccAmKeyRef").value.trim(); state.dirty = true; });
    if (q("#ccAmSaveSecretBtn") && q("#ccAmKeyRaw")) q("#ccAmSaveSecretBtn").addEventListener("click", function () {
      postHost({ type: "agentManager:saveSecret", agentId: agent.id, apiKey: q("#ccAmKeyRaw").value.trim() });
      q("#ccAmKeyRaw").value = "";
    });
    if (q("#ccAmModelSelect") && q("#ccAmModelInput")) {
      q("#ccAmModelSelect").addEventListener("change", function () { if (q("#ccAmModelSelect").value) { agent.server.model_id = q("#ccAmModelSelect").value; q("#ccAmModelInput").value = agent.server.model_id; state.dirty = true; } });
      q("#ccAmModelInput").addEventListener("input", function () { agent.server.model_id = q("#ccAmModelInput").value.trim(); state.dirty = true; });
    }
    if (q("#ccAmTemp")) q("#ccAmTemp").addEventListener("change", function () { agent.server.temperature = parseFloat(q("#ccAmTemp").value) || 0.2; state.dirty = true; });
    if (q("#ccAmTopP")) q("#ccAmTopP").addEventListener("change", function () { agent.server.top_p = parseFloat(q("#ccAmTopP").value) || 0.9; state.dirty = true; });
    if (q("#ccAmMaxTok")) q("#ccAmMaxTok").addEventListener("change", function () { agent.server.max_tokens = parseInt(q("#ccAmMaxTok").value, 10) || 2048; state.dirty = true; });
    if (q("#ccAmCtxWin")) q("#ccAmCtxWin").addEventListener("change", function () { agent.server.context_window = parseInt(q("#ccAmCtxWin").value, 10) || 32768; state.dirty = true; });
    var probe = function () { state.connTest[agent.id] = { testing: true }; render(); postHost({ type: "agentManager:testConnection", agentId: agent.id, server: agent.server }); };
    if (q("#ccAmTestConnBtn")) q("#ccAmTestConnBtn").addEventListener("click", probe);
    if (q("#ccAmFetchModelsBtn")) q("#ccAmFetchModelsBtn").addEventListener("click", probe);

    if (q("#ccAmUploadSkillBtn") && q("#ccAmSkillFileInput")) {
      q("#ccAmUploadSkillBtn").addEventListener("click", function () { q("#ccAmSkillFileInput").click(); });
      q("#ccAmSkillFileInput").addEventListener("change", function () {
        var f = q("#ccAmSkillFileInput").files && q("#ccAmSkillFileInput").files[0]; if (!f) return;
        var r = new FileReader();
        r.onload = function () { postHost({ type: "agentManager:importSkill", agentId: agent.id, fileName: f.name, content: String(r.result || "") }); };
        r.readAsText(f);
      });
    }
    if (q("#ccAmSkillSearch")) q("#ccAmSkillSearch").addEventListener("input", function () {
      state.skillFilter = q("#ccAmSkillSearch").value; render();
      var again = q("#ccAmSkillSearch"); if (again) { again.focus(); again.setSelectionRange(again.value.length, again.value.length); }
    });
    var normPrio = function () { agent.skills.forEach(function (s, i) { s.priority = i + 1; }); state.dirty = true; };
    bd.querySelectorAll(".cc-am-sk-en").forEach(function (c) { c.addEventListener("change", function () { var i = parseInt(c.getAttribute("data-skill-idx"), 10); if (agent.skills[i]) { agent.skills[i].enabled = !!c.checked; state.dirty = true; render(); } }); });
    bd.querySelectorAll(".cc-am-sk-up").forEach(function (b) { b.addEventListener("click", function () { var i = parseInt(b.getAttribute("data-skill-idx"), 10); if (i > 0) { var t = agent.skills[i - 1]; agent.skills[i - 1] = agent.skills[i]; agent.skills[i] = t; normPrio(); render(); } }); });
    bd.querySelectorAll(".cc-am-sk-dn").forEach(function (b) { b.addEventListener("click", function () { var i = parseInt(b.getAttribute("data-skill-idx"), 10); if (i < agent.skills.length - 1) { var t = agent.skills[i + 1]; agent.skills[i + 1] = agent.skills[i]; agent.skills[i] = t; normPrio(); render(); } }); });
    bd.querySelectorAll(".cc-am-sk-rm").forEach(function (b) { b.addEventListener("click", function () { var i = parseInt(b.getAttribute("data-skill-idx"), 10); agent.skills.splice(i, 1); normPrio(); render(); }); });
    bd.querySelectorAll("#ccAmBoundSkillsList .cc-am-skill-item").forEach(function (item) {
      item.addEventListener("dragstart", function () { state.dragSkillIdx = parseInt(item.getAttribute("data-skill-idx"), 10); });
      item.addEventListener("dragover", function (ev) { ev.preventDefault(); item.classList.add("is-drag-over"); });
      item.addEventListener("dragleave", function () { item.classList.remove("is-drag-over"); });
      item.addEventListener("drop", function (ev) {
        ev.preventDefault(); item.classList.remove("is-drag-over");
        var toIdx = parseInt(item.getAttribute("data-skill-idx"), 10);
        if (state.dragSkillIdx >= 0 && state.dragSkillIdx !== toIdx) {
          var mv = agent.skills.splice(state.dragSkillIdx, 1)[0]; agent.skills.splice(toIdx, 0, mv); normPrio(); render();
        }
        state.dragSkillIdx = -1;
      });
    });
    var fl = (state.skillFilter || "").trim().toLowerCase();
    var libF = (state.availableSkills || []).filter(function (m) {
      return !fl || (m.name || "").toLowerCase().indexOf(fl) >= 0 || (m.skill_id || "").toLowerCase().indexOf(fl) >= 0;
    });
    bd.querySelectorAll(".cc-am-lib-chk").forEach(function (c) {
      c.addEventListener("change", function () {
        var meta = libF[parseInt(c.getAttribute("data-lib-idx"), 10)]; if (!meta) return;
        if (c.checked) agent.skills.push({ skill_id: meta.skill_id, source_path: meta.source_path, priority: agent.skills.length + 1, enabled: true });
        else agent.skills = agent.skills.filter(function (s) { return s.skill_id !== meta.skill_id && s.source_path !== meta.source_path; });
        normPrio(); render();
      });
    });
    if (q("#ccAmSysPrompt")) q("#ccAmSysPrompt").addEventListener("input", function () { agent.system_prompt = q("#ccAmSysPrompt").value; state.dirty = true; });
    if (q("#ccAmTimeout")) q("#ccAmTimeout").addEventListener("change", function () { agent.server.timeout_sec = parseInt(q("#ccAmTimeout").value, 10) || 60; state.dirty = true; });
    if (q("#ccAmRetries") && !isMain) q("#ccAmRetries").addEventListener("change", function () { agent.max_retries = Math.max(0, Math.min(5, parseInt(q("#ccAmRetries").value, 10) || 0)); state.dirty = true; });
  }

  window.__connectAgentManagerUi = {
    open: openModal,
    close: closeModal
  };

  window.addEventListener("message", function (ev) {
    var msg = ev && ev.data;
    if (typeof msg === "string") { try { msg = JSON.parse(msg); } catch (_e) { return; } }
    if (!msg || typeof msg !== "object" || !msg.type) return;
    if (msg.type === "i18n:update") {
      applyLanguage(msg.locale);
    } else if (msg.type === "agentManager:state") {
      state.loading = false;
      if (msg.config) {
        state.config = msg.config;
        state.availableSkills = Array.isArray(msg.availableSkills) ? msg.availableSkills : [];
        state.vramConflicts = Array.isArray(msg.vramConflicts) ? msg.vramConflicts : [];
        state.configPath = msg.configPath || "";
        state.dirty = false;
        if (!getSelectedAgent()) state.selectedId = state.config.main_agent.id;
      }
      render();
    } else if (msg.type === "agentManager:saved") {
      if (msg.ok) {
        if (msg.config) state.config = msg.config;
        state.vramConflicts = Array.isArray(msg.vramConflicts) ? msg.vramConflicts : [];
        state.dirty = false;
        showToast(ko ? "에이전트 설정이 저장되었습니다." : "Agents configuration saved.", false);
      } else {
        showToast((ko ? "저장 실패: " : "Save failed: ") + (msg.message || (msg.errors && msg.errors.join(", ")) || "error"), true);
      }
    } else if (msg.type === "agentManager:secretSaved") {
      if (msg.ok && state.config) {
        var tid = msg.agentId || state.selectedId;
        var tgt = tid === state.config.main_agent.id ? state.config.main_agent : (state.config.sub_agents || []).find(function (s) { return s.id === tid; });
        if (tgt && tgt.server) { tgt.server.api_key_ref = msg.apiKeyRef || ""; state.dirty = true; }
        showToast(msg.apiKeyRef ? (ko ? ("키체인 저장 완료 (" + msg.apiKeyRef + ")") : ("Saved (" + msg.apiKeyRef + ")")) : (ko ? "키 제거 완료" : "Secret cleared"), false);
      } else {
        showToast((ko ? "키체인 저장 실패: " : "Secret failed: ") + (msg.message || "error"), true);
      }
    } else if (msg.type === "agentManager:testResult") {
      var id = msg.agentId || state.selectedId;
      var r = msg.result || msg;
      state.connTest[id] = { testing: false, ok: !!r.ok, status: r.status || (r.ok ? "ok" : "error"), latencyMs: r.latencyMs != null ? r.latencyMs : r.latency_ms, models: Array.isArray(r.models) ? r.models : [], message: r.message || "" };
      if (Array.isArray(r.models) && r.models.length > 0) state.modelsCache[id] = r.models;
      render();
    } else if (msg.type === "agentManager:skillImported") {
      if (msg.ok && msg.skill) {
        state.availableSkills.push(msg.skill);
        var sel = getSelectedAgent();
        if (sel && !sel.isMain) {
          sel.agent.skills.push({ skill_id: msg.skill.skill_id, source_path: msg.skill.source_path, priority: sel.agent.skills.length + 1, enabled: true });
          state.dirty = true;
        }
        showToast(ko ? ("스킬 업로드 완료: " + msg.skill.name) : ("Skill imported: " + msg.skill.name), false);
      } else {
        showToast((ko ? "스킬 업로드 실패: " : "Import failed: ") + (msg.message || "error"), true);
      }
    } else if (msg.type === "agentStatus") {
      var p = msg.agentId ? msg : (msg.event || {});
      if (p.agentId) {
        state.nodeStatus[p.agentId] = { name: p.name || p.agentId, stage: p.stage || "", status: p.status || "idle", latencyMs: p.latencyMs, message: p.message || "" };
        if (state.open) render();
      }
    }
  });

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", ensureToolbarButton);
  } else {
    ensureToolbarButton();
  }
  setTimeout(ensureToolbarButton, 200);

  // 툴바 버튼은 다른 스크립트가 늦게 만들 수 있다 — 첫 그리기 뒤에도 한 번 더 맞춘다.
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", relabel);
  else relabel();
  setTimeout(relabel, 500);
})();
