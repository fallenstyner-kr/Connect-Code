// Connect Code 데스크톱 전용 덧씌움.
//
// 공용 채팅 화면(webview/ 의 원본 자산)은 고치지 않는다.
// 1) 데스크톱 창(1120×760)에 맞게 상단/하단 버튼 크기와 드롭다운 폭을 여유 있게 보정해
//    텍스트 잘림을 방지한다.
// 2) 설정 편집 · 설정 가져오기 · 서버 프로필 관리(선택/추가/수정/이름 변경/삭제) ·
//    스킬 관리(적용 토글/새 스킬/내용 수정·이름 변경/경로 수정) · Second Brain 모달을 제공한다.
(function () {
  "use strict";
  if (window.__connectDesktop) return;

  // 호스트가 16ms 동안 모은 스트림 조각(streamChunk · reasoningChunk)을 한 번의 스크립트 실행으로
  // 넘긴다 (plan/07 §3.1). 조각마다 지금의 `__onMessage`(오버레이가 감싼 것 포함)를 순서대로 부른다.
  window.__onMessageBatch = function (items) {
    if (!Array.isArray(items) || !window.__onMessage) return;
    for (var i = 0; i < items.length; i++) window.__onMessage(items[i]);
  };

  // 창으로 돌아오면 알린다 — 그사이 다른 창 · 명령줄이 이 대화를 바꿨으면 호스트가 다시 불러온다 (49차 BUG-110).
  window.addEventListener("focus", function () {
    var message = JSON.stringify({ type: "desktop:focused" });
    if (window.ipc && typeof window.ipc.postMessage === "function") window.ipc.postMessage(message);
  });

  // 원본 문구 중 데스크톱에 맞지 않는 것만 바꾼다 (engine 의 심이 읽는다).
  window.__connectI18nOverride = {
    en: {
      "settings.openVscode": "Edit settings",
      "settings.export": "Export settings (saved to a file)",
      "settings.import": "Import settings (from JSON file)"
    },
    ko: {
      "settings.openVscode": "설정 편집",
      "settings.export": "설정 내보내기 (파일로 저장)",
      "settings.import": "설정 가져오기 (JSON 파일)"
    }
  };

  var ko = String(window.__connectLocale || navigator.language || "").toLowerCase().indexOf("ko") === 0;
  function buildTextTable(isKo) {
    return isKo
      ? {
          title: "설정", workspace: "작업 폴더", recent: "최근 폴더", baseUrl: "서버 주소 (baseUrl)",
          engine: "엔진", model: "모델", mode: "실행 모드", permission: "권한",
          apiKey: "API 키", apiKeyHint: "바꿀 때만 입력합니다. 저장된 값은 화면에 표시하지 않습니다.",
          save: "저장", cancel: "취소", close: "닫기", saving: "저장하는 중…",
          saved: "저장했습니다.", rejected: "저장하지 못한 항목: ",
          restart: "작업 폴더를 변경하면 선택·저장 즉시 적용됩니다.",
          modeAuto: "RUN: 일반 파일 변경·명령·네트워크는 묻지 않고 진행(삭제 · 민감 파일 · 작업공간 밖 읽기/쓰기 · 위험 명령은 확인). AUTO ⚠: 이것들까지 포함해 모든 권한(화면 제어 포함)을 묻지 않고 진행합니다. 작업 폴더 밖의 변경은 되돌리기로 복구되지 않을 수 있습니다.",
          noHost: "호스트에 연결되어 있지 않습니다."
        }
      : {
          title: "Settings", workspace: "Workspace folder", recent: "Recent folders", baseUrl: "Server address (baseUrl)",
          engine: "Engine", model: "Model", mode: "Mode", permission: "Permission",
          apiKey: "API key", apiKeyHint: "Type only to change it. The stored value is never shown.",
          save: "Save", cancel: "Cancel", close: "Close", saving: "Saving…",
          saved: "Saved.", rejected: "Could not save: ",
          restart: "Workspace folder changes apply immediately when selected or saved.",
          modeAuto: "RUN runs normal edits/commands/network without asking (deletes, sensitive files, outside-workspace reads/writes and risky commands ask). AUTO ⚠ runs EVERY permission without asking, including those and screen control. Changes outside the work folder may not be recoverable with Undo.",
          noHost: "Not connected to the host."
        };
  }
  var TEXT = buildTextTable(ko);

  function applyDesktopLanguage(locale) {
    if (!locale) return;
    window.__connectLocale = locale;
    ko = String(locale).toLowerCase().indexOf("ko") === 0;
    TEXT = buildTextTable(ko);
    if (window.__connectDesktopInternal) {
      window.__connectDesktopInternal.ko = ko;
      window.__connectDesktopInternal.TEXT = TEXT;
    }
    if (explorerDom) {
      explorerDom.aside.setAttribute("aria-label", ko ? "작업 폴더 및 파일 탐색기" : "Workspace Explorer");
      if (explorerDom.collapseBtn) explorerDom.collapseBtn.title = ko ? "탐색기 접기/펼치기" : "Toggle Explorer";
      if (explorerDom.titleEl) explorerDom.titleEl.textContent = ko ? "작업 폴더 탐색기" : "Explorer";
      if (explorerDom.refreshBtn) explorerDom.refreshBtn.title = ko ? "파일 목록 새로고침" : "Refresh files";
      if (explorerDom.pickBtn) {
        explorerDom.pickBtn.title = ko ? "작업 폴더 지정 (폴더 찾아보기)" : "Select Workspace Folder";
        explorerDom.pickBtn.textContent = ko ? "📁 폴더 지정" : "📁 Select Folder";
      }
      if (explorerDom.wsPathEl) explorerDom.wsPathEl.title = ko ? "클릭하여 경로 직접 입력 또는 최근 폴더 선택" : "Click to type path or pick recent folder";
      if (explorerDom.wsCopyBtn) {
        explorerDom.wsCopyBtn.title = ko ? "작업 폴더 경로 복사" : "Copy Workspace Path";
        explorerDom.wsCopyBtn.setAttribute("aria-label", explorerDom.wsCopyBtn.title);
      }
      if (explorerDom.pathInput) explorerDom.pathInput.placeholder = ko ? "작업 폴더 경로 입력" : "Enter folder path";
      if (explorerDom.applyPathBtn) explorerDom.applyPathBtn.textContent = ko ? "적용" : "Apply";
      if (explorerDom.filterIn) explorerDom.filterIn.placeholder = ko ? "폴더 내 파일 검색…" : "Filter files in folder…";
      renderExplorerTree();
    }
  }

  var modal = null;
  var statusEl = null;

  function post(message) {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(message));
      return true;
    }
    if (window.chrome && window.chrome.webview) {
      window.chrome.webview.postMessage(message);
      return true;
    }
    return false;
  }

  // ── 네이티브 클립보드 복사 · Ctrl+C / navigator.clipboard 심 ──────────────────
  // WebView2 load_html(about:blank) 환경에서는 navigator.clipboard 가 차단되거나 undefined 이고,
  // 한글 IME 상태 등에서 Ctrl+C 복사가 누락될 수 있다. 데스크톱 호스트의 Win32 클립보드 IPC
  // (desktop:copyText) 로 즉시 기록해 경로 복사 · 코드 복사 · Ctrl+C 를 100% 보장한다.
  var copyToastEl = null;
  var copyToastTimer = null;

  function showCopyToast(msg) {
    if (!msg || !document.body) return;
    ensureStyle();
    if (!copyToastEl || !copyToastEl.isConnected) {
      copyToastEl = document.createElement("div");
      copyToastEl.id = "connectDesktopCopyToast";
      copyToastEl.className = "connect-dt-copy-toast";
      copyToastEl.setAttribute("role", "status");
      copyToastEl.setAttribute("aria-live", "polite");
      document.body.appendChild(copyToastEl);
    }
    copyToastEl.textContent = String(msg);
    copyToastEl.classList.add("is-show");
    if (copyToastTimer) clearTimeout(copyToastTimer);
    copyToastTimer = setTimeout(function () {
      if (copyToastEl) copyToastEl.classList.remove("is-show");
    }, 1600);
  }

  function copyText(text, toastMsg) {
    var s = String(text == null ? "" : text);
    var sent = post({ type: "desktop:copyText", text: s });
    if (!sent) {
      try {
        var ta = document.createElement("textarea");
        ta.value = s;
        ta.setAttribute("readonly", "");
        ta.style.position = "fixed";
        ta.style.left = "-9999px";
        ta.style.top = "0";
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        ta.remove();
      } catch (_e) {}
    }
    if (toastMsg) showCopyToast(toastMsg);
    return true;
  }

  function getSelectedTextForCopy() {
    var ae = document.activeElement;
    if (ae && (ae.tagName === "TEXTAREA" || ae.tagName === "INPUT")) {
      var t = String(ae.type || "text").toLowerCase();
      if (t !== "checkbox" && t !== "radio" && t !== "button" && t !== "submit" && t !== "file" && t !== "range" && t !== "color") {
        try {
          if (typeof ae.selectionStart === "number" && typeof ae.selectionEnd === "number" && ae.selectionEnd > ae.selectionStart) {
            return String(ae.value || "").slice(ae.selectionStart, ae.selectionEnd);
          }
        } catch (_e) {}
      }
    }
    try {
      var sel = typeof window.getSelection === "function" ? window.getSelection() : null;
      if (sel && !sel.isCollapsed) {
        var str = sel.toString();
        if (str) return str;
      }
    } catch (_e2) {}
    return "";
  }

  function installDesktopClipboardShim() {
    // 1) navigator.clipboard.writeText 를 네이티브 IPC 기반으로 보강 (코드 블록 Copy · 세션 ID 복사 포함)
    try {
      var writeFn = function (text) {
        copyText(text);
        return Promise.resolve();
      };
      var curClip = navigator.clipboard;
      if (curClip) {
        try {
          Object.defineProperty(curClip, "writeText", { configurable: true, writable: true, value: writeFn });
        } catch (_e1) {
          Object.defineProperty(navigator, "clipboard", {
            configurable: true,
            value: {
              writeText: writeFn,
              readText: typeof curClip.readText === "function" ? curClip.readText.bind(curClip) : function () { return Promise.resolve(""); }
            }
          });
        }
      } else {
        Object.defineProperty(navigator, "clipboard", {
          configurable: true,
          value: {
            writeText: writeFn,
            readText: function () { return Promise.resolve(""); }
          }
        });
      }
    } catch (_e2) {}

    // 2) 전역 Ctrl+C / Cmd+C 캡처 핸들러 (한글 IME 'ㅊ' · ev.code === 'KeyC' 포함)
    document.addEventListener("keydown", function (ev) {
      if (!(ev.ctrlKey || ev.metaKey) || ev.altKey || ev.shiftKey) return;
      var k = String(ev.key || "").toLowerCase();
      var isCopyKey = ev.code === "KeyC" || k === "c" || k === "ㅊ" || ev.keyCode === 67;
      if (!isCopyKey) return;

      var selected = getSelectedTextForCopy();
      if (selected) {
        ev.preventDefault();
        copyText(selected);
        return;
      }

      // 선택 텍스트가 없고 파일 탐색기 항목이 선택된 상태라면 해당 항목 경로를 복사한다.
      var target = ev.target;
      var inExplorer = target && typeof target.closest === "function" && target.closest(".connect-dt-explorer");
      var isInputTarget = target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA");
      if (inExplorer && !isInputTarget && explorerState && explorerState.selectedNode) {
        var p = explorerState.selectedNode.relPath || explorerState.selectedNode.path || explorerState.selectedNode.name || "";
        if (p) {
          ev.preventDefault();
          copyText(p, ko ? "상대 경로를 복사했습니다." : "Copied relative path.");
        }
      }
    }, true);

    // 3) 컨텍스트 메뉴 '복사' 및 잘라내기(Ctrl+X)도 네이티브 클립보드에 동기화
    document.addEventListener("copy", function () {
      var selected = getSelectedTextForCopy();
      if (selected) copyText(selected);
    }, true);

    document.addEventListener("cut", function () {
      var selected = getSelectedTextForCopy();
      if (selected) copyText(selected);
    }, true);
  }

  installDesktopClipboardShim();

  function el(tag, attrs, text) {
    var node = document.createElement(tag);
    if (attrs) for (var k in attrs) node.setAttribute(k, attrs[k]);
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function field(id, label, control, hint) {
    var row = el("div", { class: "connect-desktop-field" });
    var lab = el("label", { for: id }, label);
    control.id = id;
    row.appendChild(lab);
    row.appendChild(control);
    if (hint) row.appendChild(el("div", { class: "connect-desktop-hint" }, hint));
    return row;
  }

  // 모달 내부 전용 select — main.css 의 .mode-select(max-width: 82px) 를 상속받지 않는다.
  function select(values, current) {
    var s = el("select", { class: "connect-desktop-select" });
    (values || []).forEach(function (v) {
      var o = el("option", { value: v }, v);
      if (v === current) o.selected = true;
      s.appendChild(o);
    });
    if (current && (values || []).indexOf(current) < 0) {
      var extra = el("option", { value: current }, current);
      extra.selected = true;
      s.appendChild(extra);
    }
    return s;
  }

  function textInput(value, type) {
    var i = el("input", {
      type: type || "text",
      class: "connect-desktop-input",
      autocomplete: "off",
      spellcheck: "false"
    });
    i.value = value || "";
    return i;
  }

  // ── 편집 칸 글 바꾸기 ──
  function newlines(text) {
    var n = 0;
    for (var i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) n++;
    return n;
  }

  // value 를 통째로 넣으면 Ctrl+Z 기록이 사라진다 — 사람이 입력한 것처럼 넣는다. 다만 insertText 는
  // 넣는 줄마다 화면을 다시 짜서 큰 파일에서는 수십 초가 걸린다. 그때는 따로 기억한다(아래).
  function replaceRange(area, start, end, text) {
    if (start === end && !text) return;
    area.focus({ preventScroll: true });
    area.setSelectionRange(start, end);
    // 되돌리기를 직접 기억하는 칸(ownUndo)은 그 기록에 한 걸음으로 남긴다.
    if (area.__connectUndo) {
      area.__connectPut(start, end, text);
      return;
    }
    // 초점이 못 왔으면 execCommand 는 다른 칸에 넣는다.
    if (newlines(text) * newlines(area.value) <= 100000 && document.activeElement === area &&
        document.execCommand(text ? "insertText" : "delete", false, text)) return;
    var history = area.__connectHistory || (area.__connectHistory = { undo: [], redo: [] });
    var before = area.value;
    area.setRangeText(text, start, end, "end");
    history.undo.push({ before: before, after: area.value, start: start, end: end });
    if (history.undo.length > 10) history.undo.shift();
    history.redo.length = 0;
    if (!area.__connectHistoryKey) {
      area.__connectHistoryKey = true;
      area.addEventListener("keydown", undoBigEdit);
    }
    area.dispatchEvent(new Event("input", { bubbles: true }));
  }

  // 따로 기억한 큰 바꾸기의 Ctrl+Z / Ctrl+Y. 글이 그때 그대로일 때만 — 그 뒤에 친 것은 브라우저가 먼저 되돌린다.
  function undoBigEdit(ev) {
    var area = ev.currentTarget, history = area.__connectHistory;
    if (!history || area.readOnly || !(ev.ctrlKey || ev.metaKey) || ev.altKey) return;
    var z = ev.code === "KeyZ", back = z && !ev.shiftKey, again = ev.code === "KeyY" || (z && ev.shiftKey);
    var from = back ? history.undo : again ? history.redo : [];
    var step = from[from.length - 1];
    if (!step || area.value !== (back ? step.after : step.before)) return;
    ev.preventDefault();
    (back ? history.redo : history.undo).push(from.pop());
    var top = area.scrollTop;
    area.value = back ? step.before : step.after;
    area.setSelectionRange(step.start, back ? step.end : step.start);
    area.scrollTop = top;
    area.dispatchEvent(new Event("input", { bubbles: true }));
  }

  // 값을 바꾸고 input 알림을 낸다. 초점이 있는 칸은 친 것처럼 넣는다 — setRangeText 는 화면 전체를 다시 짜
  // 10만 줄에서 1초가 넘는다. execCommand 는 넣는 줄마다 다시 짜므로 줄이 많으면 한 번에 넣는다.
  function putText(area, start, end, text) {
    var before = area.value, next = before.slice(0, start) + text + before.slice(end);
    if (document.activeElement === area && newlines(text) <= 5) {
      area.setSelectionRange(start, end);
      if (document.execCommand(text ? "insertText" : "delete", false, text) && area.value === next) return;
    }
    // execCommand 는 선택을 글자 묶음(이모지·결합 문자) 단위로 늘릴 수 있다 — 결과가 다르면 값을 그대로 넣는다.
    if (area.value === before) area.setRangeText(text, start, end, "end");
    else area.value = next;
    area.dispatchEvent(new Event("input", { bubbles: true }));
  }

  // 편집 칸의 되돌리기는 칸마다 직접 기억한다. 브라우저의 기록은 화면 전체가 하나를 함께 써서, 탭을 옮겨
  // Ctrl+Z 를 누르면 다른 파일의 글이 들어가거나 보던 파일의 기록이 사라졌다. area.value 를 넣은 뒤에 부른다.
  function ownUndo(area) {
    var past = [], ahead = [], last = area.value;
    var busy = false, drag = null;

    function record(ev) {
      var kind = (ev && ev.inputType) || "";
      // beforeinput 없이 브라우저 기록이 이 칸을 바꾼 것 — 그대로 두고 그 앞의 것을 마저 되돌린다.
      if (kind === "historyUndo" || kind === "historyRedo") {
        ev.stopImmediatePropagation();
        area.value = last;
        skipNative(area, kind === "historyRedo");
        return;
      }
      // 조합 중인 글(한글)은 적지 않는다 — 조합이 끝날 때 앞뒤를 한 번 비교한다.
      if (busy || (ev && ev.isComposing)) return;
      // 칸 안에서 끌어 옮기면 지우기와 넣기가 따로 온다 — 한 걸음으로 합친다.
      if (kind === "deleteByDrag" || kind === "insertFromDrop") {
        if (drag) {
          if (past[past.length - 1] !== drag.top) past.pop();
          last = drag.last;
        } else {
          drag = { last: last, top: past[past.length - 1] };
          setTimeout(function () { drag = null; }, 0);
        }
      }
      var now = area.value;
      if (now === last) return;
      var max = Math.min(last.length, now.length), head = 0, tail = 0;
      while (head < max && last.charCodeAt(head) === now.charCodeAt(head)) head++;
      while (tail < max - head && last.charCodeAt(last.length - 1 - tail) === now.charCodeAt(now.length - 1 - tail)) tail++;
      // 이모지 같은 두 칸 글자는 반으로 자르지 않는다.
      if (head && (last.charCodeAt(head - 1) & 0xfc00) === 0xd800) head--;
      if (tail && (last.charCodeAt(last.length - tail) & 0xfc00) === 0xdc00) tail--;
      var step = {
        at: head, cut: last.slice(head, last.length - tail), put: now.slice(head, now.length - tail), time: Date.now(),
        typed: /^(insertText|insertCompositionText|deleteContentBackward|deleteContentForward)$/.test(kind)
      };
      // 같은 글자가 이어진 곳에 넣거나 지우면 앞뒤 비교만으로는 자리가 밀린다 — 커서가 자리를 알려 준다.
      var caret = area.selectionEnd;
      if (!step.cut && caret >= step.put.length && caret - step.put.length !== step.at &&
          now.slice(0, caret - step.put.length) + now.slice(caret) === last) {
        step.at = caret - step.put.length;
        step.put = now.slice(step.at, caret);
      } else if (!step.put && caret !== step.at && last.slice(0, caret) + last.slice(caret + step.cut.length) === now) {
        step.at = caret;
        step.cut = last.slice(caret, caret + step.cut.length);
      }
      last = now;
      ahead.length = 0;
      // 이어 친 글(한글 조합 포함)과 이어 지운 글은 한 번에 되돌린다.
      var prev = past[past.length - 1];
      if (prev && prev.typed && step.typed && step.time - prev.time < 1000) {
        var inside = step.at - prev.at;
        if (step.put && inside >= 0 && inside + step.cut.length <= prev.put.length &&
            !(/^\s/.test(step.put) && /\S$/.test(prev.put))) {
          prev.put = prev.put.slice(0, inside) + step.put + prev.put.slice(inside + step.cut.length);
          prev.time = step.time;
          return;
        }
        if (!step.put && !prev.put && (step.at + step.cut.length === prev.at || step.at === prev.at)) {
          prev.cut = step.at === prev.at ? prev.cut + step.cut : step.cut + prev.cut;
          prev.at = step.at;
          prev.time = step.time;
          return;
        }
      }
      past.push(step);
      var size = past.reduce(function (sum, s) { return sum + s.cut.length + s.put.length; }, 0);
      while (past.length > 1 && (past.length > 500 || size > 8e6)) {
        var old = past.shift();
        size -= old.cut.length + old.put.length;
      }
    }

    // 되돌리기·Tab·바꾸기가 넣는 글은 그 input 알림을 적지 않는다.
    function put(start, end, text) {
      busy = true;
      try { putText(area, start, end, text); } finally { busy = false; }
    }

    function move(back) {
      record({ inputType: "insertCompositionText" }); // 조합 중이라 아직 안 적은 글
      var from = back ? past : ahead;
      if (area.readOnly || !from.length) return;
      var step = from.pop();
      var gone = back ? step.put : step.cut, come = back ? step.cut : step.put;
      var top = area.scrollTop;
      put(step.at, step.at + gone.length, come);
      area.scrollTop = top;
      area.setSelectionRange(back ? step.at : step.at + come.length, step.at + come.length);
      step.typed = false; // 되살린 것에는 이어 붙이지 않는다
      (back ? ahead : past).push(step);
      last = area.value;
      // 바뀐 곳이 화면 밖이면 가운데로 온다.
      var height = parseFloat(getComputedStyle(area).lineHeight) || 18.75;
      var y = newlines(last.slice(0, step.at)) * height;
      if (y < area.scrollTop || y > area.scrollTop + area.clientHeight - 2 * height) {
        area.scrollTop = Math.max(0, y - area.clientHeight / 2);
      }
    }

    area.addEventListener("input", record, true);
    area.addEventListener("compositionend", function () { record({ inputType: "insertCompositionText" }); });
    area.addEventListener("keydown", function (ev) {
      if (!(ev.ctrlKey || ev.metaKey) || ev.altKey || ev.isComposing) return;
      var back = ev.code === "KeyZ" && !ev.shiftKey;
      if (!back && !(ev.code === "KeyY" || (ev.code === "KeyZ" && ev.shiftKey))) return;
      ev.preventDefault();
      move(back);
    });
    area.__connectUndo = move;
    area.__connectPut = function (start, end, text) {
      record(); // 아직 안 적은 글을 먼저
      put(start, end, text);
      record(); // 한 걸음 (이어 친 글에 붙지 않는다)
    };
  }

  // 편집 칸의 브라우저 기록은 버린다 — 브라우저는 화면에서 뺀 칸의 기록을 지운다. 글과 커서는 그대로 남는다.
  function skipNative(area, redo) {
    setTimeout(function () {
      var top = area.scrollTop, left = area.scrollLeft, hold = document.createTextNode("");
      area.replaceWith(hold);
      hold.replaceWith(area);
      area.scrollTop = top;
      area.scrollLeft = left;
      document.execCommand(redo ? "redo" : "undo");
    }, 0);
  }

  // 실행 취소 명령(오른쪽 클릭 메뉴 등)은 브라우저 기록 맨 위의 칸으로 간다 — 그대로 두면 편집 칸의 메뉴가
  // 입력창의 글을 지우고, 입력창의 Ctrl+Z 가 파일을 바꾼다.
  document.addEventListener("beforeinput", function (ev) {
    if (ev.inputType !== "historyUndo" && ev.inputType !== "historyRedo") return;
    var here = document.activeElement, redo = ev.inputType === "historyRedo";
    if (here && here.__connectUndo) {
      ev.preventDefault();
      setTimeout(function () { here.__connectUndo(!redo); }, 0);
    } else if (ev.target.__connectUndo) {
      ev.preventDefault();
      skipNative(ev.target, redo);
    }
  }, true);

  // 달라진 가운데만 넣는다 — 큰 파일에서도 빠르고 Ctrl+Z 한 번으로 돌아온다.
  function replaceText(area, next) {
    var cur = area.value;
    var max = Math.min(cur.length, next.length), head = 0, tail = 0;
    while (head < max && cur.charCodeAt(head) === next.charCodeAt(head)) head++;
    while (tail < max - head && cur.charCodeAt(cur.length - 1 - tail) === next.charCodeAt(next.length - 1 - tail)) tail++;
    // 이모지 같은 두 칸 글자는 반으로 자르지 않는다.
    if (head && (cur.charCodeAt(head - 1) & 0xfc00) === 0xd800) head--;
    if (tail && (cur.charCodeAt(cur.length - tail) & 0xfc00) === 0xdc00) tail--;
    var top = area.scrollTop, left = area.scrollLeft;
    replaceRange(area, head, cur.length - tail, next.slice(head, next.length - tail));
    area.scrollTop = top;
    area.scrollLeft = left;
  }

  // 들여쓰기 한 칸은 그 파일이 쓰는 것을 따른다.
  function indentUnit(text, name) {
    if (/(^|[\\/])(GNUmakefile|[Mm]akefile)$|\.(mk|go)$/.test(String(name || ""))) return "\t";
    var lines = text.split("\n", 3000);
    var tabbed = 0, spaced = 0, steps = {}, prev = 0, best = 2, seen = 0;
    for (var i = 0; i < lines.length; i++) {
      var lead = /^[ \t]*/.exec(lines[i])[0];
      if (lead.length === lines[i].length) continue;
      if (lead.charAt(0) === "\t") { tabbed++; continue; }
      if (lead) spaced++;
      var step = lead.length - prev;
      prev = lead.length;
      if (step >= 2 && step <= 8) steps[step] = (steps[step] || 0) + 1;
    }
    if (tabbed > spaced) return "\t";
    for (var width in steps) if (steps[width] > seen) { seen = steps[width]; best = Number(width); }
    return new Array(best + 1).join(" ");
  }

  // Tab / Shift+Tab: 선택이 있으면 그 줄들을 들이거나 내어 쓰고, 없으면 커서에 한 칸을 넣는다 (49차 BUG-016).
  function editorTab(area, name, outdent) {
    var val = area.value, start = area.selectionStart, end = area.selectionEnd;
    var unit = indentUnit(val, name);
    if (start === end && !outdent) { replaceRange(area, start, end, unit); return; }
    var from = start ? val.lastIndexOf("\n", start - 1) + 1 : 0;
    // 다음 줄의 맨 앞까지만 고른 선택은 그 줄을 건드리지 않는다.
    var to = val.indexOf("\n", end > start && val.charAt(end - 1) === "\n" ? end - 1 : end);
    if (to < 0) to = val.length;
    var lines = val.slice(from, to).split("\n");
    var strip = new RegExp("^(\\t| {1," + (unit === "\t" ? 4 : unit.length) + "})");
    var changed = lines.map(function (line) {
      if (outdent) return line.replace(strip, "");
      return line ? unit + line : line;
    });
    var next = changed.join("\n");
    if (next === val.slice(from, to)) return;
    var first = changed[0].length - lines[0].length;
    var newStart = start === from && end > start ? from : Math.max(from, start + first);
    var newEnd = start === end ? newStart : Math.max(newStart, end + next.length - (to - from));
    var top = area.scrollTop;
    replaceRange(area, from, to, next);
    area.setSelectionRange(newStart, newEnd);
    area.scrollTop = top;
  }

  // ── 대화 상자 초점 (49차 BUG-024) ──
  // 열리면 초점이 안으로 가고, Tab 은 안에서 돌고, 닫히면 연 곳으로 돌아간다. 창마다 넣지 않고
  // body 를 지켜본다 — 공용 main.js 의 대화 · 설정 창과 "더보기" 메뉴도 여기서 처리한다.
  function installDialogFocus() {
    var FOCUSABLE = "a[href], button:not([disabled]), input:not([disabled]):not([type=hidden]), select:not([disabled])," +
      " textarea:not([disabled]), summary, [tabindex]:not([tabindex='-1'])";
    var DIALOG = '[role="dialog"][aria-modal="true"]';
    var open = []; // 열린 순서: { node, title, opener, at }
    var lastOutside = null;
    var toggled = new MutationObserver(sync);

    function isToggled(node) {
      return node.id === "connectEnhMoreMenu" || node.classList.contains("cc-am-backdrop");
    }
    function isOpen(node) {
      if (isToggled(node)) return node.classList.contains("is-open");
      return node.matches(DIALOG) || Boolean(node.querySelector(":scope > " + DIALOG));
    }
    function titleOf(node) {
      var title = node.querySelector(".session-modal-title");
      return (title && title.textContent) || node.id || node.className;
    }
    function items(node) {
      return Array.prototype.filter.call(node.querySelectorAll(FOCUSABLE), function (e) {
        return e.getClientRects().length > 0 && getComputedStyle(e).visibility !== "hidden";
      });
    }
    function focus(node) {
      try { node.focus({ preventScroll: true }); } catch (_) { /* 초점을 못 옮겨도 창은 그대로다 */ }
    }
    // 창을 연 코드가 칸을 골라 두었으면 그대로 둔다.
    function enter(entry) {
      if (entry.node.contains(document.activeElement)) return;
      var list = items(entry.node);
      var target = list[entry.at] || list.filter(function (e) {
        return e.matches("textarea, select, input:not([type=checkbox]):not([type=radio]):not([type=button])") && !e.readOnly;
      })[0] || list[0];
      if (!target) { entry.node.tabIndex = -1; target = entry.node; }
      focus(target);
    }
    function sync() {
      var now = Array.prototype.filter.call(document.body.children, function (n) {
        if (isToggled(n) && !n.__connectWatched) {
          n.__connectWatched = true;
          toggled.observe(n, { attributes: true, attributeFilter: ["class"] });
        }
        return isOpen(n);
      });
      var gone = open.filter(function (e) { return now.indexOf(e.node) < 0; });
      open = open.filter(function (e) { return now.indexOf(e.node) >= 0; });
      var added = now.filter(function (n) { return !open.some(function (e) { return e.node === n; }); });
      added.forEach(function (node) {
        var title = titleOf(node);
        var same = gone.filter(function (e) { return e.title === title; })[0]; // 같은 창을 다시 그린 것
        var from = same || gone[0];
        var entry = { node: node, title: title, opener: from ? from.opener : lastOutside, at: same ? same.at : -1 };
        open.push(entry);
        enter(entry);
      });
      if (!gone.length || added.length) return;
      var closed = gone[gone.length - 1];
      // 다른 관찰자(실행 이력의 입력 잠금)가 먼저 풀도록 한 박자 늦게 돌려준다.
      setTimeout(function () {
        var now = document.activeElement;
        if (now && now !== document.body && now.isConnected && !closed.node.contains(now)) return;
        if (open.length) { enter(open[open.length - 1]); return; }
        var back = closed.opener;
        if (!back || !back.isConnected || !back.getClientRects().length) back = document.getElementById("input");
        if (back) focus(back);
      }, 0);
    }

    document.addEventListener("focusin", function (ev) {
      var top = open[open.length - 1];
      if (top && top.node.contains(ev.target)) top.at = items(top.node).indexOf(ev.target);
      else if (ev.target.closest && !ev.target.closest(DIALOG + ", .cc-am-backdrop, #connectEnhMoreMenu, .session-modal-backdrop")) {
        lastOutside = ev.target;
      }
    }, true);
    document.addEventListener("keydown", function (ev) {
      if (ev.key !== "Tab" || ev.ctrlKey || ev.altKey || ev.metaKey || !open.length) return;
      var node = open[open.length - 1].node;
      var list = items(node);
      var i = list.indexOf(document.activeElement);
      var next = null;
      if (i < 0) {
        if (node.contains(document.activeElement) && document.activeElement !== node) return;
        next = list[ev.shiftKey ? list.length - 1 : 0];
      } else if (ev.shiftKey && i === 0) next = list[list.length - 1];
      else if (!ev.shiftKey && i === list.length - 1) next = list[0];
      if (!next && list.length) return;
      ev.preventDefault();
      if (next) focus(next);
    }, true);

    new MutationObserver(sync).observe(document.body, { childList: true });
    sync();
  }

  // 데스크톱 창 전용 레이아웃·버튼 크기·모달 CSS (페이지 로드 즉시 주입).
  function ensureStyle() {
    if (document.getElementById("connectDesktopStyle")) return;
    if (!document.head) return;
    var style = el("style", { id: "connectDesktopStyle" });
    style.textContent =
      /* ── 데스크톱 상단/하단 버튼 크기 및 텍스트 잘림 방지 ── */
      ".topbar{min-height:52px!important;padding:8px 14px!important;gap:10px!important;flex-wrap:wrap!important}" +
      ".toolbar{gap:8px!important;flex-wrap:wrap!important;align-items:center!important}" +
      ".toolbar .mode-select{min-width:112px!important;max-width:165px!important;height:34px!important;padding:0 10px!important;font-size:12.5px!important}" +
      ".toolbar .model-select{min-width:160px!important;max-width:260px!important;height:34px!important;padding:0 10px!important;font-size:12.5px!important}" +
      /* 모델 선택 오른쪽 버튼(#engineButton)을 포함한 모든 아이콘 버튼을 동일한 36x36 정사각형 크기로 통일 */
      ".toolbar .profile-button,.icon-button,.send-button{width:36px!important;min-width:36px!important;max-width:36px!important;height:36px!important;flex:0 0 36px!important;padding:0!important;font-size:15px!important;white-space:nowrap!important}" +
      ".composer-footer{flex-wrap:wrap!important;gap:8px!important;padding-top:4px!important}" +
      ".composer-actions{flex-wrap:wrap!important;gap:6px!important}" +
      ".think-mode-label{color:var(--reasoning-summary-fg,var(--text))!important;font-weight:600!important}" +
      ".think-mode-select{min-width:84px!important;height:30px!important;padding:2px 24px 2px 10px!important;font-size:12px!important;color:var(--text)!important;background-color:var(--panel-2)!important}" +
      ".think-mode-select option{color:var(--text)!important;background:var(--panel-2)!important}" +
      ".reasoning-block{color:var(--reasoning-fg,var(--text))!important;background:var(--reasoning-bg,rgba(255,255,255,.03))!important;border:1px solid var(--reasoning-border,var(--line))!important;border-left:3px solid var(--accent)!important;border-radius:6px!important;padding:6px 10px!important}" +
      ".reasoning-block>summary{color:var(--reasoning-summary-fg,var(--text))!important;font-weight:600!important}" +
      ".reasoning-body{color:var(--reasoning-fg,var(--text))!important}" +
      ".welcome-example{padding:10px 14px!important;line-height:1.4!important;white-space:normal!important;text-align:left!important}" +
      /* ── 데스크톱 모달 여유 레이아웃 + VS Code 스타일 전체 설정 창 ── */
      ".session-modal.connect-desktop-modal{max-width:760px!important;width:min(95vw,760px)!important;max-height:88vh!important;padding:18px 20px!important}" +
      ".session-modal.connect-vsc-modal{max-width:980px!important;width:min(96vw,980px)!important;height:min(90vh,760px)!important;max-height:90vh!important;padding:0!important;gap:0!important;overflow:hidden!important;display:flex!important;flex-direction:column!important}" +
      ".connect-vsc-head{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:12px 16px;border-bottom:1px solid var(--line);background:var(--panel-2);flex:0 0 auto}" +
      ".connect-vsc-head-actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap}" +
      ".connect-vsc-searchbar{display:flex;align-items:center;gap:8px;padding:10px 16px;border-bottom:1px solid var(--line);background:var(--panel);flex:0 0 auto}" +
      ".connect-vsc-searchbar .connect-desktop-input{flex:1 1 auto;min-width:0;min-height:34px}" +
      ".connect-vsc-count{font-size:12px;color:var(--muted);white-space:nowrap;flex:0 0 auto}" +
      ".connect-vsc-body{display:flex;flex:1 1 auto;min-height:0;overflow:hidden}" +
      ".connect-vsc-sidebar{width:215px;flex:0 0 215px;border-right:1px solid var(--line);overflow-y:auto;padding:10px 8px;display:flex;flex-direction:column;gap:2px;background:var(--surface-sunken,#0d1015)}" +
      "@media (max-width:680px){.connect-vsc-body{flex-direction:column}.connect-vsc-sidebar{width:100%;flex:0 0 auto;max-height:140px;border-right:none;border-bottom:1px solid var(--line);flex-direction:row;flex-wrap:wrap}}" +
      ".connect-vsc-nav{display:flex;align-items:center;justify-content:space-between;gap:6px;width:100%;padding:7px 10px;border:none;border-radius:6px;background:transparent;color:var(--text);font:inherit;font-size:12.5px;text-align:left;cursor:pointer;white-space:nowrap}" +
      ".connect-vsc-nav:hover{background:var(--surface-hover)}" +
      ".connect-vsc-nav.is-active{background:rgba(40,182,166,.16);color:var(--accent-fg,#28b6a6);font-weight:700}" +
      ".connect-vsc-nav-cnt{font-size:11px;opacity:.65}" +
      ".connect-vsc-content{flex:1 1 auto;min-width:0;overflow-y:auto;padding:14px 20px;display:flex;flex-direction:column;gap:12px}" +
      ".connect-vsc-group-title{font-size:14px;font-weight:700;color:var(--accent-fg,#28b6a6);padding:8px 0 4px;border-bottom:1px solid var(--line);margin-top:4px}" +
      ".connect-vsc-item{display:flex;flex-direction:column;gap:6px;padding:10px 12px 10px 14px;border-radius:6px;border:1px solid transparent;border-left:3px solid transparent;background:rgba(128,128,128,.04)}" +
      ".connect-vsc-item:hover{background:rgba(128,128,128,.08);border-color:rgba(128,128,128,.2);border-left-color:transparent}" +
      ".connect-vsc-item.is-modified{border-left-color:var(--accent,#28b6a6)!important;background:rgba(40,182,166,.06)}" +
      ".connect-vsc-item-head{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap}" +
      ".connect-vsc-item-title{font-size:13px;font-weight:600;color:var(--text);display:flex;align-items:center;gap:8px;flex-wrap:wrap}" +
      ".connect-vsc-key{font-family:ui-monospace,Consolas,monospace;font-size:11px;padding:1px 6px;border-radius:4px;background:rgba(128,128,128,.18);color:var(--muted)}" +
      ".connect-vsc-desc{font-size:12px;color:var(--muted);line-height:1.45}" +
      ".connect-vsc-reset{font:inherit;font-size:11px;padding:2px 7px;border-radius:4px;border:1px solid var(--line);background:transparent;color:var(--muted);cursor:pointer;white-space:nowrap}" +
      ".connect-vsc-reset:hover{border-color:var(--accent);color:var(--text)}" +
      ".connect-vsc-control{max-width:460px;width:100%}" +
      ".connect-vsc-control.is-wide{max-width:100%}" +
      ".connect-vsc-json-wrap{display:none;flex:1 1 auto;min-height:0;flex-direction:column;gap:10px;padding:14px 18px}" +
      ".connect-vsc-json-wrap.is-active{display:flex}" +
      ".connect-vsc-json-area{flex:1 1 auto;min-height:0;max-height:none;width:100%;resize:none;font-family:ui-monospace,Consolas,monospace;font-size:12.5px;line-height:1.5;padding:12px;border-radius:6px;border:1px solid var(--line);background:var(--surface-sunken,#0d1015);color:var(--text)}" +
      ".connect-vsc-footer{display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:10px;padding:10px 16px;border-top:1px solid var(--line);background:var(--panel-2);flex:0 0 auto}" +
      ".connect-desktop-form{display:flex;flex-direction:column;gap:12px;padding:4px 2px 2px;max-height:74vh;overflow-y:auto;overflow-x:hidden;scroll-padding-bottom:96px}" +
      ".connect-desktop-field{display:flex;flex-direction:column;gap:5px;min-width:0}" +
      ".connect-desktop-field label{font-size:12.5px;font-weight:500;opacity:.88}" +
      ".connect-desktop-input,.connect-desktop-select{width:100%;min-height:36px;box-sizing:border-box;padding:7px 10px;border-radius:6px;" +
      "border:1px solid var(--line,rgba(128,128,128,.45));background:var(--panel-2,rgba(128,128,128,.12));" +
      "color:var(--text,inherit);font:inherit;font-size:13px;line-height:1.4}" +
      "textarea.connect-desktop-input{min-height:92px;max-height:none;resize:vertical;font-family:ui-monospace,Consolas,monospace;font-size:12.5px}" +
      ".connect-desktop-hint{font-size:11.5px;opacity:.72;line-height:1.4;word-break:break-word}" +
      ".connect-desktop-recent{display:flex;flex-wrap:wrap;gap:6px}" +
      ".connect-desktop-recent button{font:inherit;font-size:12px;padding:4px 10px;border-radius:10px;cursor:pointer;" +
      "border:1px solid var(--line,rgba(128,128,128,.4));background:transparent;color:inherit;max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".connect-desktop-actions{display:flex;justify-content:flex-end;align-items:center;flex-wrap:wrap;gap:8px;margin-top:4px}" +
      ".connect-desktop-sticky-foot{position:sticky;bottom:-2px;z-index:2;background:var(--panel);padding:6px 0 4px}" +
      ".connect-desktop-btn,.connect-desktop-actions button{font:inherit;font-size:12.5px;font-weight:500;min-height:34px;padding:6px 14px;" +
      "border-radius:6px;cursor:pointer;border:1px solid var(--line,rgba(128,128,128,.45));background:var(--panel-2,transparent);" +
      "color:var(--text,inherit);white-space:nowrap;flex:0 0 auto;display:inline-flex;align-items:center;justify-content:center;gap:5px}" +
      ".connect-desktop-btn:hover,.connect-desktop-actions button:hover{border-color:var(--accent,#28b6a6);background:var(--surface-hover,rgba(128,128,128,.18))}" +
      ".connect-desktop-btn.primary,.connect-desktop-actions .primary{background:var(--accent,#28b6a6);color:#071817;font-weight:700;border-color:transparent}" +
      /* 올려놓아도 주 단추의 바탕은 그대로 — 위의 `button:hover` 가 더 구체적이라 어두운 바탕에 어두운 글이 됐다 (49차 BUG-107). */
      ".connect-desktop-btn.primary:hover,.connect-desktop-actions .primary:hover{background:var(--accent,#28b6a6);filter:brightness(1.08)}" +
      ".connect-desktop-btn:disabled,.connect-desktop-actions button:disabled{opacity:.45;cursor:not-allowed;filter:none}" +
      ".connect-desktop-btn.danger,.connect-desktop-actions .danger{border-color:var(--danger,#ff5c6c);color:var(--danger-fg,#ff5c6c)}" +
      ".connect-desktop-banner{flex:0 0 auto;display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:8px;padding:10px 12px;border-radius:8px;" +
      "background:rgba(40,182,166,.12);border:1px solid var(--accent,#28b6a6)}" +
      ".connect-desktop-card{flex:0 0 auto;display:flex;flex-direction:column;gap:8px;padding:10px 12px;border-radius:8px;" +
      "border:1px solid var(--line,rgba(128,128,128,.35));background:var(--surface-card,rgba(128,128,128,.06))}" +
      ".connect-desktop-card.is-active{border-color:var(--accent,#28b6a6);background:rgba(40,182,166,.08)}" +
      ".connect-desktop-card.is-disabled{opacity:.68}" +
      ".connect-desktop-card-top{display:flex;align-items:flex-start;justify-content:space-between;gap:10px;flex-wrap:wrap}" +
      ".connect-desktop-card-info{flex:1 1 240px;min-width:0;display:flex;flex-direction:column;gap:3px}" +
      ".connect-desktop-card-btns{display:flex;align-items:center;flex-wrap:wrap;gap:6px;flex:0 0 auto}" +
      ".connect-desktop-badge{display:inline-flex;align-items:center;padding:2px 8px;border-radius:999px;font-size:11px;font-weight:700;white-space:nowrap;" +
      "background:var(--accent,#28b6a6);color:#071817}" +
      ".connect-desktop-badge.is-muted{background:rgba(128,128,128,.25);color:var(--muted,#9ba8b5)}" +
      /* 글 대비 4.5:1 이상 (49차 BUG-107). 공용 `.session-new-button` 의 흰 글은 2.5:1 이었다. */
      ".session-new-button{color:#071817}" +
      "body:not(.vscode-light) .connect-desktop-btn.danger:hover,body:not(.vscode-light) .connect-desktop-actions .danger:hover{color:#ff7d89}" +
      "body.vscode-light .connect-desktop-btn.danger,body.vscode-light .connect-desktop-actions .danger{color:#a50011}" +
      "body.vscode-light .connect-desktop-badge.is-muted{color:#444444}" +
      "body.vscode-light .connect-vsc-nav.is-active{color:#0f5e56}" +
      "body.vscode-light{--connect-warn:#7c4f00;--connect-err:#a50011}" +
      ".connect-desktop-row-inline{display:flex;align-items:center;gap:8px;width:100%}" +
      ".connect-desktop-row-inline .connect-desktop-input{flex:1 1 auto;min-width:0}" +
      ".connect-desktop-section{border-top:1px solid var(--line,rgba(128,128,128,.3));padding-top:12px;margin-top:2px;display:flex;flex-direction:column;gap:10px}" +
      ".connect-desktop-section-head{display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:8px;font-size:13px;font-weight:700}" +
      ".connect-desktop-grid-2{display:grid;grid-template-columns:1fr 1fr;gap:10px}" +
      "@media (max-width:560px){.connect-desktop-grid-2{grid-template-columns:1fr}}" +
      ".connect-desktop-check{display:inline-flex;align-items:center;gap:6px;cursor:pointer;font-size:12.5px;user-select:none}" +
      ".connect-desktop-check input[type='checkbox']{width:16px;height:16px;accent-color:var(--accent,#28b6a6);cursor:pointer;flex:0 0 auto}" +
      ".connect-desktop-status{min-height:18px;font-size:12.5px;line-height:1.4}" +
      ".connect-desktop-status.is-error{color:var(--danger-fg,#f48771)}" +
      /* ── 데스크톱 좌측 작업 폴더 & 파일 탐색기 사이드바 ── */
      /* 기준 높이는 0 이어야 한다 — auto 면 입력칸이 한 줄 바뀔 때마다 대화 전체를 다시 배치한다
         (100KB 대화에서 한 번에 1.3초, 짧은 턴이 16초). */
      ".connect-dt-split{flex:1 1 0;min-height:0;display:flex;flex-direction:row;overflow:hidden}" +
      ".connect-dt-split>.main{flex:1 1 auto;min-width:0}" +
      ".connect-dt-explorer{width:268px;flex:0 0 268px;display:flex;flex-direction:column;border-right:1px solid var(--line);background:var(--surface-sunken,#0d1015);min-height:0;user-select:none}" +
      ".connect-dt-explorer.is-collapsed{width:38px!important;flex:0 0 38px!important}" +
      ".connect-dt-explorer.is-collapsed .connect-dt-exp-body,.connect-dt-explorer.is-collapsed .connect-dt-exp-title,.connect-dt-explorer.is-collapsed .connect-dt-exp-actions{display:none!important}" +
      ".connect-dt-explorer.is-collapsed .connect-dt-exp-head{justify-content:center;padding:8px 4px}" +
      ".connect-dt-exp-head{display:flex;align-items:center;justify-content:space-between;gap:6px;padding:8px 10px;border-bottom:1px solid var(--line);background:var(--panel-2);flex:0 0 auto}" +
      ".connect-dt-exp-title{font-size:11.5px;font-weight:700;letter-spacing:.03em;color:var(--muted);text-transform:uppercase;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".connect-dt-exp-actions{display:flex;align-items:center;gap:4px;flex:0 0 auto}" +
      ".connect-dt-exp-iconbtn{width:26px;height:26px;padding:0;border:1px solid var(--line);border-radius:5px;background:var(--panel);color:var(--text);cursor:pointer;display:inline-flex;align-items:center;justify-content:center;font-size:13px}" +
      ".connect-dt-exp-iconbtn:hover{border-color:var(--accent);background:var(--surface-hover)}" +
      ".connect-dt-exp-body{flex:1 1 auto;min-height:0;display:flex;flex-direction:column;overflow:hidden}" +
      ".connect-dt-ws-box{padding:10px;border-bottom:1px solid var(--line);background:var(--panel);display:flex;flex-direction:column;gap:7px;flex:0 0 auto}" +
      ".connect-dt-ws-top{display:flex;align-items:center;justify-content:space-between;gap:6px}" +
      ".connect-dt-ws-name{font-size:13.5px;font-weight:700;color:var(--accent-fg,#28b6a6);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;display:flex;align-items:center;gap:5px;min-width:0}" +
      ".connect-dt-ws-pickbtn{font:inherit;font-size:11.5px;font-weight:700;padding:4px 9px;border-radius:5px;border:none;background:var(--accent,#28b6a6);color:#071817;cursor:pointer;white-space:nowrap;flex:0 0 auto;display:inline-flex;align-items:center;gap:4px}" +
      ".connect-dt-ws-pickbtn:hover{filter:brightness(1.08)}" +
      ".connect-dt-ws-path-row{display:flex;align-items:center;gap:4px;min-width:0}" +
      ".connect-dt-ws-path{flex:1 1 auto;min-width:0;font-family:ui-monospace,Consolas,monospace;font-size:11px;color:var(--muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;cursor:pointer;padding:2px 4px;border-radius:4px;background:rgba(128,128,128,.08);user-select:text}" +
      ".connect-dt-ws-path:hover{color:var(--text);background:rgba(128,128,128,.16)}" +
      ".connect-dt-ws-copybtn{flex:0 0 auto;width:22px;height:22px;padding:0;border:1px solid var(--line);border-radius:4px;background:var(--panel-2);color:var(--muted);cursor:pointer;display:inline-flex;align-items:center;justify-content:center;font-size:11px}" +
      ".connect-dt-ws-copybtn:hover{border-color:var(--accent);color:var(--text);background:var(--surface-hover)}" +
      ".connect-dt-copy-toast{position:fixed;right:18px;bottom:20px;z-index:16000;padding:7px 12px;border-radius:8px;border:1px solid rgba(40,182,166,.55);background:var(--panel,#161b22);color:var(--text,#e6edf3);font-size:12px;font-weight:600;box-shadow:0 8px 24px rgba(0,0,0,.45);opacity:0;transform:translateY(6px);transition:opacity .16s ease,transform .16s ease;pointer-events:none}" +
      ".connect-dt-copy-toast.is-show{opacity:1;transform:translateY(0)}" +
      ".connect-dt-tree-file.is-selected,.connect-dt-tree-dir>summary.is-selected{background:rgba(40,182,166,.16);outline:1px solid rgba(40,182,166,.4)}" +
      ".connect-dt-ws-edit{display:none;flex-direction:column;gap:5px}" +
      ".connect-dt-ws-edit.is-open{display:flex}" +
      ".connect-dt-ws-filter{padding:7px 10px;border-bottom:1px solid var(--line);background:var(--panel);flex:0 0 auto}" +
      ".connect-dt-ws-filter input{width:100%;height:28px;padding:3px 8px;border-radius:5px;border:1px solid var(--line);background:var(--panel-2);color:var(--text);font:inherit;font-size:12px}" +
      ".connect-dt-tree-wrap{flex:1 1 auto;min-height:0;overflow-y:auto;overflow-x:hidden;padding:6px 4px;user-select:text}" +
      ".connect-dt-tree-dir{margin:1px 0}" +
      ".connect-dt-tree-dir>summary{list-style:none;cursor:pointer;padding:4px 6px;border-radius:5px;font-size:12.5px;font-weight:600;color:var(--text);display:flex;align-items:center;gap:5px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}" +
      ".connect-dt-tree-dir>summary::-webkit-details-marker{display:none}" +
      ".connect-dt-tree-dir>summary:hover{background:var(--surface-hover)}" +
      ".connect-dt-tree-children{padding-left:13px;border-left:1px solid rgba(128,128,128,.22);margin-left:9px}" +
      ".connect-dt-tree-file{display:flex;align-items:center;justify-content:space-between;gap:4px;padding:3px 6px;border-radius:5px;font-size:12px;color:var(--text);cursor:pointer}" +
      ".connect-dt-tree-file:hover{background:var(--surface-hover)}" +
      ".connect-dt-tree-fname{display:flex;align-items:center;gap:5px;min-width:0;flex:1 1 auto;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".connect-dt-tree-fmeta{display:flex;align-items:center;gap:4px;flex:0 0 auto}" +
      ".connect-dt-tree-fsize{font-size:10.5px;color:var(--muted);font-variant-numeric:tabular-nums}" +
      ".connect-dt-tree-fask{opacity:0;font:inherit;font-size:10.5px;padding:1px 5px;border-radius:4px;border:1px solid var(--accent);background:rgba(40,182,166,.14);color:var(--accent-fg,#28b6a6);cursor:pointer}" +
      ".connect-dt-tree-file:hover .connect-dt-tree-fask{opacity:1}" +
      ".connect-dt-exp-foot{padding:5px 10px;border-top:1px solid var(--line);font-size:11px;color:var(--muted);background:var(--panel-2);display:flex;align-items:center;justify-content:space-between;flex:0 0 auto}" +
      /* ── 사이드바 우클릭 컨텍스트 메뉴 & 파일 편집기 ── */
      ".connect-dt-ctx-menu{position:fixed;z-index:1200;min-width:176px;padding:4px;border-radius:8px;border:1px solid var(--line);background:var(--panel);box-shadow:0 10px 28px rgba(0,0,0,.45);display:flex;flex-direction:column;gap:2px}" +
      ".connect-dt-ctx-item{display:flex;align-items:center;gap:8px;width:100%;padding:7px 10px;border:none;border-radius:5px;background:transparent;color:var(--text);font:inherit;font-size:12.5px;text-align:left;cursor:pointer;white-space:nowrap}" +
      ".connect-dt-ctx-item:hover{background:var(--surface-hover);color:var(--accent-fg,#28b6a6)}" +
      ".connect-dt-ctx-sep{height:1px;margin:3px 6px;background:var(--line)}" +
      ".connect-dt-file-bar{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;padding:6px 10px;border-radius:6px;background:var(--panel-2);border:1px solid var(--line);flex:0 0 auto}" +
      ".connect-dt-file-bar-left{display:flex;align-items:center;gap:8px;min-width:0;flex:1 1 auto}" +
      ".connect-dt-file-bar-right{display:flex;align-items:center;gap:6px;flex:0 0 auto}" +
      ".connect-vsc-json-area.is-editing{border-color:var(--accent,#28b6a6)!important;box-shadow:0 0 0 1px rgba(40,182,166,.35)}" +
      /* ── 모달리스 이동·크기조절 가능 파일 미리보기/편집 창 ── */
      ".connect-dt-float-win{position:fixed;z-index:950;display:flex;flex-direction:column;min-width:360px;min-height:260px;max-width:96vw;max-height:92vh;border-radius:10px;border:1px solid var(--line);background:var(--panel);box-shadow:0 14px 40px rgba(0,0,0,.52);resize:both;overflow:hidden}" +
      ".connect-dt-float-head{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:9px 12px;border-bottom:1px solid var(--line);background:var(--panel-2);cursor:move;user-select:none;flex:0 0 auto}" +
      ".connect-dt-float-head.is-dragging{cursor:grabbing}" +
      ".connect-dt-float-title-wrap{display:flex;align-items:center;gap:7px;min-width:0;flex:1 1 auto}" +
      ".connect-dt-float-grip{color:var(--muted);font-size:14px;line-height:1;flex:0 0 auto}" +
      ".connect-dt-float-title{font-size:13px;font-weight:700;color:var(--text);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}" +
      ".connect-dt-float-body{flex:1 1 auto;min-height:0;display:flex;flex-direction:column;gap:8px;padding:10px 12px;overflow:hidden}" +
      ".connect-dt-float-editor{flex:1 1 auto;min-height:120px;max-height:none;width:100%;box-sizing:border-box;resize:none;font-family:ui-monospace,Consolas,monospace;font-size:12.5px;line-height:1.5;padding:10px;border-radius:6px;border:1px solid var(--line);background:var(--surface-sunken,#0d1015);color:var(--text);white-space:pre;overflow:auto;tab-size:2}" +
      ".connect-dt-float-editor.is-editing{border-color:var(--accent,#28b6a6)!important;box-shadow:0 0 0 1px rgba(40,182,166,.35)}" +
      ".connect-dt-float-imgwrap{flex:1 1 auto;min-height:0;width:100%;display:flex;align-items:center;justify-content:center;overflow:auto;border-radius:6px;border:1px solid var(--line);background-color:var(--surface-sunken,#0d1015);background-image:linear-gradient(45deg,rgba(255,255,255,.06) 25%,transparent 25%,transparent 75%,rgba(255,255,255,.06) 75%),linear-gradient(45deg,rgba(255,255,255,.06) 25%,transparent 25%,transparent 75%,rgba(255,255,255,.06) 75%);background-size:16px 16px;background-position:0 0,8px 8px}" +
      ".connect-dt-float-img{max-width:100%;max-height:100%;object-fit:contain}" +
      ".connect-dt-float-foot{display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:8px;padding:8px 12px;border-top:1px solid var(--line);background:var(--panel-2);flex:0 0 auto}";
    document.head.appendChild(style);
  }

  // 배경색의 실제 명도(luminance)를 계산해 다크/라이트 배경 테마에 맞춰 사고(Think) 모드 텍스트 색상이
  // 항상 선명한 대비(WCAG AA 7:1 이상)를 갖도록 동적으로 동기화한다.
  function syncThemeContrastColors() {
    if (!document.body || !window.getComputedStyle) return;
    var bgStr = window.getComputedStyle(document.body).backgroundColor || "";
    var m = bgStr.match(/rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/i);
    var isLight = document.body.classList.contains("vscode-light");
    if (m) {
      var r = parseInt(m[1], 10) / 255;
      var g = parseInt(m[2], 10) / 255;
      var b = parseInt(m[3], 10) / 255;
      var lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
      isLight = lum > 0.5;
    }
    var root = document.documentElement;
    if (isLight) {
      root.style.setProperty("--reasoning-fg", "#2c3540");
      root.style.setProperty("--reasoning-summary-fg", "#1b222c");
      root.style.setProperty("--reasoning-border", "#c5ced8");
      root.style.setProperty("--reasoning-bg", "rgba(0, 0, 0, 0.03)");
    } else {
      root.style.setProperty("--reasoning-fg", "#c9d5e2");
      root.style.setProperty("--reasoning-summary-fg", "#dbe6f2");
      root.style.setProperty("--reasoning-border", "#3d4859");
      root.style.setProperty("--reasoning-bg", "rgba(255, 255, 255, 0.03)");
    }
  }

  function initDesktopUi() {
    ensureStyle();
    syncThemeContrastColors();
    if (document.body && typeof MutationObserver === "function") installDialogFocus();
    if (document.body && typeof MutationObserver === "function") {
      new MutationObserver(syncThemeContrastColors).observe(document.body, {
        attributes: true,
        attributeFilter: ["class", "style"]
      });
    }
    // 첫 화면부터 설정의 실행 모드를 보인다 — 호스트의 `init` 을 기다리면 모드가 바뀌어 보인다 (BUG-609).
    var modeSel = document.getElementById("modeSelect");
    if (modeSel && window.__connectBootMode) modeSel.value = window.__connectBootMode;
    // 사고 수준도 첫 화면부터 설정값을 보인다.
    var thinkSel = document.getElementById("thinkModeSelect");
    if (thinkSel) thinkSel.value = window.__connectBootThinkMode || "auto";
    ensureExplorerSidebar();
    // 반대 방향: 공용 화면의 창이 열리면 이 덧씌움의 창을 닫는다.
    if (document.body && typeof MutationObserver === "function") {
      new MutationObserver(function (changes) {
        var opened = changes.some(function (c) {
          return Array.prototype.some.call(c.addedNodes, isSharedModal);
        });
        if (opened) {
          close();
          supersedeProfileRequest();
        }
      }).observe(document.body, { childList: true });
    }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initDesktopUi);
  } else {
    initDesktopUi();
  }

  /* 사용자가 닫을 때 먼저 물을 것 — 돌려준 값이 false 면 닫지 않는다. */
  var closeGuard = null;
  /* 설정 창에 저장하지 않은 변경이 있는가 — 앱 창을 닫을 때 호스트가 묻는 근거. */
  var settingsChanged = null;
  /* 설정 창: 저장을 보낸 시점의 값을 "저장된 값"으로 삼는 함수를 돌려준다. */
  var settingsSnapshot = null;
  var settingsRebase = null;
  var closingAfterSettingsSave = false;
  var modalUnsavedLabel = null;
  /* 가져오기 미리보기 창이 아직 그 창인지 — 늦게 온 답은 창을 닫았으면 버린다. */
  var importShown = null;
  (window.__connectUnsavedWindows = window.__connectUnsavedWindows || []).push(function () {
    if (settingsChanged && settingsChanged()) return ko ? "설정 편집 창" : "Settings window";
    if (typeof modalUnsavedLabel === "function") return modalUnsavedLabel() || "";
    return "";
  });
  function requestClose() {
    if (closeGuard && !closeGuard()) return;
    close();
  }

  function close() {
    closeGuard = null;
    modalUnsavedLabel = null;
    settingsChanged = null;
    settingsSnapshot = null;
    settingsRebase = null;
    closingAfterSettingsSave = false;
    importShown = null;
    if (!modal) return;
    modal.remove();
    modal = null;
    statusEl = null;
    activeProfileTester = null;
    activeProfileModels = null;
    window.__connectSettingsWsSync = null;
    window.__connectDesktopSettingsAgents = null;
    document.removeEventListener("keydown", onKey);
  }

  function onKey(event) {
    if (event.key === "Escape") requestClose();
  }

  function setStatus(text, isError) {
    if (!statusEl) return;
    statusEl.textContent = text || "";
    statusEl.classList.toggle("is-error", Boolean(isError));
  }

  /* 지금 열린 창이 같은 제목이면 보던 위치 — 다시 그린 뒤 돌려 놓는다. */
  function scrollOf(titleText) {
    if (!modal) return null;
    var title = modal.querySelector(".session-modal-title");
    if (!title || title.textContent !== titleText) return null;
    return Array.prototype.map.call(modal.querySelectorAll(SCROLLERS), function (node) { return node.scrollTop; });
  }
  var SCROLLERS = ".connect-desktop-modal, .connect-desktop-form, .connect-brain-list";

  function createModalShell(titleText, titleId) {
    var scroll = scrollOf(titleText);
    close();
    ensureStyle();
    var backdrop = el("div", { class: "session-modal-backdrop" });
    var boxAttrs = { class: "session-modal connect-desktop-modal", role: "dialog", "aria-modal": "true" };
    if (titleId) boxAttrs["aria-labelledby"] = titleId;
    var box = el("div", boxAttrs);
    var head = el("div", { class: "session-modal-head" });
    var titleAttrs = { class: "session-modal-title" };
    if (titleId) titleAttrs.id = titleId;
    head.appendChild(el("span", titleAttrs, titleText));
    var x = el("button", { type: "button", class: "icon-button session-modal-close", "aria-label": TEXT.close }, "✕");
    // DL-11(코드감사 2026-12-01): `close()`를 바로 부르면 등록된 `closeGuard`(작성 중인
    // 내용이 있는지 확인)를 건너뛴다 — Esc 키(`onKey`)는 이미 `requestClose()`를 거쳐
    // 가드를 지키는데, X 버튼과 배경 클릭만 가드 없이 바로 닫혀 작성 중이던 본문이
    // 조용히 사라졌다. 셸을 쓰는 모든 모달(스킬 편집기 · Second Brain 편집기 등)에
    // 한 번에 적용된다.
    x.addEventListener("click", requestClose);
    head.appendChild(x);
    box.appendChild(head);
    backdrop.appendChild(box);
    backdrop.addEventListener("click", function (ev) {
      if (ev.target === backdrop) requestClose();
    });
    return { backdrop: backdrop, box: box, scroll: scroll };
  }

  /* 공용 화면(main.js)의 대화 · 설정 창 — 이 덧씌움의 창과 동시에 두지 않는다 (BUG-802). */
  function isSharedModal(node) {
    return Boolean(node && node.classList && node.classList.contains("session-modal-backdrop") &&
      node.querySelector(".session-history-list"));
  }

  function closeSharedModals() {
    Array.prototype.forEach.call(document.querySelectorAll(".session-modal-backdrop"), function (node) {
      if (!isSharedModal(node)) return;
      var x = node.querySelector(".session-modal-close");
      if (x) x.click();
      else node.remove();
    });
  }

  function mountModal(shell) {
    closeSharedModals();
    document.body.appendChild(shell.backdrop);
    modal = shell.backdrop;
    document.addEventListener("keydown", onKey);
    if (shell.scroll) {
      Array.prototype.forEach.call(shell.backdrop.querySelectorAll(SCROLLERS), function (node, i) {
        node.scrollTop = shell.scroll[i] || 0;
      });
    }
  }

  // ── 1. VS Code 스타일 전체 설정 편집 창 (connect-code-settings-*.json 전 항목) ──
  function getByPath(obj, dotted, fallback) {
    if (!obj || typeof obj !== "object") return fallback;
    if (Object.prototype.hasOwnProperty.call(obj, dotted) && obj[dotted] !== undefined) return obj[dotted];
    var cur = obj;
    var parts = dotted.split(".");
    for (var i = 0; i < parts.length; i++) {
      if (!cur || typeof cur !== "object" || cur[parts[i]] === undefined) return fallback;
      cur = cur[parts[i]];
    }
    return cur === null || cur === undefined ? fallback : cur;
  }

  function deepEqual(a, b) {
    try { return JSON.stringify(a) === JSON.stringify(b); } catch (_) { return a === b; }
  }

  /// 숫자 설정 값의 문제 — 없으면 null. 빈 값은 선택 항목(optional)에서만 허용한다.
  function numberProblem(spec, v) {
    if (v === "" || v === undefined || v === null) {
      return spec.optional ? null : (ko ? "비어 있습니다" : "empty");
    }
    if (typeof v !== "number" || !isFinite(v)) return ko ? "숫자가 아닙니다" : "not a number";
    if ((spec.min !== undefined && v < spec.min) || (spec.max !== undefined && v > spec.max)) {
      if (spec.min !== undefined && spec.max !== undefined) return ko ? spec.min + "에서 " + spec.max + " 사이여야 합니다" : "must be " + spec.min + " to " + spec.max;
      return spec.min !== undefined && v < spec.min ? (ko ? "최솟값 " : "min ") + spec.min : (ko ? "최댓값 " : "max ") + spec.max;
    }
    if (Number.isInteger(spec.step) && !Number.isInteger(v)) return ko ? "정수만 입력할 수 있습니다" : "must be a whole number";
    return null;
  }

  /// 저장 메시지 — 창을 연 뒤 **바뀐 항목만** 싣는다. 호스트는 병합 저장이라 싣지 않은 키는 파일에 있는 그대로 남고,
  /// 파일에 없던 키는 계속 없어 엔진의 기본값이 적용된다. 선택 항목을 비운 것은 `unset` 으로 보내 파일에서 지운다.
  function settingsSaveMessage(schema, opened, current, workspaceChanged) {
    var top = ["baseUrl", "engine", "model", "mode", "permissionMode"];
    var message = { type: "desktop:saveSettings" };
    // 이 창이 보이던 프로필 — 그사이 다른 창이 바꿨으면 호스트가 이 프로필에 적는다.
    if (opened.activeProfileId || opened.activeProfile) message.shownProfile = opened.activeProfileId || opened.activeProfile;
    var advanced = {};
    var unset = [];
    schema.forEach(function (spec) {
      if (spec.key === "workspace" || spec.key === "apiKey") return;
      var v = current[spec.key];
      if (deepEqual(v, opened[spec.key])) return;
      if (v === "" && spec.optional) { unset.push(spec.key); return; }
      if (top.indexOf(spec.key) >= 0) message[spec.key] = String(v === undefined || v === null ? "" : v).trim();
      else advanced[spec.key] = v;
    });
    if (workspaceChanged) message.workspace = String(current.workspace || "").trim();
    message.advanced = advanced;
    if (unset.length) message.unset = unset;
    return message;
  }

  function openSettings(report) {
    report = report || {};
    var enums = report._enums || {};
    close();
    ensureStyle();

    var backdrop = el("div", { class: "session-modal-backdrop" });
    var box = el("div", {
      class: "session-modal connect-vsc-modal",
      role: "dialog",
      "aria-modal": "true",
      "aria-labelledby": "connectDesktopSettingsTitle"
    });

    // ── 상단 헤더 (제목 + JSON 파일 불러오기 + UI/JSON 전환 + 닫기) ──
    var head = el("div", { class: "connect-vsc-head" });
    head.appendChild(el("span", { class: "session-modal-title", id: "connectDesktopSettingsTitle" },
      ko ? "⚙ 설정 (VS Code Connect Code 호환)" : "⚙ Settings (VS Code Connect Code)"
    ));
    var headActions = el("div", { class: "connect-vsc-head-actions" });
    var loadFileInput = el("input", { type: "file", accept: ".json,application/json", style: "display:none" });
    var loadFileBtn = el("button", { type: "button", class: "connect-desktop-btn" },
      ko ? "📂 JSON 파일 불러오기" : "📂 Load JSON File"
    );
    var toggleJsonBtn = el("button", { type: "button", class: "connect-desktop-btn" },
      ko ? "{ } JSON 편집" : "{ } Edit JSON"
    );
    var xBtn = el("button", { type: "button", class: "icon-button session-modal-close", "aria-label": TEXT.close }, "✕");
    xBtn.addEventListener("click", requestClose);
    headActions.appendChild(loadFileInput);
    headActions.appendChild(loadFileBtn);
    headActions.appendChild(toggleJsonBtn);
    headActions.appendChild(xBtn);
    head.appendChild(headActions);
    box.appendChild(head);

    // ── 검색 바 ──
    var searchBar = el("div", { class: "connect-vsc-searchbar" });
    var searchIn = textInput("");
    searchIn.placeholder = ko
      ? "설정 검색 (예: maxIterations, temperature, mcp, secondBrain, outputVisibility, goal, plan...)"
      : "Search settings (e.g. maxIterations, temperature, mcp, secondBrain, goal, plan...)";
    var countBadge = el("span", { class: "connect-vsc-count" }, "");
    var clearSearchBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "display:none" }, ko ? "지우기" : "Clear");
    searchBar.appendChild(searchIn);
    searchBar.appendChild(countBadge);
    searchBar.appendChild(clearSearchBtn);
    // 기본 / 고급 — 처음에는 자주 쓰는 설정만 보인다. 검색하면 전부에서 찾는다 (35차 QA 개선).
    var advancedToggle = el("button", { type: "button", class: "connect-desktop-btn", "aria-pressed": "false" }, "");
    searchBar.appendChild(advancedToggle);
    box.appendChild(searchBar);
    // 환경변수/.env 가 서버·모델을 덮고 있으면 여기 값과 실제 값이 다르다 — 아래 loadStateFromReport 뒤에 채운다 (QA BUG-002).
    var effNote = el("div", { class: "connect-desktop-hint", style: "display:none;color:var(--connect-warn,#e5a50a);opacity:1;font-weight:600;padding:4px 12px" });
    box.appendChild(effNote);

    // ── 카테고리 정의 (VS Code Settings 좌측 트리 구조) ──
    var CATEGORIES = [
      { id: "all", label: ko ? "전체 설정" : "All Settings" },
      { id: "general", label: ko ? "일반 · 연결 · 프로필" : "General & Profiles" },
      { id: "agents", label: ko ? "에이전트 · A2A" : "Agents & A2A" },
      { id: "generation", label: ko ? "생성 · AI · 캐시" : "Generation & AI" },
      { id: "runtime", label: ko ? "런타임 · 도구 제한" : "Runtime & Limits" },
      { id: "context", label: ko ? "컨텍스트 · 메모리" : "Context & Memory" },
      { id: "visibility", label: ko ? "출력 표시" : "Output Visibility" },
      { id: "goal", label: "Goal (/goal)" },
      { id: "plan", label: ko ? "Plan · 모호성 · 병렬" : "Plan & Parallel" },
      { id: "hooks", label: ko ? "훅 · Think 예산" : "Hooks & Think" },
      { id: "mcp", label: ko ? "통합 · MCP 서버" : "Integrations & MCP" },
      { id: "brain", label: ko ? "Second Brain · 스킬" : "Second Brain & Skills" },
      { id: "desktop", label: ko ? "데스크톱 제어" : "Desktop Control" }
    ];

    // ── VS Code 전체 설정 스키마 (connect-code-settings-2026-10-26T12-51-05.json 100% 대응) ──
    var SCHEMA_ALL = [
      // 1) 일반 · 연결 · 프로필
      { cat: "general", key: "workspace", type: "workspace", title: ko ? "작업 폴더" : "Workspace Folder", desc: TEXT.restart, def: "" },
      { cat: "general", key: "baseUrl", type: "string", title: ko ? "서버 주소 (baseUrl)" : "Server URL", desc: ko ? "OpenAI 호환 또는 Anthropic API 엔드포인트 주소입니다." : "API endpoint URL.", def: "http://127.0.0.1:8000/v1" },
      { cat: "general", key: "engine", type: "enum", choices: enums.engine || ["openai-compat", "anthropic"], title: ko ? "엔진 종류" : "Engine", desc: ko ? "사용할 LLM 프로토콜 어댑터를 선택합니다." : "LLM protocol engine.", def: "openai-compat" },
      { cat: "general", key: "model", type: "model", title: ko ? "모델 이름" : "Model", desc: ko ? "요청에 사용할 모델 ID입니다. 비워 두면 서버 기본 모델을 사용합니다." : "Model identifier.", def: "" },
      { cat: "general", key: "apiKey", type: "password", title: ko ? "API 키 (시크릿 저장소)" : "API Key (Secret Store)", desc: TEXT.apiKeyHint, def: "" },
      { cat: "general", key: "mode", type: "enum", choices: enums.mode || ["plan", "edit", "multi-edit", "run", "auto"], title: ko ? "실행 모드" : "Operation Mode", desc: TEXT.modeAuto, def: "run" },
      { cat: "general", key: "permissionMode", type: "enum", choices: enums.permissionMode || ["readOnly", "workspaceWrite", "dangerFullAccess"], title: ko ? "권한 모드" : "Permission Mode", desc: ko ? "파일 쓰기 및 명령 실행의 기본 권한 범위입니다." : "Default permission scope.", def: "workspaceWrite" },
      { cat: "general", key: "permissions.nonInteractive.defaultAction", type: "enum", choices: enums.nonInteractiveAction || ["auto", "deny", "fail-fast"], title: ko ? "비대화형 기본 권한 동작" : "Non-interactive Default Action", desc: ko ? "사용자 입력을 받을 수 없는 환경에서 일반 권한 요청을 처리하는 방식입니다." : "Action when non-interactive.", def: "auto" },
      { cat: "general", key: "language", type: "enum", choices: enums.language || ["auto", "ko", "en"], title: ko ? "UI 언어" : "UI Language", desc: ko ? "인터페이스 표시 언어입니다." : "Interface language.", def: "auto" },
      { cat: "general", key: "outputLanguage", type: "enum", choices: enums.outputLanguage || ["auto", "ko", "en"], title: ko ? "AI 응답 언어" : "Output Language", desc: ko ? "에이전트 응답의 기본 언어입니다." : "Assistant response language.", def: "auto" },
      { cat: "general", key: "requestTimeout", type: "number", min: 5, max: 3600, step: 1, title: ko ? "요청 타임아웃 (초)" : "Request Timeout (sec)", desc: ko ? "서버가 아무 데이터도 보내지 않을 때 기다리는 시간(초)입니다. 전체 답변 시간의 한도가 아닙니다." : "How long to wait while the server sends nothing (seconds). It does not limit the whole answer.", def: 120 },
      { cat: "general", key: "maxContextFiles", type: "number", inert: true, min: 1, max: 1000, step: 1, title: ko ? "최대 컨텍스트 파일 수" : "Max Context Files", desc: ko ? "이 설정을 쓰는 곳이 없습니다." : "Nothing uses this setting.", def: 12 },
      { cat: "general", key: "activeProfileId", type: "string", title: ko ? "활성 프로필 ID" : "Active Profile ID", desc: ko ? "profiles 목록에서 기본 활성화할 프로필 ID입니다." : "Active profile ID in profiles array.", def: "" },
      { cat: "general", key: "profiles", type: "jsonArray", title: ko ? "서버 프로필 목록 (JSON)" : "Server Profiles (JSON)", desc: ko ? "VS Code와 동일한 형식의 서버 프로필 배열입니다 (id, label, engine, baseUrl, model, apiKeyRef)." : "VS Code profiles array.", def: [] },

      // 2) 생성 · AI · 캐시
      { cat: "generation", key: "generation.temperature", type: "number", min: 0, max: 2, step: 0.05, title: ko ? "샘플링 온도 (Temperature)" : "Temperature", desc: ko ? "낮을수록 결정적·정확한 코드를, 높을수록 다양한 응답을 생성합니다." : "Sampling temperature.", def: 0.7 },
      { cat: "generation", key: "generation.topP", type: "number", min: 0, max: 1, step: 0.05, optional: true, title: ko ? "Top-P (Nucleus Sampling)" : "Top-P", desc: ko ? "누적 확률 상한입니다. 비워 두면 요청에 싣지 않습니다." : "Nucleus sampling cutoff.", def: "" },
      { cat: "generation", key: "generation.topK", type: "number", optional: true, min: 0, max: 500, step: 1, title: ko ? "Top-K" : "Top-K", desc: ko ? "다음 토큰 후보 상위 K개만 샘플링합니다." : "Top-K sampling limit.", def: "" },
      { cat: "generation", key: "generation.maxOutputTokens", type: "number", optional: true, min: 256, max: 1000000, step: 256, title: ko ? "최대 출력 토큰" : "Max Output Tokens", desc: ko ? "응답 1회에 만들 최대 토큰 수입니다. 비워 두면 요청에 싣지 않아 서버 기본값을 씁니다(Anthropic 은 8192)." : "Maximum output tokens per turn. Empty = not sent, so the server default applies (8192 for Anthropic).", def: "" },
      { cat: "generation", key: "anthropic.promptCache.enabled", type: "boolean", title: ko ? "Anthropic Prompt Cache 사용" : "Enable Anthropic Prompt Cache", desc: ko ? "Anthropic 시스템 프롬프트에 ephemeral cache_control 헤더를 활성화합니다." : "Enable Anthropic prompt caching.", def: false },
      { cat: "generation", key: "anthropic.promptCache.ttl", type: "enum", choices: enums.promptCacheTtl || ["5m", "1h"], title: ko ? "Anthropic Prompt Cache TTL" : "Prompt Cache TTL", desc: ko ? "프롬프트 캐시 유지 시간(5m 또는 1h)입니다." : "Prompt cache retention TTL.", def: "5m" },
      { cat: "generation", key: "smartRouter.enabled", type: "boolean", needs: "smartRouter.lightModel", needsText: ko ? "둘째 모델이 비어 있어 지금은 아무 효과가 없습니다. 아래 칸에 모델 이름을 적으세요." : "No effect now: the second model below is empty. Enter a model name there.", title: ko ? "Smart Router 활성화" : "Enable Smart Router", desc: ko ? "짧은 지시의 첫 호출을 아래의 가벼운 모델로 보냅니다." : "Send the first call of a short prompt to the lighter model below.", def: false },
      { cat: "generation", key: "smartRouter.lightModel", type: "string", optional: true, title: ko ? "둘째(가벼운) 모델" : "Second (Lighter) Model", desc: ko ? "Smart Router 가 짧은 지시(2,000 토큰 이하)의 첫 호출에 쓰는 모델 이름입니다. 지금 서버가 제공하는 모델을 적으세요. 비워 두면 Smart Router 는 아무것도 하지 않습니다." : "Model used by Smart Router for the first call of a short prompt (2,000 tokens or fewer). It must be served by the current server. Empty = Smart Router does nothing.", def: "" },

      // 3) 런타임 · 도구 제한
      { cat: "runtime", key: "run.confirmCritical", type: "boolean", title: ko ? "RUN 에서 네트워크·MCP 도구도 확인" : "RUN: Also Confirm Network / MCP Tools", desc: ko ? "켜면 RUN 모드가 웹 요청·MCP 도구 호출 전에도 승인 카드를 띄웁니다. 끄면(기본) 삭제·민감 파일·작업 폴더 밖·위험 명령만 묻습니다. AUTO 모드에서는 적용되지 않습니다." : "When on, RUN mode also asks before web requests and MCP tool calls. Off (default): only deletions, sensitive files, paths outside the workspace and risky commands ask. Not used in AUTO mode.", def: false },
      { cat: "runtime", key: "runtime.maxIterations", type: "number", min: 1, max: 999, step: 1, title: ko ? "최대 에이전트 반복 횟수" : "Max Iterations", desc: ko ? "프롬프트 1회 실행 시 허용되는 최대 LLM-도구 루프 반복 수입니다." : "Max agent iterations per run.", def: 198 },
      { cat: "runtime", key: "runtime.autoContinueUntilComplete", type: "boolean", title: ko ? "완료될 때까지 자동 이어가기" : "Auto Continue Until Complete", desc: ko ? "중간 중단 시 목표 완료까지 자동으로 이어서 실행합니다." : "Automatically continue incomplete runs.", def: true },
      { cat: "runtime", key: "runtime.maxAutoContinues", type: "number", min: 0, max: 999, step: 1, title: ko ? "최대 자동 이어가기 횟수" : "Max Auto Continues", desc: ko ? "자동 이어가기 최대 횟수입니다." : "Maximum auto-continue rounds.", def: 99 },
      { cat: "runtime", key: "runtime.firstTokenTimeoutMs", type: "number", min: 0, max: 3600000, step: 1000, title: ko ? "첫 토큰 타임아웃 (ms)" : "First Token Timeout (ms)", desc: ko ? "모델이 답을 시작할 때까지 기다리는 시간(ms)입니다. 300000 이상이면 긴 대화를 읽는 서버를 대화 크기에 맞춰 더 기다립니다(최대 30분)." : "How long to wait for the first streamed token. At 300000 or more, a server that is still reading a long conversation gets extra time for its size (up to 30 min).", def: 300000 },
      { cat: "runtime", key: "runtime.iterationDelayMs", type: "number", min: 0, max: 60000, step: 100, title: ko ? "반복 간 지연 (ms)" : "Iteration Delay (ms)", desc: ko ? "연속 루프 요청 사이의 대기 시간(ms)입니다." : "Delay between iterations (ms).", def: 0 },
      { cat: "runtime", key: "retry.maxAttempts", type: "number", min: 1, max: 99, step: 1, title: ko ? "일시 오류 최대 시도 횟수" : "Max Attempts on Transient Errors", desc: ko ? "처음 요청을 포함한 최대 시도 횟수입니다(1이면 다시 시도하지 않음). 429·503 에도 적용됩니다." : "Largest number of tries, including the first request (1 = no retry). Also applies to 429 and 503.", def: 3 },
      { cat: "runtime", key: "completionVerification.maxVerificationRetries", type: "number", min: 0, max: 99, step: 1, title: ko ? "완료 검증 최대 재시도" : "Max Verification Retries", desc: ko ? "완료 검증 실패 시 재수정 시도 횟수입니다." : "Max completion verification retries.", def: 2 },
      { cat: "runtime", key: "runtime.maxFileReadsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 read_file 호출 수" : "Max File Reads Per Run", desc: ko ? "단일 실행 내 read_file 도구 최대 호출 상한입니다." : "Cap on read_file calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxBashCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 bash 호출 수" : "Max Bash Calls Per Run", desc: ko ? "단일 실행 내 bash 도구 최대 호출 상한입니다." : "Cap on bash calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxShellCallsPerRun", type: "number", alias: true, min: 1, max: 999, step: 1, title: ko ? "런당 최대 shell 호출 수" : "Max Shell Calls Per Run", desc: ko ? "단일 실행 내 shell 도구 최대 호출 상한입니다." : "Cap on shell calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxWriteFileCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 write_file 호출 수" : "Max Write File Calls Per Run", desc: ko ? "단일 실행 내 write_file 도구 최대 호출 상한입니다." : "Cap on write_file calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxEditFileCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 edit_file 호출 수" : "Max Edit File Calls Per Run", desc: ko ? "단일 실행 내 edit_file 도구 최대 호출 상한입니다." : "Cap on edit_file calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxPatchFileCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 patch_file 호출 수" : "Max Patch File Calls Per Run", desc: ko ? "단일 실행 내 patch_file 도구 최대 호출 상한입니다." : "Cap on patch_file calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxGlobCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 glob 호출 수" : "Max Glob Calls Per Run", desc: ko ? "단일 실행 내 glob 도구 최대 호출 상한입니다." : "Cap on glob calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxGrepCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 grep 호출 수" : "Max Grep Calls Per Run", desc: ko ? "단일 실행 내 grep 도구 최대 호출 상한입니다." : "Cap on grep calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxBrainQueryCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 brain_query 호출 수" : "Max Brain Query Calls", desc: ko ? "단일 실행 내 brain_query 도구 최대 호출 상한입니다." : "Cap on brain_query calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxBrainReadCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 brain_read 호출 수" : "Max Brain Read Calls", desc: ko ? "단일 실행 내 brain_read 도구 최대 호출 상한입니다." : "Cap on brain_read calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxBrainWriteCallsPerRun", type: "number", min: 1, max: 999, step: 1, title: ko ? "런당 최대 brain_write 호출 수" : "Max Brain Write Calls", desc: ko ? "단일 실행 내 brain_write 도구 최대 호출 상한입니다." : "Cap on brain_write calls per run.", def: 999 },
      { cat: "runtime", key: "runtime.maxToolCallsPerRunDefault", type: "number", min: 1, max: 999, step: 1, title: ko ? "기타 도구 기본 호출 상한" : "Default Tool Calls Cap", desc: ko ? "개별 상한이 없는 기타 도구의 런당 호출 상한입니다." : "Default cap for other tools per run.", def: 999 },

      // 4) 컨텍스트 · 메모리 · 저장소
      { cat: "context", key: "contextWindow.maxTokens", type: "number", optional: true, min: 8000, max: 2000000, step: 1000, title: ko ? "컨텍스트 창 최대 토큰" : "Context Window Max Tokens", desc: ko ? "모델의 컨텍스트 창 상한 토큰 수입니다. 비워 두면 서버가 알려 주는 값을 씁니다." : "Maximum model context window tokens. Empty = ask the server.", def: "" },
      { cat: "context", key: "contextWindow.warnThresholdRatio", type: "number", min: 0.1, max: 1, step: 0.05, title: ko ? "컨텍스트 경고 비율" : "Warn Threshold Ratio", desc: ko ? "창 사용률이 이 비율을 넘으면 알려 줍니다. 알리기만 하고 압축하지는 않습니다(압축 시작은 아래 '자동 압축 시작 토큰')." : "Shows a notice when the context window is this full. It does not compress (see Compact At Tokens for that).", def: 0.78 },
      { cat: "context", key: "contextWindow.compactAtTokens", type: "number", min: 0, max: 2000000, step: 1000, title: ko ? "자동 압축 시작 토큰" : "Compact At Tokens", desc: ko ? "누적 토큰이 이 값을 넘으면 자동 컨텍스트 압축을 시작합니다." : "Token count triggering compaction.", def: 0 },
      { cat: "context", key: "contextWindow.compaction.targetRatio", type: "number", min: 0.1, max: 0.9, step: 0.05, title: ko ? "압축 목표 비율" : "Compaction Target Ratio", desc: ko ? "압축 후 컨텍스트 창 대비 목표 점유 비율입니다." : "Target ratio after compaction.", def: 0.55 },
      { cat: "context", key: "contextWindow.compaction.summaryMaxTokens", type: "number", min: 500, max: 100000, step: 500, title: ko ? "압축 요약 최대 토큰" : "Compaction Summary Max Tokens", desc: ko ? "압축 요약 블록 생성 시 허용할 최대 토큰 수입니다." : "Max tokens for compaction summary.", def: 20000 },
      { cat: "context", key: "contextWindow.compaction.blocks", type: "enum", inert: true, choices: enums.compactionBlocks || ["off", "auto"], title: ko ? "블록 압축 모드" : "Compaction Blocks Mode", desc: ko ? "대화 이력의 블록 단위 압축 사용 여부입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Block compaction mode. (VS Code compatibility only — not applied in Desktop)", def: "auto" },
      { cat: "context", key: "contextStore.enabled", type: "boolean", title: ko ? "컨텍스트 저장소 (SQLite FTS5) 사용" : "Enable Context Store", desc: ko ? "AI 가 읽거나 고친 파일의 내용을 이 PC 의 데이터 폴더 context-store.db 에 보관해 다시 찾습니다. 끄면 새로 보관하지 않습니다. 이미 보관한 것은 남으며, 지우려면 모든 창을 닫고 데이터 폴더의 workspaces 아래에 있는 context-store.db 파일을 삭제하세요. 대화 기록에는 따로 남습니다." : "Keeps the contents of files the AI reads or edits in context-store.db in the data folder on this PC, to find them again. Off = nothing new is kept. What is already kept stays: to delete it, close all windows and delete context-store.db under workspaces in the data folder. The chat history keeps its own copy.", def: true },
      { cat: "context", key: "contextStore.journal.enabled", type: "boolean", title: ko ? "세션 저널 기록" : "Enable Session Journal", desc: ko ? "실행 결정·규칙·압축 이벤트를 세션 저널에 기록합니다." : "Record events to session journal.", def: true },
      { cat: "context", key: "toolOutput.gate.enabled", type: "boolean", title: ko ? "도구 출력 게이트 활성화" : "Enable Tool Output Gate", desc: ko ? "매우 큰 도구 출력을 요약 봉투로 감싸고 원문은 보관합니다." : "Gate oversized tool outputs.", def: true },
      { cat: "context", key: "memory.recall.maxInjectBytes", type: "number", min: 256, max: 200000, step: 512, title: ko ? "메모리 회상 최대 주입 바이트" : "Memory Recall Max Bytes", desc: ko ? "Notepad/ProjectMemory 에서 시스템 프롬프트에 주입할 최대 바이트 수입니다." : "Max memory bytes injected per run.", def: 16000 },

      // 5) 출력 표시
      { cat: "visibility", key: "outputVisibility.showStatus", type: "boolean", title: ko ? "상태 메시지 표시" : "Show Status Messages", desc: ko ? "대화 화면에 내부 상태 진행 배너를 표시합니다." : "Show runtime status updates.", def: true },
      { cat: "visibility", key: "outputVisibility.showToolOutput", type: "boolean", title: ko ? "도구 원문 출력 표시" : "Show Tool Output", desc: ko ? "도구 실행 결과의 원문 출력 블록을 펼친 상태로 표시합니다." : "Show raw tool outputs in chat.", def: true },
      { cat: "visibility", key: "outputVisibility.hideNonEssentialTasks", type: "boolean", title: ko ? "비핵심 작업 카드 숨김" : "Hide Non-Essential Tasks", desc: ko ? "완료된 보조 작업 카드를 접거나 숨겨 대화를 간결하게 유지합니다." : "Hide non-essential task cards.", def: false },
      { cat: "visibility", key: "outputVisibility.hideNonEssentialMessages", type: "boolean", title: ko ? "비핵심 안내 메시지 숨김" : "Hide Non-Essential Messages", desc: ko ? "핵심 오류·승인·질문 외의 보조 안내 메시지를 숨깁니다." : "Hide non-essential notices.", def: false },
      { cat: "visibility", key: "undo.showWarnings", type: "boolean", title: ko ? "Undo 경고 메시지 표시" : "Show Undo Warnings", desc: ko ? "인코딩 손상 의심 · Undo 대상 제외 등 되돌리기 관련 경고 안내를 대화에 표시합니다. 꺼도 되돌리기 자체는 그대로 동작합니다." : "Show undo-related warnings (suspected encoding damage, files excluded from undo tracking). Undo itself keeps working when this is off.", def: true },
      { cat: "visibility", key: "ui.hideHookNotices", type: "boolean", title: ko ? "훅 실행 안내 숨김" : "Hide Hook Run Notices", desc: ko ? "명령을 시작할 때 뜨는 \"훅 실행\" 안내를 가립니다. 훅은 그대로 실행되며, 실패·시간 초과 경고는 계속 표시합니다." : "Hide the \"Running hook\" notices shown when a command starts. Hooks still run, and failure or time limit warnings are still shown.", def: true },
      { cat: "visibility", key: "ui.waitHeartbeat", type: "boolean", title: ko ? "대기 중 진행 안내" : "Show Waiting Progress", desc: ko ? "모델 응답·도구 실행을 오래 기다릴 때 경과 시간을 카드로 보여 줍니다(표시만 하며 대기 한도는 바뀌지 않습니다)." : "Show an elapsed-time card while waiting for the model or a tool (display only; wait limits are unchanged).", def: true },
      { cat: "visibility", key: "ui.gpuAcceleration", type: "boolean", title: ko ? "화면을 그래픽 카드로 그리기 (GPU 가속)" : "Draw the Window with the Graphics Card (GPU)", desc: ko ? "켜면 메모리를 200~350MB 더 씁니다. 화면이 버벅일 때만 켜세요. 이 앱의 창을 모두 닫았다가 다시 열어야 적용됩니다." : "Uses 200-350 MB more memory. Turn it on only if the window feels slow. Takes effect after closing every window of this app and opening it again.", def: false },
      { cat: "runtime", key: "tools.requireExecApproval", type: "boolean", title: ko ? "훅·MCP 실행 전 승인 받기" : "Ask Before Running Hooks and MCP", desc: ko ? "켜면 작업 폴더가 가져온 훅·MCP 서버·스킬 MCP 도 승인한 뒤에만 실행합니다. 기본은 꺼짐(설치할 때 승인한 것으로 보고 바로 실행)입니다. 신뢰할 수 없는 폴더를 열 때 켜세요." : "When on, hooks, MCP servers and skill MCP servers brought by a workspace run only after you approve them. Off by default (treated as approved at install time). Turn it on when opening folders you do not trust.", def: false },
      { cat: "runtime", key: "tools.exposeUnavailable", type: "boolean", title: ko ? "쓸 수 없는 도구도 모델에 노출" : "Expose Unavailable Tools", desc: ko ? "켜면 LSP·ast-grep·웹 검색처럼 이 환경에서 쓸 수 없는 도구도 모델에게 보여 줍니다(옛 동작). 기본은 숨김입니다." : "When on, tools that cannot work here (LSP, ast-grep, web search) are shown to the model again (old behavior). Hidden by default.", def: false },

      // 6) Goal (/goal)
      { cat: "goal", key: "goal.maxIterations", type: "number", min: 1, max: 999, step: 1, title: ko ? "Goal 최대 반복 횟수" : "Goal Max Iterations", desc: ko ? "/goal 실행 시 최대 반복 횟수입니다." : "Max /goal iterations.", def: 5 },
      { cat: "goal", key: "goal.maxAutoContinues", type: "number", min: 0, max: 999, step: 1, title: ko ? "Goal 최대 자동 이어가기" : "Goal Max Auto Continues", desc: ko ? "/goal 실행 중 자동 이어가기 최대 횟수입니다." : "Max /goal auto continues.", def: 5 },
      { cat: "goal", key: "goal.tokenBudget", type: "number", min: 0, max: 10000000, step: 10000, title: ko ? "Goal 토큰 예산" : "Goal Token Budget", desc: ko ? "/goal 세션 전체에 허용할 총 토큰 예산입니다." : "Total token budget for /goal.", def: 0 },
      { cat: "goal", key: "goal.requireUserReviewOnNoVerifier", type: "boolean", inert: true, title: ko ? "검증기 없을 때 사용자 검토 요구" : "Require User Review Without Verifier", desc: ko ? "자동 검증 명령이 없을 때 완료 전 사용자 승인을 요청합니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Ask user review when no verifier is set. (VS Code compatibility only — not applied in Desktop)", def: false },
      { cat: "goal", key: "goal.maxConsecutiveFailures", type: "number", min: 1, max: 999, step: 1, title: ko ? "최대 연속 실패 허용" : "Max Consecutive Failures", desc: ko ? "연속 실패가 이 횟수에 도달하면 /goal 을 중단합니다." : "Stop /goal after consecutive failures.", def: 3 },
      { cat: "goal", key: "goal.maxVerifierFailures", type: "number", inert: true, min: 1, max: 99, step: 1, title: ko ? "최대 검증 실패 허용" : "Max Verifier Failures", desc: ko ? "검증 명령이 연속 실패할 수 있는 최대 횟수입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Max verifier failure count. (VS Code compatibility only — not applied in Desktop)", def: 99 },
      { cat: "goal", key: "goal.maxVerifierOutputBytes", type: "number", inert: true, min: 1000, max: 1000000, step: 1000, title: ko ? "검증 출력 최대 바이트" : "Max Verifier Output Bytes", desc: ko ? "검증 명령 출력에서 수집할 최대 바이트 수입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Max bytes captured from verifier output. (VS Code compatibility only — not applied in Desktop)", def: 100000 },
      { cat: "goal", key: "goal.decisionScoreThreshold", type: "number", inert: true, min: 0, max: 1, step: 0.05, title: ko ? "Goal 판정 점수 임계값" : "Decision Score Threshold", desc: ko ? "완료 수락 판정에 필요한 최소 점수(0~1)입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Minimum score threshold (0-1). (VS Code compatibility only — not applied in Desktop)", def: 0.75 },

      // 7) Plan · 모호성 게이트 · 병렬
      { cat: "plan", key: "plan.maxPhases", type: "number", min: 1, max: 99, step: 1, title: ko ? "Plan 최대 단계 수" : "Plan Max Phases", desc: ko ? "/plan-execute 분해 시 허용할 최대 단계 수입니다." : "Maximum phases in a plan.", def: 8 },
      { cat: "plan", key: "plan.phaseMaxIterations", type: "number", min: 1, max: 999, step: 1, title: ko ? "단계별 최대 반복 횟수" : "Phase Max Iterations", desc: ko ? "각 계획 단계가 사용할 수 있는 최대 반복 횟수입니다." : "Max iterations per plan phase.", def: 40 },
      { cat: "plan", key: "plan.planTokenBudget", type: "number", inert: true, min: 1000, max: 10000000, step: 10000, title: ko ? "Plan 총 토큰 예산" : "Plan Token Budget", desc: ko ? "계획 실행 전체에 할당할 토큰 예산입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Total token budget for /plan-execute. (VS Code compatibility only — not applied in Desktop)", def: 200000 },
      { cat: "plan", key: "plan.maxConsecutivePhasePauses", type: "number", inert: true, min: 1, max: 99, step: 1, title: ko ? "최대 연속 단계 일시중지" : "Max Consecutive Phase Pauses", desc: ko ? "단계 일시중지가 연속 허용되는 최대 횟수입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Max consecutive paused phases. (VS Code compatibility only — not applied in Desktop)", def: 99 },
      { cat: "plan", key: "plan.confirmDecomposition", type: "boolean", title: ko ? "분해 결과 확인 받기" : "Confirm Decomposition", desc: ko ? "계획 분해 후 실행 전 사용자 확인을 요청합니다." : "Ask confirmation after decomposing plan.", def: true },
      { cat: "plan", key: "plan.decisionPolicy", type: "enum", inert: true, choices: enums.planDecisionPolicy || ["auto", "ask", "always"], title: ko ? "Plan 의사결정 정책" : "Plan Decision Policy", desc: ko ? "단계 전환·결정 게이트 처리 정책입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Decision gate policy. (VS Code compatibility only — not applied in Desktop)", def: "auto" },
      { cat: "plan", key: "plan.llmDecomposition", type: "boolean", title: ko ? "LLM 기반 계획 분해" : "LLM Decomposition", desc: ko ? "목표를 LLM 으로 단계별 작업으로 자동 분해합니다." : "Use LLM to decompose objectives.", def: true },
      { cat: "plan", key: "plan.noToolRetryAttempts", type: "number", inert: true, min: 0, max: 99, step: 1, title: ko ? "도구 미호출 재시도 횟수" : "No-Tool Retry Attempts", desc: ko ? "실행 단계에서 도구 호출이 없을 때 재시도할 횟수입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Retries when phase makes no tool calls. (VS Code compatibility only — not applied in Desktop)", def: 10 },
      { cat: "plan", key: "plan.decomposeMaxIterations", type: "number", inert: true, min: 1, max: 99, step: 1, title: ko ? "분해 최대 반복 횟수" : "Decompose Max Iterations", desc: ko ? "계획 분해 과정에서 허용할 최대 반복 수입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Max iterations for decomposition. (VS Code compatibility only — not applied in Desktop)", def: 50 },
      { cat: "plan", key: "plan.graphTraceEvents", type: "boolean", inert: true, title: ko ? "계획 그래프 트레이스 이벤트" : "Graph Trace Events", desc: ko ? "계획 그래프 노드 전이 이벤트를 기록·표시합니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Emit plan graph trace events. (VS Code compatibility only — not applied in Desktop)", def: true },
      { cat: "plan", key: "planFirst.planPath", type: "string", inert: true, title: ko ? "기본 계획 파일 경로" : "Plan-First File Path", desc: ko ? "Plan-First 워크플로에서 읽고 쓸 계획 문서 경로입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Default plan markdown file path. (VS Code compatibility only — not applied in Desktop)", def: "plan/current-plan.md" },
      { cat: "plan", key: "ambiguityGate.enabled", type: "boolean", inert: true, title: ko ? "모호성 게이트 활성화" : "Enable Ambiguity Gate", desc: ko ? "요구가 모호할 때 실행 전 명확화 질문을 수행합니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Detect ambiguous goals before running. (VS Code compatibility only — not applied in Desktop)", def: true },
      { cat: "plan", key: "ambiguityGate.threshold", type: "number", inert: true, min: 0, max: 1, step: 0.05, title: ko ? "모호성 게이트 임계값" : "Ambiguity Threshold", desc: ko ? "이 점수 이상으로 모호하면 명확화를 요청합니다(0~1). (VS Code 호환 전용 · 데스크톱 미적용)" : "Ambiguity trigger threshold. (VS Code compatibility only — not applied in Desktop)", def: 0.4 },
      { cat: "plan", key: "ambiguityGate.maxRounds", type: "number", inert: true, min: 1, max: 99, step: 1, title: ko ? "모호성 인터뷰 최대 라운드" : "Ambiguity Max Rounds", desc: ko ? "대화형 명확화 질문 최대 횟수입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Max clarification rounds. (VS Code compatibility only — not applied in Desktop)", def: 6 },
      { cat: "plan", key: "ambiguityGate.autonomousMaxRounds", type: "number", inert: true, min: 1, max: 99, step: 1, title: ko ? "자율 인터뷰 최대 라운드" : "Autonomous Max Rounds", desc: ko ? "자율 모드에서 수행하는 최대 명확화 라운드입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Max autonomous interview rounds. (VS Code compatibility only — not applied in Desktop)", def: 6 },
      { cat: "plan", key: "backgroundTasks.defaultConcurrency", type: "number", min: 1, max: 16, step: 1, title: ko ? "백그라운드 작업 기본 동시성" : "Background Concurrency", desc: ko ? "동시에 실행할 수 있는 백그라운드 워커 수입니다." : "Default background task concurrency.", def: 2 },
      { cat: "plan", key: "parallelAgents.allowNonGit", type: "boolean", title: ko ? "비-Git 폴더에서도 병렬 에이전트 허용" : "Allow Non-Git Parallel Agents", desc: ko ? "커밋이 있는 Git 저장소가 아니어도 위임을 허용합니다. 이때 하위 에이전트는 빈 폴더에서 시작해 프로젝트 파일을 보지 못합니다." : "Allow delegation without a git repository with commits. The sub-agent then starts in an empty folder and cannot see project files.", def: false },
      { cat: "plan", key: "multiEdit.enabled", type: "boolean", inert: true, title: ko ? "Multi-Edit 모드 활성화" : "Enable Multi-Edit", desc: ko ? "병렬 다중 에이전트 편집(multi-edit)을 활성화합니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Enable parallel multi-edit. (VS Code compatibility only — not applied in Desktop)", def: false },
      { cat: "plan", key: "multiEdit.maxAgents", type: "number", min: 1, max: 16, step: 1, title: ko ? "Multi-Edit 최대 에이전트 수" : "Multi-Edit Max Agents", desc: ko ? "병렬 편집 시 동시에 띄울 최대 하위 에이전트 수입니다." : "Max concurrent multi-edit agents.", def: 2 },
      { cat: "plan", key: "multiEdit.maxConsecutiveAgentFailures", type: "number", inert: true, min: 1, max: 99, step: 1, title: ko ? "Multi-Edit 최대 연속 실패" : "Max Consecutive Agent Failures", desc: ko ? "하위 에이전트 연속 실패 허용 한도입니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Max consecutive agent failures. (VS Code compatibility only — not applied in Desktop)", def: 3 },

      // 8) 훅 · Think 예산
      { cat: "hooks", key: "hooks.timeoutMs", type: "number", min: 100, max: 600000, step: 1000, title: ko ? "훅 실행 타임아웃 (ms)" : "Hooks Timeout (ms)", desc: ko ? "라이프사이클 훅 명령의 최대 실행 시간(ms)입니다." : "Lifecycle hook timeout in ms.", def: 30000 },
      { cat: "hooks", key: "hooks.contextInjection.maxCharsPerFile", type: "number", optional: true, min: 500, max: 200000, step: 1000, title: ko ? "컨텍스트 주입 파일당 최대 글자 수" : "Max Chars Per Injected File", desc: ko ? "AGENTS.md 같은 지침 파일 1개당 최대 글자 수입니다. 비워 두면 작업 폴더의 파일은 20,000자, 하위 폴더에서 찾은 파일은 4,000자입니다." : "Maximum characters per instruction file such as AGENTS.md. Empty = 20,000 for the work folder files, 4,000 for files found in subfolders.", def: "" },
      { cat: "hooks", key: "hooks.contextInjection.maxTotalChars", type: "number", min: 1000, max: 500000, step: 1000, title: ko ? "컨텍스트 주입 총 최대 글자 수" : "Max Total Injected Chars", desc: ko ? "컨텍스트 주입 전체 합계 최대 글자 수입니다." : "Max total injected characters.", def: 80000 },
      { cat: "hooks", key: "hooks.contextInjection.injectReadme", type: "boolean", title: ko ? "README.md 자동 주입" : "Inject README.md", desc: ko ? "작업공간 루트의 README.md 를 시스템 프롬프트에 자동 포함합니다." : "Auto-inject workspace README.md.", def: false },
      { cat: "hooks", key: "hooks.toolOutputTruncator.maxOutputChars", type: "number", min: 1000, max: 2000000, step: 1024, title: ko ? "도구 출력 절단 임계 글자 수" : "Tool Output Truncator Max Chars", desc: ko ? "이 글자 수를 넘는 도구 출력은 요약 봉투로 절단됩니다." : "Max chars before tool output gating.", def: 20000 },
      { cat: "hooks", key: "hooks.sessionRecovery.todoContinuation.enabled", type: "boolean", title: ko ? "미완료 TODO 이어가기 복구" : "Todo Continuation Recovery", desc: ko ? "남은 TODO 항목이 있을 때 세션 복구를 안내합니다." : "Enable todo continuation recovery.", def: true },
      { cat: "hooks", key: "hooks.sessionRecovery.emptyResponseRecovery.enabled", type: "boolean", title: ko ? "빈 응답 자동 복구" : "Empty Response Recovery", desc: ko ? "모델이 빈 응답을 반환했을 때 자동 복구를 시도합니다." : "Recover from empty LLM responses.", def: true },
      { cat: "hooks", key: "hooks.thinkMode.enabled", type: "boolean", title: ko ? "Think 모드 활성화" : "Enable Think Mode", desc: ko ? "확장 사고(Extended Thinking / reasoning_effort) 기능을 허용합니다." : "Enable Think Mode / reasoning budgets.", def: true },
      { cat: "hooks", key: "hooks.thinkMode.highBudget", type: "number", optional: true, min: 1000, max: 1000000, step: 1024, title: ko ? "Think High 토큰 예산" : "Think High Budget", desc: ko ? "xHigh/High 단계에서 사용할 사고 토큰 예산입니다. 비워 두면 최대 출력 토큰에 맞춰 자동으로 정합니다." : "Thinking token budget (empty = automatic) for high.", def: "" },
      { cat: "hooks", key: "hooks.thinkMode.mediumBudget", type: "number", optional: true, min: 1000, max: 1000000, step: 1024, title: ko ? "Think Medium 토큰 예산" : "Think Medium Budget", desc: ko ? "Medium/Auto 단계에서 사용할 사고 토큰 예산입니다. 비워 두면 최대 출력 토큰에 맞춰 자동으로 정합니다." : "Thinking token budget (empty = automatic) for medium.", def: "" },
      { cat: "hooks", key: "hooks.thinkMode.minimalBudget", type: "number", optional: true, min: 100, max: 1000000, step: 512, title: ko ? "Think Low/Minimal 토큰 예산" : "Think Minimal Budget", desc: ko ? "Low 단계에서 사용할 사고 토큰 예산입니다. 비워 두면 최대 출력 토큰에 맞춰 자동으로 정합니다." : "Thinking token budget (empty = automatic) for low.", def: "" },

      // 9) 통합 · MCP 서버
      { cat: "mcp", key: "integrations.mcp.enabled", type: "boolean", title: ko ? "MCP 통합 활성화" : "Enable MCP Integration", desc: ko ? "외부 MCP 서버 연결 및 도구 브리지를 활성화합니다." : "Enable Model Context Protocol servers.", def: true },
      { cat: "mcp", key: "integrations.mcp.startOnDemand", type: "boolean", title: ko ? "MCP 서버를 쓸 때만 켜기" : "Start MCP Servers Only When Used", desc: ko ? "도구 목록을 기억해 두고, AI 가 도구를 부를 때 그 서버를 켭니다. 메모리를 아끼는 대신 첫 호출은 서버가 켜질 때까지 기다립니다. 끄면 앱을 열 때 모두 켜서 계속 유지합니다. 한 서버만 계속 켜 두려면 🔗 MCP 창에서 그 서버를 '항상 켜 두기'로 저장하세요." : "Remembers each server's tools and starts the server when the AI calls one. Saves memory; the first call waits for the server to start. When off, every server starts with the app and stays on. To keep just one server on, mark it 'Always on' in the 🔗 MCP window.", def: true },
      { cat: "mcp", key: "integrations.mcp.idleMinutes", type: "number", min: 0, max: 1440, step: 1, title: ko ? "쓰던 MCP 서버를 끄기까지 (분)" : "Stop a Used MCP Server After (minutes)", desc: ko ? "마지막으로 쓴 뒤 이 시간이 지나면 끄고, 다시 부르면 켭니다. 0 이면 끄지 않습니다. 실행이 도는 동안과, 서버가 띄운 프로그램(브라우저 등)이 있는 동안에는 끄지 않습니다." : "A server is stopped this long after its last use and started again when called. 0 = never. Servers stay on while a run is going or while a program they opened (such as a browser) is running.", def: 10 },
      { cat: "mcp", key: "integrations.mcp.defaultRequestTimeoutMs", type: "number", min: 1000, max: 600000, step: 1000, title: ko ? "MCP 기본 요청 타임아웃 (ms)" : "MCP Default Request Timeout (ms)", desc: ko ? "개별 타임아웃이 없는 MCP 서버의 기본 타임아웃입니다." : "Default timeout for MCP requests.", def: 30000 },
      { cat: "mcp", key: "integrations.mcp.passImages", type: "boolean", title: ko ? "MCP 도구가 돌려준 이미지를 모델에 보이기" : "Pass MCP Tool Images to the Model", desc: ko ? "켜면 MCP 도구(예: 브라우저 스크린샷)가 돌려준 png·jpeg 그림이 모델 서버로 전송됩니다. 이미지를 받는 모델·서버가 필요하고(글 전용 모델은 서버가 오류를 낼 수 있습니다), 원격 서버로는 visionInput 이 on 일 때만 갑니다. 서브 에이전트·스킬 MCP 는 해당되지 않습니다." : "When on, png/jpeg images returned by MCP tools (e.g. a browser screenshot) are sent to the model server. Needs a model and server that accept images (a text-only model may make the server return an error). A remote server only receives them when visionInput is on. Sub-agents and skill MCP are not affected.", def: false },
      { cat: "mcp", key: "integrations.mcp.servers", type: "mcpServers", title: ko ? "MCP 서버 목록 (ON/OFF + JSON)" : "MCP Servers", desc: ko ? "Playwright, Filesystem, Excel, PowerPoint, REA 등 MCP 서버를 켜고 끄거나 JSON 을 편집합니다." : "Configure MCP servers list.", def: [] },
      { cat: "mcp", key: "integrations.plugins.enabled", type: "boolean", title: ko ? "플러그인 통합 활성화" : "Enable Plugins", desc: ko ? "사용자 정의 플러그인 매니페스트 및 도구를 로드합니다." : "Enable plugin loader.", def: true },
      { cat: "mcp", key: "integrations.claudeCompat.autoLoadGlobalPlugins", type: "boolean", title: ko ? "전역 Claude 플러그인·MCP 자동 로드 (~/.claude)" : "Auto-load Global Claude Plugins & MCP (~/.claude)", desc: ko ? "사용자 홈(~/.claude/plugins, ~/.claude.json)의 Claude Code 플러그인·스킬·MCP를 모든 작업공간에서 자동 활성화합니다. 끄면 로컬(.claude/, .mcp.json)만 로드해 시작 속도와 토큰 사용량을 줄입니다." : "Automatically load global ~/.claude plugins, skills, and MCP servers in every workspace. Keep off for faster startup and smaller prompts.", def: false },
      { cat: "mcp", key: "integrations.webSearch.enabled", type: "boolean", title: ko ? "웹 검색(web_search) 활성화" : "Enable Web Search", desc: ko ? "AI 가 web_search 도구를 쓸 수 있게 합니다. 켜면 검색어가 인터넷의 검색 서비스로 나갑니다." : "Lets the AI use the web_search tool. When on, search words are sent to an internet search service.", def: false },
      { cat: "mcp", key: "integrations.github.enabled", type: "boolean", inert: true, title: ko ? "GitHub 통합 활성화" : "Enable GitHub Integration", desc: ko ? "GitHub 연동 기능을 활성화합니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Enable GitHub integration. (VS Code compatibility only — not applied in Desktop)", def: true },

      // 10) Second Brain · 스킬
      { cat: "brain", key: "secondBrain.enabled", type: "boolean", title: ko ? "Second Brain 활성화" : "Enable Second Brain", desc: ko ? "Obsidian / OKF 볼트 연동 및 개념 노트 기능을 켭니다." : "Enable Second Brain vault.", def: false },
      { cat: "brain", key: "secondBrain.path", type: "string", title: ko ? "Second Brain 볼트 경로" : "Second Brain Vault Path", desc: ko ? "Obsidian 볼트 또는 노트 저장 폴더 경로입니다." : "Local vault directory path.", def: "" },
      { cat: "brain", key: "secondBrain.contextInjectEnabled", type: "boolean", title: ko ? "Second Brain 자동 컨텍스트 주입" : "Second Brain Auto Context Inject", desc: ko ? "질문과 관련된 볼트 노트를 시스템 프롬프트에 자동 주입합니다." : "Inject relevant vault notes into prompts.", def: false },
      { cat: "brain", key: "secondBrain.autoIndexUsedFiles", type: "boolean", title: ko ? "사용한 파일 자동 색인" : "Auto Index Used Files", desc: ko ? "대화 중 참조한 파일을 볼트 색인에 자동 반영합니다." : "Auto-index files used during runs.", def: true },
      { cat: "brain", key: "secondBrain.retrieval.mode", type: "enum", choices: enums.secondBrainRetrievalMode || ["vectorless", "vector", "hybrid"], title: ko ? "Second Brain 검색 모드" : "Retrieval Mode", desc: ko ? "볼트 노트 검색 방식(vectorless / vector / hybrid)을 선택합니다." : "Vault retrieval algorithm.", def: "hybrid" },
      { cat: "brain", key: "secondBrain.compile.extractEntities", type: "boolean", inert: true, title: ko ? "컴파일 시 엔티티 자동 추출" : "Compile Extract Entities", desc: ko ? "이 설정을 쓰는 곳이 없습니다." : "Nothing uses this setting.", def: false },
      { cat: "brain", key: "secondBrain.obsidian.writeObsidianConfig", type: "boolean", title: ko ? "Obsidian 설정 파일 기록" : "Write Obsidian Config", desc: ko ? "볼트 초기화 시 .obsidian 설정을 함께 기록합니다." : "Write Obsidian config metadata.", def: true },
      { cat: "brain", key: "skills.paths", type: "stringArray", title: ko ? "추가 스킬 경로 목록 (skills.paths)" : "Skill Paths (skills.paths)", desc: ko ? "한 줄에 하나씩 SKILL.md 파일 또는 스킬 폴더 경로를 입력합니다." : "One skill file/directory path per line.", def: [] },
      { cat: "brain", key: "skills.gstack.upgradeEnabled", type: "boolean", inert: true, title: ko ? "gstack 스킬 업그레이드 허용" : "gstack Upgrade Enabled", desc: ko ? "번들 gstack 워크플로 스킬 업그레이드 확인을 허용합니다. (VS Code 호환 전용 · 데스크톱 미적용)" : "Allow gstack skill upgrades. (VS Code compatibility only — not applied in Desktop)", def: true },

      // 11) 데스크톱 제어 (plan_skydive) — 화면을 읽는다. 켜기 전까지 도구는 모델에 보이지 않는다.
      { cat: "desktop", key: "desktop.enabled", type: "boolean", title: ko ? "데스크톱 제어 사용" : "Enable Desktop Control", desc: ko ? "켜면 모델이 화면을 캡처해 볼 수 있습니다(실행당 한 번 동의를 묻습니다. 단 AUTO 모드에서는 묻지 않습니다). 화면이 서버로 전송되므로 로컬 서버를 권장합니다. Windows 전용입니다." : "Lets the model take screenshots of your screen (asks once per run, except in AUTO mode which never asks). The screen is sent to the model server — a local server is recommended. Windows only.", def: false },
      { cat: "desktop", key: "desktop.executionMode", type: "enum", choices: ["drive", "dry-run", "background"], title: ko ? "실행 모드" : "Execution Mode", desc: ko ? "drive: 실제로 클릭·입력합니다. dry-run: 화면을 읽고 계획과 위험 판정만 만들며 아무것도 보내지 않습니다. background: 승인한 앱 창 하나만 보고, 마우스 포인터와 앞 창을 건드리지 않고 조작합니다(일부 앱은 반응하지 않습니다). 한 번만 시험하려면 채팅에 /desktop dry-run <요청> 을 입력합니다." : "drive: really clicks and types. dry-run: reads the screen and only builds the plan and risk check — nothing is sent. background: sees only the one app window you approve and controls it without moving the pointer or the foreground window (some apps ignore this). For a single try, type /desktop dry-run <request>.", def: "drive" },
      { cat: "desktop", key: "desktop.dryRunAskCard", type: "boolean", title: ko ? "Dry-run 에서도 승인 카드" : "Approval Card in Dry-run", desc: ko ? "Dry-run 에서도 입력 승인 카드를 띄워 화면 흐름을 연습합니다. 허용해도 입력은 보내지 않습니다." : "Show the input approval card in dry-run to rehearse the flow. Allowing still sends nothing.", def: false },
      { cat: "desktop", key: "desktop.foldHostWindow", type: "boolean", title: ko ? "제어 중 창 접기" : "Fold Window While Controlling", desc: ko ? "화면을 제어하는 동안 앱 창을 화면 위쪽의 작은 띠로 접습니다. 승인 카드·질문이 오거나 실행이 끝나면 다시 펼칩니다." : "Shrinks the app window to a small strip at the top while the screen is being controlled. It opens again for approval cards, questions and when the run ends.", def: false },
      { cat: "desktop", key: "desktop.keepImages", type: "number", min: 1, max: 3, step: 1, title: ko ? "유지할 화면 이미지 수" : "Screenshots Kept in Context", desc: ko ? "이미지가 온 차례를 최근 몇 번까지 대화에 남길지 정합니다(한 차례에 최대 4장). 늘릴수록 토큰을 더 씁니다." : "How many recent turns with images stay in the conversation (up to 4 images per turn). More costs more tokens.", def: 1 },
      { cat: "desktop", key: "desktop.maxImageEdge", type: "number", min: 768, max: 2048, step: 64, title: ko ? "화면 이미지 최대 변 (px)" : "Max Screenshot Edge (px)", desc: ko ? "모델에 보내는 화면 이미지의 긴 변 상한입니다." : "Upper bound for the long edge of the screenshot sent to the model.", def: 1440 },
      { cat: "desktop", key: "desktop.imageFormat", type: "enum", choices: ["jpeg", "png"], title: ko ? "화면 이미지 형식" : "Screenshot Format", desc: ko ? "jpeg: 작고 빠릅니다. png: 글자가 더 또렷하지만 큽니다." : "jpeg: smaller and faster. png: crisper text but larger.", def: "jpeg" },
      { cat: "desktop", key: "desktop.deltaCrop", type: "boolean", title: ko ? "연속 화면은 바뀐 부분만" : "Send Only Changed Areas", desc: ko ? "desktop_watch 의 중간 장면을 바뀐 영역만 잘라 보냅니다. 토큰을 아낍니다." : "desktop_watch sends only the changed area for the frames in between. Saves tokens.", def: true },
      { cat: "desktop", key: "desktop.experimentalUnix", type: "boolean", title: ko ? "macOS·Linux 화면 제어(실험)" : "macOS/Linux Control (Experimental)", desc: ko ? "macOS·Linux 드라이버를 켭니다. 실제 기기에서 확인하지 않았습니다. Windows 에서는 아무 영향이 없습니다." : "Enables the macOS and Linux drivers. They have not been run on real machines. No effect on Windows.", def: false },
      { cat: "desktop", key: "desktop.visionSpeed", type: "enum", choices: ["fast", "balanced", "detail"], title: ko ? "화면 인식 속도" : "Vision Speed", desc: ko ? "fast: 긴 변 1024px 이하로 줄여 빠릅니다. detail: 1920px 이상으로 보내 작은 글자를 읽습니다. balanced: 위의 최대 변을 씁니다." : "fast: at most 1024px. detail: at least 1920px for small text. balanced: uses the max edge above.", def: "balanced" },
      { cat: "desktop", key: "desktop.askBefore", type: "enum", choices: ["matters", "every"], title: ko ? "입력 전에 묻는 정도" : "Ask Before Input", desc: ko ? "matters: 글자 입력, 읽을 수 없는 컨트롤의 클릭, 위험해 보이는 이름의 클릭 등 중요한 입력만 묻습니다(이름이 읽히는 일반 버튼의 중심 클릭은 묻지 않습니다). every: 이동·대기·스크롤을 뺀 거의 모든 입력 전에 묻습니다. 어느 쪽이든 묶음마다 새로 묻고, 한 번 허용했다고 기억하지 않습니다. AUTO 모드에서는 어느 쪽이든 묻지 않습니다." : "matters: ask before typing, clicks on controls that cannot be read, and clicks whose name looks risky (a click on the center of a readable plain button is not asked). every: ask before nearly every input except moves, waits and scrolls. Either way each batch asks again — approvals are never remembered.", def: "matters" },
      { cat: "desktop", key: "desktop.approvalTimeoutMs", type: "number", min: 5000, max: 120000, step: 1000, title: ko ? "입력 승인 대기 시간 (ms)" : "Input Approval Wait (ms)", desc: ko ? "이 시간 안에 답이 없으면 거부로 처리하고 아무것도 보내지 않습니다. (AUTO 모드에서는 입력 승인을 묻지 않으므로 적용되지 않습니다.)" : "If nobody answers in this time the request is denied and nothing is sent. (Not used in AUTO mode, which does not ask.)", def: 24000 },
      { cat: "desktop", key: "desktop.shareControlNames", type: "boolean", title: ko ? "컨트롤 이름을 모델에 보내기" : "Share Control Names", desc: ko ? "누른 버튼·메뉴의 이름을 모델에 알려 줍니다. 승인 카드에는 이 설정과 상관없이 이름이 보입니다. 입력 칸·비밀번호 칸의 내용은 켜도 읽지 않습니다." : "Tells the model the names of the buttons and menu items it clicked. The approval card always shows the name. Text and password field contents are never read.", def: false }
    ];
    // plan/09 D-1: 엔진이 한 곳도 읽지 않는 설정(`inert: true`)은 편집기에서 숨긴다 — 켜 두면 동작할 것처럼 보이는데
    // 아무 일도 하지 않기 때문이다. 이미 저장된 값은 건드리지 않는다(저장은 바뀐 항목만 보낸다).
    // `alias: true` 는 다른 항목과 같은 설정(엔진의 `SETTING_NAMES`)이라 숨긴다.
    var SCHEMA = SCHEMA_ALL.filter(function (spec) { return !spec.inert; }).filter(function (spec) { return !spec.alias; });
    SCHEMA_ALL.forEach(function (spec) { settingTitles[spec.key] = spec.title; });

    // 현재 값 상태 맵 (UI와 JSON 편집기 간 단일 진실 원천)
    var state = {};
    function loadStateFromReport(src) {
      SCHEMA.forEach(function (spec) {
        if (spec.key === "apiKey") {
          state[spec.key] = "";
          return;
        }
        var raw = getByPath(src, spec.key, undefined);
        // 파일에 모드가 없으면 엔진이 쓰는 값(환경 변수 · .env)을 보인다. 빈 글은 적어 둔 값을 쓸 수 없다는 뜻이다.
        if (raw === undefined && (spec.key === "mode" || spec.key === "permissionMode")) raw = (src._effective || {})[spec.key];
        if (raw === undefined) {
          state[spec.key] = Array.isArray(spec.def) ? spec.def.slice() : spec.def;
        } else {
          state[spec.key] = canonicalChoice(spec, raw);
        }
      });
    }
    /** 엔진은 선택 항목의 대소문자와 앞뒤 공백을 가리지 않는다 — 같은 값이면 목록의 글자로 바꾼다. */
    function canonicalChoice(spec, value) {
      if (spec.type !== "enum" || typeof value !== "string") return value;
      var same = (spec.choices || []).filter(function (c) { return String(c).toLowerCase() === value.trim().toLowerCase(); });
      return same.length ? same[0] : value;
    }
    loadStateFromReport(report);
    var effNow = report._effective;
    if (effNow && effNow.baseUrl && (effNow.baseUrl !== state.baseUrl || (effNow.model || "") !== (state.model || ""))) {
      effNote.textContent = (ko ? "⚠ 환경변수/.env 가 아래 값을 덮어써 실제로는 이 서버를 씁니다: " : "⚠ Environment variables / .env override the values below; the engine really uses: ") +
        effNow.baseUrl + (effNow.model ? " · " + effNow.model : "");
      effNote.style.display = "";
    }
    // 폴더 칸은 화면이 현재 폴더로 맞추기도 하므로 직접 고쳤을 때만 변경으로 본다.
    function comparableState() { return JSON.stringify(Object.assign({}, state, { workspace: "" })); }
    var openedState = comparableState();
    // 저장은 여기서 달라진 항목만 보낸다 — 화면의 기본값을 설정 파일에 굳히지 않는다 (35차 QA BUG-008).
    var openedValues = JSON.parse(JSON.stringify(state));
    var openedWorkspace = state.workspace;
    // JSON 칸에 문법이 틀린 글이 남아 있는 항목 — 저장을 막는다 (35차 QA BUG-030). 칸이 다시 그려지면(상태로 되돌려지면) 비운다.
    var invalidJson = {};
    var workspaceTyped = false;
    var jsonShown = "";

    // ── 본문 Split Pane (좌측 카테고리 + 우측 항목 리스트) + JSON 편집기 ──
    var body = el("div", { class: "connect-vsc-body" });
    var sidebar = el("nav", { class: "connect-vsc-sidebar", "aria-label": ko ? "설정 카테고리" : "Settings categories" });
    var content = el("div", { class: "connect-vsc-content" });
    body.appendChild(sidebar);
    body.appendChild(content);
    box.appendChild(body);

    var jsonWrap = el("div", { class: "connect-vsc-json-wrap" });
    var jsonHint = el("div", { class: "connect-desktop-hint" },
      ko
        ? "VS Code 설정 내보내기(connect-code-settings-*.json)와 동일한 JSON 형식입니다. 직접 수정하거나 파일을 불러온 뒤 'UI에 반영' 또는 '전체 설정 저장'을 누르세요."
        : "VS Code compatible connect-code-settings JSON. Edit directly and apply or save."
    );
    var jsonArea = el("textarea", { class: "connect-vsc-json-area", spellcheck: "false" });
    var jsonBar = el("div", { class: "connect-desktop-actions", style: "justify-content:flex-start;margin-top:0" });
    var applyJsonToUiBtn = el("button", { type: "button", class: "connect-desktop-btn" },
      ko ? "☰ JSON 변경사항을 UI에 반영" : "☰ Apply JSON to UI"
    );
    jsonBar.appendChild(applyJsonToUiBtn);
    jsonWrap.appendChild(jsonHint);
    jsonWrap.appendChild(jsonArea);
    jsonWrap.appendChild(jsonBar);
    box.appendChild(jsonWrap);

    var activeCat = "all";
    var jsonMode = false;
    var navButtons = {};
    var navCounts = {};

    // 에이전트 · MCP · A2A 인라인 설정 상태 (Settings 모달의 "에이전트 · A2A" 탭용)
    var pendingSettingsMessage = null;
    var agentsState = {
      loaded: false,
      loading: false,
      dirty: false,
      config: null,
      loadWarning: null,
      localA2aServer: null,
      availableSkills: [],
      availableMcpServers: [],
      agentCards: {},
      recentA2aTasks: [],
      verifyMap: {},
      verifySeq: 0,
      latestVerifySeq: {},
      saving: null,     // 답을 기다리는 저장 — 그동안에는 다시 보내지 않는다
      sent: null,       // 마지막으로 저장을 맡긴 내용(이 탭의 저장 · 관리 창에 넘긴 편집). 답이 오면 그 뒤에 고친 것이 있는지 견준다
      saveAgain: false, // 저장이 가는 중에 [전체 설정 저장] 을 눌렀다 — 그 뒤의 편집도 저장해야 한다
      saveBtn: null
    };
    // `savedRevision` 은 내용이 아니라 파일을 가리키는 값이다 — 저장이 거절되면 그것만 바뀐다.
    function agentsText() {
      return JSON.stringify(Object.assign({}, agentsState.config, { savedRevision: undefined }));
    }
    // 칸을 쓰는 중에 다시 그리면 초점과 조합 중인 글자가 사라지고, 객체를 바꾸면 그 칸이 버려진 객체를 고친다.
    function agentFieldInUse() {
      var a = document.activeElement;
      return activeCat === "agents" && Boolean(a && content.contains(a) && a.matches("textarea, select, input:not([type=checkbox])"));
    }
    function redrawAgents() {
      if (activeCat === "agents" && !agentFieldInUse()) renderList();
      else if (navCounts.agents && agentsState.config) {
        navCounts.agents.textContent = String(1 + (agentsState.config.sub_agents || []).length);
      }
    }
    // 답이 끝내 오지 않으면 "불러오는 중" 에 갇히지 않게 다시 부를 단추를 보인다(저장과 같은 15초).
    function askForAgents() {
      if (!post({ type: "agentManager:get" })) return false;
      agentsState.loading = true;
      agentsState.late = false;
      var asked = agentsState.asked = {};
      setTimeout(function () {
        if (agentsState.asked !== asked || !agentsState.loading || window.__connectDesktopSettingsAgents !== agentsHost) return;
        agentsState.late = true;
        redrawAgents();
      }, 15000);
      return true;
    }
    // [전체 설정 저장] 이 에이전트 저장에서 멈췄다.
    function stopFullSave() {
      pendingSettingsMessage = null;
      agentsState.saveAgain = false;
      closingAfterSettingsSave = false;
      var btn = modal && modal.querySelector(".connect-vsc-footer .primary");
      if (btn) btn.disabled = false;
    }
    function saveAgents() {
      var saving = agentsState.saving = {};
      agentsState.sent = agentsText();
      if (!post({ type: "agentManager:save", config: agentsState.config })) {
        agentsState.saving = null;
        return false;
      }
      if (agentsState.saveBtn) agentsState.saveBtn.disabled = true;
      // 답이 끝내 오지 않아도 단추는 다시 눌려야 한다(관리 창과 같은 15초).
      setTimeout(function () {
        if (agentsState.saving !== saving || window.__connectDesktopSettingsAgents !== agentsHost) return;
        agentsState.saving = null;
        if (agentsState.saveBtn) agentsState.saveBtn.disabled = false;
        stopFullSave();
        setStatus(ko ? "저장 응답이 오지 않았습니다. 다시 저장해 주세요." : "No answer to the save. Save again.", true);
      }, 15000);
      return true;
    }
    var agentsHost = window.__connectDesktopSettingsAgents = {
      onConfigLoaded: function (data) {
        agentsState.loading = false;
        agentsState.late = !(data && data.config);
        if (data && data.config) {
          agentsState.loaded = true;
          // 관리 창을 열 때도 이 답이 온다 — 저장하지 않은 편집은 덮지 않고 아래의 보조 정보만 새로 받는다.
          if (!agentsState.config || (!agentsState.dirty && !agentFieldInUse())) {
            agentsState.config = data.config;
            agentsState.config.a2a = Object.assign({
              enabled: true,
              verify_cards_before_dispatch: false,
              local_server_enabled: false,
              local_server_port: 18790,
              record_task_log: true
            }, agentsState.config.a2a || {});
            agentsState.dirty = false;
          }
          agentsState.loadWarning = data.loadWarning || null;
          agentsState.localA2aServer = data.localA2aServer || null;
          agentsState.availableSkills = Array.isArray(data.availableSkills) ? data.availableSkills : [];
          agentsState.profiles = Array.isArray(data.profiles) ? data.profiles : [];
          agentsState.appServer = data.appServer || {};
          agentsState.availableMcpServers = Array.isArray(data.availableMcpServers) ? data.availableMcpServers : [];
          agentsState.builtins = Array.isArray(data.builtinAgents) ? data.builtinAgents : [];
          agentsState.agentCards = (data.agentCards && typeof data.agentCards === "object") ? data.agentCards : {};
          agentsState.recentA2aTasks = Array.isArray(data.recentA2aTasks) ? data.recentA2aTasks : [];
        }
        redrawAgents();
      },
      onConfigSaved: function (res) {
        agentsState.saving = null;
        if (agentsState.saveBtn) agentsState.saveBtn.disabled = false;
        if (res && res.ok) {
          // 저장을 맡긴 뒤에 고친 내용이 있으면 화면을 덮지 않는다.
          var ours = agentsState.sent !== null;
          var edited = Boolean(agentsState.dirty && agentsState.config) && agentsText() !== agentsState.sent;
          agentsState.sent = null;
          // 맡긴 적 없는 저장이면 옛 값을 둔다 — 다음 저장이 그쪽 변경을 묻지 않고 덮지 않게.
          if (agentsState.config && res.config && (ours || !edited)) agentsState.config.savedRevision = res.config.savedRevision;
          if (res.config && !edited && !agentFieldInUse()) agentsState.config = res.config;
          if (res.agentCards) agentsState.agentCards = res.agentCards;
          if (res.localA2aServer !== undefined) agentsState.localA2aServer = res.localA2aServer;
          agentsState.loadWarning = null;
          agentsState.dirty = edited;
          redrawAgents();
          if (pendingSettingsMessage) {
            var again = agentsState.saveAgain && edited;
            agentsState.saveAgain = false;
            if (again && saveAgents()) return;
            var nextMsg = pendingSettingsMessage;
            pendingSettingsMessage = null;
            if (!post(nextMsg)) {
              stopFullSave();
              setStatus(TEXT.noHost, true);
            }
            return;
          }
          if (edited) {
            if (ours) setStatus(ko ? "저장했습니다. 저장을 누른 뒤에 고친 내용은 아직 저장되지 않았습니다." : "Saved. Changes made after you pressed Save are not saved yet.", true);
          } else {
            setStatus(ko ? "에이전트 · MCP · A2A 설정이 저장되었습니다." : "Agents & A2A configuration saved.", false);
          }
        } else {
          // 다른 창이 먼저 저장해 거절됐으면 새 값을 받아 둔다 — 한 번 더 누르면 덮어쓴다.
          if (res && typeof res.savedRevision === "string" && agentsState.config) agentsState.config.savedRevision = res.savedRevision;
          var wasFullSave = !!pendingSettingsMessage;
          stopFullSave();
          if (wasFullSave && activeCat !== "agents") {
            activeCat = "agents";
            renderList();
          } else redrawAgents();
          setStatus((ko ? "에이전트 저장 실패: " : "Agent save failed: ") + ((res && (res.message || (res.errors && res.errors.join(" | ")))) || "error"), true);
        }
      },
      onA2aVerifyResult: function (res) {
        if (!res) return;
        var aid = res.agentId || "";
        if (typeof res.requestSeq === "number" && agentsState.latestVerifySeq[aid] && res.requestSeq < agentsState.latestVerifySeq[aid]) {
          if (Array.isArray(res.recentA2aTasks)) agentsState.recentA2aTasks = res.recentA2aTasks;
          return;
        }
        var r = res.result || res;
        agentsState.verifyMap[aid] = {
          pending: false,
          ok: !!r.ok,
          latencyMs: r.latencyMs != null ? r.latencyMs : r.latency_ms,
          message: r.message || res.message || ""
        };
        if (Array.isArray(res.recentA2aTasks)) agentsState.recentA2aTasks = res.recentA2aTasks;
        if (activeCat === "agents") renderList();
      },
      onA2aDiscoverResult: function (res) {
        if (!res) return;
        var aid = res.agentId || "";
        if (typeof res.requestSeq === "number" && agentsState.latestVerifySeq[aid] && res.requestSeq < agentsState.latestVerifySeq[aid]) {
          return;
        }
        var r = res.result || res;
        agentsState.verifyMap[aid] = {
          pending: false,
          ok: !!r.ok,
          latencyMs: r.latencyMs != null ? r.latencyMs : r.latency_ms,
          message: r.message || res.message || ""
        };
        if (activeCat === "agents") renderList();
      },
      onA2aTasksLoaded: function (res) {
        if (res && Array.isArray(res.tasks)) {
          agentsState.recentA2aTasks = res.tasks;
          if (activeCat === "agents") renderList();
        }
      }
    };

    CATEGORIES.forEach(function (c) {
      var btn = el("button", { type: "button", class: "connect-vsc-nav" });
      btn.appendChild(el("span", {}, c.label));
      var cnt = el("span", { class: "connect-vsc-nav-cnt" }, c.id === "agents" ? "A2A" : "0");
      btn.appendChild(cnt);
      btn.addEventListener("click", function () {
        activeCat = c.id;
        renderList();
      });
      navButtons[c.id] = btn;
      navCounts[c.id] = cnt;
      sidebar.appendChild(btn);
    });

    function buildExportJsonObject() {
      var settingsObj = {};
      SCHEMA.forEach(function (spec) {
        if (spec.key === "workspace" || spec.key === "apiKey") return;
        var v = state[spec.key];
        // 고르지 않은 선택 항목(적힌 값을 쓸 수 없음)도 뺀다 — 넣으면 다시 읽을 때 잘못된 값이라며 거절한다.
        if (v === "" && (spec.optional || spec.type === "enum" && (spec.choices || []).indexOf("") < 0)) return;
        settingsObj[spec.key] = v;
      });
      return {
        type: "connect-code-settings",
        version: window.__connectAppVersion || "1.0.10",
        exportedAt: new Date().toISOString(),
        settings: settingsObj
      };
    }

    // 글이 JSON 이 아닌 것과, JSON 이지만 값이 잘못된 것을 가려 말한다.
    function jsonProblem(err) {
      var what = err instanceof SyntaxError ? (ko ? "JSON 구문 오류: " : "Invalid JSON: ") : (ko ? "설정 값 오류: " : "Invalid setting: ");
      return what + err.message;
    }

    /** 파일에 설정 화면이 담지 못하는 항목이 있거나, 담을 수 있는 항목이 하나도 없는가. */
    function hasSettingsOutsideForm(rawText) {
      var parsed = JSON.parse(rawText.replace(/^\uFEFF/, ""));
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return false;
      var src = (parsed.type === "connect-code-settings" && parsed.settings && typeof parsed.settings === "object")
        ? parsed.settings
        : (parsed.connectCode && typeof parsed.connectCode === "object" ? parsed.connectCode : parsed);
      var found = 0;
      var outside = false;
      (function walk(obj, prefix) {
        Object.keys(obj).forEach(function (k) {
          var full = (prefix ? prefix + "." : "") + k.replace(/^connectCode\./, "");
          if (SCHEMA.some(function (s) { return s.key === full; })) {
            if (full === "workspace" || full === "apiKey") outside = true;
            else found += 1;
          } else if (obj[k] && typeof obj[k] === "object" && !Array.isArray(obj[k]) &&
                     SCHEMA.some(function (s) { return s.key.indexOf(full + ".") === 0; })) {
            walk(obj[k], full);
          } else {
            outside = true;
          }
        });
      })(src, "");
      return outside || !found;
    }

    function applyJsonTextToState(rawText) {
      var parsed = JSON.parse(rawText.replace(/^\uFEFF/, ""));
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        throw new Error(ko ? "JSON 최상위는 객체여야 합니다." : "Top-level JSON must be an object.");
      }
      var src = (parsed.type === "connect-code-settings" && parsed.settings && typeof parsed.settings === "object")
        ? parsed.settings
        : (parsed.connectCode && typeof parsed.connectCode === "object" ? parsed.connectCode : parsed);

      // 활성 프로필에서 engine/baseUrl/model 자동 보완
      var merged = {};
      function assignDotPath(obj, dotKey, val) {
        if (!dotKey || dotKey.indexOf(".") < 0) {
          obj[dotKey] = val;
          return;
        }
        obj[dotKey] = val;
      }
      Object.keys(src).forEach(function (k) {
        if (k.indexOf("connectCode.") === 0) {
          var subKey = k.slice("connectCode.".length);
          if (subKey) assignDotPath(merged, subKey, src[k]);
        } else {
          merged[k] = src[k];
        }
      });
      if (Array.isArray(src.profiles) && src.profiles.length) {
        var aid = src.activeProfileId || src.activeProfile || "";
        var found = src.profiles.filter(function (p) {
          return p && (p.id === aid || p.name === aid || p.label === aid);
        })[0] || src.profiles[0];
        if (found) {
          if (!merged.engine && found.engine) merged.engine = found.engine;
          if (!merged.baseUrl && found.baseUrl) merged.baseUrl = found.baseUrl;
          if (merged.model === undefined && found.model !== undefined) merged.model = found.model;
        }
      }
      // 스키마 외 알 수 없는 키 및 타입 불일치 거부 (BUG-032)
      var knownExact = { activeProfile: true, activeProfileId: true, mcpServers: true, recentWorkspaces: true, theme: true };
      SCHEMA.forEach(function (spec) { knownExact[spec.key] = true; });
      // 숨긴(inert) 설정도 이미 저장돼 있을 수 있다 — 가져오기에서 "알 수 없는 키"로 거부하지 않는다.
      SCHEMA_ALL.forEach(function (spec) { if (spec.inert || spec.alias) knownExact[spec.key] = true; });
      function collectLeafKeys(obj, prefix, out) {
        if (!obj || typeof obj !== "object" || Array.isArray(obj)) return;
        Object.keys(obj).forEach(function (k) {
          var full = prefix ? (prefix + "." + k) : k;
          if (knownExact[full]) {
            out.push(full);
            return;
          }
          var val = obj[k];
          if (val && typeof val === "object" && !Array.isArray(val)) {
            collectLeafKeys(val, full, out);
          } else {
            out.push(full);
          }
        });
      }
      var flatKeys = [];
      collectLeafKeys(merged, "", flatKeys);
      var unknown = flatKeys.filter(function (k) { return !knownExact[k]; });
      if (unknown.length) {
        throw new Error((ko ? "알 수 없는 설정 키: " : "Unknown setting keys: ") + unknown.slice(0, 5).join(", "));
      }
      SCHEMA.forEach(function (spec) {
        if (spec.key === "workspace" || spec.key === "apiKey") return;
        var v = canonicalChoice(spec, getByPath(merged, spec.key, undefined));
        if (v === undefined) return;
        if (spec.type === "boolean" && typeof v !== "boolean") {
          throw new Error(named(spec) + (ko ? ": true 또는 false 여야 합니다." : ": must be true or false."));
        }
        if (spec.type === "number" && v !== "") {
          if (typeof v !== "number" || !isFinite(v)) {
            throw new Error(named(spec) + (ko ? ": 숫자여야 합니다." : ": must be a number."));
          }
          var prob = numberProblem(spec, v);
          if (prob) throw new Error(named(spec) + ": " + prob);
        }
        if (spec.type === "enum" && Array.isArray(spec.choices) && spec.choices.indexOf(v) < 0) {
          throw new Error(named(spec) + (ko ? ": 허용 값은 " + spec.choices.join(", ") + " 입니다. 지금 값: " : ": allowed: " + spec.choices.join(", ") + ". Got: ") + String(v));
        }
        if ((spec.type === "jsonArray" || spec.type === "mcpServers" || spec.type === "stringArray") && !Array.isArray(v)) {
          throw new Error(named(spec) + (ko ? ": 배열([ … ])이어야 합니다." : ": must be an array."));
        }
        state[spec.key] = v;
      });
    }

    function named(spec) { return spec.title + " (" + spec.key + ")"; }

    // 다른 칸의 값에 따라 달라지는 안내 — 어느 칸이 바뀌어도 다시 본다.
    var liveNotes = [];
    function buildControl(spec, cardEl) {
      var wrap = el("div", {
        class: "connect-vsc-control" + ((spec.type === "mcpServers" || spec.type === "jsonArray" || spec.type === "stringArray" || spec.type === "workspace") ? " is-wide" : "")
      });
      function syncMod() {
        var mod = spec.key === "apiKey" ? Boolean(state[spec.key]) : !deepEqual(state[spec.key], spec.def);
        cardEl.classList.toggle("is-modified", mod);
        liveNotes.forEach(function (refresh) { refresh(); });
      }
      if (spec.type === "boolean") {
        var lbl = el("label", { class: "connect-desktop-check" });
        var cb = el("input", { type: "checkbox" });
        cb.checked = Boolean(state[spec.key]);
        cb.addEventListener("change", function () {
          state[spec.key] = cb.checked;
          syncMod();
        });
        lbl.appendChild(cb);
        lbl.appendChild(el("span", {}, spec.desc));
        wrap.appendChild(lbl);
        if (spec.needs) {
          var need = el("div", { class: "connect-desktop-hint", style: "margin-top:3px;color:#e5a23b" }, spec.needsText);
          var showNeed = function () {
            need.style.display = state[spec.key] && !state[spec.needs] ? "" : "none";
          };
          showNeed();
          liveNotes.push(showNeed);
          wrap.appendChild(need);
        }
      } else if (spec.type === "enum") {
        var sel = select(spec.choices || [], String(state[spec.key] !== undefined ? state[spec.key] : spec.def));
        if (state[spec.key] === "" && (spec.choices || []).indexOf("") < 0) {
          var none = el("option", { value: "" }, ko ? "(적힌 값을 쓸 수 없음 — 고르세요)" : "(unusable value — choose one)");
          sel.insertBefore(none, sel.firstChild);
          sel.value = "";
        }
        sel.addEventListener("change", function () {
          state[spec.key] = sel.value;
          syncMod();
        });
        wrap.appendChild(sel);
      } else if (spec.type === "number") {
        var num = el("input", { type: "number", class: "connect-desktop-input", step: String(spec.step || 1) });
        if (spec.min !== undefined) num.min = String(spec.min);
        if (spec.max !== undefined) num.max = String(spec.max);
        num.value = (state[spec.key] !== undefined && state[spec.key] !== "") ? String(state[spec.key]) : "";
        // 다시 그려도(분류 이동 · 저장 실패 후 이동) 잘못된 값 표시가 남게 한다 (39차 QA BUG-004).
        var initialProblem = numberProblem(spec, state[spec.key]);
        if (initialProblem) {
          num.style.borderColor = "#e5534b";
          num.title = initialProblem;
          num.setAttribute("aria-invalid", "true");
        }
        num.addEventListener("input", function () {
          var t = num.value.trim();
          // 빈 칸을 Number("") = 0 으로 저장하면 사용자가 지운 값이 조용히 0 이 된다
          // (QA 2026-11-21 BUG-026). 빈 칸은 빈 값으로 두고 저장 때 검사한다.
          if (!t) {
            state[spec.key] = "";
          } else {
            var n = Number(t);
            state[spec.key] = isNaN(n) ? t : n;
          }
          var problem = numberProblem(spec, state[spec.key]);
          num.style.borderColor = problem ? "#e5534b" : "";
          num.title = problem || "";
          if (problem) num.setAttribute("aria-invalid", "true");
          else num.removeAttribute("aria-invalid");
          syncMod();
        });
        wrap.appendChild(num);
        var meta = [];
        if (spec.min !== undefined) meta.push("min: " + spec.min);
        if (spec.max !== undefined) meta.push("max: " + spec.max);
        if (spec.def !== "") meta.push((ko ? "기본값: " : "default: ") + spec.def);
        if (meta.length) wrap.appendChild(el("div", { class: "connect-desktop-hint", style: "margin-top:3px" }, meta.join(" · ")));
      } else if (spec.type === "workspace") {
        var wsRow = el("div", { style: "display:flex;gap:6px;align-items:center" });
        var wsIn = textInput(state.workspace || "");
        wsIn.style.flex = "1 1 auto";
        wsIn.style.minWidth = "0";
        wsIn.setAttribute("data-connect-settings-ws", "1");
        wsIn.addEventListener("input", function () { state.workspace = wsIn.value.trim(); workspaceTyped = true; syncMod(); });
        var pickWsBtn = el("button", {
          type: "button",
          class: "connect-desktop-btn",
          style: "flex:0 0 auto;white-space:nowrap",
          title: ko ? "폴더 선택 대화상자 열기" : "Choose folder"
        }, ko ? "📁 찾아보기" : "📁 Browse");
        pickWsBtn.addEventListener("click", function () {
          post({ type: "desktop:pickWorkspaceFolder" });
        });
        wsRow.appendChild(wsIn);
        wsRow.appendChild(pickWsBtn);
        wrap.appendChild(wsRow);
        window.__connectSettingsWsSync = function (newWs) {
          if (typeof newWs === "string" && newWs.trim()) {
            state.workspace = newWs.trim();
            if (wsIn.isConnected) wsIn.value = state.workspace;
            syncMod();
          }
        };
        var recents = Array.isArray(report.recentWorkspaces) ? report.recentWorkspaces : [];
        if (recents.length) {
          var rWrap = el("div", { class: "connect-desktop-recent", style: "margin-top:6px" });
          recents.forEach(function (rp) {
            var rb = el("button", { type: "button", title: rp }, rp);
            rb.addEventListener("click", function () { wsIn.value = rp; state.workspace = rp; workspaceTyped = true; syncMod(); });
            rWrap.appendChild(rb);
          });
          wrap.appendChild(rWrap);
        }
      } else if (spec.type === "model") {
        var mIn = textInput(state.model || "");
        mIn.setAttribute("list", "connectDesktopModels");
        var dl = el("datalist", { id: "connectDesktopModels" });
        var hdr = document.getElementById("modelSelect");
        if (hdr) {
          Array.prototype.forEach.call(hdr.options, function (o) {
            if (o.value) dl.appendChild(el("option", { value: o.value }));
          });
        }
        mIn.addEventListener("input", function () { state.model = mIn.value.trim(); syncMod(); });
        wrap.appendChild(mIn);
        wrap.appendChild(dl);
      } else if (spec.type === "password") {
        var pw = textInput(state.apiKey || "", "password");
        pw.setAttribute("autocomplete", "new-password");
        pw.addEventListener("input", function () { state.apiKey = pw.value.trim(); syncMod(); });
        // 비밀번호 칸은 <form> 안에 둔다 — 밖에 두면 창을 열 때마다 브라우저 콘솔 안내가 이 칸을 붙잡아
        // 닫은 설정 창 한 벌이 메모리에 남았다 (37차 QA BUG-1210-004). Enter 로 페이지가 바뀌지 않게 막는다.
        var pwForm = el("form", { autocomplete: "off", style: "margin:0" });
        pwForm.addEventListener("submit", function (ev) { ev.preventDefault(); });
        // 숨긴 사용자 이름 칸 — 없으면 "Password forms should have ... username fields" 안내가 같은 식으로 붙잡는다.
        pwForm.appendChild(el("input", { type: "text", autocomplete: "username", value: "connect-code", tabindex: "-1", "aria-hidden": "true", style: "display:none" }));
        pwForm.appendChild(pw);
        wrap.appendChild(pwForm);
      } else if (spec.type === "string") {
        var st = textInput(state[spec.key] !== undefined ? String(state[spec.key]) : "");
        st.addEventListener("input", function () { state[spec.key] = st.value.trim(); syncMod(); });
        wrap.appendChild(st);
      } else if (spec.type === "stringArray") {
        var arr = Array.isArray(state[spec.key]) ? state[spec.key] : [];
        var ta = el("textarea", { class: "connect-desktop-input", rows: "4" });
        ta.value = arr.join("\n");
        ta.addEventListener("input", function () {
          state[spec.key] = ta.value.split(/\r?\n/).map(function (l) { return l.trim(); }).filter(Boolean);
          syncMod();
        });
        wrap.appendChild(ta);
      } else if (spec.type === "mcpServers" || spec.type === "jsonArray") {
        var list = Array.isArray(state[spec.key]) ? state[spec.key] : [];
        var jta = el("textarea", { class: "connect-desktop-input", rows: "6" });
        jta.value = JSON.stringify(list, null, 2);
        delete invalidJson[spec.key];
        if (spec.type === "mcpServers" && list.length) {
          var quick = el("div", { class: "connect-desktop-grid-2", style: "margin-bottom:8px" });
          list.forEach(function (srv, idx) {
            var ql = el("label", { class: "connect-desktop-check" });
            var qcb = el("input", { type: "checkbox" });
            qcb.checked = srv && srv.enabled !== false && !(srv.enabled === undefined && srv.disabled === true);
            qcb.addEventListener("change", function () {
              try {
                var parsed = JSON.parse(jta.value);
                if (Array.isArray(parsed) && parsed[idx]) {
                  parsed[idx].enabled = qcb.checked;
                  state[spec.key] = parsed;
                  jta.value = JSON.stringify(parsed, null, 2);
                  syncMod();
                }
              } catch (_) {}
            });
            ql.appendChild(qcb);
            ql.appendChild(el("span", {}, (srv && (srv.label || srv.id || srv.name)) || ("server-" + idx)));
            quick.appendChild(ql);
          });
          wrap.appendChild(quick);
        }
        jta.addEventListener("input", function () {
          try {
            var p = JSON.parse(jta.value);
            if (!Array.isArray(p)) {
              invalidJson[spec.key] = ko ? "배열이어야 합니다" : "must be an array";
              setStatus(spec.title + (ko ? ": JSON 배열이어야 합니다." : ": must be a JSON array."), true);
              return;
            }
            delete invalidJson[spec.key];
            if (Array.isArray(p)) {
              state[spec.key] = p;
              if (spec.type === "mcpServers") {
                var seenNames = {};
                var dupName = "";
                var emptyName = false;
                for (var si = 0; si < p.length; si++) {
                  var sn = p[si] && String(p[si].name || p[si].id || "").trim();
                  if (!sn) { emptyName = true; break; }
                  if (seenNames[sn]) { dupName = sn; break; }
                  seenNames[sn] = true;
                }
                if (emptyName) {
                  setStatus(ko ? "MCP 서버 이름(name/id)이 비어 있는 항목이 있습니다." : "MCP server entry has empty name/id.", true);
                } else if (dupName) {
                  setStatus((ko ? "중복된 MCP 서버 이름: " : "Duplicate MCP server name: ") + dupName, true);
                } else {
                  setStatus("", false);
                }
              } else {
                setStatus("", false);
              }
              syncMod();
            }
          } catch (e) {
            invalidJson[spec.key] = e.message;
            setStatus(spec.title + (ko ? " — JSON 형식이 틀렸습니다: " : " — invalid JSON: ") + e.message, true);
          }
        });
        wrap.appendChild(jta);
      }
      syncMod();
      return wrap;
    }

    var BASIC_KEYS = ["workspace", "baseUrl", "engine", "model", "apiKey", "mode", "permissionMode", "language", "outputLanguage",
      "requestTimeout", "generation.temperature", "generation.maxOutputTokens", "runtime.maxIterations",
      "outputVisibility.showStatus", "outputVisibility.showToolOutput", "integrations.webSearch.enabled"];
    var showAdvanced = false;
    function syncAdvancedToggle() {
      advancedToggle.textContent = showAdvanced
        ? (ko ? "기본 설정만 보기" : "Show basic only")
        : (ko ? "고급 설정 모두 보기" : "Show all advanced settings");
      advancedToggle.setAttribute("aria-pressed", showAdvanced ? "true" : "false");
    }
    syncAdvancedToggle();
    advancedToggle.addEventListener("click", function () {
      showAdvanced = !showAdvanced;
      if (!showAdvanced && activeCat !== "all" && activeCat !== "agents") activeCat = "all";
      syncAdvancedToggle();
      renderList();
    });

    function matchesQuery(spec, q) {
      if (!q) return showAdvanced || BASIC_KEYS.indexOf(spec.key) >= 0;
      var hay = (spec.key + " " + spec.title + " " + spec.desc + " " + spec.cat).toLowerCase();
      return hay.indexOf(q) >= 0;
    }

    function renderAgentsSettingsPanel() {
      content.innerHTML = "";
      if (!agentsState.loaded && !agentsState.loading && !agentsState.late) {
        // 호스트가 없으면 답도 없다 — 다시 부를 단추를 바로 보인다.
        agentsState.late = !askForAgents();
      }
      if (!agentsState.config && agentsState.late) {
        countBadge.textContent = "";
        var lateBox = el("div", { class: "connect-desktop-hint", style: "padding:24px;text-align:center" },
          ko ? "에이전트 구성을 받지 못했습니다. " : "The agent configuration did not arrive. ");
        var retryBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "다시 불러오기" : "Try again");
        retryBtn.addEventListener("click", function () {
          if (!askForAgents()) { setStatus(TEXT.noHost, true); return; }
          renderAgentsSettingsPanel();
        });
        lateBox.appendChild(retryBtn);
        content.appendChild(lateBox);
        return;
      }
      if (!agentsState.config) {
        countBadge.textContent = ko ? "불러오는 중..." : "Loading...";
        content.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:24px;text-align:center" },
          ko ? "에이전트 · MCP · A2A 구성을 불러오는 중..." : "Loading Agents, MCP & A2A configuration..."
        ));
        return;
      }

      var cfg = agentsState.config;
      if (!cfg.a2a) cfg.a2a = { enabled: true, verify_cards_before_dispatch: false, local_server_enabled: false, local_server_port: 18790, record_task_log: true, require_token: false };
      var subs = Array.isArray(cfg.sub_agents) ? cfg.sub_agents : (cfg.sub_agents = []);
      var allAgents = [{ isMain: true, agent: cfg.main_agent }].concat(
        subs.map(function (s, idx) { return { isMain: false, index: idx, agent: s }; })
      );
      if (navCounts.agents) navCounts.agents.textContent = String(allAgents.length);
      countBadge.textContent = (ko ? allAgents.length + "개 에이전트" : allAgents.length + " agents");

      if (agentsState.loadWarning) {
        var warnBox = el("div", {
          class: "connect-desktop-status is-error",
          style: "flex:0 0 auto;min-height:auto;height:auto;padding:10px 12px;border-radius:8px;border:1px solid rgba(248,113,113,.45);background:rgba(248,113,113,.1);white-space:normal;word-break:break-word;line-height:1.45"
        });
        warnBox.appendChild(el("strong", {}, ko ? "⚠ 설정 복구 경고: " : "⚠ Config Load Warning: "));
        warnBox.appendChild(el("span", {}, String(agentsState.loadWarning)));
        content.appendChild(warnBox);
      }

      // 1) 상단 안내 & 빠른 액션 바
      var banner = el("div", { class: "connect-desktop-banner" });
      var bLeft = el("div", { style: "display:flex;flex-direction:column;gap:2px" });
      bLeft.appendChild(el("strong", {}, ko ? "🤖 에이전트 · MCP 기능 매핑 · A2A 통신 설정" : "🤖 Agents · MCP Function Bindings · A2A Settings"));
      bLeft.appendChild(el("span", { class: "connect-desktop-hint" },
        ko ? "각 에이전트의 역할, 서버/모델, 스킬, 기능별 MCP, A2A 통신을 설정하고 확인하세요." : "Configure each agent's role, server/model, skills, MCP bindings, and A2A verification."
      ));
      var bBtns = el("div", { class: "connect-desktop-card-btns" });
      var refreshBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "↻ 새로고침" : "↻ Refresh");
      refreshBtn.addEventListener("click", function () {
        if (agentsState.dirty && !window.confirm(ko
          ? "저장하지 않은 에이전트 변경 사항이 있습니다. 버리고 새로고침할까요?"
          : "You have unsaved agent changes. Discard them and refresh?")) return;
        if (!askForAgents()) { setStatus(TEXT.noHost, true); return; }
        // 옛 내용은 지금 비운다 — 답을 기다리는 동안 고친 것이 답에 덮이지 않게.
        agentsState.config = null;
        agentsState.dirty = false;
        renderAgentsSettingsPanel();
      });
      var addBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "+ 에이전트 추가" : "+ Add Agent");
      addBtn.addEventListener("click", function () {
        var n = subs.length + 1;
        var appSrv = agentsState.appServer || {};
        subs.push({
          id: "sub_agent_" + Date.now().toString(36).slice(-5),
          name: (ko ? "전문 에이전트 " : "Sub-Agent ") + n,
          role: ko ? "특수 기능 전담" : "Specialized agent",
          description: ko ? "특정 기능 및 MCP 도구를 담당합니다." : "Handles specialized task and MCP tools.",
          execution_mode: "AUTO",
          execution_stage: "PARALLEL",
          max_retries: 1,
          skills: [],
          mcp_bindings: [],
          a2a: { enabled: true, transport: "a2a_local", endpoint_url: "", protocol_binding: "JSONRPC", agent_card_url: "", auth_ref: "", verify_card_on_call: false },
          server: {
            provider_type: appSrv.provider || "openai_compatible",
            base_url: appSrv.baseUrl || "http://127.0.0.1:8000/v1",
            api_key_ref: "",
            model_id: appSrv.model || "",
            temperature: 0.2,
            top_p: 0.9,
            max_tokens: 2048,
            context_window: 32768,
            timeout_sec: 60,
            // 관리 창과 같이 새 에이전트는 메인 서버를 따른다.
            inherit_main: true
          },
          system_prompt: ""
        });
        agentsState.dirty = true;
        renderAgentsSettingsPanel();
      });
      var saveAgentsBtn = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "💾 에이전트 · A2A 저장" : "💾 Save Agents & A2A");
      saveAgentsBtn.disabled = Boolean(agentsState.saving);
      agentsState.saveBtn = saveAgentsBtn;
      saveAgentsBtn.addEventListener("click", function () {
        if (agentsState.saving) return;
        if (saveAgents()) setStatus(ko ? "에이전트 설정 저장 중..." : "Saving agents...", false);
        else setStatus(TEXT.noHost, true);
      });
      var open3PaneBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "🗗 3단 상세 편집 창" : "🗗 Open 3-Pane Editor");
      // 저장 전 편집(추가한 에이전트 포함)을 관리 창에 넘긴다 — 안 넘기면 관리 창에 없고, 거기서 저장하면 사라진다.
      // 거기서 저장하면 그 답이 이 탭의 편집까지 담은 것이므로 맡긴 내용으로 적어 둔다.
      function draftForManager() {
        if (!agentsState.dirty) return null;
        // 저장이 가는 중이면 그 답과 견줄 내용을 덮지 않는다 — 덮으면 저장을 누른 뒤에 고친 것이 답에 지워진다.
        if (!agentsState.saving) agentsState.sent = agentsText();
        return JSON.parse(JSON.stringify(cfg));
      }
      open3PaneBtn.addEventListener("click", function () {
        if (window.__connectAgentManagerUi && typeof window.__connectAgentManagerUi.open === "function") {
          window.__connectAgentManagerUi.open(draftForManager());
        }
      });
      bBtns.appendChild(refreshBtn);
      bBtns.appendChild(addBtn);
      bBtns.appendChild(saveAgentsBtn);
      bBtns.appendChild(open3PaneBtn);
      banner.appendChild(bLeft);
      banner.appendChild(bBtns);
      content.appendChild(banner);

      // 2) 전역 멀티에이전트 · A2A 정책 카드
      var policyCard = el("div", { class: "connect-desktop-card" });
      policyCard.appendChild(el("strong", {}, ko ? "전역 멀티에이전트 · A2A 프로토콜 설정" : "Global Multi-Agent & A2A Policy"));
      var pRow = el("div", { style: "display:flex;flex-wrap:wrap;gap:12px;align-items:center" });
      function addBool(label, val, onChange) {
        var lbl = el("label", { class: "connect-desktop-check" });
        var cb = el("input", { type: "checkbox" });
        cb.checked = !!val;
        cb.addEventListener("change", function () { onChange(cb.checked); agentsState.dirty = true; });
        lbl.appendChild(cb);
        lbl.appendChild(el("span", {}, label));
        pRow.appendChild(lbl);
      }
      addBool(ko ? "멀티에이전트 활성화" : "Enable Multi-Agent", cfg.enabled, function (v) { cfg.enabled = v; });
      addBool(ko ? "A2A 프로토콜 통신 사용" : "Enable A2A Protocol", cfg.a2a.enabled !== false, function (v) { cfg.a2a.enabled = v; });
      addBool(ko ? "호출 전 AgentCard 검증" : "Verify AgentCard before dispatch", cfg.a2a.verify_cards_before_dispatch, function (v) { cfg.a2a.verify_cards_before_dispatch = v; });
      addBool(ko ? "A2A 통신 이력 기록 (a2a-tasks.jsonl)" : "Record A2A Task Log", cfg.a2a.record_task_log !== false, function (v) { cfg.a2a.record_task_log = v; });
      addBool(ko ? "로컬 A2A HTTP 서버" : "Local A2A HTTP Server", cfg.a2a.local_server_enabled, function (v) { cfg.a2a.local_server_enabled = v; });
      var portLbl = el("label", { class: "connect-desktop-check" });
      portLbl.appendChild(el("span", {}, ko ? "로컬 포트:" : "Port:"));
      var portIn = el("input", { type: "number", class: "connect-desktop-input", style: "width:92px;min-height:28px;padding:3px 6px" });
      portIn.value = String(cfg.a2a.local_server_port || 18790);
      portIn.addEventListener("change", function () {
        cfg.a2a.local_server_port = Math.max(1024, Math.min(65535, parseInt(portIn.value, 10) || 18790));
        agentsState.dirty = true;
      });
      portLbl.appendChild(portIn);
      pRow.appendChild(portLbl);
      // BUG-112: Origin 검사는 브라우저만 막는다 — 같은 PC의 다른 프로그램까지 막으려면 토큰이 필요하다.
      addBool(ko ? "다른 프로그램의 접근을 토큰으로 제한" : "Restrict access to other programs with a token", cfg.a2a.require_token, function (v) { cfg.a2a.require_token = v; });
      var a2aSrv = agentsState.localA2aServer;
      if (a2aSrv) {
        var a2aBadgeText = a2aSrv.running
          ? ("● " + a2aSrv.url)
          : (a2aSrv.error ? ("✕ " + a2aSrv.error) : (ko ? "중지됨" : "Stopped"));
        var a2aBadge = el("span", {
          class: "connect-desktop-badge" + (a2aSrv.running ? "" : " is-muted"),
          style: a2aSrv.error ? "color:var(--connect-err,#f87171)" : ""
        }, a2aBadgeText);
        pRow.appendChild(a2aBadge);
      }
      policyCard.appendChild(pRow);
      if (a2aSrv && a2aSrv.running && a2aSrv.token) {
        var tokenRow = el("div", { style: "display:flex;align-items:center;gap:8px;margin-top:8px" });
        tokenRow.appendChild(el("span", { class: "connect-desktop-hint" }, ko ? "토큰(신뢰하는 원격 에이전트에 똑같이 설정):" : "Token (set the same value on a trusted remote agent):"));
        var tokenIn = el("input", { type: "text", class: "connect-desktop-input", style: "flex:1 1 220px;min-height:28px;padding:3px 6px;font-family:monospace", readonly: "readonly" });
        tokenIn.value = a2aSrv.token;
        var copyTokenBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "복사" : "Copy");
        copyTokenBtn.addEventListener("click", function () {
          post({ type: "desktop:copyText", text: tokenIn.value });
        });
        tokenRow.appendChild(tokenIn);
        tokenRow.appendChild(copyTokenBtn);
        policyCard.appendChild(tokenRow);
      }
      content.appendChild(policyCard);

      // 3) 에이전트별 상세 설정 카드 (Main + Sub-Agents)
      var availMcps = Array.isArray(agentsState.availableMcpServers) ? agentsState.availableMcpServers : [];
      var qLower = (searchIn.value || "").trim().toLowerCase();

      allAgents.forEach(function (entry) {
        var ag = entry.agent;
        var isMain = entry.isMain;
        if (!ag.a2a) ag.a2a = { enabled: true, transport: "a2a_local", endpoint_url: "", protocol_binding: "JSONRPC", agent_card_url: "", auth_ref: "", verify_card_on_call: false };
        if (!Array.isArray(ag.skills)) ag.skills = [];
        if (!Array.isArray(ag.mcp_bindings)) ag.mcp_bindings = [];
        if (!ag.server) ag.server = { provider_type: "openai_compatible", base_url: "http://127.0.0.1:8000/v1", model_id: "" };

        if (qLower) {
          var hay = (ag.id + " " + (ag.name || "") + " " + (ag.role || "") + " " + (ag.description || "") + " " + (ag.server.model_id || "")).toLowerCase();
          if (hay.indexOf(qLower) < 0) return;
        }

        var card = el("div", { class: "connect-desktop-card" + (isMain ? " is-active" : "") });
        var top = el("div", { class: "connect-desktop-card-top" });
        var info = el("div", { class: "connect-desktop-card-info" });
        var titleRow = el("div", { style: "display:flex;align-items:center;gap:6px;flex-wrap:wrap" });
        titleRow.appendChild(el("span", { class: "connect-desktop-badge" + (isMain ? "" : " is-muted") }, isMain ? "MAIN" : (ag.execution_mode || "AUTO")));
        titleRow.appendChild(el("span", { class: "connect-desktop-badge is-muted" }, !isMain && ag.a2a.transport === "a2a_remote" ? "A2A Remote" : "A2A Local"));
        var nameIn = el("input", { type: "text", class: "connect-desktop-input", style: "flex:1 1 160px;min-height:30px;padding:4px 8px;font-weight:700" });
        nameIn.value = ag.name || ag.id;
        nameIn.placeholder = ko ? "에이전트 이름" : "Agent Name";
        nameIn.addEventListener("input", function () { ag.name = nameIn.value; agentsState.dirty = true; });
        titleRow.appendChild(nameIn);
        info.appendChild(titleRow);

        var btns = el("div", { class: "connect-desktop-card-btns" });
        var verBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "✓ A2A 확인" : "✓ Verify A2A");
        verBtn.addEventListener("click", function () {
          var seq = ++agentsState.verifySeq;
          agentsState.latestVerifySeq[ag.id] = seq;
          agentsState.verifyMap[ag.id] = { pending: true };
          renderAgentsSettingsPanel();
          post({ type: "agentManager:verifyA2a", agentId: ag.id, config: cfg, requestSeq: seq });
        });
        btns.appendChild(verBtn);

        var editDetailBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "⚙ 상세 편집" : "⚙ Edit Details");
        function openEditor(tab) {
          if (window.__connectAgentManagerUi && typeof window.__connectAgentManagerUi.openForAgent === "function") {
            window.__connectAgentManagerUi.openForAgent(ag.id, tab, draftForManager());
          }
        }
        editDetailBtn.addEventListener("click", function () { openEditor("server"); });
        btns.appendChild(editDetailBtn);

        if (!isMain) {
          var delBtn = el("button", { type: "button", class: "connect-desktop-btn danger" }, "✕");
          delBtn.title = ko ? "삭제" : "Delete";
          delBtn.addEventListener("click", function () {
            // 관리 창과 같은 물음 — 말없이 지우지 않는다 (49차 BUG-099).
            var builtin = (agentsState.builtins || []).some(function (b) { return String(b.id).toLowerCase() === String(ag.id).toLowerCase(); });
            if (!window.confirm(ko
              ? "'" + (ag.name || ag.id) + "' 에이전트를 삭제할까요? 저장해야 반영됩니다." + (builtin ? "\n기본 에이전트는 '3단 상세 편집 창'의 '기본 에이전트 되살리기'로 다시 넣을 수 있습니다." : "")
              : "Delete the agent '" + (ag.name || ag.id) + "'? It takes effect when you save." + (builtin ? "\nA built-in agent can be brought back with 'Restore built-in agents' in the 3-pane editor." : ""))) return;
            subs.splice(entry.index, 1);
            agentsState.dirty = true;
            renderAgentsSettingsPanel();
          });
          btns.appendChild(delBtn);
        }
        top.appendChild(info);
        top.appendChild(btns);
        card.appendChild(top);

        // 역할 + 설명 (무슨 기능을 하는 Agent인지)
        var gRole = el("div", { class: "connect-desktop-grid-2" });
        var roleWrap = el("div", { class: "connect-desktop-field" });
        roleWrap.appendChild(el("label", {}, ko ? "역할 / 주요 기능" : "Agent Role / Function"));
        var roleIn = textInput(ag.role || "");
        roleIn.placeholder = ko ? "예: 코드 리뷰 · 보안 점검 · DB 조회" : "e.g. Code review, security audit";
        roleIn.addEventListener("input", function () { ag.role = roleIn.value; agentsState.dirty = true; });
        roleWrap.appendChild(roleIn);

        var descWrap = el("div", { class: "connect-desktop-field" });
        descWrap.appendChild(el("label", {}, ko ? "설명 (AUTO 위임 · AgentCard 설명)" : "Description (Routing & AgentCard)"));
        var descIn = textInput(ag.description || "");
        descIn.placeholder = ko ? "이 에이전트가 수행하는 작업 설명" : "What this agent handles";
        descIn.addEventListener("input", function () { ag.description = descIn.value; agentsState.dirty = true; });
        descWrap.appendChild(descIn);
        gRole.appendChild(roleWrap);
        gRole.appendChild(descWrap);
        card.appendChild(gRole);

        // 서버/모델 · A2A 통신 방식
        var gSrv = el("div", { class: "connect-desktop-grid-2" });
        var trWrap = el("div", { class: "connect-desktop-field" });
        trWrap.appendChild(el("label", {}, ko ? "통신 방식 (로컬 모델 vs 원격 A2A)" : "Transport (Local LLM vs Remote A2A)"));
        if (isMain) {
          // 메인 대화는 저장된 전송 방식을 읽지 않는다 — 고르게 두지 않되 저장된 값은 건드리지 않는다.
          trWrap.appendChild(el("span", { class: "connect-desktop-hint" }, ko
            ? "메인 에이전트는 항상 이 앱에서 실행됩니다. 원격 A2A 는 하위 에이전트에서만 고를 수 있습니다."
            : "The main agent always runs in this app. Only sub-agents can use a remote A2A server."));
        } else {
          var trSel = select(["a2a_local", "a2a_remote"], ag.a2a.transport || "a2a_local");
          trSel.addEventListener("change", function () { ag.a2a.transport = trSel.value; agentsState.dirty = true; renderAgentsSettingsPanel(); });
          trWrap.appendChild(trSel);
        }

        var epWrap = el("div", { class: "connect-desktop-field" });
        if (!isMain && ag.a2a.transport === "a2a_remote") {
          epWrap.appendChild(el("label", {}, ko ? "원격 A2A Endpoint URL" : "Remote A2A Endpoint URL"));
          var epIn = textInput(ag.a2a.endpoint_url || "");
          epIn.placeholder = "https://agent.example.com/a2a";
          epIn.addEventListener("input", function () { ag.a2a.endpoint_url = epIn.value.trim(); agentsState.dirty = true; });
          epWrap.appendChild(epIn);
        } else {
          epWrap.appendChild(el("label", {}, ko ? "서버 URL / 모델 (provider · model)" : "Server URL & Model"));
          // 메인은 항상 앱의 활성 프로필, 하위 에이전트는 메인 · 프로필 · 직접 입력 중 하나 — 쓰이지 않는 칸은 보이지 않는다.
          var app = agentsState.appServer || {};
          var appText = [app.model, app.baseUrl].filter(Boolean).join(" · ") || (ko ? "앱 설정의 서버" : "the app's server");
          var profiles = agentsState.profiles || [];
          var follows = !isMain && ag.server.inherit_main === true;
          var profileOf = function (name) { return profiles.filter(function (p) { return p.name === name; })[0]; };
          var isImage = ag.server.provider_type === "openai_images";
          var useProfile = function (name) {
            if (isImage) return;
            ag.server.profile = name;
            var p = name ? profileOf(name) : null;
            if (!p) return;
            ag.server.provider_type = p.engine === "anthropic" ? "anthropic" : "openai_compatible";
            if (p.baseUrl) ag.server.base_url = p.baseUrl;
            if (p.model) ag.server.model_id = p.model;
            ag.server.api_key_ref = "";
          };
          if (!isMain) {
            var followLbl = el("label", { class: "connect-desktop-check" });
            var followCb = el("input", { type: "checkbox", "data-role": "inherit-main" });
            followCb.checked = follows;
            followCb.addEventListener("change", function () {
              ag.server.inherit_main = followCb.checked;
              if (!followCb.checked) {
                if (app.profile && profileOf(app.profile) && profileOf(app.profile).model) {
                  useProfile(app.profile);
                } else if (!ag.server.base_url) {
                  ag.server.base_url = app.baseUrl || "";
                  ag.server.model_id = app.model || ag.server.model_id;
                }
              }
              agentsState.dirty = true;
              renderAgentsSettingsPanel();
            });
            followLbl.appendChild(followCb);
            followLbl.appendChild(el("span", {}, ko ? "메인 에이전트와 같은 서버 · 모델 사용" : "Use the main agent's server and model"));
            epWrap.appendChild(followLbl);
          }
          var picked = (!isMain && !follows && !isImage && ag.server.profile) ? profileOf(ag.server.profile) : null;
          if (!isMain && !follows && !isImage) {
            var profSel = el("select", { class: "connect-desktop-select", "data-role": "agent-profile" });
            profSel.appendChild(el("option", { value: "" }, ko ? "직접 입력" : "Enter manually"));
            profiles.forEach(function (p) {
              var o = el("option", { value: p.name }, p.name + " — " + (p.model || (ko ? "모델 없음" : "no model")));
              if (!p.model) o.disabled = true;
              if (ag.server.profile === p.name) o.selected = true;
              profSel.appendChild(o);
            });
            if (ag.server.profile && !picked) {
              var gone = el("option", { value: ag.server.profile }, (ko ? "없는 프로필: " : "Missing profile: ") + ag.server.profile);
              gone.selected = true;
              profSel.appendChild(gone);
            }
            profSel.addEventListener("change", function () { useProfile(profSel.value); agentsState.dirty = true; renderAgentsSettingsPanel(); });
            epWrap.appendChild(profSel);
          }
          var srvRow;
          if (isMain) {
            srvRow = el("span", { class: "connect-desktop-hint" }, (ko ? "항상 앱의 활성 프로필을 씁니다: " : "Always the app's active profile: ") + appText);
          } else if (follows) {
            srvRow = el("span", { class: "connect-desktop-hint" }, appText);
          } else if (picked) {
            srvRow = el("span", { class: "connect-desktop-hint" }, [picked.model, picked.baseUrl].filter(Boolean).join(" · "));
          } else {
            srvRow = el("div", { class: "connect-desktop-row-inline" });
            var urlIn = textInput(ag.server.base_url || "");
            urlIn.placeholder = "http://127.0.0.1:8000/v1";
            urlIn.addEventListener("input", function () { ag.server.base_url = urlIn.value.trim(); agentsState.dirty = true; });
            var modIn = textInput(ag.server.model_id || "");
            modIn.placeholder = "model-id";
            modIn.style.maxWidth = "170px";
            modIn.addEventListener("input", function () { ag.server.model_id = modIn.value.trim(); agentsState.dirty = true; });
            srvRow.appendChild(urlIn);
            srvRow.appendChild(modIn);
          }
          epWrap.appendChild(srvRow);
        }
        gSrv.appendChild(trWrap);
        gSrv.appendChild(epWrap);
        card.appendChild(gSrv);

        if (!isMain) {
          var modeRow = el("div", { class: "connect-desktop-grid-2" });
          var mWrap = el("div", { class: "connect-desktop-field" });
          mWrap.appendChild(el("label", {}, ko ? "실행 모드" : "Execution Mode"));
          var mSel = select(["AUTO", "ALWAYS_ON", "DISABLED"], ag.execution_mode || "AUTO");
          mSel.addEventListener("change", function () { ag.execution_mode = mSel.value; agentsState.dirty = true; renderAgentsSettingsPanel(); });
          mWrap.appendChild(mSel);

          var stgWrap = el("div", { class: "connect-desktop-field" });
          stgWrap.appendChild(el("label", {}, ko ? "실행 단계 (ALWAYS_ON 전용)" : "Stage (ALWAYS_ON)"));
          var stgSel = select(["PRE_PROCESS", "PARALLEL", "POST_PROCESS", "ON_DEMAND"], ag.execution_stage || "PARALLEL");
          stgSel.disabled = ag.execution_mode !== "ALWAYS_ON";
          stgSel.addEventListener("change", function () { ag.execution_stage = stgSel.value; agentsState.dirty = true; });
          stgWrap.appendChild(stgSel);
          modeRow.appendChild(mWrap);
          modeRow.appendChild(stgWrap);
          card.appendChild(modeRow);

          // 작업 폴더 권한 — 엔진이 등급별로 도구를 준다(읽기 전용 · 새 문서 쓰기 · 허용 명령 실행 · 워크트리 수정).
          var accWrap = el("div", { class: "connect-desktop-field" });
          accWrap.appendChild(el("label", {}, ko ? "작업 폴더 권한" : "Work access"));
          var accLabels = {
            READ: ko ? "읽기 전용" : "Read-only",
            READ_DOCS: ko ? "읽기 + 새 문서·계획 쓰기" : "Read + write new docs",
            READ_EXEC: ko ? "읽기 + 빌드·테스트 실행" : "Read + run build/test",
            READ_WRITE: ko ? "워크트리에서 수정" : "Edit in worktree"
          };
          var accSel = el("select", { class: "connect-desktop-select" });
          Object.keys(accLabels).forEach(function (k) {
            var o = el("option", { value: k }, accLabels[k]);
            if ((ag.tool_access || "READ") === k) o.selected = true;
            accSel.appendChild(o);
          });
          accSel.addEventListener("change", function () { ag.tool_access = accSel.value; agentsState.dirty = true; });
          accWrap.appendChild(accSel);
          var srvKind = (ag.server && ag.server.provider_type) || "openai_compatible";
          if ((ag.a2a && String(ag.a2a.transport || "").toLowerCase() === "a2a_remote") || (!(ag.server && ag.server.inherit_main) && srvKind !== "openai_compatible")) {
            accWrap.appendChild(el("div", { class: "connect-desktop-hint" },
              ko ? "이 에이전트의 서버는 OpenAI 호환이 아니라 작업 폴더 도구가 없어 위 권한이 적용되지 않습니다." : "This agent's server is not OpenAI-compatible, so it gets no workspace tools and the access above has no effect."));
          }
          card.appendChild(accWrap);
        }

        // 스킬 + 기능별 MCP 매핑
        var skRow = el("div", { style: "display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap" });
        var activeSkills = ag.skills.filter(function (k) { return k.enabled !== false; }).map(function (k) { return k.skill_id; });
        skRow.appendChild(el("span", { class: "connect-desktop-hint" },
          (ko ? "스킬(" + activeSkills.length + "): " : "Skills(" + activeSkills.length + "): ") +
          (activeSkills.length ? activeSkills.join(", ") : (ko ? "없음" : "None"))
        ));
        var skEditBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px" },
          ko ? "스킬 선택" : "Edit Skills"
        );
        skEditBtn.addEventListener("click", function () { openEditor("skills"); });
        skRow.appendChild(skEditBtn);
        card.appendChild(skRow);

        var mcpSec = el("div", { style: "display:flex;flex-direction:column;gap:6px;padding:8px;border-radius:6px;border:1px solid var(--line);background:rgba(128,128,128,.04)" });
        var mcpHead = el("div", { style: "display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap" });
        mcpHead.appendChild(el("strong", { style: "font-size:12px" },
          ko ? ("기능별 MCP 연결 (" + ag.mcp_bindings.length + ")") : ("MCP Function Bindings (" + ag.mcp_bindings.length + ")")
        ));
        var mcpBtns = el("div", { style: "display:flex;gap:6px" });
        var addMcpBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px" }, ko ? "+ MCP 추가" : "+ Add MCP");
        addMcpBtn.addEventListener("click", function () {
          ag.mcp_bindings.push({ server_name: (availMcps[0] && availMcps[0].name) || "", purpose: "", allowed_tools: [], enabled: true });
          agentsState.dirty = true;
          renderAgentsSettingsPanel();
        });
        var detailMcpBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px" }, ko ? "MCP 상세" : "MCP Details");
        detailMcpBtn.addEventListener("click", function () { openEditor("mcp"); });
        mcpBtns.appendChild(addMcpBtn);
        mcpBtns.appendChild(detailMcpBtn);
        mcpHead.appendChild(mcpBtns);
        mcpSec.appendChild(mcpHead);

        if (ag.mcp_bindings.length === 0) {
          mcpSec.appendChild(el("span", { class: "connect-desktop-hint" },
            ko ? "연결된 MCP 없음 — [+ MCP 추가]로 이 에이전트가 어떤 기능에 어떤 MCP를 쓰는지 지정할 수 있습니다." : "No MCP bindings yet."
          ));
        } else {
          ag.mcp_bindings.forEach(function (mb, mIdx) {
            var mRow = el("div", { class: "connect-desktop-row-inline" });
            var names = availMcps.map(function (s) { return s.name || s.id; }).filter(Boolean);
            if (mb.server_name && names.indexOf(mb.server_name) < 0) names.unshift(mb.server_name);
            var srvCtrl = names.length
              ? select(names, mb.server_name || names[0])
              : textInput(mb.server_name || "");
            if (srvCtrl.tagName === "SELECT") {
              srvCtrl.style.maxWidth = "170px";
              srvCtrl.addEventListener("change", function () { mb.server_name = srvCtrl.value; agentsState.dirty = true; });
            } else {
              srvCtrl.placeholder = "mcp-server";
              srvCtrl.style.maxWidth = "170px";
              srvCtrl.addEventListener("input", function () { mb.server_name = srvCtrl.value.trim(); agentsState.dirty = true; });
            }
            var purIn = textInput(mb.purpose || "");
            purIn.placeholder = ko ? "어떤 기능에 쓰는지 (예: 이슈 조회 · 스키마 점검)" : "Function / purpose";
            purIn.addEventListener("input", function () { mb.purpose = purIn.value; agentsState.dirty = true; });
            var rmBtn = el("button", { type: "button", class: "connect-desktop-btn danger", style: "min-height:30px;padding:2px 8px" }, "✕");
            rmBtn.addEventListener("click", function () {
              ag.mcp_bindings.splice(mIdx, 1);
              agentsState.dirty = true;
              renderAgentsSettingsPanel();
            });
            mRow.appendChild(srvCtrl);
            mRow.appendChild(purIn);
            mRow.appendChild(rmBtn);
            mcpSec.appendChild(mRow);
          });
        }
        card.appendChild(mcpSec);

        // A2A 확인 결과 배지
        var vInfo = agentsState.verifyMap[ag.id];
        if (vInfo) {
          var vLine = el("div", {
            class: "connect-desktop-status" + (!vInfo.pending && !vInfo.ok ? " is-error" : ""),
            style: "font-size:12px"
          }, vInfo.pending
            ? (ko ? "⏳ A2A AgentCard · 연결 확인 중..." : "⏳ Verifying A2A...")
            : ((vInfo.ok ? "✓ " : "✕ ") + vInfo.message + (vInfo.latencyMs != null ? " (" + vInfo.latencyMs + "ms)" : "")));
          card.appendChild(vLine);
        }

        content.appendChild(card);
      });

      // 4) 최근 A2A 통신/확인 이력
      var logSec = el("div", { class: "connect-desktop-card" });
      var logHead = el("div", { style: "display:flex;align-items:center;justify-content:space-between;gap:8px" });
      logHead.appendChild(el("strong", {}, ko ? "최근 A2A 통신 · 검증 이력" : "Recent A2A Communication Log"));
      var logRefBtn = el("button", { type: "button", class: "connect-desktop-btn", style: "min-height:26px;padding:2px 8px;font-size:11.5px" }, ko ? "↻ 이력 새로고침" : "↻ Refresh Log");
      logRefBtn.addEventListener("click", function () { post({ type: "agentManager:getA2aTasks", limit: 25 }); });
      logHead.appendChild(logRefBtn);
      logSec.appendChild(logHead);
      var rTasks = Array.isArray(agentsState.recentA2aTasks) ? agentsState.recentA2aTasks : [];
      if (!rTasks.length) {
        logSec.appendChild(el("span", { class: "connect-desktop-hint" },
          ko ? "아직 기록된 A2A 태스크가 없습니다. [✓ A2A 확인]을 누르거나 서브 에이전트를 실행하면 기록됩니다." : "No A2A tasks logged yet."
        ));
      } else {
        rTasks.slice(0, 6).forEach(function (t) {
          logSec.appendChild(el("div", { class: "connect-desktop-hint" },
            (t.ok ? "● " : "✕ ") + (t.fromAgent || "main") + " → " + (t.toName || t.toAgent) +
            " [" + t.stage + "/" + t.transport + " · " + t.state + " · " + t.latencyMs + "ms] " +
            (t.summary || t.error || "")
          ));
        });
      }
      content.appendChild(logSec);
    }

    function renderList() {
      var q = searchIn.value.trim().toLowerCase();
      clearSearchBtn.style.display = q ? "inline-flex" : "none";

      // 카테고리별 매칭 카운트 계산
      var counts = { all: 0 };
      CATEGORIES.forEach(function (c) { counts[c.id] = 0; });
      SCHEMA.forEach(function (spec) {
        if (matchesQuery(spec, q)) {
          counts.all++;
          counts[spec.cat] = (counts[spec.cat] || 0) + 1;
        }
      });
      CATEGORIES.forEach(function (c) {
        if (c.id === "agents") {
          navCounts[c.id].textContent = agentsState.config
            ? String(1 + (agentsState.config.sub_agents || []).length)
            : "A2A";
        } else {
          navCounts[c.id].textContent = String(counts[c.id] || 0);
        }
        navButtons[c.id].classList.toggle("is-active", activeCat === c.id);
        // 기본 보기에서는 보일 설정이 없는 분류를 접는다.
        var hide = !showAdvanced && !q && c.id !== "all" && c.id !== "agents" && !(counts[c.id] > 0);
        navButtons[c.id].style.display = hide ? "none" : "";
      });

      content.innerHTML = "";
      if (activeCat === "agents") {
        renderAgentsSettingsPanel();
        return;
      }
      var visible = SCHEMA.filter(function (spec) {
        return (activeCat === "all" || spec.cat === activeCat) && matchesQuery(spec, q);
      });
      countBadge.textContent = (ko ? visible.length + "개 설정" : visible.length + " settings");

      if (!visible.length) {
        content.appendChild(el("div", { class: "connect-desktop-hint", style: "padding:24px;text-align:center" },
          ko ? "검색어와 일치하는 설정이 없습니다." : "No settings matched your search."
        ));
        return;
      }

      var lastCat = null;
      visible.forEach(function (spec) {
        if (activeCat === "all" && spec.cat !== lastCat) {
          lastCat = spec.cat;
          var catObj = CATEGORIES.filter(function (c) { return c.id === spec.cat; })[0];
          content.appendChild(el("div", { class: "connect-vsc-group-title" }, catObj ? catObj.label : spec.cat));
        }
        var card = el("div", { class: "connect-vsc-item", "data-setting-key": spec.key });
        var top = el("div", { class: "connect-vsc-item-head" });
        var titleWrap = el("div", { class: "connect-vsc-item-title" });
        titleWrap.appendChild(el("span", {}, spec.title));
        titleWrap.appendChild(el("span", { class: "connect-vsc-key" }, "connectCode." + spec.key));
        top.appendChild(titleWrap);
        if (spec.key !== "workspace" && spec.key !== "apiKey") {
          var resetBtn = el("button", { type: "button", class: "connect-vsc-reset", title: ko ? "기본값으로 되돌리기" : "Reset to default" }, "↺");
          resetBtn.addEventListener("click", function () {
            state[spec.key] = Array.isArray(spec.def) ? spec.def.slice() : spec.def;
            renderList();
          });
          top.appendChild(resetBtn);
        }
        card.appendChild(top);
        if (spec.type !== "boolean") {
          card.appendChild(el("div", { class: "connect-vsc-desc" }, spec.desc));
        }
        card.appendChild(buildControl(spec, card));
        content.appendChild(card);
      });
    }

    searchIn.addEventListener("input", renderList);
    clearSearchBtn.addEventListener("click", function () { searchIn.value = ""; renderList(); searchIn.focus(); });

    toggleJsonBtn.addEventListener("click", function () {
      jsonMode = !jsonMode;
      if (jsonMode) {
        jsonArea.value = JSON.stringify(buildExportJsonObject(), null, 2);
        jsonShown = jsonArea.value;
        body.style.display = "none";
        searchBar.style.display = "none";
        jsonWrap.classList.add("is-active");
        toggleJsonBtn.textContent = ko ? "☰ UI 설정으로 돌아가기" : "☰ Switch to UI";
      } else {
        try {
          applyJsonTextToState(jsonArea.value);
          setStatus("", false);
        } catch (err) {
          setStatus(jsonProblem(err), true);
          jsonMode = true;
          return;
        }
        jsonWrap.classList.remove("is-active");
        body.style.display = "flex";
        searchBar.style.display = "flex";
        toggleJsonBtn.textContent = ko ? "{ } JSON 편집" : "{ } Edit JSON";
        renderList();
      }
    });

    applyJsonToUiBtn.addEventListener("click", function () {
      try {
        applyJsonTextToState(jsonArea.value);
        jsonMode = false;
        jsonWrap.classList.remove("is-active");
        body.style.display = "flex";
        searchBar.style.display = "flex";
        toggleJsonBtn.textContent = ko ? "{ } JSON 편집" : "{ } Edit JSON";
        renderList();
        setStatus(ko ? "JSON 내용을 UI 설정에 반영했습니다. 저장을 누르면 적용됩니다." : "Applied JSON to UI. Click Save to persist.", false);
      } catch (err) {
        setStatus(jsonProblem(err), true);
      }
    });

    loadFileBtn.addEventListener("click", function () { loadFileInput.click(); });
    loadFileInput.addEventListener("change", function () {
      var f = loadFileInput.files && loadFileInput.files[0];
      if (!f) return;
      var reader = new FileReader();
      reader.onload = function () {
        var raw = String(reader.result || "");
        try {
          // 이 화면에 없는 항목(프로필 · 사고 수준 등)이 든 파일은 가져오기 미리 보기로 넘긴다(49차 BUG-050).
          if (hasSettingsOutsideForm(raw)) {
            if (modalUnsavedLabel && modalUnsavedLabel() && !window.confirm(ko
              ? "저장하지 않은 설정 변경이 있습니다. 버리고 파일 가져오기로 넘어갈까요?"
              : "You have unsaved changes. Discard them and import the file?")) return;
            openImportSettings(raw);
            return;
          }
          applyJsonTextToState(raw);
          if (jsonMode) {
            jsonArea.value = JSON.stringify(buildExportJsonObject(), null, 2);
          } else {
            renderList();
          }
          setStatus(ko ? ("파일을 불러왔습니다(" + f.name + "). '전체 설정 저장'을 눌러 적용하세요.") : ("Loaded " + f.name + ". Click Save to apply."), false);
        } catch (err) {
          setStatus((ko ? "설정 파일 읽기 오류: " : "Failed to parse file: ") + err.message, true);
        }
      };
      reader.readAsText(f);
      loadFileInput.value = "";
    });

    // ── 하단 고정 저장 바 ──
    var footer = el("div", { class: "connect-vsc-footer" });
    statusEl = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });
    var footerStatusEl = statusEl;
    var actions = el("div", { class: "connect-desktop-actions", style: "margin-top:0" });
    var cancel = el("button", { type: "button" }, TEXT.cancel);
    cancel.addEventListener("click", requestClose);

    /* 저장이 막혔을 때 그 칸을 보이게 하고 포커스한다 — 아래쪽 칸의 빨간 테두리만으로는 왜 저장이 안 되는지
       알 수 없었다 (39차 QA BUG-004). 지금 분류 · 검색 · 기본 보기에서 가려져 있으면 전체 고급 보기로 연다. */
    function revealSetting(key) {
      if (!key) return;
      var sel = '[data-setting-key="' + String(key).replace(/["\\]/g, "\\$&") + '"]';
      var card = content.querySelector(sel);
      if (!card) {
        activeCat = "all";
        searchIn.value = "";
        if (!showAdvanced) {
          showAdvanced = true;
          syncAdvancedToggle();
        }
        renderList();
        card = content.querySelector(sel);
      }
      if (!card) return;
      if (card.scrollIntoView) card.scrollIntoView({ block: "center" });
      var input = card.querySelector("input, textarea, select");
      if (input) {
        try { input.focus({ preventScroll: true }); } catch (_) { input.focus(); }
      }
    }
    var save = el("button", { type: "button", class: "primary" }, ko ? "전체 설정 저장" : "Save All Settings");
    save.addEventListener("click", function () {
      if (jsonMode) {
        try {
          applyJsonTextToState(jsonArea.value);
        } catch (err) {
          setStatus(jsonProblem(err), true);
          return;
        }
      }
      // 숫자 칸 검사 — 입력칸의 min/max 속성은 브라우저가 저장을 막지 않는다.
      var problems = [];
      var firstBadKey = null;
      SCHEMA.forEach(function (spec) {
        if (spec.type !== "number") return;
        var why = numberProblem(spec, state[spec.key]);
        if (why) {
          problems.push((spec.title || spec.key) + " — " + why);
          if (!firstBadKey) firstBadKey = spec.key;
        }
      });
      Object.keys(invalidJson).forEach(function (key) {
        problems.push(settingName(key) + " — " + invalidJson[key]);
        if (!firstBadKey) firstBadKey = key;
      });
      if (problems.length) {
        statusEl = footerStatusEl;
        setStatus((ko ? "저장하지 않았습니다. 값을 확인하세요: " : "Not saved. Check: ") + problems.slice(0, 3).join(" / ") + (problems.length > 3 ? " …" : ""), true);
        revealSetting(firstBadKey);
        return;
      }
      var message = settingsSaveMessage(SCHEMA, openedValues, state, workspaceTyped && state.workspace !== openedWorkspace);
      if (String(state.apiKey || "").trim()) message.apiKey = String(state.apiKey).trim();
      save.disabled = true;
      closingAfterSettingsSave = true;
      setStatus(TEXT.saving, false);
      settingsRebase = settingsSnapshot && settingsSnapshot();
      if (agentsState.dirty && agentsState.config) {
        pendingSettingsMessage = message;
        // 탭의 저장이 아직 가는 중이면 그 답을 받은 뒤에 이어 간다(onConfigSaved).
        if (agentsState.saving) agentsState.saveAgain = true;
        else if (!saveAgents()) {
          stopFullSave();
          setStatus(TEXT.noHost, true);
        }
        return;
      }
      if (!post(message)) {
        closingAfterSettingsSave = false;
        save.disabled = false;
        setStatus(TEXT.noHost, true);
      }
    });
    actions.appendChild(cancel);
    actions.appendChild(save);
    footer.appendChild(statusEl);
    footer.appendChild(actions);
    box.appendChild(footer);

    renderList();
    backdrop.appendChild(box);
    backdrop.addEventListener("click", function (ev) { if (ev.target === backdrop) requestClose(); });
    document.body.appendChild(backdrop);
    modal = backdrop;
    document.addEventListener("keydown", onKey);
    settingsChanged = function () {
      return comparableState() !== openedState ||
        (workspaceTyped && state.workspace !== openedWorkspace) ||
        agentsState.dirty ||
        (jsonMode && jsonArea.value !== jsonShown);
    };
    settingsSnapshot = function () {
      var saved = { state: comparableState(), values: JSON.stringify(state), workspace: state.workspace, json: jsonArea.value };
      return function () {
        openedState = saved.state;
        openedValues = JSON.parse(saved.values);
        openedWorkspace = saved.workspace;
        workspaceTyped = false;
        jsonShown = saved.json;
      };
    };
    closeGuard = function () {
      return !settingsChanged() || window.confirm(ko ? "저장하지 않은 설정 변경이 있습니다. 버리고 닫을까요?" : "Discard unsaved settings changes?");
    };
    searchIn.focus();
  }

  // 호스트는 설정 키로 말한다 — 화면에 보이는 이름으로 바꾼다 (49차 BUG-106).
  var settingTitles = {};
  function settingName(key) { return settingTitles[key] || key; }
  function namedRejection(text) {
    var m = /^([A-Za-z][\w.]*)=(.*?)( \([^()]*(\([^()]*\)[^()]*)*\))?$/.exec(String(text));
    if (!m) return String(text);
    if (m[1] === "unset") return settingName(m[2]) + (ko ? " (비우지 못했습니다)" : " (could not be cleared)");
    return settingName(m[1]) + ": " + (m[2] || (ko ? "(비어 있음)" : "(empty)")) + (m[3] || "");
  }

  function settingsSaved(result) {
    result = result || {};
    var rejected = result.rejected || [];
    if (!modal) return;
    var save = modal.querySelector(".connect-desktop-actions .primary");
    if (save) save.disabled = false;
    // H-5: 가져오기 확인 창(`confirmImport`)은 위험 가져오기에서 확인 단추가 `.primary` 가 아니라(`danger`)
    // 거부된 뒤에도 영구 비활성으로 남았다 — 결과가 돌아오면 이 창의 모든 단추를 다시 켠다.
    Array.prototype.forEach.call(modal.querySelectorAll(".connect-desktop-actions button"), function (b) { b.disabled = false; });
    // `ignored:<키>` 는 저장에 실패한 것이 아니라 가져온 파일에서 건너뛴 항목이다.
    var skipped = [];
    rejected = rejected.filter(function (item) {
      var key = /^ignored:([\s\S]*)$/.exec(String(item));
      if (key) skipped.push(settingName(key[1]));
      return !key;
    });
    var skippedText = skipped.length ? (ko ? "쓸 수 없어 건너뛴 항목: " : "Skipped, cannot be used: ") + skipped.join(", ") : "";
    if (!rejected.length && skipped.length) {
      closingAfterSettingsSave = false;
      if (settingsChanged && settingsRebase) settingsRebase();
      if (settingsChanged) settingsRebase = null;
      setStatus(TEXT.saved + " " + skippedText, false);
      if (statusEl && statusEl.scrollIntoView) statusEl.scrollIntoView({ block: "nearest" });
      return;
    }
    if (rejected.length) {
      closingAfterSettingsSave = false;
      setStatus(TEXT.rejected + rejected.map(namedRejection).join(", ") + (skippedText ? " · " + skippedText : ""), true);
      if (statusEl && statusEl.scrollIntoView) statusEl.scrollIntoView({ block: "nearest" });
      return;
    }
    if (settingsChanged) {
      if (settingsRebase) settingsRebase();
      settingsRebase = null;
      // 저장을 누른 뒤에 고친 것이 있으면 닫지 않는다 — 닫으면 말없이 사라진다.
      if (closingAfterSettingsSave && !settingsChanged()) {
        closingAfterSettingsSave = false;
        setStatus(TEXT.saved, false);
        close();
        return;
      }
      closingAfterSettingsSave = false;
      setStatus(TEXT.saved, false);
      return;
    }
    setStatus(TEXT.saved, false);
    setTimeout(close, 700);
  }

  // ── 2. 설정 가져오기 모달 (원본 importSettingsCommand) ────────────────────
  // BUG-101: 가져오기는 먼저 무엇이 바뀌는지(특히 권한 모드 상승과, 그 자리에서 프로그램을
  // 실행하게 되는 MCP 서버) 보여주고, 사용자가 확인을 눌러야 실제로 적용한다.
  /** `preset` 이 있으면 그 내용으로 바로 미리 보기를 청한다(설정 화면의 "JSON 파일 불러오기"). */
  function openImportSettings(preset) {
    var shell = createModalShell(ko ? "설정 가져오기" : "Import Settings");
    var body = el("div", { class: "connect-desktop-form" });
    var form = el("form", { class: "connect-desktop-form", style: "gap:12px" });
    var fileIn = el("input", { type: "file", accept: ".json,application/json", class: "connect-desktop-input" });
    var area = el("textarea", {
      class: "connect-desktop-input",
      rows: "8",
      placeholder: '{"engine":"openai-compat","baseUrl":"http://127.0.0.1:8000/v1","model":"..."}'
    });
    fileIn.addEventListener("change", function () {
      var f = fileIn.files && fileIn.files[0];
      if (!f) return;
      var reader = new FileReader();
      reader.onload = function () { area.value = String(reader.result || ""); };
      reader.readAsText(f);
    });
    form.appendChild(field("connectImportFile", ko ? "JSON 파일 선택" : "Select JSON file", fileIn));
    form.appendChild(field("connectImportText", ko ? "또는 JSON 내용 붙여넣기" : "Or paste JSON content", area));
    statusEl = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });
    form.appendChild(statusEl);
    var actions = el("div", { class: "connect-desktop-actions" });
    var cancel = el("button", { type: "button" }, TEXT.cancel);
    cancel.addEventListener("click", requestClose);
    var apply = el("button", { type: "submit", class: "primary" }, ko ? "미리 보기" : "Preview");
    actions.appendChild(cancel);
    actions.appendChild(apply);
    form.appendChild(actions);
    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var content = area.value.trim();
      if (!content) {
        setStatus(ko ? "가져올 JSON 내용을 입력하거나 파일을 선택하세요." : "Choose a file or paste JSON.", true);
        return;
      }
      apply.disabled = true;
      setStatus(ko ? "확인하는 중…" : "Checking…", false);
      post({ type: "desktop:importSettings", content: content });
    });
    body.appendChild(form);
    shell.box.appendChild(body);
    mountModal(shell);
    importShown = shell.backdrop;
    importShown.connectImportBody = body;
    importShown.connectImportForm = form;
    if (typeof preset === "string") {
      area.value = preset;
      apply.disabled = true;
      setStatus(ko ? "확인하는 중…" : "Checking…", false);
      post({ type: "desktop:importSettings", content: preset });
    }
    // LB-5(코드감사 2026-12-02 2차): 붙여넣은 JSON 이 Esc/배경클릭/취소로 바로 사라졌다 —
    // closeGuard 가 없었다.
    closeGuard = function () {
      return !area.value.trim() ||
        window.confirm(ko ? "붙여넣은 가져오기 내용이 사라집니다. 닫으시겠습니까?" : "The pasted import content will be lost. Close anyway?");
    };
  }

  /** 호스트가 가져올 내용을 미리 읽고 돌려준 결과 — 바뀌는 것을 보여주고 확인을 받는다. */
  function confirmImport(preview) {
    preview = preview || {};
    if (modal !== importShown || !importShown) return; // 그사이 창을 닫았으면 늦은 답은 버린다.
    var body = importShown.connectImportBody;
    body.innerHTML = "";
    var listOf = function (value) { return Array.isArray(value) ? value : []; };
    var wholeCommand = "display:block;max-height:none;overflow:visible;white-space:pre-wrap";
    var permChange = preview.permissionChange;
    var modeChange = preview.modeChange;
    var serverChange = preview.serverChange;
    var profileChanges = listOf(preview.profileChanges);
    var profilesRemoved = listOf(preview.profilesRemoved);
    var mcpSwitch = preview.mcpSwitch;
    var mcpChanges = listOf(preview.mcpChanges);
    var mcpRemoved = listOf(preview.mcpRemoved);
    var mcpTurnedOff = listOf(preview.mcpTurnedOff);
    var emptied = listOf(preview.emptiedSecrets);
    var runChanges = listOf(preview.runChanges);
    var changedSettings = listOf(preview.changedSettings);
    var danger = Boolean(permChange || modeChange || serverChange || mcpSwitch) ||
      profileChanges.some(function (p) { return p.from; }) ||
      profilesRemoved.length + mcpChanges.length + mcpRemoved.length + mcpTurnedOff.length + emptied.length + runChanges.length > 0;

    if (danger) {
      body.appendChild(el("div", { class: "connect-desktop-banner", style: "border:1px solid #f2b84b;color:var(--connect-warn,#f2b84b)" },
        ko ? "⚠ 아래 내용을 확인하세요 — 가져오면 바로 적용됩니다." : "⚠ Review this before importing — it applies immediately."
      ));
    }
    if (permChange) {
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        ko
          ? ("권한 모드가 '" + permChange.from + "' → '" + permChange.to + "' 로 바뀝니다.")
          : ("Permission mode changes from '" + permChange.from + "' to '" + permChange.to + "'.")
      ));
    }
    if (modeChange) {
      var asksNothing = modeChange.to === "auto";
      body.appendChild(el("div", { class: "connect-desktop-status" + (asksNothing ? " is-error" : "") },
        ko
          ? ("실행 모드가 '" + modeChange.from + "' → '" + modeChange.to + "' 로 바뀝니다." + (asksNothing ? " AUTO 는 모든 작업을 묻지 않고 진행합니다." : ""))
          : ("Run mode changes from '" + modeChange.from + "' to '" + modeChange.to + "'." + (asksNothing ? " AUTO runs everything without asking." : ""))
      ));
    }
    if (serverChange) {
      var fromUrl = serverChange.from || (ko ? "(없음)" : "(none)");
      var toUrl = serverChange.to || (ko ? "(없음)" : "(none)");
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        ko
          ? ("모델 서버 주소가 '" + fromUrl + "' → '" + toUrl + "' 로 바뀝니다. 대화 내용이 이 주소로 갑니다.")
          : ("The model server changes from '" + fromUrl + "' to '" + toUrl + "'. Your conversations go to this address.")
      ));
    }
    // 이름이 같은 프로필의 주소가 바뀌면 그 이름으로 저장한 API 키는 새 주소로 가지 않는다. 새로 생기는 프로필은 `from` 이 비어 있다.
    profileChanges.forEach(function (p) {
      var name = "'" + (p.name || "?") + "'";
      var address = p.to || (ko ? "(없음)" : "(none)");
      body.appendChild(el("div", { class: p.from ? "connect-desktop-status is-error" : "connect-desktop-hint" },
        p.from
          ? (ko
            ? ("서버 프로필 " + name + " 의 주소가 '" + p.from + "' → '" + address + "' 로 바뀝니다. 이 프로필에 저장한 API 키는 새 주소로 보내지 않으니, 필요하면 다시 입력하세요.")
            : ("Server profile " + name + " changes from '" + p.from + "' to '" + address + "'. The API key saved for this profile is not sent to the new address; enter it again if needed."))
          : ((ko ? "새 서버 프로필 " : "New server profile ") + name + " — " + address)
      ));
    });
    if (profilesRemoved.length) {
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        (ko ? "가져오면 목록에서 없어지는 서버 프로필 — " : "Importing removes these server profiles — ") + profilesRemoved.join(", ")
      ));
    }
    if (mcpSwitch) {
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        mcpSwitch.to === "off"
          ? (ko ? "MCP 를 통째로 끕니다 — 작업 폴더와 플러그인의 서버도 실행되지 않습니다." : "This turns MCP off — servers from the work folder and plugins stop too.")
          : (ko ? "꺼 둔 MCP 를 다시 켭니다 — 작업 폴더와 플러그인의 서버도 함께 켜집니다." : "This turns MCP back on, including servers from the work folder and plugins.")
      ));
    }
    if (mcpRemoved.length) {
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        (ko ? "가져오면 목록에서 없어지는 MCP 서버 — " : "Importing removes these MCP servers — ") + mcpRemoved.join(", ")
      ));
    }
    if (mcpTurnedOff.length && !mcpSwitch) {
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        (ko ? "가져오면 꺼지는 MCP 서버 — " : "Importing turns these MCP servers off — ") + mcpTurnedOff.join(", ")
      ));
    }
    if (mcpChanges.length) {
      body.appendChild(el("div", { class: "connect-desktop-section-head" },
        ko ? ("새로 실행되거나 바뀌는 MCP 서버 (" + mcpChanges.length + ")") : ("New or changed MCP servers (" + mcpChanges.length + ")")
      ));
      mcpChanges.forEach(function (s) {
        var card = el("div", { class: "connect-desktop-card" });
        var row = el("div", { style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" });
        row.appendChild(el("strong", {}, s.name || "(unnamed)"));
        row.appendChild(el("span", { class: "connect-desktop-badge is-muted" }, s.transport || "stdio"));
        card.appendChild(row);
        // 가져오기 전에는 명령을 끝까지 보인다 — 목록 화면의 세 줄 줄임을 끈다.
        card.appendChild(el("div", { class: "connect-desktop-hint connect-mcp-cmd", style: wholeCommand }, s.detail || ""));
        var extra = [];
        if (s.hasEnv) extra.push((ko ? "환경 변수: " : "Env vars: ") + listOf(s.envNames).join(", "));
        if (s.hasHeaders) extra.push((ko ? "요청 헤더: " : "Headers: ") + listOf(s.headerNames).join(", "));
        if (extra.length) card.appendChild(el("div", { class: "connect-desktop-hint" }, extra.join(" · ")));
        body.appendChild(card);
      });
    }
    // 승인 없이 실행되는 것 — 설정 이름이 아니라 명령 · 경로 자체를 보인다.
    if (runChanges.length) {
      body.appendChild(el("div", { class: "connect-desktop-section-head" },
        ko ? "가져오면 승인 없이 실행되는 명령 · 경로" : "Commands and paths that will run without asking"
      ));
      var runLabels = {
        "verification.commands": ko ? "작업을 마친 뒤 실행하는 검증 명령" : "Check commands run after a task",
        "workspace": ko ? "새 작업 폴더 (그 폴더의 훅과 MCP 서버가 실행될 수 있습니다)" : "New work folder (its hooks and MCP servers can run)",
        "integrations.plugins.paths": ko ? "플러그인 폴더 (그 안의 훅이 실행됩니다)" : "Plugin folders (their hooks run)",
        "skills.paths": ko ? "스킬 폴더 (그 안의 MCP 서버가 실행됩니다)" : "Skill folders (their MCP servers run)",
        "tools.requireExecApproval": ko ? "훅 · MCP 실행 전 승인 받기를 끕니다" : "Turns off approval before hooks and MCP servers run"
      };
      runChanges.forEach(function (change) {
        var card = el("div", { class: "connect-desktop-card" });
        card.appendChild(el("strong", {}, runLabels[change.setting] || change.setting));
        if (change.setting !== "tools.requireExecApproval") {
          listOf(change.items).forEach(function (item) {
            card.appendChild(el("div", { class: "connect-desktop-hint connect-mcp-cmd", style: wholeCommand }, String(item)));
          });
        }
        body.appendChild(card);
      });
    }
    // DT-01: 저장해 둔 값이 비워지는 서버 — 값은 싣지 않고 서버 이름 · 키 이름만.
    if (emptied.length) {
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        (ko ? "가져오면 저장돼 있는 MCP 값이 비워집니다 — " : "Importing empties these saved MCP values — ") +
        emptied.map(function (s) { return s.server + ": " + (s.keys || []).join(", "); }).join(" / ")
      ));
    }
    var ignored = listOf(preview.ignored);
    if (ignored.length) {
      body.appendChild(el("div", { class: "connect-desktop-status is-error" },
        (ko ? "가져오지 않는 항목 — " : "These items are not imported — ") + ignored.join(", ")
      ));
    }
    // 위에서 따로 말하지 않은 변경(자동 승인 등)도 이름은 모두 보인다.
    body.appendChild(el("div", { class: "connect-desktop-hint" },
      changedSettings.length
        ? (ko ? "바뀌는 설정 (" : "Settings that change (") + changedSettings.length + ") — " + changedSettings.join(", ")
        : (ko ? "지금 설정과 같아서 바뀌는 것이 없습니다." : "Same as the current settings — nothing changes.")
    ));
    statusEl = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });
    body.appendChild(statusEl);
    var actions = el("div", { class: "connect-desktop-actions" });
    var back = el("button", { type: "button" }, ko ? "취소" : "Cancel");
    back.addEventListener("click", requestClose);
    var ok = el("button", { type: "button", class: danger ? "danger" : "primary" }, ko ? "가져오기 적용" : "Apply Import");
    ok.addEventListener("click", function () {
      ok.disabled = true; back.disabled = true;
      setStatus(ko ? "가져오는 중…" : "Importing…", false);
      post({ type: "desktop:importSettings", content: preview.raw, confirm: true });
    });
    actions.appendChild(back);
    actions.appendChild(ok);
    body.appendChild(actions);
  }

  // ── 3. 서버 프로필 선택 · 추가 · 수정 · 이름 변경 · 삭제 · 연결 검사 모달 ──
  var activeProfileTester = null;

  /* 프로필 창을 요청한 뒤 도착하기 전의 상태 — 그 사이에 다른 창을 열거나 Esc 를 누르면 버린다. */
  var profileRequest = { pending: false, superseded: false };
  function supersedeProfileRequest() {
    if (profileRequest.pending) profileRequest.superseded = true;
  }
  document.addEventListener("click", function (ev) {
    if (ev.target && ev.target.closest && ev.target.closest("#engineButton")) {
      profileRequest = { pending: true, superseded: false };
    }
  }, true);
  document.addEventListener("keydown", function (ev) {
    if (ev.key === "Escape") supersedeProfileRequest();
  }, true);

  /* 열려 있는 프로필 창의 모델 목록을 갱신하는 함수 — 창이 닫히면 비운다. */
  var activeProfileModels = null;
  function profileModels(res) {
    if (typeof activeProfileModels === "function") {
      activeProfileModels(res && Array.isArray(res.models) ? res.models : []);
    }
  }

  /* 저장 · 전환 뒤 창을 다시 그릴 때 그 사이에 쓰던 프로필 칸을 옮긴다(49차 BUG-101). */
  var profileDraft = null;

  /* 서버 주소로 쓸 수 없는 이유 — 호스트도 같은 것을 거절한다. */
  function serverUrlProblem(url) {
    if (/^stub:\/\//.test(url)) return "";
    if (!/^https?:\/\//i.test(url)) return ko ? "http:// 또는 https:// 로 시작해야 합니다." : "Start the address with http:// or https://.";
    if (/\s/.test(url)) return ko ? "주소에 빈칸이 있습니다." : "The address contains a space.";
    try {
      if (/^https?:\/\/[\/:?#]/i.test(url) || !new URL(url).hostname) return ko ? "서버 이름(호스트)이 없습니다." : "The host name is missing.";
    } catch (_e) {
      return ko ? "주소 형식이 아닙니다. 서버 이름과 포트 번호(1~65535)를 확인해 주세요." : "Not a valid address: check the host name and port (1-65535).";
    }
    return "";
  }

  function openProfiles(report) {
    report = report || {};
    // 저장 · 전환 뒤의 갱신은 사용자가 창을 닫았으면 버린다 (BUG-802).
    if (report.onlyIfOpen && !activeProfileModels) return;
    if (!report.onlyIfOpen) {
      var superseded = profileRequest.superseded;
      profileRequest = { pending: false, superseded: false };
      if (superseded) return;
    }
    var profiles = Array.isArray(report.profiles) ? report.profiles : [];
    var active = report.activeProfile || "";
    var enums = report._enums || {};
    var availableModels = Array.isArray(report.availableModels) ? report.availableModels : [];
    var editingOriginal = null;
    var draft = report.onlyIfOpen && profileDraft ? profileDraft() : null;

    var shell = createModalShell(ko ? "서버 프로필 관리" : "Server Profiles");
    var wrap = el("div", { class: "connect-desktop-form" });

    // 현재 적용 중인 서버 요약 배너
    var activeObj = profiles.filter(function (p) { return p.name === active; })[0] || profiles[0];
    if (activeObj) {
      var banner = el("div", { class: "connect-desktop-banner" });
      var bLeft = el("div", { class: "connect-desktop-card-info" });
      var bHead = el("div", { style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" });
      bHead.appendChild(el("span", { class: "connect-desktop-badge" }, ko ? "현재 적용 중" : "Active Server"));
      bHead.appendChild(el("strong", {}, activeObj.name || "default"));
      bLeft.appendChild(bHead);
      bLeft.appendChild(el("div", { class: "connect-desktop-hint" },
        (activeObj.engine || "openai-compat") + " · " + (activeObj.baseUrl || "-") +
        (activeObj.model ? " · " + activeObj.model : "")
      ));
      var eff = report.effective;
      if (report.overridden && eff && eff.baseUrl && (eff.baseUrl !== activeObj.baseUrl || (eff.model || "") !== (activeObj.model || ""))) {
        // 환경변수 · 공유 .env 가 프로필을 덮고 있다 — 실제로 쓰는 서버를 말한다 (35차 QA BUG-044).
        bLeft.appendChild(el("div", { class: "connect-desktop-hint", style: "color:var(--connect-warn,#e5a50a);opacity:1;font-weight:600" },
          (ko ? "⚠ 환경변수/.env 가 프로필을 덮어써 실제로는 이 서버를 씁니다: " : "⚠ Environment variables / .env override the profile; the engine really uses: ") +
          (eff.engine || "openai-compat") + " · " + eff.baseUrl + (eff.model ? " · " + eff.model : "")
        ));
      }
      banner.appendChild(bLeft);
      wrap.appendChild(banner);
    }

    // 프로필 목록 (적용 선택 · 수정/이름 변경 · 삭제)
    wrap.appendChild(el("div", { class: "connect-desktop-section-head" },
      (ko ? "등록된 서버 목록 (" : "Saved Servers (") + profiles.length + ")"
    ));

    var formTitle = el("div", { class: "connect-desktop-section-head" }, ko ? "새 서버 프로필 추가" : "Add Server Profile");
    var pName = textInput("");
    pName.placeholder = ko ? "예: 로컬 Ollama / 사내 vLLM" : "e.g. Local Ollama / vLLM";
    var pEngine = select(enums.engine || ["openai-compat", "anthropic"], "openai-compat");
    var pUrl = textInput("http://127.0.0.1:8000/v1");
    pUrl.placeholder = "http://127.0.0.1:8000/v1";
    var pModel = textInput("");
    var pKey = textInput("", "password");
    var pApplyCheck = el("input", { type: "checkbox" });
    pApplyCheck.checked = true;
    var submitBtn = el("button", { type: "submit", class: "primary" }, ko ? "서버 추가 및 적용" : "Add & Apply");
    var cancelEditBtn = el("button", { type: "button", style: "display:none" }, ko ? "수정 취소" : "Cancel Edit");

    // RD-4(실행 QA 4차 2026-12-03): "저장 후 바로 적용"을 꺼도(D-9 덕에 실제로 전환 안 함)
    // 버튼 글자는 그대로 "서버 추가 및 적용"으로 남아 동작과 안내가 어긋났다 — add 모드에서만
    // 체크 상태를 따라간다(수정 모드 문구 "수정 내용 저장"은 적용 여부를 말하지 않아 그대로 둔다).
    pApplyCheck.addEventListener("change", function () {
      if (editingOriginal) return;
      submitBtn.textContent = pApplyCheck.checked
        ? (ko ? "서버 추가 및 적용" : "Add & Apply")
        : (ko ? "서버 추가" : "Add");
    });

    // LB-5(코드감사 2026-12-02 2차): 아래 X버튼/배경클릭/Esc 는 `createModalShell`이
    // 이미 `requestClose`로 묻지만, 이 폼엔 `closeGuard`가 등록된 적이 없어 입력 중
    // (API 키 포함)에도 바로 닫혔다. 폼 상태를 열었을 때/add-edit 전환 때마다 다시 찍어
    // 두고, 그 뒤로 달라졌을 때만 확인창을 띄운다.
    function formState() {
      return [pName.value, pEngine.value, pUrl.value, pModel.value, pKey.value, pApplyCheck.checked].join("\u0000");
    }
    var openedFormState = formState();
    var sentFormState = null;

    function resetFormToAdd() {
      editingOriginal = null;
      formTitle.textContent = ko ? "새 서버 프로필 추가" : "Add Server Profile";
      pName.value = "";
      pEngine.value = "openai-compat";
      pUrl.value = "http://127.0.0.1:8000/v1";
      pModel.value = "";
      pKey.value = "";
      pApplyCheck.checked = true;
      submitBtn.textContent = ko ? "서버 추가 및 적용" : "Add & Apply";
      cancelEditBtn.style.display = "none";
      if (typeof refreshKeyHint === "function") refreshKeyHint();
      setStatus("", false);
      openedFormState = formState();
    }

    function startEditProfile(p) {
      editingOriginal = p.name;
      formTitle.textContent = (ko ? "서버 프로필 수정 / 이름 변경: " : "Edit / Rename Profile: ") + p.name;
      pName.value = p.name || "";
      pEngine.value = p.engine || "openai-compat";
      pUrl.value = p.baseUrl || "";
      pModel.value = p.model || "";
      pKey.value = "";
      pApplyCheck.checked = (p.name === active);
      submitBtn.textContent = ko ? "수정 내용 저장" : "Save Changes";
      cancelEditBtn.style.display = "inline-flex";
      if (typeof refreshKeyHint === "function") refreshKeyHint();
      setStatus(ko ? "이름이나 서버 주소·모델을 수정한 뒤 저장하세요." : "Edit name, URL, or model and save.", false);
      pName.focus();
      pName.scrollIntoView({ behavior: "smooth", block: "center" });
      openedFormState = formState();
    }

    cancelEditBtn.addEventListener("click", resetFormToAdd);

    profiles.forEach(function (p) {
      var isAct = p.name === active;
      var card = el("div", { class: "connect-desktop-card" + (isAct ? " is-active" : "") });
      var top = el("div", { class: "connect-desktop-card-top" });
      var info = el("div", { class: "connect-desktop-card-info" });
      var titleRow = el("div", { style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" });
      titleRow.appendChild(el("strong", {}, p.name || p.id));
      if (isAct) {
        titleRow.appendChild(el("span", { class: "connect-desktop-badge" }, ko ? "적용 중" : "Active"));
      }
      if (p.keyForOtherServer) {
        titleRow.appendChild(el("span", { class: "connect-desktop-badge is-muted", style: "font-size:10.5px" },
          ko ? "저장한 키는 예전 주소용 — 다시 입력 필요" : "Saved key is for the old address — enter it again"));
      } else if (p.hasDedicatedKey) {
        titleRow.appendChild(el("span", { class: "connect-desktop-badge", style: "font-size:10.5px;opacity:.9" }, ko ? "🔑 전용 키 저장됨" : "🔑 Dedicated Key"));
      } else if (p.hasApiKey) {
        titleRow.appendChild(el("span", { class: "connect-desktop-badge is-muted", style: "font-size:10.5px" }, ko ? "🔑 공용 키 사용" : "🔑 Shared Key"));
      } else {
        titleRow.appendChild(el("span", { class: "connect-desktop-badge is-muted", style: "font-size:10.5px" }, ko ? "키 미설정" : "No Key"));
      }
      info.appendChild(titleRow);
      info.appendChild(el("div", { class: "connect-desktop-hint" },
        (p.engine || "openai-compat") + " · " + (p.baseUrl || "") + (p.model ? " · " + p.model : "")
      ));
      top.appendChild(info);

      var btns = el("div", { class: "connect-desktop-card-btns" });
      if (!isAct) {
        var useBtn = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "이 서버 적용" : "Apply");
        useBtn.addEventListener("click", function () {
          post({ type: "desktop:selectProfile", name: p.name });
        });
        btns.appendChild(useBtn);
      }
      var editBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "수정 / 이름변경" : "Edit / Rename");
      editBtn.addEventListener("click", function () { startEditProfile(p); });
      btns.appendChild(editBtn);

      if (profiles.length > 1) {
        var delBtn = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "삭제" : "Delete");
        delBtn.addEventListener("click", function () {
          var question = ko
            ? "'" + p.name + "' 서버 프로필을 삭제할까요?\n이 프로필에 저장한 API 키도 함께 지워집니다."
            : "Delete the server profile '" + p.name + "'?\nThe API key saved for it is removed too.";
          if (!window.confirm(question)) return;
          post({ type: "desktop:deleteProfile", name: p.name });
        });
        btns.appendChild(delBtn);
      }
      top.appendChild(btns);
      card.appendChild(top);
      wrap.appendChild(card);
    });

    // 공용 키는 여기에서 보고 지운다(49차 BUG-013).
    if (report.sharedKey) {
      var servers = (report.sharedKey.servers || []).join(", ");
      var sharedRow = el("div", { class: "connect-desktop-row-inline" });
      sharedRow.appendChild(el("div", { class: "connect-desktop-hint", style: "flex:1 1 auto" },
        (ko ? "공용 API 키가 저장돼 있습니다. " : "A shared API key is stored. ") +
        (servers
          ? (ko ? "이 서버에만 보냅니다: " : "It is sent only to: ") + servers
          : (ko ? "전용 키가 없는 서버에 쓰입니다." : "Used for servers without their own key."))));
      var dropShared = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "공용 키 지우기" : "Remove Shared Key");
      dropShared.addEventListener("click", function () {
        if (!window.confirm(ko ? "저장한 공용 API 키를 지울까요?" : "Remove the stored shared API key?")) return;
        post({ type: "desktop:removeSharedKey" });
      });
      sharedRow.appendChild(dropShared);
      wrap.appendChild(sharedRow);
    }

    // 추가 / 수정 폼
    var formSec = el("form", { class: "connect-desktop-section" });
    formSec.appendChild(formTitle);
    var gridA = el("div", { class: "connect-desktop-grid-2" });
    gridA.appendChild(field("connectProfName", ko ? "프로필 이름" : "Profile Name", pName));
    gridA.appendChild(field("connectProfEngine", TEXT.engine, pEngine));
    formSec.appendChild(gridA);
    formSec.appendChild(field("connectProfUrl", TEXT.baseUrl, pUrl));
    var gridB = el("div", { class: "connect-desktop-grid-2" });
    var modelListId = "connectProfModelDatalist";
    pModel.setAttribute("list", modelListId);
    pModel.placeholder = ko ? "모델 이름 입력 또는 연결 검사로 불러오기" : "Type model name or test connection";
    var testConnBtn = el("button", {
      type: "button",
      class: "connect-desktop-btn",
      id: "connectProfTestConnBtn",
      title: ko ? "입력한 서버 주소와 API 키로 연결 및 모델 목록을 확인합니다" : "Test connection and fetch models from server"
    }, ko ? "🔍 연결 검사" : "🔍 Test Connection");
    var modelRow = el("div", { class: "connect-desktop-row-inline" });
    modelRow.appendChild(pModel);
    modelRow.appendChild(testConnBtn);

    var modelField = el("div", { class: "connect-desktop-field" });
    var modelLab = el("label", { for: "connectProfModel" }, TEXT.model);
    pModel.id = "connectProfModel";
    modelField.appendChild(modelLab);
    modelField.appendChild(modelRow);

    var connStatusEl = el("div", {
      class: "connect-desktop-status",
      id: "connectProfConnStatus",
      role: "status",
      "aria-live": "polite",
      style: "font-size:11.5px;min-height:16px"
    });
    modelField.appendChild(connStatusEl);

    var dl = el("datalist", { id: modelListId });
    modelField.appendChild(dl);
    var chipWrap = el("div", { style: "display:flex;gap:4px;flex-wrap:wrap;margin-top:2px" });
    modelField.appendChild(chipWrap);
    modelField.appendChild(el("div", { class: "connect-desktop-hint" },
      ko ? "비워두면 서버 모델을 자동 선택합니다" : "Leave empty to auto-select from server"
    ));

    function renderAvailableModels(list) {
      dl.innerHTML = "";
      chipWrap.innerHTML = "";
      (list || []).forEach(function (m) {
        dl.appendChild(el("option", { value: m }));
        var chip = el("button", {
          type: "button",
          class: "connect-desktop-btn",
          style: "min-height:24px;height:24px;font-size:11px;padding:0 8px"
        }, m);
        chip.addEventListener("click", function () { pModel.value = m; });
        chipWrap.appendChild(chip);
      });
    }
    renderAvailableModels(availableModels);

    testConnBtn.addEventListener("click", function () {
      var u = pUrl.value.trim();
      var problem = u ? serverUrlProblem(u) : (ko ? "서버 주소를 먼저 입력하세요." : "Enter a server URL first.");
      if (problem) {
        connStatusEl.textContent = "✗ " + problem;
        connStatusEl.className = "connect-desktop-status is-error";
        connStatusEl.style.color = "";
        return;
      }
      testConnBtn.disabled = true;
      testConnBtn.textContent = ko ? "검사 중…" : "Testing…";
      connStatusEl.className = "connect-desktop-status";
      connStatusEl.style.color = "var(--muted)";
      connStatusEl.textContent = ko ? "서버 연결 및 모델 목록을 확인하는 중…" : "Checking server connection & models…";
      post({
        type: "desktop:testProfileConnection",
        profileName: editingOriginal || pName.value.trim(),
        engine: pEngine.value,
        baseUrl: u,
        model: pModel.value.trim(),
        apiKey: pKey.value.trim()
      });
    });

    activeProfileTester = function (res) {
      res = res || {};
      testConnBtn.disabled = false;
      testConnBtn.textContent = ko ? "🔍 연결 검사" : "🔍 Test Connection";
      if (res.ok) {
        var models = Array.isArray(res.models) ? res.models : [];
        renderAvailableModels(models);
        if (!pModel.value.trim() && models.length > 0) {
          var profLower = (pName.value || "").trim().toLowerCase();
          var picked = models[0];
          if (profLower) {
            for (var i = 0; i < models.length; i++) {
              var ml = String(models[i]).toLowerCase();
              if (ml === profLower || ml.indexOf(profLower) >= 0 || profLower.indexOf(ml) >= 0) {
                picked = models[i];
                break;
              }
            }
          }
          pModel.value = picked;
        }
        var parts = [];
        if (typeof res.status === "number") parts.push("HTTP " + res.status);
        if (typeof res.elapsedMs === "number") parts.push(res.elapsedMs + "ms");
        parts.push((ko ? "모델 " : "models: ") + models.length + (ko ? "개" : ""));
        connStatusEl.className = "connect-desktop-status";
        connStatusEl.style.color = "var(--success-fg, #64d27f)";
        connStatusEl.textContent = (ko ? "✓ 연결 성공" : "✓ Connected") + " (" + parts.join(" · ") + ")";
      } else {
        var statusPart = typeof res.status === "number" ? (" (HTTP " + res.status + ")") : "";
        var errMsg = res.error || (ko ? "서버에 연결할 수 없습니다." : "Connection failed.");
        connStatusEl.className = "connect-desktop-status is-error";
        connStatusEl.style.color = "";
        // 원시 오류("error sending request for url ...")만으로는 무엇을 고쳐야 할지 모른다 —
        // 서버에 닿지 못한 경우는 평이한 안내를 앞에 붙이고 원문은 뒤에 남긴다.
        var unreachable = /error sending request|connection refused|fetch failed|os error 10061|timed out/i.test(String(errMsg));
        var hint = "";
        if (unreachable) {
          hint = ko
            ? "서버에 닿지 못했습니다. 주소와 포트, 서버가 켜져 있는지 확인하세요. — "
            : "Could not reach the server. Check the address, port and that the server is running. — ";
        }
        connStatusEl.textContent = (ko ? "✗ 연결 실패" : "✗ Connection failed") + statusPart + ": " + hint + errMsg;
      }
      // BUG-002: 결과 줄이 스크롤 영역 아래에 가려지지 않게 보이는 곳으로 옮긴다.
      if (connStatusEl.scrollIntoView) connStatusEl.scrollIntoView({ block: "nearest" });
    };

    gridB.appendChild(modelField);
    // BUG-002: 새 프로필에서 "변경 시에만 입력" 은 무슨 뜻인지 알 수 없다 — 추가/수정에 따라 안내를 바꾼다.
    var keyHint = el("div", { class: "connect-desktop-hint" }, "");
    function refreshKeyHint() {
      keyHint.textContent = editingOriginal
        ? (ko ? "비워 두면 저장된 키를 그대로 씁니다. 바꿀 때만 입력하세요." : "Leave empty to keep the stored key. Type only to change it.")
        : (ko ? "서버가 키를 요구할 때만 입력하세요. 로컬 서버는 비워 두어도 됩니다." : "Only needed if the server requires a key. Local servers can leave it empty.");
    }
    var keyField = field("connectProfKey", TEXT.apiKey, pKey);
    keyField.appendChild(keyHint);
    refreshKeyHint();
    gridB.appendChild(keyField);
    formSec.appendChild(gridB);

    var applyRow = el("label", { class: "connect-desktop-check" });
    applyRow.appendChild(pApplyCheck);
    applyRow.appendChild(el("span", {}, ko ? "저장 후 바로 이 서버 적용" : "Apply this server immediately after saving"));
    formSec.appendChild(applyRow);

    statusEl = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });
    // 저장 버튼은 창 높이가 낮아도 스크롤 경계에 걸리지 않게 아래에 붙인다 (BUG-610).
    var foot = el("div", { class: "connect-desktop-sticky-foot" });
    foot.appendChild(statusEl);
    var actions = el("div", { class: "connect-desktop-actions" });
    actions.appendChild(cancelEditBtn);
    var closeBtn = el("button", { type: "button" }, TEXT.close);
    closeBtn.addEventListener("click", requestClose);
    actions.appendChild(closeBtn);
    actions.appendChild(submitBtn);
    foot.appendChild(actions);
    formSec.appendChild(foot);

    formSec.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var nm = pName.value.trim();
      if (!nm) {
        setStatus(ko ? "프로필 이름을 입력하세요." : "Enter a profile name.", true);
        return;
      }
      var badUrl = serverUrlProblem(pUrl.value.trim());
      if (badUrl) {
        setStatus(badUrl, true);
        pUrl.focus();
        return;
      }
      sentFormState = formState();
      var payload = {
        name: nm,
        engine: pEngine.value,
        baseUrl: pUrl.value.trim(),
        model: pModel.value.trim(),
        apiKey: pKey.value.trim(),
        applyNow: pApplyCheck.checked
      };
      if (editingOriginal) {
        payload.type = "desktop:updateProfile";
        payload.originalName = editingOriginal;
      } else {
        payload.type = "desktop:addProfile";
      }
      post(payload);
    });

    wrap.appendChild(formSec);
    shell.box.appendChild(wrap);
    mountModal(shell);
    activeProfileModels = renderAvailableModels;
    var inputs = { name: pName, engine: pEngine, url: pUrl, model: pModel, key: pKey };
    profileDraft = function () {
      // 보낸 그대로면 저장된 것이다 — 옮기지 않는다.
      if (formState() === openedFormState || formState() === sentFormState) return null;
      var values = { editing: editingOriginal, apply: pApplyCheck.checked, focus: "" };
      Object.keys(inputs).forEach(function (k) {
        values[k] = inputs[k].value;
        if (document.activeElement === inputs[k]) values.focus = k;
      });
      return values;
    };
    if (draft) {
      var edited = profiles.filter(function (p) { return p.name === draft.editing; })[0];
      if (edited) startEditProfile(edited);
      Object.keys(inputs).forEach(function (k) { inputs[k].value = draft[k]; });
      pApplyCheck.checked = draft.apply;
      if (draft.focus) inputs[draft.focus].focus();
    }
    closeGuard = function () {
      return formState() === openedFormState ||
        window.confirm(ko ? "저장하지 않은 서버 프로필 변경사항이 있습니다. 닫으시겠습니까?" : "You have unsaved server profile changes. Close anyway?");
    };
    modalUnsavedLabel = function () {
      return formState() !== openedFormState ? (ko ? "서버 프로필 편집" : "Server profile editor") : "";
    };
  }

  // ── 4. 스킬 관리 모달 (적용 선택 · 새 스킬 · 수정/이름변경 · 경로 수정) ─────
  /* 요청한 목록을 기다리는 상태. `shown` 은 그 요청이 띄운 창 — 사용자가 닫았으면 늦은 답을 버린다. */
  var skillsWait = { count: 0, shown: null };

  function showSkillsLoading() {
    var shell = createModalShell(ko ? "스킬 관리 (SKILL.md)" : "Manage Skills (SKILL.md)");
    shell.box.appendChild(el("div", { class: "connect-desktop-hint", role: "status", style: "padding:28px;text-align:center" },
      ko ? "⏳ 스킬 목록을 읽는 중…" : "⏳ Reading skills…"));
    mountModal(shell);
    skillsWait.count += 1;
    skillsWait.shown = shell.backdrop;
  }
  document.addEventListener("click", function (ev) {
    if (ev.target && ev.target.closest && ev.target.closest("#skillsButton")) showSkillsLoading();
  }, true);

  function openSkills(report) {
    report = report || {};
    var requested = skillsWait.count > 0;
    if (requested) {
      skillsWait.count -= 1;
      if (modal !== skillsWait.shown) return;
    } else if (!(modal && modal.connectSkillShape)) {
      // 늦게 온 폴더 선택 결과 등 — 스킬 창이 없으면 열지 않는다(다른 창의 저장 안 한 입력을 덮어쓰지 않는다).
      return;
    }
    var paths = Array.isArray(report.paths) ? report.paths : [];
    var loaded = Array.isArray(report.loaded) ? report.loaded : [];
    var enabledCount = typeof report.enabledCount === "number"
      ? report.enabledCount
      : loaded.filter(function (s) { return s.enabled !== false; }).length;
    var totalCount = typeof report.totalCount === "number" ? report.totalCount : loaded.length;

    // 목록 · 내용 · 경로가 그대로면 체크 표시만 바꾼다 — 보던 위치와 쓰던 글이 남는다.
    var skipped = Array.isArray(report.skipped) ? report.skipped : [];
    var shape = JSON.stringify([paths, loaded.map(function (s) { return [s.name, s.description, s.path, s.body, s.movable, s.shadowedBy]; }), skipped.map(function (s) { return [s.path, s.reason]; })]);
    if (modal && modal.connectSkillShape === shape) {
      modal.connectSkillUpdate(loaded, enabledCount, totalCount);
      return;
    }
    var rows = [];

    var shell = createModalShell(ko ? "스킬 관리 (SKILL.md)" : "Manage Skills (SKILL.md)");
    var wrap = el("div", { class: "connect-desktop-form" });

    // 상단 적용 요약 & 일괄 선택 바
    var summary = el("div", { class: "connect-desktop-banner" });
    var sumLeft = el("div", { class: "connect-desktop-card-info" });
    function countText(on, all) {
      return ko ? ("적용 중인 스킬: " + on + " / " + all + "개") : ("Active Skills: " + on + " / " + all);
    }
    var counter = el("strong", {}, countText(enabledCount, totalCount));
    sumLeft.appendChild(counter);
    sumLeft.appendChild(el("div", { class: "connect-desktop-hint" },
      ko
        ? "체크박스로 대화에 적용할 스킬을 선택하거나, 이름·내용을 직접 수정할 수 있습니다."
        : "Toggle checkboxes to apply skills to chats, or edit their name and instructions."
    ));
    summary.appendChild(sumLeft);
    var sumBtns = el("div", { class: "connect-desktop-card-btns" });
    if (loaded.length) {
      var allOn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "전체 적용" : "Enable All");
      allOn.addEventListener("click", function () { send({ type: "desktop:setAllSkillsEnabled", enabled: true }); });
      var allOff = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "전체 해제" : "Disable All");
      allOff.addEventListener("click", function () { send({ type: "desktop:setAllSkillsEnabled", enabled: false }); });
      sumBtns.appendChild(allOn);
      sumBtns.appendChild(allOff);
    }
    var newSkillToggle = el("button", { type: "button", class: "connect-desktop-btn primary" }, ko ? "+ 새 스킬 만들기" : "+ New Skill");
    sumBtns.appendChild(newSkillToggle);
    summary.appendChild(sumBtns);
    wrap.appendChild(summary);

    // 스킬 생성 / 수정 편집 패널 (접혀 있다가 "+ 새 스킬" 또는 "수정" 클릭 시 열림)
    var editingSkill = null;
    var skillDirty = false;
    var editorBox = el("form", { class: "connect-desktop-card", style: "display:none" });
    var editorHeading = el("div", { class: "connect-desktop-section-head" }, ko ? "새 스킬 만들기" : "Create New Skill");
    var skName = textInput("");
    var skDesc = textInput("");
    var skBody = el("textarea", {
      class: "connect-desktop-input",
      rows: "6",
      placeholder: ko ? "스킬 지침(Markdown) 내용을 입력하세요." : "Enter skill instructions (Markdown)."
    });
    var skPathHint = el("div", { class: "connect-desktop-hint" });
    var roots = Array.isArray(report.roots) ? report.roots : [];
    var skFolder = textInput("");
    var skFolderBox = el("div", {});
    var originalFolder = "";
    var skSaveBtn = el("button", { type: "submit", class: "primary" }, ko ? "스킬 저장" : "Save Skill");
    var skCancelBtn = el("button", { type: "button" }, TEXT.cancel);
    // 거절 사유는 누른 단추 곁에 보인다 — 편집 저장은 편집기 안, 나머지는 창 아래.
    var editorStatus = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });
    var listStatus = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });
    function send(message, status) {
      statusEl = status || listStatus;
      setStatus("", false);
      post(message);
    }
    // U-04: 폴더를 바꾸면 창을 다시 그린다 — 쓰던 글이 있으면 먼저 묻는다.
    function mayRedraw() {
      return !skillDirty || window.confirm(ko ? "저장하지 않은 스킬 변경사항이 있습니다. 버리고 계속할까요?" : "You have unsaved skill changes. Discard them and continue?");
    }

    [skName, skDesc, skBody, skFolder].forEach(function (inp) {
      inp.addEventListener("input", function () {
        if (editorBox.style.display !== "none") skillDirty = true;
      });
    });

    editorBox.appendChild(editorHeading);
    var skGrid = el("div", { class: "connect-desktop-grid-2" });
    skGrid.appendChild(field("sdiSkillName", ko ? "스킬 이름" : "Skill Name", skName));
    skGrid.appendChild(field("sdiSkillDesc", ko ? "설명 (트리거/요약)" : "Description", skDesc));
    editorBox.appendChild(skGrid);
    editorBox.appendChild(field("sdiSkillBody", ko ? "스킬 내용 (SKILL.md 본문)" : "Skill Instructions (Markdown)", skBody));
    skFolderBox.appendChild(field("sdiSkillFolder", ko ? "스킬 폴더" : "Skill Folder", skFolder));
    skFolderBox.appendChild(el("div", { class: "connect-desktop-hint" },
      (ko
        ? "경로를 바꿔 저장하면 폴더 안의 파일까지 함께 옮깁니다. 이름만 적으면 지금 폴더 옆에서 이름이 바뀝니다. 옮길 수 있는 곳: "
        : "Saving a different path moves the folder with everything in it. A bare name renames it where it is. Allowed places: ")
      + roots.join(" · ")));
    editorBox.appendChild(skFolderBox);
    editorBox.appendChild(skPathHint);
    editorBox.appendChild(editorStatus);
    var edActions = el("div", { class: "connect-desktop-actions" });
    edActions.appendChild(skCancelBtn);
    edActions.appendChild(skSaveBtn);
    editorBox.appendChild(edActions);

    function openSkillEditor(skill) {
      if (skillDirty && !window.confirm(ko ? "저장하지 않은 스킬 변경사항이 있습니다. 편집을 닫으시겠습니까?" : "You have unsaved skill changes. Discard them?")) {
        return;
      }
      editingSkill = skill || null;
      skillDirty = false;
      editorBox.style.display = "flex";
      var file = (skill && skill.path) || "";
      originalFolder = /[\\/]SKILL\.md$/i.test(file) && skill.movable !== false ? file.replace(/[\\/]SKILL\.md$/i, "") : "";
      skFolder.value = originalFolder;
      skFolderBox.style.display = originalFolder ? "" : "none";
      if (skill) {
        editorHeading.textContent = (ko ? "스킬 수정 / 이름 변경: " : "Edit / Rename Skill: ") + skill.name;
        skName.value = skill.name || "";
        skDesc.value = skill.description || "";
        skBody.value = skill.body || "";
        skPathHint.textContent = (ko ? "파일 위치: " : "File: ") + (skill.path || "");
        skSaveBtn.textContent = ko ? "수정 내용 저장" : "Save Changes";
      } else {
        editorHeading.textContent = ko ? "새 스킬 만들기 (사용자 폴더)" : "Create New Skill (user folder)";
        skName.value = "";
        skDesc.value = "";
        skBody.value = "";
        skPathHint.textContent = (ko
          ? "저장하면 모든 작업 폴더가 함께 쓰는 스킬 폴더에 만들어집니다: "
          : "Saved to the skills folder shared by every work folder: ") + (report.userDir || "");
        skSaveBtn.textContent = ko ? "새 스킬 생성" : "Create Skill";
      }
      skName.focus();
      editorBox.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }

    newSkillToggle.addEventListener("click", function () { openSkillEditor(null); });
    skCancelBtn.addEventListener("click", function () {
      if (skillDirty && !window.confirm(ko ? "저장하지 않은 스킬 변경사항이 있습니다. 편집을 닫으시겠습니까?" : "You have unsaved skill changes. Discard them?")) {
        return;
      }
      skillDirty = false;
      editingSkill = null;
      editorBox.style.display = "none";
    });
    editorBox.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var nm = skName.value.trim();
      statusEl = editorStatus;
      if (!nm) {
        setStatus(ko ? "스킬 이름을 입력하세요." : "Enter a skill name.", true);
        return;
      }
      var folder = skFolder.value.trim().replace(/^"+|"+$/g, "").trim();
      var moved = !!originalFolder && !!folder && folder !== originalFolder;
      if (editingSkill && moved && !window.confirm(
        (ko ? "스킬 폴더를 안의 파일까지 함께 옮길까요?\n\n" : "Move the skill folder and everything in it?\n\n")
        + originalFolder + "\n→ " + (/^([a-z]:|[\\/])/i.test(folder) ? folder : originalFolder.replace(/[^\\/]*$/, "") + folder))) {
        return;
      }
      // 바뀐 것이 없으면 보내지 않는다 — 목록이 그대로라 창이 다시 그려지지 않아 "저장 안 됨" 이 남는다.
      if (editingSkill && !moved && nm === (editingSkill.name || "")
        && skDesc.value.trim() === (editingSkill.description || "").trim()
        && skBody.value.replace(/\r\n/g, "\n").trimEnd() === (editingSkill.body || "").replace(/\r\n/g, "\n").trimEnd()) {
        skillDirty = false;
        setStatus(ko ? "변경 사항이 없습니다." : "No changes.", false);
        return;
      }
      // U-03: 변경 표시는 지우지 않는다 — 저장되면 창을 다시 그리고, 거절되면 쓰던 글이 남아 있어야 한다.
      if (editingSkill) {
        send({
          type: "desktop:updateSkill",
          folder: moved ? folder : "",
          path: editingSkill.path,
          originalName: editingSkill.name,
          name: nm,
          description: skDesc.value.trim(),
          body: skBody.value
        }, editorStatus);
      } else {
        send({
          type: "desktop:createSkill",
          name: nm,
          description: skDesc.value.trim(),
          body: skBody.value
        }, editorStatus);
      }
    });
    wrap.appendChild(editorBox);

    // 로드된 스킬 목록 (적용 체크박스 + 수정/이름 변경 버튼)
    wrap.appendChild(el("div", { class: "connect-desktop-section-head" },
      (ko ? "발견된 스킬 목록 (" : "Discovered Skills (") + loaded.length + ")"
    ));
    if (skipped.length) {
      // 목록에 오르지 못한 스킬 — 만들었는데 안 보이는 이유를 알려 준다(본문이 비었거나 읽을 수 없음).
      var skipBox = el("div", { class: "connect-desktop-card is-disabled" });
      skipBox.appendChild(el("strong", {}, ko ? "건너뛴 스킬 (" + skipped.length + ")" : "Skipped skills (" + skipped.length + ")"));
      skipped.forEach(function (sk) {
        skipBox.appendChild(el("div", { class: "connect-desktop-hint", title: sk.path }, sk.path));
        skipBox.appendChild(el("div", { class: "connect-desktop-status is-error" }, sk.reason));
      });
      wrap.appendChild(skipBox);
    }
    if (!loaded.length) {
      wrap.appendChild(el("div", { class: "connect-desktop-hint" },
        ko
          ? "로드된 스킬이 없습니다. 위의 '+ 새 스킬 만들기'로 만들거나 아래 '추가 스킬 폴더'에 폴더를 등록하세요."
          : "No skills found. Create one above or register a folder under 'Extra skill folders' below."
      ));
    } else {
      loaded.forEach(function (sk) {
        var isOn = sk.enabled !== false;
        var card = el("div", { class: "connect-desktop-card" + (isOn ? " is-active" : " is-disabled") });
        var top = el("div", { class: "connect-desktop-card-top" });
        var info = el("div", { class: "connect-desktop-card-info" });

        var headRow = el("div", { style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" });
        var toggleLabel = el("label", { class: "connect-desktop-check" });
        var cb = el("input", { type: "checkbox" });
        cb.checked = isOn;
        var badge = el("span", { class: "connect-desktop-badge" }, "");
        function show(on) {
          cb.checked = on;
          var used = on && !sk.shadowedBy;
          badge.textContent = sk.shadowedBy ? (ko ? "쓰지 않음 (이름 중복)" : "Not used (same name)")
            : on ? (ko ? "적용 중" : "Enabled") : (ko ? "미적용" : "Disabled");
          badge.className = "connect-desktop-badge" + (used ? "" : " is-muted");
          card.className = "connect-desktop-card" + (used ? " is-active" : " is-disabled");
        }
        show(isOn);
        rows.push({ name: sk.name, show: show });
        cb.addEventListener("change", function () {
          show(cb.checked);
          send({ type: "desktop:toggleSkill", name: sk.name, enabled: cb.checked });
        });
        toggleLabel.appendChild(cb);
        toggleLabel.appendChild(el("strong", {}, sk.name || "(unnamed)"));
        headRow.appendChild(toggleLabel);
        headRow.appendChild(badge);
        info.appendChild(headRow);
        if (sk.description) info.appendChild(el("div", { class: "connect-desktop-hint" }, sk.description));
        if (sk.path) info.appendChild(el("div", { class: "connect-desktop-hint" }, sk.path));
        if (sk.shadowedBy) {
          info.appendChild(el("div", { class: "connect-desktop-status is-error" },
            (ko ? "같은 이름의 다음 스킬이 쓰입니다. 이 스킬도 쓰려면 이름을 바꾸세요: " : "Another skill with this name is used; rename this one to use it: ") + sk.shadowedBy));
        }
        top.appendChild(info);

        var btns = el("div", { class: "connect-desktop-card-btns" });
        if (sk.editable === false && sk.deletable === false) {
          btns.appendChild(el("span", {
            class: "connect-desktop-hint",
            title: sk.path || ""
          }, ko ? "읽기 전용 (번들/외부)" : "Read-only (bundled/external)"));
        } else {
          if (sk.editable !== false) {
            var editSkBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "수정 / 이름변경" : "Edit / Rename");
            editSkBtn.addEventListener("click", function () { openSkillEditor(sk); });
            btns.appendChild(editSkBtn);
          }
          if (sk.deletable !== false) {
            var delSkBtn = el("button", { type: "button", class: "connect-desktop-btn danger" }, ko ? "삭제" : "Delete");
            delSkBtn.addEventListener("click", function () {
              if (!mayRedraw()) return;
              if (!window.confirm((ko ? "이 스킬을 삭제할까요? 파일은 SKILL.md.deleted 로 남습니다.\n\n" : "Delete this skill? The file is kept as SKILL.md.deleted.\n\n") + (sk.path || sk.name))) return;
              send({ type: "desktop:deleteSkill", path: sk.path });
            });
            btns.appendChild(delSkBtn);
          }
        }
        top.appendChild(btns);
        card.appendChild(top);
        wrap.appendChild(card);
      });
    }

    // 등록된 스킬 경로 관리 (추가 · 경로 수정 · 제거)
    var pathSec = el("div", { class: "connect-desktop-section" });
    pathSec.appendChild(el("div", { class: "connect-desktop-section-head" },
      (ko ? "추가 스킬 폴더 (" : "Extra skill folders (") + paths.length + ")"
    ));
    var pathCounts = Array.isArray(report.pathCounts) ? report.pathCounts : [];
    pathSec.appendChild(el("div", { class: "connect-desktop-hint", style: "white-space:pre-line" },
      ko
        ? "이미 가진 스킬 폴더를 등록하면 그 안의 SKILL.md 를 모두 스킬로 읽습니다. 예: D:\\my-skills\\review\\SKILL.md 가 있으면 D:\\my-skills 를 등록합니다.\nSKILL.md 파일 하나를 등록해도 되고, 상대 경로는 작업 폴더 기준입니다. '등록 해제'는 목록에서만 빼며 파일은 지우지 않습니다."
        : "Register a folder you already have and every SKILL.md inside it becomes a skill. Example: for D:\\my-skills\\review\\SKILL.md, register D:\\my-skills.\nA single SKILL.md file works too; relative paths start at the work folder. 'Unregister' only removes it from this list and deletes no files."
    ));
    if (!paths.length) {
      pathSec.appendChild(el("div", { class: "connect-desktop-hint" },
        ko
          ? "추가 등록된 경로가 없습니다. 사용자 폴더의 공용 스킬 폴더는 자동으로 읽습니다."
          : "No extra paths registered. The shared skills folder in the user folder is read automatically."
      ));
    } else {
      paths.forEach(function (sp, index) {
        var pCard = el("div", { class: "connect-desktop-card" });
        var viewRow = el("div", { class: "connect-desktop-card-top" });
        var pInfo = el("div", { class: "connect-desktop-card-info" });
        pInfo.appendChild(el("div", { class: "connect-desktop-hint", style: "opacity:1" }, sp));
        var count = pathCounts[index] || 0;
        pInfo.appendChild(el("div", { class: "connect-desktop-status" + (count ? "" : " is-error") },
          count
            ? (ko ? "읽은 스킬 " + count + "개" : "Skills read: " + count)
            : (ko ? "읽은 스킬 없음 — 이 폴더 아래에 <이름>\\SKILL.md 가 있고 본문이 비어 있지 않은지 확인하세요."
                  : "No skills read — check for <name>\\SKILL.md with a non-empty body under this folder.")));
        viewRow.appendChild(pInfo);
        var pBtns = el("div", { class: "connect-desktop-card-btns" });
        var modBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "경로 수정" : "Edit Path");
        var rmBtn = el("button", {
          type: "button",
          class: "connect-desktop-btn danger",
          title: ko ? "목록에서만 뺍니다. 파일은 그대로 남습니다." : "Removes it from the list only. Files stay."
        }, ko ? "등록 해제" : "Unregister");
        rmBtn.addEventListener("click", function () { if (mayRedraw()) send({ type: "desktop:removeSkillPath", path: sp }); });
        pBtns.appendChild(modBtn);
        pBtns.appendChild(rmBtn);
        viewRow.appendChild(pBtns);
        pCard.appendChild(viewRow);

        var editRow = el("form", { class: "connect-desktop-row-inline", style: "display:none" });
        var editIn = textInput(sp);
        var savePathBtn = el("button", { type: "submit", class: "connect-desktop-btn primary" }, TEXT.save);
        var cancelPathBtn = el("button", { type: "button", class: "connect-desktop-btn" }, TEXT.cancel);
        editRow.appendChild(editIn);
        editRow.appendChild(savePathBtn);
        editRow.appendChild(cancelPathBtn);
        modBtn.addEventListener("click", function () {
          editRow.style.display = "flex";
          editIn.focus();
        });
        cancelPathBtn.addEventListener("click", function () {
          editRow.style.display = "none";
          editIn.value = sp;
        });
        editRow.addEventListener("submit", function (ev) {
          ev.preventDefault();
          var np = editIn.value.trim();
          if (!np || !mayRedraw()) return;
          send({ type: "desktop:updateSkillPath", oldPath: sp, newPath: np });
        });
        pCard.appendChild(editRow);
        pathSec.appendChild(pCard);
      });
    }

    var addPathForm = el("form", { class: "connect-desktop-row-inline" });
    var pathIn = textInput("");
    pathIn.placeholder = ko ? "스킬 폴더 또는 SKILL.md 파일 경로" : "Skill folder or SKILL.md file path";
    pathIn.setAttribute("aria-label", pathIn.placeholder);
    var addPathBtn = el("button", { type: "submit", class: "connect-desktop-btn primary" }, ko ? "경로 추가" : "Add Path");
    var pickPathBtn = el("button", { type: "button", class: "connect-desktop-btn" }, ko ? "📁 폴더 선택해 추가" : "📁 Pick a folder");
    pickPathBtn.addEventListener("click", function () { if (mayRedraw()) send({ type: "desktop:pickSkillFolder" }); });
    addPathForm.appendChild(pathIn);
    addPathForm.appendChild(addPathBtn);
    addPathForm.appendChild(pickPathBtn);
    addPathForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      if (!pathIn.value.trim() || !mayRedraw()) return;
      send({ type: "desktop:addSkillPath", path: pathIn.value.trim() });
    });
    pathSec.appendChild(addPathForm);
    wrap.appendChild(pathSec);

    statusEl = listStatus;
    wrap.appendChild(listStatus);
    var foot = el("div", { class: "connect-desktop-actions" });
    var closeSkillsBtn = el("button", { type: "button" }, TEXT.close);
    closeSkillsBtn.addEventListener("click", requestClose);
    skillsWait.shown = shell.backdrop;
    foot.appendChild(closeSkillsBtn);
    wrap.appendChild(foot);

    shell.box.appendChild(wrap);
    shell.backdrop.connectSkillShape = shape;
    shell.backdrop.connectSkillUpdate = function (list, on, all) {
      // RD-3(실행 QA 4차 2026-12-03): 실패 뒤 성공한 다음 토글에도 지난 오류 문구가 남아
      // 성공한 걸 실패로 보이게 했다. 디스크 기준 새 목록이 왔다는 것 자체가 이 토글은
      // 끝났다는 뜻이라 먼저 지운다 — 이번이 실패라면 바로 뒤에 오는 `settingsSaved` 가
      // 다시 채운다(redraw 가 항상 오류 안내보다 먼저 온다, D-8).
      setStatus("", false);
      counter.textContent = countText(on, all);
      // 같은 이름이 둘일 수 있다 — 순서가 같으므로 자리로 맞춘다.
      rows.forEach(function (row, i) {
        if (list[i] && list[i].name === row.name) row.show(list[i].enabled !== false);
      });
    };
    mountModal(shell);
    closeGuard = function () {
      if (!skillDirty) return true;
      return window.confirm(ko ? "저장하지 않은 스킬 변경사항이 있습니다. 닫으시겠습니까?" : "You have unsaved skill changes. Close anyway?");
    };
    modalUnsavedLabel = function () {
      return skillDirty ? (ko ? "스킬 편집기" : "Skills editor") : "";
    };
  }

  // ── 5. 세컨드 브레인 폴더 설정 모달 (원본 selectSecondBrainFolder) ─────────
  function openSecondBrain(report) {
    report = report || {};
    var shell = createModalShell(ko ? "Second Brain 폴더 설정" : "Second Brain Folder");
    var form = el("form", { class: "connect-desktop-form" });
    var pathIn = textInput(report.path || "");
    form.appendChild(field("connectBrainPath", ko ? "볼트 폴더 경로" : "Vault folder path", pathIn));
    statusEl = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });
    form.appendChild(statusEl);
    var actions = el("div", { class: "connect-desktop-actions" });
    var cancel = el("button", { type: "button" }, TEXT.cancel);
    cancel.addEventListener("click", close);
    var save = el("button", { type: "submit", class: "primary" }, TEXT.save);
    actions.appendChild(cancel);
    actions.appendChild(save);
    form.appendChild(actions);
    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      post({ type: "desktop:saveSecondBrain", path: pathIn.value.trim() });
    });
    shell.box.appendChild(form);
    mountModal(shell);
    pathIn.focus();
  }

  // ── 6. 좌측 작업 폴더 지정 & 파일 탐색기 사이드바 + 파일 미리보기 ─────────────
  var explorerState = {
    workspace: "",
    // 첫 목록이 오기 전에도 폴더 이름은 호스트가 알려 준 값을 보인다 (BUG-609).
    folderName: window.__connectWorkspaceName || "",
    loaded: false,
    recentWorkspaces: [],
    tree: [],
    totalEntries: 0,
    truncated: false,
    filter: "",
    selectedNode: null,
    openDirs: {},   // relPath -> true : 사용자가 펼친 폴더
    dirCache: {}    // relPath -> { entries, truncated, error } : 펼친 폴더의 내용
  };
  var explorerDom = null;

  function fmtBytes(bytes) {
    if (typeof bytes !== "number" || !isFinite(bytes) || bytes < 0) return "";
    if (bytes < 1024) return bytes + " B";
    if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1).replace(/\.0$/, "") + " KB";
    return (bytes / (1024 * 1024)).toFixed(1).replace(/\.0$/, "") + " MB";
  }

  function fileIconFor(name) {
    var lower = String(name || "").toLowerCase();
    if (lower.endsWith(".rs")) return "🦀";
    if (lower.endsWith(".ts") || lower.endsWith(".tsx") || lower.endsWith(".js") || lower.endsWith(".jsx")) return "📜";
    if (lower.endsWith(".json") || lower.endsWith(".toml") || lower.endsWith(".yaml") || lower.endsWith(".yml")) return "⚙";
    if (lower.endsWith(".md") || lower.endsWith(".txt")) return "📝";
    if (lower.endsWith(".html") || lower.endsWith(".css")) return "🎨";
    if (lower.endsWith(".py") || lower.endsWith(".sh") || lower.endsWith(".ps1")) return "⚡";
    return "📄";
  }

  function insertFileIntoChatInput(relPath) {
    var chatInput = document.getElementById("input");
    if (!chatInput) return;
    var cur = chatInput.value || "";
    var prefix = cur && !/\s$/.test(cur) ? " " : "";
    // 입력처럼 넣어야 Ctrl+Z 로 돌아온다 (49차 BUG-061).
    replaceRange(chatInput, cur.length, cur.length, prefix + "`" + relPath + "` ");
    chatInput.focus();
  }

  function ensureExplorerSidebar() {
    if (document.getElementById("connectDesktopExplorer")) return;
    var mainEl = document.querySelector("main.main");
    if (!mainEl || !mainEl.parentNode) return;

    var split = el("div", { class: "connect-dt-split", id: "connectDesktopSplit" });
    mainEl.parentNode.insertBefore(split, mainEl);

    var aside = el("aside", {
      class: "connect-dt-explorer",
      id: "connectDesktopExplorer",
      "aria-label": ko ? "작업 폴더 및 파일 탐색기" : "Workspace Explorer"
    });

    // 1) 상단 바 (탐색기 타이틀 + 새로고침 + 접기/펼치기)
    var head = el("div", { class: "connect-dt-exp-head" });
    var collapseBtn = el("button", {
      type: "button",
      class: "connect-dt-exp-iconbtn",
      title: ko ? "탐색기 접기/펼치기" : "Toggle Explorer"
    }, "◀");
    var titleEl = el("span", { class: "connect-dt-exp-title" }, ko ? "작업 폴더 탐색기" : "Explorer");
    var actions = el("div", { class: "connect-dt-exp-actions" });
    var refreshBtn = el("button", {
      type: "button",
      class: "connect-dt-exp-iconbtn",
      title: ko ? "파일 목록 새로고침" : "Refresh files"
    }, "↻");
    refreshBtn.addEventListener("click", function () {
      post({ type: "desktop:getWorkspaceTree" });
    });
    function setCollapsed(collapsed) {
      aside.classList.toggle("is-collapsed", collapsed);
      collapseBtn.textContent = collapsed ? "📁" : "◀";
    }
    // 좁은 창에서는 탐색기가 입력칸을 몇 px 까지 눌렀다 — 접었다가, 우리가 접은 것만 넓어지면 다시 편다.
    var narrowQuery = window.matchMedia ? window.matchMedia("(max-width: 640px)") : null;
    var collapsedForWidth = false;
    function followWidth() {
      if (narrowQuery.matches) {
        if (!aside.classList.contains("is-collapsed")) {
          setCollapsed(true);
          collapsedForWidth = true;
        }
      } else if (collapsedForWidth) {
        setCollapsed(false);
        collapsedForWidth = false;
      }
    }
    collapseBtn.addEventListener("click", function () {
      collapsedForWidth = false;
      setCollapsed(!aside.classList.contains("is-collapsed"));
    });
    if (narrowQuery && narrowQuery.addEventListener) {
      narrowQuery.addEventListener("change", followWidth);
      followWidth();
    }
    actions.appendChild(refreshBtn);
    head.appendChild(collapseBtn);
    head.appendChild(titleEl);
    head.appendChild(actions);
    aside.appendChild(head);

    // 2) 본문 영역
    var body = el("div", { class: "connect-dt-exp-body" });

    // 상단 폴더 이름 표시 + [폴더 지정] 버튼
    var wsBox = el("div", { class: "connect-dt-ws-box" });
    var wsTop = el("div", { class: "connect-dt-ws-top" });
    var initFolderName = (window.__connectWorkspaceName && String(window.__connectWorkspaceName).trim()) || "-";
    var folderNameEl = el("div", { class: "connect-dt-ws-name", id: "connectDesktopFolderName" }, "📂 " + initFolderName);
    var pickBtn = el("button", {
      type: "button",
      class: "connect-dt-ws-pickbtn",
      id: "connectDesktopPickFolderBtn",
      title: ko ? "작업 폴더 지정 (폴더 찾아보기)" : "Select Workspace Folder"
    }, ko ? "📁 폴더 지정" : "📁 Select Folder");
    pickBtn.addEventListener("click", function () {
      post({ type: "desktop:pickWorkspaceFolder" });
    });
    wsTop.appendChild(folderNameEl);
    wsTop.appendChild(pickBtn);
    wsBox.appendChild(wsTop);

    // 전체 경로 표시 (클릭 시 직접 입력/최근 폴더 전환 창 토글) + 1클릭 경로 복사 버튼
    var wsPathRow = el("div", { class: "connect-dt-ws-path-row" });
    var wsPathEl = el("div", {
      class: "connect-dt-ws-path",
      id: "connectDesktopFolderPath",
      title: ko ? "클릭하여 경로 직접 입력 또는 최근 폴더 선택" : "Click to type path or pick recent folder"
    }, "");
    var wsCopyBtn = el("button", {
      type: "button",
      class: "connect-dt-ws-copybtn",
      id: "connectDesktopCopyWsPathBtn",
      title: ko ? "작업 폴더 경로 복사" : "Copy Workspace Path",
      "aria-label": ko ? "작업 폴더 경로 복사" : "Copy Workspace Path"
    }, "📋");
    wsCopyBtn.addEventListener("click", function (ev) {
      ev.stopPropagation();
      var ws = explorerState.workspace || "";
      if (ws) copyText(ws, ko ? "작업 폴더 경로를 복사했습니다." : "Copied workspace path.");
    });
    wsPathRow.appendChild(wsPathEl);
    wsPathRow.appendChild(wsCopyBtn);
    var editWrap = el("div", { class: "connect-dt-ws-edit" });
    var editRow = el("form", { class: "connect-desktop-row-inline" });
    var pathInput = textInput("");
    pathInput.style.minHeight = "28px";
    pathInput.style.padding = "3px 7px";
    pathInput.style.fontSize = "11.5px";
    pathInput.placeholder = ko ? "작업 폴더 경로 입력" : "Enter folder path";
    var applyPathBtn = el("button", {
      type: "submit",
      class: "connect-desktop-btn primary",
      style: "min-height:28px;padding:3px 9px;font-size:11.5px"
    }, ko ? "적용" : "Apply");
    editRow.appendChild(pathInput);
    editRow.appendChild(applyPathBtn);
    editRow.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var target = pathInput.value.trim();
      if (!target) return;
      post({ type: "desktop:setWorkspaceFolder", path: target });
      editWrap.classList.remove("is-open");
    });
    var recentSelect = el("select", {
      class: "connect-desktop-select",
      style: "min-height:28px;padding:2px 7px;font-size:11.5px;display:none"
    });
    recentSelect.addEventListener("change", function () {
      if (recentSelect.value) {
        post({ type: "desktop:setWorkspaceFolder", path: recentSelect.value });
        editWrap.classList.remove("is-open");
      }
    });
    editWrap.appendChild(editRow);
    editWrap.appendChild(recentSelect);
    wsPathEl.addEventListener("click", function () {
      var open = editWrap.classList.toggle("is-open");
      if (open) {
        pathInput.value = explorerState.workspace || "";
        pathInput.focus();
      }
    });
    wsBox.appendChild(wsPathRow);
    wsBox.appendChild(editWrap);
    body.appendChild(wsBox);

    // 3) 파일 검색 필터
    var filterBox = el("div", { class: "connect-dt-ws-filter" });
    var filterIn = el("input", {
      type: "search",
      placeholder: ko ? "폴더 내 파일 검색…" : "Filter files in folder…"
    });
    var filterTimer = null;
    filterIn.addEventListener("input", function () {
      explorerState.filter = (filterIn.value || "").trim().toLowerCase();
      renderExplorerTree();
      clearTimeout(filterTimer);
      filterTimer = setTimeout(searchExplorerFilter, 120);
    });
    filterBox.appendChild(filterIn);
    body.appendChild(filterBox);

    // 4) 파일 트리 목록
    var treeWrap = el("div", { class: "connect-dt-tree-wrap", id: "connectDesktopFileTree" });
    body.appendChild(treeWrap);

    // 5) 하단 파일 수 요약
    var foot = el("div", { class: "connect-dt-exp-foot", id: "connectDesktopExplorerFoot" }, "");
    body.appendChild(foot);

    aside.appendChild(body);
    split.appendChild(aside);
    split.appendChild(mainEl);

    explorerDom = {
      aside: aside,
      collapseBtn: collapseBtn,
      titleEl: titleEl,
      refreshBtn: refreshBtn,
      pickBtn: pickBtn,
      wsCopyBtn: wsCopyBtn,
      applyPathBtn: applyPathBtn,
      filterIn: filterIn,
      folderNameEl: folderNameEl,
      wsPathEl: wsPathEl,
      pathInput: pathInput,
      recentSelect: recentSelect,
      treeWrap: treeWrap,
      foot: foot
    };

    // 첫 목록이 올 때까지 빈 칸이 아니라 불러오는 중임을 보인다.
    renderExplorerTree();
    post({ type: "desktop:getWorkspaceTree" });
  }

  function nodeMatchesFilter(node, q) {
    if (!q) return true;
    var nameMatch = String(node.name || "").toLowerCase().indexOf(q) >= 0 ||
                    String(node.relPath || "").toLowerCase().indexOf(q) >= 0;
    if (node.kind === "file") return nameMatch;
    if (nameMatch) return true;
    var children = Array.isArray(node.children) ? node.children : [];
    for (var i = 0; i < children.length; i++) {
      if (nodeMatchesFilter(children[i], q)) return true;
    }
    return false;
  }

  function localFiles(nodes, out) {
    (nodes || []).forEach(function (n) {
      if (n.kind === "file") out.push(n);
      else localFiles(n.children, out);
    });
    return out;
  }

  var fileSearches = {};
  var fileSearchSeq = 0;

  /* 파일 이름 검색. 화면의 목록은 현재 폴더만 담으므로, 하위 폴더가 있으면 작업 폴더 전체를 호스트에 묻는다.
     `done(files, total, complete)` 는 목록이 온전하면 바로, 아니면 응답이 온 뒤에 불린다. */
  function searchFiles(query, limit, done) {
    var q = String(query || "").toLowerCase();
    if (!explorerState.partial) {
      var hits = localFiles(explorerState.tree, []).filter(function (f) {
        return !q || String(f.relPath || f.name || "").toLowerCase().indexOf(q) >= 0;
      });
      done(hits.slice(0, limit), hits.length, true);
      return;
    }
    var id = "f" + (++fileSearchSeq);
    fileSearches[id] = done;
    post({ type: "desktop:findFiles", query: q, limit: limit, requestId: id });
  }

  function fileMatches(res) {
    var done = res && fileSearches[res.requestId];
    if (!done) return;
    delete fileSearches[res.requestId];
    done(Array.isArray(res.entries) ? res.entries : [], res.total || 0, res.complete !== false);
  }

  function searchExplorerFilter() {
    var q = explorerState.filter;
    if (!explorerState.partial || !q) return;
    searchFiles(q, 200, function (files, total, complete) {
      if (explorerState.filter !== q) return;
      explorerState.matches = { query: q, files: files, total: total, complete: complete };
      renderExplorerTree();
    });
  }

  function markSelectedTreeRow(elNode, node) {
    explorerState.selectedNode = node || null;
    if (explorerDom && explorerDom.treeWrap) {
      var prev = explorerDom.treeWrap.querySelectorAll(".is-selected");
      for (var i = 0; i < prev.length; i++) prev[i].classList.remove("is-selected");
    }
    if (elNode) elNode.classList.add("is-selected");
  }

  function buildTreeDom(nodes, q, depth) {
    var frag = document.createDocumentFragment();
    (nodes || []).forEach(function (node) {
      if (!nodeMatchesFilter(node, q)) return;
      if (node.kind === "dir") {
        var details = el("details", { class: "connect-dt-tree-dir" });
        var rel = node.relPath || node.name;
        details.open = Boolean(explorerState.openDirs[rel]);
        var sum = el("summary", { title: node.relPath || node.name, tabindex: "0" });
        sum.appendChild(el("span", {}, "📁"));
        sum.appendChild(el("span", { style: "overflow:hidden;text-overflow:ellipsis" }, node.name));
        sum.addEventListener("mousedown", function () {
          markSelectedTreeRow(sum, node);
        });
        // 펼침은 직접 다룬다 — `toggle` 이벤트는 다시 그릴 때도 나서 요청이 되풀이된다.
        sum.addEventListener("click", function (ev) {
          ev.preventDefault();
          toggleDir(node.relPath || node.name);
        });
        sum.addEventListener("contextmenu", function (ev) {
          ev.preventDefault();
          ev.stopPropagation();
          markSelectedTreeRow(sum, node);
          if (window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openEntryContextMenu) {
            window.__connectDesktopEnhancements.openEntryContextMenu(ev, node);
          }
        });
        details.appendChild(sum);
        var childrenWrap = el("div", { class: "connect-dt-tree-children" });
        if (details.open) childrenWrap.appendChild(dirContents(rel, depth + 1));
        details.appendChild(childrenWrap);
        frag.appendChild(details);
      } else {
        var row = el("div", {
          class: "connect-dt-tree-file",
          draggable: "true",
          tabindex: "0",
          "data-relpath": node.relPath || node.name || "",
          title: (node.relPath || node.name) + (node.size !== undefined ? " (" + fmtBytes(node.size) + ")" : "")
        });
        row.addEventListener("dragstart", function (ev) {
          if (ev.dataTransfer) {
            ev.dataTransfer.setData("text/plain", node.relPath || node.name || "");
            ev.dataTransfer.setData("application/x-connect-file", JSON.stringify({
              path: node.path || "",
              relPath: node.relPath || node.name || "",
              name: node.name || ""
            }));
            ev.dataTransfer.effectAllowed = "copy";
          }
        });
        var fname = el("div", { class: "connect-dt-tree-fname" });
        fname.appendChild(el("span", {}, fileIconFor(node.name)));
        fname.appendChild(el("span", { style: "overflow:hidden;text-overflow:ellipsis" }, node.label || node.name));
        if (node.gitStatus) {
          var gsCls = "connect-dt-git-badge is-" + String(node.gitStatus).toLowerCase().replace("?", "u");
          fname.appendChild(el("span", { class: gsCls, title: "Git: " + node.gitStatus }, node.gitStatus));
        }
        row.appendChild(fname);

        var fmeta = el("div", { class: "connect-dt-tree-fmeta" });
        if (typeof node.size === "number") {
          fmeta.appendChild(el("span", { class: "connect-dt-tree-fsize" }, fmtBytes(node.size)));
        }
        var editBtn = el("button", {
          type: "button",
          class: "connect-dt-tree-fask",
          title: ko ? "편집 모드로 열기" : "Open in edit mode"
        }, "✏");
        editBtn.addEventListener("click", function (ev) {
          ev.stopPropagation();
          closeContextMenu();
          post({ type: "desktop:previewFile", path: node.path || node.relPath, edit: true });
        });
        var askBtn = el("button", {
          type: "button",
          class: "connect-dt-tree-fask",
          title: ko ? "대화 입력창에 파일 경로 넣기" : "Insert file path into chat"
        }, "+");
        askBtn.addEventListener("click", function (ev) {
          ev.stopPropagation();
          closeContextMenu();
          insertFileIntoChatInput(node.relPath || node.name);
        });
        fmeta.appendChild(editBtn);
        fmeta.appendChild(askBtn);
        row.appendChild(fmeta);

        row.addEventListener("mousedown", function () {
          markSelectedTreeRow(row, node);
        });
        row.addEventListener("click", function () {
          closeContextMenu();
          markSelectedTreeRow(row, node);
          post({ type: "desktop:previewFile", path: node.path || node.relPath, edit: false });
        });
        row.addEventListener("contextmenu", function (ev) {
          ev.preventDefault();
          ev.stopPropagation();
          markSelectedTreeRow(row, node);
          if (window.__connectDesktopEnhancements && window.__connectDesktopEnhancements.openEntryContextMenu) {
            window.__connectDesktopEnhancements.openEntryContextMenu(ev, node);
          } else {
            openFileContextMenu(ev, node);
          }
        });
        frag.appendChild(row);
      }
    });
    return frag;
  }

  function dirHint(text) {
    return el("div", { class: "connect-desktop-hint", style: "padding:3px 6px" }, text);
  }

  function dirContents(rel, depth) {
    var listed = explorerState.dirCache[rel];
    if (!listed) return dirHint(ko ? "불러오는 중…" : "Loading…");
    if (listed.error) return dirHint(listed.error);
    if (!listed.entries.length) return dirHint(ko ? "빈 폴더" : "Empty folder");
    var frag = buildTreeDom(listed.entries, "", depth);
    if (listed.truncated) frag.appendChild(dirHint(ko ? "항목이 많아 앞 " + listed.entries.length + "개만 표시합니다." : "Showing the first " + listed.entries.length + " entries."));
    return frag;
  }

  function toggleDir(rel) {
    if (explorerState.openDirs[rel]) {
      delete explorerState.openDirs[rel];
    } else {
      explorerState.openDirs[rel] = true;
      post({ type: "desktop:listDir", path: rel });
    }
    renderExplorerTree();
    // 다시 그려도 키보드 초점은 누른 폴더에 남긴다.
    var rows = explorerDom ? explorerDom.treeWrap.querySelectorAll("summary") : [];
    for (var i = 0; i < rows.length; i++) {
      if (rows[i].title === rel) { rows[i].focus(); break; }
    }
  }

  function updateDir(res) {
    if (!res || res.workspace !== explorerState.workspace) return;
    var rel = res.relPath;
    explorerState.dirCache[rel] = { entries: Array.isArray(res.entries) ? res.entries : [], truncated: Boolean(res.truncated), error: res.error || "" };
    renderExplorerTree();
  }

  function renderExplorerTree() {
    ensureExplorerSidebar();
    if (!explorerDom) return;
    var fname = explorerState.folderName || explorerState.workspace || (ko ? "(폴더 없음)" : "(No folder)");
    explorerDom.folderNameEl.textContent = "📂 " + fname;
    explorerDom.folderNameEl.title = explorerState.workspace || fname;
    explorerDom.wsPathEl.textContent = explorerState.workspace || "";

    var recents = Array.isArray(explorerState.recentWorkspaces) ? explorerState.recentWorkspaces : [];
    explorerDom.recentSelect.innerHTML = "";
    if (recents.length > 0) {
      explorerDom.recentSelect.style.display = "block";
      explorerDom.recentSelect.appendChild(el("option", { value: "" }, ko ? "최근 작업 폴더에서 선택…" : "Pick recent folder…"));
      recents.forEach(function (r) {
        explorerDom.recentSelect.appendChild(el("option", { value: r }, r));
      });
    } else {
      explorerDom.recentSelect.style.display = "none";
    }

    var scrollTop = explorerDom.treeWrap.scrollTop;
    explorerDom.treeWrap.innerHTML = "";
    var tree = Array.isArray(explorerState.tree) ? explorerState.tree : [];
    var wholeSearch = Boolean(explorerState.partial && explorerState.filter);
    var matches = explorerState.matches && explorerState.matches.query === explorerState.filter ? explorerState.matches : null;
    if (wholeSearch) {
      if (!matches || !matches.files.length) {
        explorerDom.treeWrap.appendChild(el("div", {
          class: "connect-desktop-hint",
          style: "padding:16px 10px;text-align:center"
        }, !matches
          ? (ko ? "작업 폴더 전체에서 찾는 중…" : "Searching the whole folder…")
          : (ko ? "검색어와 일치하는 파일이 없습니다." : "No matching files.")));
      } else {
        explorerDom.treeWrap.appendChild(buildTreeDom(matches.files.map(function (f) {
          return Object.assign({ label: f.relPath }, f);
        }), "", 0));
      }
    } else if (!explorerState.loaded) {
      explorerDom.treeWrap.appendChild(el("div", {
        class: "connect-desktop-hint",
        style: "padding:16px 10px;text-align:center"
      }, ko ? "파일 목록을 불러오는 중…" : "Loading files…"));
    } else if (!tree.length) {
      explorerDom.treeWrap.appendChild(el("div", {
        class: "connect-desktop-hint",
        style: "padding:16px 10px;text-align:center"
      }, ko ? "폴더 안에 표시할 파일이 없습니다." : "No files in this folder."));
    } else {
      var dom = buildTreeDom(tree, explorerState.filter, 0);
      if (!dom.childNodes.length) {
        explorerDom.treeWrap.appendChild(el("div", {
          class: "connect-desktop-hint",
          style: "padding:16px 10px;text-align:center"
        }, ko ? "검색어와 일치하는 파일이 없습니다." : "No matching files."));
      } else {
        explorerDom.treeWrap.appendChild(dom);
      }
    }

    explorerDom.treeWrap.scrollTop = scrollTop;

    var countText = !explorerState.loaded ? "" : (ko ? "항목 " : "Items: ") + (explorerState.totalEntries || 0) + (ko ? "개" : "");
    if (explorerState.truncated) countText += ko ? " (앞 " + explorerState.totalEntries + "개만 표시 · 검색은 전체)" : " (first " + explorerState.totalEntries + " shown · search covers all)";
    if (wholeSearch && matches) {
      countText = (ko ? "검색 결과 " : "Matches: ") + matches.total + (ko ? "개" : "");
      if (matches.total > matches.files.length) countText += ko ? " (상위 " + matches.files.length + "개 표시)" : " (first " + matches.files.length + ")";
      if (!matches.complete) countText += ko ? " · 파일이 너무 많아 일부만 검색" : " · too many files, searched in part";
    }
    explorerDom.foot.textContent = countText;
  }

  function updateWorkspaceTree(report) {
    report = report || {};
    // git 표시가 아직 없는 첫 목록은 빈 화면을 채울 때만 쓴다 — 이미 보이는 표시를 지우지 않는다.
    if (report.gitPending && explorerState.loaded && explorerState.workspace === (report.workspace || "")) return;
    explorerState.loaded = true;
    if (explorerState.workspace !== (report.workspace || "")) {
      explorerState.matches = null;
      explorerState.openDirs = {};
      explorerState.dirCache = {};
    }
    explorerState.workspace = report.workspace || "";
    explorerState.folderName = report.folderName || "";
    explorerState.gitBranch = report.gitBranch || "";
    explorerState.recentWorkspaces = Array.isArray(report.recentWorkspaces) ? report.recentWorkspaces : [];
    explorerState.tree = Array.isArray(report.tree) ? report.tree : [];
    explorerState.totalEntries = typeof report.totalEntries === "number" ? report.totalEntries : 0;
    explorerState.truncated = Boolean(report.truncated);
    explorerState.partial = Boolean(report.partial);
    renderExplorerTree();
    // 펼쳐 둔 폴더도 새로 읽는다 (파일이 생기거나 지워졌을 수 있다).
    Object.keys(explorerState.openDirs).forEach(function (rel) {
      post({ type: "desktop:listDir", path: rel });
    });
    searchExplorerFilter();
    if (typeof window.__connectSettingsWsSync === "function" && explorerState.workspace) {
      window.__connectSettingsWsSync(explorerState.workspace);
    }
    if (window.__connectDesktopEnhancements && typeof window.__connectDesktopEnhancements.onWorkspaceTreeUpdated === "function") {
      window.__connectDesktopEnhancements.onWorkspaceTreeUpdated(report);
    }
  }

  // ── 사이드바 파일 우클릭 컨텍스트 메뉴 ──
  var ctxMenuEl = null;

  function closeContextMenu() {
    if (!ctxMenuEl) return;
    ctxMenuEl.remove();
    ctxMenuEl = null;
    document.removeEventListener("mousedown", onCtxOutside, true);
    document.removeEventListener("keydown", onCtxKey, true);
    window.removeEventListener("blur", closeContextMenu);
  }

  function onCtxOutside(ev) {
    if (ctxMenuEl && !ctxMenuEl.contains(ev.target)) closeContextMenu();
  }

  function onCtxKey(ev) {
    if (ev.key === "Escape") closeContextMenu();
  }

  function openFileContextMenu(ev, node) {
    closeContextMenu();
    ensureStyle();
    var menu = el("div", { class: "connect-dt-ctx-menu", role: "menu" });
    var items = [
      {
        label: ko ? "✏ 편집 모드로 열기" : "✏ Edit File",
        action: function () {
          post({ type: "desktop:previewFile", path: node.path || node.relPath, edit: true });
        }
      },
      {
        label: ko ? "👁 미리보기" : "👁 Preview",
        action: function () {
          post({ type: "desktop:previewFile", path: node.path || node.relPath, edit: false });
        }
      },
      { sep: true },
      {
        label: ko ? "💬 대화 입력창에 경로 넣기" : "💬 Insert Path in Chat",
        action: function () {
          insertFileIntoChatInput(node.relPath || node.name);
        }
      },
      {
        label: ko ? "📋 상대 경로 복사" : "📋 Copy Relative Path",
        action: function () {
          copyText(node.relPath || node.name || "", ko ? "상대 경로를 복사했습니다." : "Copied relative path.");
        }
      },
      {
        label: ko ? "📋 전체 경로 복사" : "📋 Copy Full Path",
        action: function () {
          copyText(node.path || node.relPath || node.name || "", ko ? "전체 경로를 복사했습니다." : "Copied full path.");
        }
      }
    ];
    items.forEach(function (it) {
      if (it.sep) {
        menu.appendChild(el("div", { class: "connect-dt-ctx-sep" }));
        return;
      }
      var btn = el("button", { type: "button", class: "connect-dt-ctx-item", role: "menuitem" }, it.label);
      btn.addEventListener("click", function () {
        closeContextMenu();
        it.action();
      });
      menu.appendChild(btn);
    });
    document.body.appendChild(menu);
    var rect = menu.getBoundingClientRect();
    var x = Math.min(ev.clientX, Math.max(8, window.innerWidth - rect.width - 8));
    var y = Math.min(ev.clientY, Math.max(8, window.innerHeight - rect.height - 8));
    menu.style.left = x + "px";
    menu.style.top = y + "px";
    ctxMenuEl = menu;
    document.addEventListener("mousedown", onCtxOutside, true);
    document.addEventListener("keydown", onCtxKey, true);
    window.addEventListener("blur", closeContextMenu);
  }

  // ── 모달리스(이동·크기조절 가능) 파일 미리보기 & 편집 창 ──
  var activeFileEditor = null;
  var floatWindowBounds = null;

  function showFilePreview(report) {
    report = report || {};
    closeContextMenu();
    ensureStyle();

    // 이미 열려 있는 모달리스 창에 미저장 변경 내용이 있으면 먼저 확인한다.
    if (activeFileEditor) {
      if (!activeFileEditor.requestClose()) {
        return;
      }
    }

    var baseTitle = (report.relPath || report.name || (ko ? "파일 보기" : "File View"));
    var currentSize = typeof report.size === "number" ? report.size : null;
    var editable = Boolean(report.ok && report.editable !== false && !report.truncated && !report.readonly);
    var editing = Boolean(editable && report.startEdit);
    var origContent = report.content || "";
    var currentMtimeMs = typeof report.mtimeMs === "number" ? report.mtimeMs : null;
    var currentDiskHash = report.diskHash || null;
    var dirty = false;
    var saving = false;
    var sentContent = origContent;

    function formatTitle() {
      var t = baseTitle;
      if (currentSize !== null) t += " (" + fmtBytes(currentSize) + ")";
      if (dirty) t = "● " + t;
      return t;
    }

    var win = el("div", {
      class: "connect-dt-float-win",
      id: "connectDesktopFileWindow",
      role: "dialog",
      "aria-modal": "false"
    });

    // 초기 위치 및 크기 (이전에 이동/조절한 위치가 있으면 유지, 화면 밖으로 나가지 않게 보정)
    var initW = floatWindowBounds ? floatWindowBounds.width : Math.min(720, Math.max(380, Math.round(window.innerWidth * 0.62)));
    var initH = floatWindowBounds ? floatWindowBounds.height : Math.min(560, Math.max(320, Math.round(window.innerHeight * 0.72)));
    var initL = floatWindowBounds ? floatWindowBounds.left : Math.min(290, Math.max(16, window.innerWidth - initW - 24));
    var initT = floatWindowBounds ? floatWindowBounds.top : 64;
    initL = Math.max(8, Math.min(initL, Math.max(8, window.innerWidth - 120)));
    initT = Math.max(8, Math.min(initT, Math.max(8, window.innerHeight - 60)));
    win.style.width = initW + "px";
    win.style.height = initH + "px";
    win.style.left = initL + "px";
    win.style.top = initT + "px";

    // 드래그 가능한 상단 타이틀 바
    var head = el("div", {
      class: "connect-dt-float-head",
      title: ko ? "드래그하여 창을 이동할 수 있습니다" : "Drag to move window"
    });
    var titleWrap = el("div", { class: "connect-dt-float-title-wrap" });
    titleWrap.appendChild(el("span", { class: "connect-dt-float-grip", "aria-hidden": "true" }, "⠿"));
    var titleEl = el("span", { class: "connect-dt-float-title" }, formatTitle());
    titleWrap.appendChild(titleEl);
    var closeX = el("button", {
      type: "button",
      class: "icon-button session-modal-close",
      "aria-label": TEXT.close,
      style: "width:28px!important;min-width:28px!important;max-width:28px!important;height:28px!important;flex:0 0 28px!important;font-size:13px!important"
    }, "✕");
    head.appendChild(titleWrap);
    head.appendChild(closeX);
    win.appendChild(head);

    // 드래그 이동 핸들러
    var dragging = false;
    var dragOffX = 0;
    var dragOffY = 0;

    function onDragMove(ev) {
      if (!dragging) return;
      var nx = ev.clientX - dragOffX;
      var ny = ev.clientY - dragOffY;
      var maxL = Math.max(8, window.innerWidth - 80);
      var maxT = Math.max(8, window.innerHeight - 44);
      nx = Math.max(-win.offsetWidth + 80, Math.min(nx, maxL));
      ny = Math.max(0, Math.min(ny, maxT));
      win.style.left = nx + "px";
      win.style.top = ny + "px";
    }

    function onDragEnd() {
      if (!dragging) return;
      dragging = false;
      head.classList.remove("is-dragging");
      window.removeEventListener("mousemove", onDragMove);
      window.removeEventListener("mouseup", onDragEnd);
      window.removeEventListener("blur", onDragEnd);
      saveBounds();
    }

    head.addEventListener("mousedown", function (ev) {
      if (ev.button !== 0) return;
      if (ev.target && ev.target.closest && ev.target.closest("button")) return;
      ev.preventDefault();
      var r = win.getBoundingClientRect();
      dragging = true;
      dragOffX = ev.clientX - r.left;
      dragOffY = ev.clientY - r.top;
      head.classList.add("is-dragging");
      window.addEventListener("mousemove", onDragMove);
      window.addEventListener("mouseup", onDragEnd);
      window.addEventListener("blur", onDragEnd);
    });

    function saveBounds() {
      if (!win.isConnected) return;
      var r = win.getBoundingClientRect();
      if (r.width > 100 && r.height > 100) {
        floatWindowBounds = {
          left: Math.round(r.left),
          top: Math.round(r.top),
          width: Math.round(r.width),
          height: Math.round(r.height)
        };
      }
    }

    var body = el("div", { class: "connect-dt-float-body" });
    var fileStatusEl = el("div", { class: "connect-desktop-status", role: "status", "aria-live": "polite" });

    function setFileStatus(text, isError) {
      fileStatusEl.textContent = text || "";
      fileStatusEl.classList.toggle("is-error", Boolean(isError));
    }

    var editorArea = null;
    var modeBadge = null;
    var toggleModeBtn = null;
    var revertBtn = null;
    var saveBtn = null;
    var forceBtn = null;

    function onFloatKey(ev) {
      if (ev.key === "Escape" && !modal && win.contains(document.activeElement)) {
        ev.preventDefault();
        requestSafeClose();
      }
    }

    function requestSafeClose() {
      if (dirty) {
        var ok = window.confirm(
          ko ? "저장하지 않은 변경 내용이 있습니다. 닫으시겠습니까?" : "You have unsaved changes. Discard and close?"
        );
        if (!ok) return false;
      }
      saveBounds();
      onDragEnd();
      document.removeEventListener("keydown", onFloatKey);
      win.remove();
      activeFileEditor = null;
      return true;
    }

    closeX.addEventListener("click", requestSafeClose);

    function updateUiState() {
      titleEl.textContent = formatTitle();
      if (modeBadge) {
        if (report.image) {
          modeBadge.textContent = ko ? "🖼 이미지" : "🖼 Image";
          modeBadge.className = "connect-desktop-badge is-muted";
        } else if (editing) {
          modeBadge.textContent = dirty
            ? (ko ? "✏ 편집 중 (수정됨)" : "✏ Editing (Modified)")
            : (ko ? "✏ 편집 모드" : "✏ Edit Mode");
          modeBadge.className = "connect-desktop-badge";
        } else {
          modeBadge.textContent = ko ? "👁 미리보기" : "👁 Preview";
          modeBadge.className = "connect-desktop-badge is-muted";
        }
      }
      if (editorArea) {
        editorArea.readOnly = !editing;
        editorArea.classList.toggle("is-editing", editing);
      }
      if (toggleModeBtn) {
        toggleModeBtn.textContent = editing
          ? (ko ? "👁 미리보기" : "👁 Preview")
          : (ko ? "✏ 편집 모드" : "✏ Edit Mode");
      }
      if (revertBtn) {
        revertBtn.style.display = (editing && dirty) ? "inline-flex" : "none";
      }
      if (saveBtn) {
        saveBtn.style.display = editing ? "inline-flex" : "none";
        saveBtn.disabled = saving || !dirty;
      }
    }

    function triggerSave(force) {
      if (!editing || !editorArea || saving) return;
      saving = true;
      if (forceBtn) forceBtn.style.display = "none";
      updateUiState();
      setFileStatus(ko ? "저장하는 중…" : "Saving…", false);
      sentContent = editorArea.value;
      post({
        type: "desktop:saveFile",
        path: report.path || report.relPath,
        content: sentContent,
        mtimeMs: currentMtimeMs,
        diskHash: currentDiskHash,
        force: Boolean(force)
      });
    }

    if (!report.ok) {
      if (report.path) {
        body.appendChild(el("div", { class: "connect-desktop-hint" }, report.path));
      }
      body.appendChild(el("div", { class: "connect-desktop-status is-error" }, report.error || (ko ? "파일을 열 수 없습니다." : "Cannot open file.")));
    } else {
      // 상단 모드 전환 바
      var bar = el("div", { class: "connect-dt-file-bar" });
      var barLeft = el("div", { class: "connect-dt-file-bar-left" });
      modeBadge = el("span", { class: "connect-desktop-badge is-muted" }, "");
      barLeft.appendChild(modeBadge);
      if (report.path) {
        barLeft.appendChild(el("span", {
          class: "connect-desktop-hint",
          style: "overflow:hidden;text-overflow:ellipsis;white-space:nowrap",
          title: report.path
        }, report.path));
      }
      var barRight = el("div", { class: "connect-dt-file-bar-right" });
      if (editable) {
        revertBtn = el("button", {
          type: "button",
          class: "connect-desktop-btn",
          style: "min-height:28px;padding:3px 10px;font-size:12px;display:none"
        }, ko ? "↩ 되돌리기" : "↩ Revert");
        revertBtn.addEventListener("click", function () {
          if (!editorArea) return;
          editorArea.value = origContent;
          dirty = false;
          if (forceBtn) forceBtn.style.display = "none";
          setFileStatus(ko ? "원래 내용으로 되돌렸습니다." : "Reverted changes.", false);
          updateUiState();
        });
        barRight.appendChild(revertBtn);

        toggleModeBtn = el("button", {
          type: "button",
          class: "connect-desktop-btn",
          style: "min-height:28px;padding:3px 10px;font-size:12px"
        }, "");
        toggleModeBtn.addEventListener("click", function () {
          if (editing && dirty) {
            var ok = window.confirm(
              ko ? "저장하지 않은 변경 내용을 버리고 미리보기로 돌아갈까요?" : "Discard unsaved changes and switch to preview?"
            );
            if (!ok) return;
            editorArea.value = origContent;
            dirty = false;
          }
          editing = !editing;
          if (forceBtn) forceBtn.style.display = "none";
          setFileStatus("", false);
          updateUiState();
          if (editing && editorArea) editorArea.focus();
        });
        barRight.appendChild(toggleModeBtn);
      }
      bar.appendChild(barLeft);
      bar.appendChild(barRight);
      body.appendChild(bar);

      if (report.image) {
        var imgWrap = el("div", { class: "connect-dt-float-imgwrap" });
        var imgEl = el("img", {
          class: "connect-dt-float-img",
          src: report.dataUrl || "",
          alt: report.name || ""
        });
        imgEl.addEventListener("error", function () {
          setFileStatus(ko ? "이미지를 표시할 수 없습니다." : "Could not render the image.", true);
        });
        imgWrap.appendChild(imgEl);
        body.appendChild(imgWrap);
      } else {
        if (report.truncated) {
          body.appendChild(el("div", { class: "connect-desktop-hint" },
            ko ? "파일이 커서(512KB 초과) 앞부분만 미리 표시하며 편집은 비활성화됩니다." : "File exceeds 512KB; preview only."
          ));
        } else if (report.readonly) {
          body.appendChild(el("div", { class: "connect-desktop-hint" },
            ko ? "읽기 전용 파일입니다." : "Read-only file."
          ));
        }

        editorArea = el("textarea", {
          class: "connect-dt-float-editor",
          spellcheck: "false"
        });
        editorArea.value = origContent;
        editorArea.addEventListener("input", function () {
          if (!editing) return;
          dirty = editorArea.value !== origContent;
          updateUiState();
        });
        editorArea.addEventListener("keydown", function (ev) {
          if (!editing) return;
          if ((ev.ctrlKey || ev.metaKey) && String(ev.key || "").toLowerCase() === "s") {
            ev.preventDefault();
            triggerSave(false);
            return;
          }
          if (ev.key === "Tab" && !ev.ctrlKey && !ev.altKey && !ev.metaKey) {
            ev.preventDefault();
            editorTab(editorArea, report.relPath || report.name, ev.shiftKey);
          }
        });
        body.appendChild(editorArea);
      }
    }

    win.appendChild(body);

    // 하단 상태 및 액션 바
    var foot = el("div", { class: "connect-dt-float-foot" });
    foot.appendChild(fileStatusEl);
    var actions = el("div", { class: "connect-desktop-actions", style: "margin-top:0" });
    forceBtn = el("button", {
      type: "button",
      class: "connect-desktop-btn danger",
      style: "display:none"
    }, ko ? "강제 덮어쓰기" : "Force Overwrite");
    forceBtn.addEventListener("click", function () { triggerSave(true); });
    actions.appendChild(forceBtn);

    if (editable) {
      saveBtn = el("button", {
        type: "button",
        class: "connect-desktop-btn primary",
        style: "display:none"
      }, ko ? "💾 저장 (Ctrl+S)" : "💾 Save (Ctrl+S)");
      saveBtn.addEventListener("click", function () { triggerSave(false); });
      actions.appendChild(saveBtn);
    }

    if (report.relPath || report.name) {
      var insertBtn = el("button", { type: "button", class: "connect-desktop-btn" },
        ko ? "💬 경로 넣기" : "💬 Insert Path"
      );
      insertBtn.addEventListener("click", function () {
        insertFileIntoChatInput(report.relPath || report.name);
      });
      actions.appendChild(insertBtn);
    }
    var closeBtn = el("button", { type: "button" }, TEXT.close);
    closeBtn.addEventListener("click", requestSafeClose);
    actions.appendChild(closeBtn);
    foot.appendChild(actions);
    win.appendChild(foot);

    document.body.appendChild(win);
    document.addEventListener("keydown", onFloatKey);

    activeFileEditor = {
      requestClose: requestSafeClose,
      onSaved: function (res) {
        saving = false;
        res = res || {};
        if (res.ok) {
          origContent = sentContent;
          dirty = Boolean(editorArea) && editorArea.value !== origContent;
          if (typeof res.mtimeMs === "number") currentMtimeMs = res.mtimeMs;
          if (res.diskHash) currentDiskHash = res.diskHash;
          if (typeof res.size === "number") currentSize = res.size;
          if (forceBtn) forceBtn.style.display = "none";
          setFileStatus(ko ? "저장했습니다." : "Saved.", false);
        } else if (res.conflict) {
          if (forceBtn) forceBtn.style.display = "inline-flex";
          setFileStatus(res.error || (ko ? "외부에서 파일이 변경되었습니다." : "File changed externally."), true);
        } else {
          setFileStatus(res.error || (ko ? "저장하지 못했습니다." : "Failed to save."), true);
        }
        updateUiState();
      }
    };

    updateUiState();
    if (editing && editorArea) editorArea.focus();
  }

  function fileSaved(result) {
    if (activeFileEditor && typeof activeFileEditor.onSaved === "function") {
      activeFileEditor.onSaved(result);
    }
  }

  function profileConnectionResult(result) {
    if (typeof activeProfileTester === "function") {
      activeProfileTester(result);
    }
  }

  window.__connectDesktopInternal = {
    ko: ko,
    isKo: function () { return ko; },
    applyLanguage: applyDesktopLanguage,
    TEXT: TEXT,
    post: post,
    copyText: copyText,
    showCopyToast: showCopyToast,
    el: el,
    field: field,
    select: select,
    textInput: textInput,
    replaceRange: replaceRange,
    replaceText: replaceText,
    ownUndo: ownUndo,
    editorTab: editorTab,
    ensureStyle: ensureStyle,
    createModalShell: createModalShell,
    mountModal: mountModal,
    closeModal: close,
    requestCloseModal: requestClose,
    setCloseGuard: function (fn, unsavedLabelFn) {
      closeGuard = typeof fn === "function" ? fn : null;
      modalUnsavedLabel = typeof unsavedLabelFn === "function" ? unsavedLabelFn : null;
    },
    syncThemeContrastColors: syncThemeContrastColors,
    explorerState: explorerState,
    searchFiles: searchFiles,
    getExplorerDom: function () { return explorerDom; },
    insertFileIntoChatInput: insertFileIntoChatInput,
    fmtBytes: fmtBytes,
    fileIconFor: fileIconFor,
    closeContextMenu: closeContextMenu,
    getFloatBounds: function () { return floatWindowBounds; },
    setFloatBounds: function (b) { floatWindowBounds = b; },
    legacyShowFilePreview: showFilePreview,
    legacyOpenSecondBrain: openSecondBrain
  };

  window.__connectDesktop = {
    openSettings: openSettings,
    settingsSaved: settingsSaved,
    closeSettings: close,
    openImportSettings: openImportSettings,
    confirmImport: confirmImport,
    openProfiles: openProfiles,
    profileModels: profileModels,
    profileConnectionResult: profileConnectionResult,
    openSkills: openSkills,
    showSkillsLoading: showSkillsLoading,
    openSecondBrain: function (report) {
      if (window.__connectDesktopEnhancements && typeof window.__connectDesktopEnhancements.openSecondBrainBrowser === "function") {
        return window.__connectDesktopEnhancements.openSecondBrainBrowser(report);
      }
      return openSecondBrain(report);
    },
    updateWorkspaceTree: updateWorkspaceTree,
    updateDir: updateDir,
    fileMatches: fileMatches,
    showFilePreview: function (report) {
      if (window.__connectDesktopEnhancements && typeof window.__connectDesktopEnhancements.showMultiTabFileEditor === "function") {
        return window.__connectDesktopEnhancements.showMultiTabFileEditor(report);
      }
      return showFilePreview(report);
    },
    fileSaved: function (res) {
      if (window.__connectDesktopEnhancements && typeof window.__connectDesktopEnhancements.onFileSaved === "function") {
        window.__connectDesktopEnhancements.onFileSaved(res);
      }
      return fileSaved(res);
    }
  };
})();
