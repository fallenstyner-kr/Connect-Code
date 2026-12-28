/* global ConnectMessaging, ConnectFormatter */
/* Log contract: renderer-only presentation; no new persistence, network calls or content logging. */
(() => {
  const $ = (id) => document.getElementById(id);
  const chat = $("chat");
  const input = $("input");
  const sendButton = $("sendButton");
  const stopButton = $("stopButton");
  const attachButton = $("attachButton");
  const vimButton = $("vimButton");
  const voiceButton = $("voiceButton");
  const fileInput = $("fileInput");
  const attachPreview = $("attachPreview");
  const modeSelect = $("modeSelect");
  /*
   * 호스트가 보낸 모드를 드롭다운에 반영한다 — Plan 133.
   *
   * 원래는 수신 지점 두 곳이 각자 `msg.mode === "plan" || … ? msg.mode : "edit"` 를 들고
   * 있었다. 그래서 목록에 없는 값이 오면 **조용히 EDIT 으로 표시했다.** AUTO 를 더하면서
   * 한 곳만 고쳤다면 설정은 AUTO 인데 화면은 EDIT 인 상태가 됐을 것이다 — 실제 권한과
   * 표시가 어긋나는 가장 나쁜 결과다. 목록을 한 곳으로 모아 그 갈래를 없앤다.
   *
   * `<option>` 이 실제로 있는 값만 받는다: 없는 값을 넣으면 `select.value` 는 빈 문자열이
   * 되어 아무것도 선택되지 않은 것처럼 보인다.
   */
  function applyModeToSelect(mode, source) {
    const known = Array.from(modeSelect.options).map((option) => option.value);
    modeSelect.value = known.includes(mode) ? mode : "edit";
    describeSelectedMode();
    renderModeSource(source);
  }

  /**
   * 효력 있는 모드가 어느 설정 층에서 왔는가 — QA1029 VSCODE-BUG-003.
   *
   * 실측(2/2): 작업공간 `.vscode/settings.json` 에 mode 가 있으면 드롭다운은 `AUTO ⚠` 인데 `/status` 는 `mode: plan` 이었고,
   * 화면 어디에도 "작업공간 값이 이긴다 / 무시됐다" 가 없었다. 호스트(VS Code)가 보낸 `modeSource` 로 그 사실만 보인다 —
   * 사용자 설정 · 기본값이면 평소와 같아 숨긴다. 호스트가 보내지 않으면(VS2022 · CLI 웹뷰) 표시하지 않는다.
   * 순수 함수로 둔다(시험이 잘라 내 부른다).
   */
  function modeSourceView(source, translate) {
    if (!source || typeof source !== "object") return { hidden: true, text: "", title: "", ignored: false };
    if (source.workspaceIgnored) {
      return { hidden: false, text: translate("mode.source.workspaceIgnored"), title: translate("mode.source.workspaceIgnored.title"), ignored: true };
    }
    if (source.source === "workspace" || source.source === "workspaceFolder") {
      return { hidden: false, text: translate("mode.source.workspace"), title: translate("mode.source.workspace.title"), ignored: false };
    }
    return { hidden: true, text: "", title: "", ignored: false };
  }

  // 마지막으로 받은 출처 — 화면 언어가 바뀌면(`i18n:update`) 같은 출처로 글을 다시 짓는다(T4 독립 검토).
  let lastModeSource;

  function renderModeSource(source) {
    const badge = $("modeSource");
    if (!badge || source === undefined) return;
    lastModeSource = source;
    const view = modeSourceView(source, t);
    badge.hidden = view.hidden;
    badge.textContent = view.text;
    badge.title = view.title;
    badge.classList.toggle("ignored", view.ignored);
    if (view.title) modeSelect.title = view.title;
    else modeSelect.removeAttribute("title");
  }

  /**
   * AUTO 를 고르면 **스크린 리더도 경고를 듣는다** (v55).
   *
   * v46 이 붙인 경고는 `<option>` 의 `title` 에만 있었다. 툴팁은 눈으로 호버해야 보이고,
   * `<option>` 의 `title` 은 스크린 리더가 안정적으로 읽지 않는다. 즉 **보이지 않는 사용자에게는
   * 경고가 없는 것과 같았다** — 그것도 승인 없이 파일을 바꾸고 명령을 실행하는 모드에서.
   *
   * 항상 연결해 두지 않는 이유: PLAN 을 골라도 "승인 없이 전부 실행합니다" 가 읽히면 거짓말이
   * 된다. 그래서 고른 값이 `auto` 일 때만 연결한다.
   *
   * 호스트가 바꿀 때(`applyModeToSelect`)와 사용자가 바꿀 때(`change`) **양쪽에서** 부른다 —
   * 한쪽만 부르면 다른 경로로 들어온 AUTO 는 조용해진다.
   */
  function describeSelectedMode() {
    const warning = $("modeAutoWarning");
    if (!warning) return;
    if (modeSelect.value === "auto") modeSelect.setAttribute("aria-describedby", "modeAutoWarning");
    else modeSelect.removeAttribute("aria-describedby");
  }
  const modelSelect = $("modelSelect");
  const steerSelect = $("steerSelect");
  const statusBar = $("statusBar");

  let i18n = {};
  let sending = false;
  // Plan 130: authoritative state from the host; thinkModePending is local-only (set on user
  // change, cleared once the host resends state) so the select never shows an unconfirmed value.
  // 데스크톱은 첫 상태가 오기 전에도 설정값을 알려 준다 — 없으면 이전과 같이 "off".
  let currentThinkMode = { configuredMode: window.__connectBootThinkMode || "off", alwaysBudget: 8000, availability: "supported", reason: "anthropic", appliesTo: "next-run" };
  let thinkModePending = false;
  let pendingFiles = [];
  /*
   * 보냈지만 아직 시작하지 않은 지시의 말풍선 (대기 표시가 달린 것과 실행 사이에 바로 보낸 것 모두). `focusInput.restoreText` 로 돌아온 글이면 거둔다.
   *
   * 불변식 (1.8.3 회귀 R183-07 · 독립 검토): 대기 표시는 그 지시 **자신의** 실행이 시작됐을 때만 떨어지고, 답은 그 지시의 묶음에만 붙는다.
   * 그래서 말풍선마다 id(`_promptId`)를 붙여 `prompt` · `promptWithFile` · `queuePrompt` 에 싣고, 호스트가 실행을 열 때
   * `streamStart.promptIds` 로 돌려준다 — 그 id 의 말풍선만 표시를 떼고 그 바로 아래 묶음에 그린다. 빈 배열은 체계가 시작한 실행(자동 이어가기 ·
   * 재개 재주입 · 슬래시 `kind:"run"`)이라 아무 표시도 떼지 않고 앞 실행의 묶음에 잇는다. `promptIds` 가 없는 옛 호스트에는 종전 동작이다.
   * 실행 순서 · 오류 · 실행 표시(`queue`)가 어떻게 섞여 와도 판정이 그 메시지 하나에 들어 있으므로 경로별 상태를 두지 않는다
   * (경로별 표시로 고친 첫 판은 실행 사이 구간 · 체계가 시작한 실행 · 비치명 오류에서 각각 깨졌다).
   */
  let queuedBubbles = [];
  let promptSequence = 0;
  /** 마지막으로 시작한 실행의 묶음 — 체계가 시작한 실행은 여기에 잇는다. */
  let lastRunStreamEl = null;
  /** `streamStart` 를 받고 `streamEnd` 를 아직 받지 못했다 — 그 사이 바로 보낸 지시는 지금 묶음을 빼앗지 않는다. */
  let runInFlight = false;
  /** 이 호스트가 `streamStart.promptIds` 를 보낸 적이 있다 — 그러면 드라이브 끝은 `queue.driveEnded` 로만 안다. */
  let hostSendsPromptIds = false;
  let vimMode = false;
  let vimSubMode = "insert";
  let vimPendingOp = "";
  let vimUndoStack = [];
  let vimModeBadgeEl = null;
  let voiceRecognition;
  let streamEl = null;
  // 지금 답에 붙어 있는 사고 영역. 답이 새로 시작하면 새로 만든다(_owner 로 판별).
  let reasoningEl = null;
  let outputSequenceEl = null;
  let assistantOutputEl = null;
  let responseEntryEl = null;
  let lastFinalizedResponsePrefix = "";
  let duplicateResponseCount = 0;
  // 이 실행 안에서 이미 닫힌 응답 상자 — 오류로 먼저 닫힌 답을 finalAnswer 가 다시 그리지 않게 (QA 2026-10-22, V-BUG-001).
  let runFinalizedResponseEl = null;
  // 이 실행에서 연 응답 상자들 — 도구 호출 앞뒤·길이 이어쓰기로 답이 여러 상자에 나뉜다.
  let runResponseEls = [];
  // 이 묶음에 그려진 마지막 실패 문구 — 같은 실패의 error 카드를 또 붙이지 않게 (QA 2026-10-22, V-BUG-003).
  let lastFailureMessage = null;
  /** 이번 실행에서 마지막으로 그린 오류 카드 — 친절한 안내(`cause`)와 종료 코드 안내를 이 카드 하나로 합친다 (4차 QA Q4-32). */
  let lastErrorCard = null;
  /** 엔진이 시작하면 지우는 임시 안내(첨부 준비 중 등). */
  let transientNotices = [];
  // 끝난 실행의 번호 — 실행마다 그 실행이 붙인 요소에 적는다(`tagTurnCheckpoint`, V-BUG-004).
  let runSequence = 0;
  let currentTaskOutputEl = null;
  let toolOutputEls = new Map();
  let toolUsesById = new Map();
  // Plan 122 RC-01: toolCallId → the "Tool run" start task entry element, so renderToolEnd can flip it
  // out of the `running` state (the output element alone was being completed, leaving the start card
  // stuck active and making sequential tools look concurrent).
  let toolTaskEls = new Map();
  let permissionEls = new Map();
  let questionEls = new Map();
  let taskKeys = new Set();
  /** QA v57: 숨겨져서 그려지지 않은 카드의 키. 같은 카드의 갱신을 다시 세지 않기 위한 것이고,
   *  보이는 쪽의 `taskKeys` 와 일부러 분리한다 — `appendTaskEntry` 의 숨김 분기 주석 참고. */
  let hiddenTaskKeys = new Set();
  let laneEventEls = new Map();
  let multiEditEls = new Map();
  /** updateKey → existing DOM element for in-place status updates (e.g. stall watch). */
  let updateKeyEls = new Map();
  let continueShownByTask = new Map();

  /*
   * 웹뷰가 붙들고 있는 화면의 상한 (종합 QA 2026-10-17, VSIX 웹뷰 메모리).
   *
   * 긴 `/plan-execute`(도구 1,000회 이상)에서 사이드바 웹뷰 렌더러가 메모리 한계에 닿아 **통째로
   * 사라졌다** — 패널이 회색 빈 화면이 되고 알림 · 로그도 없다. 격리 VS Code 실측: 카드당 렌더러
   * 작업 집합 ~1MB(1–50KB 출력), JS 힙은 4~25MB 로 평탄 — 메모리는 Blink 레이아웃이었다. 웹뷰에
   * 상한이 하나도 없었기 때문이다: 카드는 지워지지 않았고(한 실행 · plan 전체가 같은 article),
   * 도구 결과 전문(최대 128KB)이 DOM 에 들어갔고, 숨겨도(retainContextWhenHidden) 계속 쌓였다.
   *
   * 데스크톱이 같은 결함을 먼저 고쳤다(`desktop/src/renderer/state/appendCappedEvent.ts` — Code 500 ·
   * 생략 표식). 같은 방침을 이 구조에 맞게 옮긴다:
   *   - "카드" 는 `.task-entry` 머리와 다음 머리 전까지의 형제(출력 · 승인 상자 · 버튼 줄)다.
   *     한 도구 호출 = 카드 하나이므로 데스크톱 Code 의 500(도구 시작 · 끝을 하나로 접은 사건 수)과 같은 단위다.
   *   - 응답 글(어시스턴트 본문)은 **별도 상한** 200 으로 센다 — 도구 카드에 밀려 답이 먼저 사라지지 않게.
   *     사용자 메시지 · 복원된 대화(`addMessage`)는 세지 않고 그대로 둔다.
   *   - 넘치면 가장 오래된 것부터 지우고, 그 article 맨 앞의 표식 **하나**에 수를 더한다.
   *   - 끝나지 않은 도구 · 답을 기다리는 승인/질문 · 눌러야 할 버튼 · 지금 흐르는 답은 지우지 않는다.
   *     다만 끝나지 않은 채 남은 카드가 상한의 두 배를 넘으면 그것들도 오래된 것부터 접는다(안전판 — 검토 H-1).
   *     승인/질문 대기와 흐르는 답은 그때도 남는다.
   *
   * 지우는 것은 화면뿐이다. 대화는 세션에, 실행은 실행 로그(LOG/)에 남는다 — 웹뷰는 DOM 내용을
   * 호스트로 돌려보내지 않으며 내보내기(`/export`)도 세션에서 만든다.
   */
  const MAX_ACTIVITY_CARDS = 500;
  const MAX_RESPONSE_CARDS = 200;
  /** 넘치면 상한보다 이만큼 아래까지 지운다 — 세는 비용을 이 수의 추가마다 한 번으로 줄인다. */
  const CARD_PRUNE_BATCH = 32;
  /** 꼬리가 이보다 길어지면 코드 울타리가 열려 있어도 마지막 빈 줄에서 얼린다 — 프레임 비용의 상한 (검토 M-1). */
  const STREAM_FORCE_FREEZE_CHARS = 16 * 1024;
  /** 도구 결과 중 DOM 에 넣는 앞부분 길이. 나머지는 "더 보기" 를 누를 때만 그린다. */
  const TOOL_OUTPUT_PREVIEW_CHARS = 8 * 1024;
  /** 이보다 짧은 답은 예전처럼 통째로 다시 그린다 — 증분 렌더는 긴 답의 비용만 줄이면 된다. */
  const STREAM_INCREMENTAL_MIN_CHARS = 4 * 1024;
  // 마지막으로 센 값과 그 뒤 붙은 수. 다른 경로가 지운 카드만큼 실제보다 클 수 있다 — 그러면 일찍 셀 뿐이다.
  let lastActivityCount = 0;
  let lastResponseCount = 0;
  let cardsAddedSinceCheck = 0;
  let cardCheckBackoff = 0;
  /** planId → 그 plan 의 가장 최근 되살리기 버튼 출력 (검토 L-3). */
  const planRecoveryEls = new Map();

  /*
   * 그리기와 맨 아래로 내리기를 **프레임당 한 번**으로 묶는다 (종합 QA 2026-10-17, VSIX 웹뷰 메모리).
   *
   * 예전에는 이벤트마다 `scrollHeight` 를 읽어(=레이아웃 강제) 카드 수에 비례한 비용을 매번 냈고 —
   * 누적 O(n²), 1,000 카드에서 105ms/개 — 답 조각마다 답 전체를 다시 파싱해 innerHTML 을 갈았다
   * (250KB 답에서 ~90ms/조각). 숨겨진 웹뷰에는 프레임이 오지 않으므로 숨김 동안의 그리기도 자연히
   * 미뤄진다. 그래서 **끝을 프레임에 맡기지 않는다** — 답을 마무리하는 경로는 기다리던 렌더를 먼저 비운다.
   */
  const requestFrame = typeof window.requestAnimationFrame === "function"
    ? (callback) => window.requestAnimationFrame(callback)
    : (callback) => setTimeout(callback, 16);
  let frameRequested = false;
  let scrollRequested = false;
  let scrollSettlePending = false;
  let pendingAssistantEl = null;
  let pendingReasoningBody = null;

  /*
   * 대화 글을 마우스로 고르는 동안 화면이 그 글을 지우지 않는다 (2026-11-18 사용자 보고: "고른 글 복사가 처음 한 번만 되고 두 번째부터 안 됨").
   *
   * 실측(격리한 실제 VS Code, 실행 중 끌어 고르기 → Ctrl+C 6회): 첫 번째만 복사됐다. 원인은 셋이고 모두 실행 중에만 생긴다.
   *   1. 흐르는 답은 프레임마다 다시 그려진다(`renderStreamingAssistant` 가 innerHTML 을 간다) — 그 안에 고른 글은 다음 조각에서 사라졌다.
   *   2. 자동 스크롤이 프레임마다 맨 아래로 내린다 — 끄는 동안 글이 마우스 밑에서 움직여 엉뚱한 곳(툴바 아이콘)이 골라졌다.
   *   3. 선택이 사라지면 다음 실행 상태 메시지의 `focusInputUnlessSelecting` 이 입력칸에 포커스를 주어, 이후 Ctrl+C 는 빈 입력칸을 복사했다.
   * 그래서 고르는 동안(왼쪽 단추를 누른 채이거나, 다시 그릴 자리에 고른 글이 있으면) 그 자리의 다시 그리기를 미루고, 누른 동안은 내리지 않고,
   * 누른 동안은 입력칸으로 포커스를 옮기지 않는다. 놓거나 선택이 풀리면 미룬 그리기를 곧바로 한다. 답을 마무리하는 경로는 기다리지 않는다
   * (`finalizeAssistantOutput` → `flushPendingRenders`) — 끝난 답의 최종 모양이 먼저다.
   */
  let chatPointerDown = false;
  /** 누른 곳과 그 뒤 움직였는지 — 끌기는 그 자리에서 시작했을 때만 그 자리를 붙잡는다(재검토 L-b). */
  let chatPointerTarget = null;
  let chatPointerMoved = false;
  let streamRenderHeld = false;

  /** 다음 그리기가 갈아 끼울 자리 — 짧은 답 · 통째로 봐야 하는 답은 상자 전체, 나눠 그리는 답은 꼬리만(얼린 블록은 그대로 남는다). */
  function streamRenderTarget(el) {
    const raw = el._raw || "";
    const whole = raw.length < STREAM_INCREMENTAL_MIN_CHARS || !canStreamIncrementally(raw) || !el._tailEl || el._tailEl.parentNode !== el;
    return whole ? el : el._tailEl;
  }

  /** 이 자리를 지금 다시 그리면 사용자가 고르는 글이 지워지는가. */
  function selectionWouldBeCleared(node) {
    // 그 자리에서 누른 채다 — 누른 순간 선택은 접혀 있어 아래 검사로는 모른다. 대화의 다른 곳을 누른 것은 이 자리를 붙잡지 않는다(재검토 L-b).
    if (chatPointerDown && chatPointerTarget && node.contains(chatPointerTarget)) return true;
    return selectionIntersects(node);
  }

  /** 펼쳐진(접히지 않은) 선택이 그 자리에 걸쳐 있는가. */
  function selectionIntersects(node) {
    const selection = typeof window.getSelection === "function" ? window.getSelection() : null;
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) return false;
    try {
      return selection.getRangeAt(0).intersectsNode(node);
    } catch (_error) {
      return false;
    }
  }

  /** "선택 중" 표시는 실제로 펼쳐진 선택이 있거나 그 자리에서 끄는 중일 때만 — 누르기만 한 순간에는 붙이지 않는다(재검토 L-b). */
  function holdIsVisible(node) {
    if (chatPointerDown && chatPointerMoved && chatPointerTarget && node.contains(chatPointerTarget)) return true;
    return selectionIntersects(node);
  }

  /** 기다리는 그리기(`el`)가 고르는 글을 지우게 되는가 — `target` 은 그 그리기가 갈아 끼울 자리. */
  function isStreamRenderHeld(el, target) {
    return Boolean(el && el.isConnected && selectionWouldBeCleared(target(el)));
  }

  /*
   * 미룬 동안의 표시 (사용자 결정 L-3/L-13): 그 상자에 "선택 중 · 출력 대기" 를 붙인다. 글은 CSS `::after` 의 `attr()` 로만 그려 DOM 글이 아니다 —
   * 복사 · 선택 범위에 섞이지 않는다. 그리기가 다시 돌면(놓음 · 선택 풀림 · 마무리 · 대화 비움) 반드시 뗀다.
   */
  const renderHeldMarks = new Set();

  function heldLabel() {
    return tt("render.held", "Selecting text — new output continues once you clear the selection (click elsewhere)");
  }

  function syncRenderHeldMarks(...held) {
    const keep = new Set(held.filter(Boolean));
    for (const el of renderHeldMarks) {
      if (keep.has(el)) continue;
      el.classList.remove("render-held");
      el.removeAttribute("data-held-label");
      el.removeAttribute("aria-busy");
      renderHeldMarks.delete(el);
    }
    for (const el of keep) {
      el.classList.add("render-held");
      el.setAttribute("data-held-label", heldLabel());
      el.setAttribute("aria-busy", "true");
      renderHeldMarks.add(el);
    }
  }

  /**
   * 미룬 그리기를 다시 판정하게 프레임을 청한다(놓음 · 선택 변화 · 창 blur). 판정은 `runRenderFrame` 이 한다 — 여기서 일부만 풀렸다고
   * 프레임을 청하지 않으면 풀린 쪽 상자의 "선택 중" 표시가 남았다(재검토 L-a).
   */
  function releaseHeldStreamRender() {
    if (streamRenderHeld) requestRenderFrame();
  }

  chat.addEventListener("mousedown", (event) => {
    if (event.button !== 0) return;
    const target = event.target;
    // 스크롤바를 끌거나 단추 · 접기 · 링크 · 입력 칸을 누른 것은 글 고르기가 아니다 — 붙잡거나 내리기를 멈추지 않는다(재검토 L-b).
    if (target === chat && event.offsetX >= chat.clientWidth) return;
    if (target && typeof target.closest === "function" && target.closest("button, summary, a, input, select, textarea, label")) return;
    chatPointerDown = true;
    chatPointerTarget = target;
    chatPointerMoved = false;
  });
  // 놓는 곳은 대화 밖일 수 있다(끌다가 입력칸 · 웹뷰 밖으로). 창이 포커스를 잃으면 놓는 이벤트가 오지 않을 수 있어 그때도 푼다.
  window.addEventListener("mouseup", () => {
    if (!chatPointerDown) return;
    chatPointerDown = false;
    chatPointerTarget = null;
    releaseHeldStreamRender();
    // 끄는 동안 미룬 맨 아래로 내리기(맞추기 프레임 포함) — 따라가는 중이면 지금 내린다(검토 L-8).
    if (scrollRequested || scrollSettlePending) requestRenderFrame();
  });
  window.addEventListener("blur", () => {
    if (!chatPointerDown) return;
    chatPointerDown = false;
    chatPointerTarget = null;
    releaseHeldStreamRender();
    if (scrollRequested || scrollSettlePending) requestRenderFrame();
  });
  // 놓는 이벤트를 어떤 이유로든 놓쳤으면(웹뷰 밖에서 놓음 등) 다음 움직임에서 단추가 떨어진 것을 보고 푼다 — 그리기가 멈춘 채 남지 않게.
  window.addEventListener("mousemove", (event) => {
    if (!chatPointerDown) return;
    if ((event.buttons & 1) === 1) {
      chatPointerMoved = true;
      return;
    }
    chatPointerDown = false;
    chatPointerTarget = null;
    releaseHeldStreamRender();
    if (scrollRequested || scrollSettlePending) requestRenderFrame();
  }, { passive: true });
  document.addEventListener("selectionchange", releaseHeldStreamRender);

  /*
   * 자동 스크롤 켜기/끄기 (2026-11-18 사용자 요청: "실행 중 출력이 맨 아래로 내려가 이전 메시지를 볼 수 없다").
   *   - `autoScrollEnabled` 는 입력칸 아래 체크박스 = 사용자 의사다. 웹뷰 상태에 남겨 창을 다시 열어도 그대로다. 기본은 켜짐(종전 동작).
   *   - 켜져 있어도 사용자가 휠 · 스크롤바 · 키로 위로 올리면 맨 아래로 돌아올 때까지 따라가지 않는다(`autoScrollPaused`). 체크박스는
   *     바꾸지 않고 "멈춤" 표시만 한다 — 의사와 잠깐의 상태가 섞이지 않게.
   *   - 사용자가 직접 보내거나 대화를 새로 그리면(`forceScrollOnce`) 꺼져 있어도 한 번은 내린다 — 보낸 말이 화면 밖이면 보냈는지 모른다.
   *   - 대화 글을 끌어 고르는 동안에는 내리지 않는다(위 복사 결함의 원인 2).
   */
  const AUTO_SCROLL_BOTTOM_SLACK_PX = 32;
  const AUTO_SCROLL_INTENT_MS = 1000;
  const autoScrollToggle = $("autoScrollToggle");
  let autoScrollEnabled = readAutoScrollPreference();
  let autoScrollPaused = false;
  let forceScrollOnce = false;
  let userScrollIntentAt = 0;

  function readAutoScrollPreference() {
    try {
      const state = ConnectMessaging.getState();
      if (state && typeof state.autoScroll === "boolean") return state.autoScroll;
    } catch (_error) {
      // 상태를 읽지 못하면 기본값(켜짐) — 종전 동작이다.
    }
    return true;
  }

  function writeAutoScrollPreference(value) {
    try {
      const state = ConnectMessaging.getState();
      ConnectMessaging.setState({ ...(state && typeof state === "object" ? state : {}), autoScroll: value });
    } catch (_error) {
      // 남기지 못해도 이 창에서는 그대로 쓴다.
    }
  }

  function renderAutoScrollToggle() {
    if (!autoScrollToggle) return;
    const box = autoScrollToggle.querySelector("input");
    if (box) box.checked = autoScrollEnabled;
    const paused = autoScrollEnabled && autoScrollPaused;
    autoScrollToggle.classList.toggle("is-paused", paused);
    autoScrollToggle.title = paused ? t("autoScroll.paused") : t("autoScroll.title");
  }

  function setAutoScrollPaused(value) {
    if (autoScrollPaused === value) return;
    autoScrollPaused = value;
    renderAutoScrollToggle();
  }

  /** 다음 프레임이 맨 아래로 내려도 되는가. 강제 한 번은 고르는 중이 아니면 언제나. */
  function shouldFollowOutput() {
    if (chatPointerDown) return false;
    if (forceScrollOnce) return true;
    return autoScrollEnabled && !autoScrollPaused;
  }

  /** 사용자가 직접 한 일(보내기 · 대화 바꾸기)이라 꺼져 있어도 한 번은 맨 아래로, 멈춤도 푼다. */
  function scrollToBottomForUser() {
    forceScrollOnce = true;
    setAutoScrollPaused(false);
    scrollToBottom();
  }

  if (autoScrollToggle) {
    const box = autoScrollToggle.querySelector("input");
    if (box) {
      box.checked = autoScrollEnabled; // 문구는 번역이 오면(`applyI18n`) 채운다.
      box.addEventListener("change", () => {
        autoScrollEnabled = box.checked;
        writeAutoScrollPreference(autoScrollEnabled);
        setAutoScrollPaused(false);
        renderAutoScrollToggle();
        // 다시 켰으면 지금 따라간다 — 켠 순간 아무 일도 없으면 켜졌는지 모른다.
        if (autoScrollEnabled) scrollToBottom();
      });
    }
  }
  // 위로 올리는 것은 사람의 손으로만 정한다 — 내용이 늘거나 오래된 카드가 지워져 스크롤 값이 바뀌는 것을 "올렸다" 로 읽지 않는다.
  const noteUserScrollIntent = () => { userScrollIntentAt = Date.now(); };
  chat.addEventListener("wheel", noteUserScrollIntent, { passive: true });
  chat.addEventListener("touchmove", noteUserScrollIntent, { passive: true });
  chat.addEventListener("mousedown", (event) => {
    // 스크롤바를 잡았다(대화 상자의 내용 폭 바깥). `offsetX` 는 눌린 요소 기준이라 대화 상자 자신을 눌렀을 때만 본다(검토 L-12).
    if (event.target === chat && event.offsetX >= chat.clientWidth) noteUserScrollIntent();
  });
  document.addEventListener("keydown", (event) => {
    const target = event.target;
    if (target && (target.tagName === "TEXTAREA" || target.tagName === "INPUT" || target.tagName === "SELECT")) return;
    if (/^(?:PageUp|PageDown|ArrowUp|ArrowDown|Home|End)$/.test(event.key)) noteUserScrollIntent();
  });
  chat.addEventListener("scroll", () => {
    const atBottom = chat.scrollHeight - chat.scrollTop - chat.clientHeight <= AUTO_SCROLL_BOTTOM_SLACK_PX;
    if (atBottom) setAutoScrollPaused(false);
    else if (Date.now() - userScrollIntentAt < AUTO_SCROLL_INTENT_MS) setAutoScrollPaused(true);
  }, { passive: true });

  // Mirror the CLI: once any other activity arrives, stop the in-place card (e.g. stall watch)
  // and let the next tick start a fresh card. These are transient liveness cards — "tool X running
  // for Ns", "backend silent for Ns (stall watch)" — that only mean "still alive while waiting". Once
  // real activity resumes they are stale noise, so remove them from the DOM instead of leaving a
  // "completed" husk; otherwise one husk piles up per stall episode and clutters the webview for the
  // whole task (the time/stall card "지워지지 않고 남아 있는" bug).
  function finalizeUpdateKeys() {
    if (updateKeyEls.size === 0) return;
    for (const el of updateKeyEls.values()) {
      el.remove();
    }
    updateKeyEls.clear();
  }
  /*
   * 초기값은 **설정의 기본값과 같아야 한다** (QA v57). 호스트의 `outputVisibility` 메시지가
   * 도착하기 전까지 웹뷰는 이 값으로 그리는데, 여기가 `true`(숨김)라서 메시지가 늦거나
   * 필드가 비면 사용자가 켠 적 없는 숨김이 걸렸다 — `schema.ts` 의 기본값은 `false` 다.
   * `test/qa57-workflow-output-visibility.test.ts` 가 두 값이 갈라지면 실패한다.
   */
  let outputVisibility = {
    hideNonEssentialTasks: false,
    hideNonEssentialMessages: false,
    showHiddenSummary: false
  };
  let optionalUi = {
    voiceEnabled: false,
    vimModeEnabled: false,
    imagePasteEnabled: false
  };
  let hiddenOutput = { tasks: 0, messages: 0 };
  let hiddenSummaryEl = null;
  let finalAnswerText = null;
  /** Single reusable settings-change notice card — updated in place instead of stacked per change. */
  let configNoticeEl = null;
  /** Session-picker modal overlay ("+" button) — null when closed. */
  let sessionModalEl = null;
  /** Settings modal overlay ("S" button) — null when closed. */
  let settingsModalEl = null;
  /** Plan 62: context-window (KV cache) gauge state. used = last request's prompt tokens. */
  let contextMaxTokens = 200000;
  let contextUsedTokens = 0;
  /*
   * Plan 167 F-12: the denominator the engine's `contextWindow` event reported — the same window its
   * compaction uses. Once a run has said it, the host's settings ceiling (`init`/`settingsChanged`/`usage`)
   * no longer overwrites it for the same profile; a profile switch drops back to the host value until the
   * next run reports again.
   */
  let contextMaxFromRun = false;
  let contextProfileKey = "";
  let contextWindowSource = "";
  let contextWindowState = "";
  /*
   * Plan 167 리뷰 L-13(3): 활성 프로필의 엔진 — 창을 모를 때 서버 계측 이야기를 할지 정한다(계측은 openai-compat 만 대상).
   * 웹뷰는 계측 설정(contextWindow.serverProbe)을 모르므로 openai-compat 에는 "꺼져 있으면 켜서" 라고 조건을 붙인 문장을 쓴다.
   */
  let contextProfileEngine = "";
  // Plan 167 리뷰 L-13(4): 출처 라벨로 바꿔 말하는 값 — 엔진의 WindowSource 다섯 가지. 모르는 값은 말하지 않는다(키 이름이 보이지 않게).
  const CONTEXT_WINDOW_SOURCES = ["profile-declared", "profile-model-declared", "server-reported", "adaptive-learned", "configured-ceiling"];

  ConnectMessaging.post("ready");
  ConnectMessaging.post("i18n:get");
  ConnectMessaging.post("getModels");

  /*
   * 화면에 쓸 로캘 (12회차 R12-7).
   *
   * UI 문자열은 확장이 보낸 번들(해석된 language 설정)을 따르는데 시각만 빈 로캘 배열로
   * **OS 로캘**을 따랐다. 두 축이 다르므로 한국어 Windows + 영어 VS Code에서 반드시
   * 어긋난다 — 실측 화면에서 라벨은 "You"(영어)인데 그 옆 시각은 "오후 07:45"였다.
   *
   * i18n:update가 번들과 함께 로캘을 실어 보낸다. 아직 못 받았으면 undefined로 두어 예전처럼
   * 런타임 기본값을 쓴다 — 첫 메시지 이전의 몇 밀리초를 위해 다른 규칙을 만들지 않는다.
   */
  let uiLocale;

  function t(key) {
    return i18n[key] || key;
  }

  /** 사전이 오기 전에도 읽히도록 영어 기본값을 함께 넘기는 번역 — 새로 옮긴 카드 문구에 쓴다(4차 QA 묶음 B). */
  function tt(key, fallback) {
    return i18n[key] || fallback;
  }

  /** `tt` + `{name}` 자리 채우기. */
  function ttFill(key, fallback, values) {
    return Object.entries(values || {}).reduce((out, [name, value]) => out.split(`{${name}}`).join(String(value)), tt(key, fallback));
  }

  /**
   * 출력 줄의 앞머리 — 영어 화면은 "Output: ", 한국어 화면은 붙이지 않는다 (36차 QA: 한국어 문장 앞에
   * 영어 "Output:" 이 붙어 어색했다). 사전에 키가 **있으면** 빈 글이어도 그대로 쓴다 — `tt()` 는 빈 글을
   * "없음"으로 보고 영어로 돌아가므로 여기서 따로 본다.
   */
  function outPrefix() {
    return Object.prototype.hasOwnProperty.call(i18n, "label.outputPrefix") ? String(i18n["label.outputPrefix"]) : "Output: ";
  }

  function applyI18n(bundle, locale) {
    i18n = bundle || {};
    if (locale) uiLocale = locale;
    document.querySelectorAll(".msg-time[data-time]").forEach((el) => {
      el.textContent = getTime(Number(el.dataset.time));
    });
    document.querySelectorAll("[data-i18n]").forEach((el) => {
      el.textContent = t(el.getAttribute("data-i18n"));
    });
    document.querySelectorAll("[data-i18n-placeholder]").forEach((el) => {
      el.setAttribute("placeholder", t(el.getAttribute("data-i18n-placeholder")));
    });
    document.querySelectorAll("[data-i18n-title]").forEach((el) => {
      el.setAttribute("title", t(el.getAttribute("data-i18n-title")));
    });
    document.querySelectorAll("[data-i18n-aria-label]").forEach((el) => {
      el.setAttribute("aria-label", t(el.getAttribute("data-i18n-aria-label")));
    });
    /*
     * 마크업에 박힌 글자만 바꾸면 **런타임이 쓴 글자는 옛 언어로 남는다** (QA v54).
     *
     * 실측: 한국어로 한 번 그린 뒤 언어를 영어로 바꾸자 Think 모드 툴팁이 한국어 그대로였다.
     * `renderThinkMode` 가 `t(...)` 로 계산해 `title` 에 직접 넣기 때문에, 위의 네 루프는
     * 그 자리를 지나친다. 배지(`thinkMode.badge.*`)도 같은 처지다.
     *
     * 아무것도 깨지지 않으므로 화면만 봐서는 버그로 보이지 않는다 — 읽을 수 없는 언어가
     * 한 자리에만 남을 뿐이다. 그래서 여기서 다시 그린다. 마지막으로 받은 상태를 그대로
     * 쓰므로(인자 없음) 호스트에 다시 물을 필요가 없고, 위의 `data-i18n-title` 이 넣어 둔
     * 일반 문구를 곧바로 더 구체적인 문구로 덮는다.
     */
    renderThinkMode();
    renderAutoScrollToggle(); // 자동 스크롤 툴팁도 상태에 따라 고른 문구라 같은 처지다.
    for (const el of renderHeldMarks) el.setAttribute("data-held-label", heldLabel()); // 붙어 있는 "선택 중" 표시도(재검토 L-l).
    // 수가 든 문구도 같은 처지다 — 키 하나로 다시 쓸 수 없으므로 들고 있는 수로 다시 그린다.
    chat.querySelectorAll(".output-elided").forEach(renderElidedMarker);
    chat.querySelectorAll(".tool-output-more").forEach(renderToolOutputMore);
    ConnectFormatter.labels.copy = tt("code.copy", "Copy");
    chat.querySelectorAll(".copy-code").forEach((el) => { el.textContent = ConnectFormatter.labels.copy; });
    chat.querySelectorAll(".tool-output-artifact").forEach(renderArtifactCopyButton);
    updateHiddenSummary();
    updateContextGauge();
  }

  function setSending(value) {
    sending = value;
    sendButton.disabled = false;
    input.disabled = false;
    stopButton.classList.toggle("is-visible", value);
    statusBar.classList.toggle("is-active", value);
    // 첫 글이 오기 전의 빈 말풍선에 "기다리는 중" 을 보인다 (48차 BUG-009) — CSS 가 `body.is-running` 일 때만, 1.2 초 뒤에 그린다.
    document.body.classList.toggle("is-running", value);
    if (value) document.documentElement.style.setProperty("--cc-waiting-text", JSON.stringify(tt("status.waitingForModel", "Waiting for the model…")));
    sendButton.classList.toggle("queue-mode", value);
    input.setAttribute("placeholder", value ? tt("placeholder.running", "Add follow-up instructions while the task is running...") : t("placeholder.input"));
    // 실행 중일 때만 의미가 있는 선택이다 (49회차 QA). 데스크톱도 같은 조건이다.
    if (steerSelect) steerSelect.hidden = !value;
    focusInputUnlessSelecting();
    renderThinkMode(); // Plan 130: a run starting/ending changes the busy-guard on the selector too.
  }

  /*
   * 사용자가 대화 글을 골라 둔 동안에는 입력칸으로 포커스를 옮기지 않는다 (2026-11-01 사용자 보고: "Ctrl+C 가 안 먹음").
   *
   * 실측(Edge, 실제 끌기 · Ctrl+C): 실행 상태 메시지(`queue` · `streamStart` · `streamEnd`)가 올 때마다 위 `setSending` 이 입력칸에
   * 포커스를 주어 문서 선택이 지워졌고, Ctrl+C 는 빈 입력칸을 복사했다. 선택이 없거나 입력칸 안이면 종전대로 포커스를 준다.
   * 사용자가 직접 입력칸으로 가라고 한 경로(`focusInput` 메시지 · 버튼)는 이것을 거치지 않는다.
   */
  /** 채팅 입력칸이 아닌, 글을 쓰는 칸인가(이름 바꾸기 칸 · 질문 카드 직접 입력 · textarea · contentEditable). */
  function isTextEntry(el) {
    if (!el || el === input) return false;
    if (el.tagName === "TEXTAREA" || el.isContentEditable) return true;
    return el.tagName === "INPUT" && ["", "text", "search"].includes((el.getAttribute("type") || "").toLowerCase());
  }

  function focusInputUnlessSelecting() {
    // 끌어 고르는 중이다 — 누른 순간 선택은 접힌 상태라 아래 검사로는 모른다. 여기서 포커스를 옮기면 고르던 글이 사라진다(2026-11-18).
    if (chatPointerDown) return;
    /*
     * 다른 입력 칸에 쓰는 중이다(대화 이름 바꾸기 칸 · 질문 카드의 직접 입력 · 드롭다운). 실측(실제 VS Code, 실행 중 이름 바꾸기): 실행 상태
     * 메시지가 포커스를 입력칸으로 옮겨, 이름으로 친 글이 채팅 입력칸에 들어가고 Enter 가 그것을 지시로 보냈다.
     */
    // 글을 쓰는 칸만 지킨다 — 체크박스 · 드롭다운은 종전처럼 입력칸으로 돌아간다(검토 L-4).
    if (isTextEntry(document.activeElement)) return;
    const selection = typeof window.getSelection === "function" ? window.getSelection() : null;
    if (selection && !selection.isCollapsed && document.activeElement !== input && !input.contains(selection.anchorNode)) return;
    input.focus();
  }

  // Plan 130: render the 3-state Think Mode selector from the host's authoritative view state.
  // Pass no argument to re-render with the last-known state (e.g. when only `sending` changed).
  function renderThinkMode(state) {
    if (state) {
      currentThinkMode = state;
      thinkModePending = false; // the host just answered, so any pending optimistic lock clears.
    }
    const select = $("thinkModeSelect");
    const control = $("thinkModeControl");
    if (!select || !control) return;
    const { configuredMode, availability } = currentThinkMode;
    // Plan 130 §13 (S-01/S-02): never disable individual ON/AUTO <option>s. A disabled option is
    // silently ignored by the native select (a click on it "does nothing" — the reported "환경 변경 시
    // 클릭 불가"), and a disabled *selected* option renders blank/unresponsive in some webview themes.
    // All three options stay selectable; when the active profile cannot apply ON/AUTO the HOST rejects
    // the request and re-sends the authoritative state (postThinkModeState), which restores the selector.
    // Selecting configuredMode last guarantees the shown value is always a real, enabled option.
    select.value = configuredMode;
    const busy = sending || thinkModePending;
    select.disabled = busy;
    control.classList.toggle("unsupported", availability === "unsupported");
    control.classList.toggle("conditional", availability === "conditional");
    control.classList.toggle("blocked", availability === "blocked");
    control.classList.toggle("pending", thinkModePending);
    select.title = busy ? t("thinkMode.tooltip.busy") : t(`thinkMode.tooltip.${availability}`);
    renderThinkModeBadge(control, select, availability, busy);
  }

  // Plan 130 §13 (S-03/S-04): surface the restriction/running reason INLINE (never color-only), and tie
  // it to the select via aria-describedby so it is announced. `unsupported` reads as "N/A" (S-04) — the
  // provider simply has no Connect Think Mode to apply — rather than an alarming "unsupported".
  function renderThinkModeBadge(control, select, availability, busy) {
    const badge = $("thinkModeBadge");
    if (!badge) return;
    let text = "";
    if (busy) text = t("thinkMode.badge.busy");
    else if (availability === "unsupported") text = t("thinkMode.badge.unsupported");
    else if (availability === "blocked") text = t("thinkMode.badge.blocked");
    else if (availability === "conditional") text = t("thinkMode.badge.conditional");
    badge.textContent = text;
    control.classList.toggle("has-badge", text.length > 0);
    if (text) select.setAttribute("aria-describedby", "thinkModeBadge");
    else select.removeAttribute("aria-describedby");
  }

  function resetOutputSequence() {
    // 대화를 비우거나 새로 그린다(clearChat · restoreMessages · sessionRestored) — 미룸 표시와 상태도 거둔다.
    syncRenderHeldMarks();
    streamRenderHeld = false;
    streamEl = null;
    outputSequenceEl = null;
    assistantOutputEl = null;
    responseEntryEl = null;
    currentTaskOutputEl = null;
    toolOutputEls = new Map();
    toolUsesById = new Map();
    toolTaskEls = new Map();
    permissionEls = new Map();
    questionEls = new Map();
    taskKeys = new Set();
    hiddenTaskKeys = new Set();
    laneEventEls = new Map();
    multiEditEls = new Map();
    updateKeyEls = new Map();
    continueShownByTask = new Map();
    workflowCancelShown.clear();
    workflowDetailShown.clear();
    workflowEls.clear();
    openAgentCards.clear();
    planRecoveryEls.clear();
    hiddenOutput = { tasks: 0, messages: 0 };
    hiddenSummaryEl = null;
    finalAnswerText = null;
    lastFinalizedResponsePrefix = "";
    duplicateResponseCount = 0;
    runFinalizedResponseEl = null;
    runResponseEls = [];
    lastFailureMessage = null;
    lastErrorCard = null;
  }

  function resetAssistantPanel() {
    assistantOutputEl = null;
    responseEntryEl = null;
  }

  function ensureAssistantInline() {
    // If tasks/tools were appended after the current response (DOM moved past it),
    // close the old response and open a fresh one for the new text segment.
    if (assistantOutputEl && outputSequenceEl &&
        outputSequenceEl.lastChild !== assistantOutputEl) {
      const raw = assistantOutputEl._raw || "";
      if (raw.trim()) {
        finalizeAssistantOutput();
      } else {
        assistantOutputEl.remove();
        if (responseEntryEl) responseEntryEl.remove();
      }
      assistantOutputEl = null;
      responseEntryEl = null;
    }
    if (assistantOutputEl) return;
    ensureOutputSequence();
    // 105회차: 제목은 `appendTaskEntry` 의 번역 경로를 지나지 않는다 — 여기서 번역해 넘긴다.
    responseEntryEl = appendTaskEntry(t("task.response"), {
      key: `response-${Date.now()}`,
      status: "running",
      kind: "assistant",
      titleI18n: "task.response"
    });
    const el = document.createElement("div");
    el.className = "assistant-inline-output stream-active";
    el._raw = "";
    el._final = undefined;
    el._persisted = false;
    el._header = responseEntryEl;
    outputSequenceEl.appendChild(el);
    assistantOutputEl = el;
    runResponseEls.push(el);
    scrollToBottom();
  }

  /*
   * 빈 첫 화면 (4차 QA 묶음 B): 인사 한 줄뿐이라 무엇부터 하면 되는지 알 수 없었다. 예시를 누르면 입력칸에 채워진다(보내지는 않는다).
   * 모든 글자에 `data-i18n` 을 달아, 사전이 늦게 와도 `applyI18n` 이 다시 번역한다.
   */
  function welcomeHtml() {
    const examples = ["welcome.example1", "welcome.example2", "welcome.example3"]
      .map((key) => `<button type="button" class="welcome-example" data-i18n="${key}">${t(key)}</button>`)
      .join("");
    return `<div class="welcome"><div class="welcome-mark">*</div><h1 data-i18n="welcome.title">${t("welcome.title")}</h1><p data-i18n="welcome.subtitle">${t("welcome.subtitle")}</p><div class="welcome-examples">${examples}</div></div>`;
  }

  chat.addEventListener("click", (event) => {
    const example = event.target && event.target.closest ? event.target.closest(".welcome-example") : null;
    if (!example) return;
    const nextText = example.textContent.trim();
    if (input.value.trim() && input.value.trim() !== nextText) {
      const ok = window.confirm(t("confirm.overwriteInput"));
      if (!ok) return;
    }
    input.focus(); input.select(); if (!document.execCommand("insertText", false, nextText)) input.value = nextText; // Ctrl+Z 로 쓰던 글이 돌아온다
    autosize();
    input.focus();
  });

  function clearWelcome() {
    document.body.classList.remove("is-empty");
    const welcome = chat.querySelector(".welcome");
    if (welcome) {
      welcome.remove();
    }
  }

  function getTime(at) {
    return new Date(at === undefined ? Date.now() : at).toLocaleTimeString(uiLocale, { hour: "2-digit", minute: "2-digit" });
  }

  /* 시각은 만든 순간을 함께 남긴다 — 언어를 바꾸면 이미 그린 것도 새 로캘로 다시 쓴다. */
  function timeSpan() {
    const at = Date.now();
    return `<span class="msg-time" data-time="${at}">${getTime(at)}</span>`;
  }

  /*
   * `restored`: 저장본에서 되살린 말 — 저장본에는 말한 시각이 없다. 예전에는 복원한 **지금** 시각을 붙여 원래 시각처럼 보였다
   * (QA1029 VSCODE-BUG-009, 실측 2/2). 모르는 시각은 쓰지 않는다.
   */
  function addMessage(text, role, restored) {
    clearWelcome();
    const isUser = role === "user";
    const isError = role === "error";
    const el = document.createElement("article");
    el.className = `msg ${isUser ? "msg-user" : ""} ${isError ? "msg-error" : ""}`;
    el.innerHTML = `
      <div class="msg-head">
        <span class="avatar">${isUser ? "U" : "*"}</span>
        <span data-i18n="${isUser ? "label.you" : "label.assistant"}">${isUser ? t("label.you") : t("label.assistant")}</span>
        ${restored ? '<span class="msg-time"></span>' : timeSpan()}
      </div>
      <div class="msg-body"></div>
    `;
    const body = el.querySelector(".msg-body");
    if (isUser) {
      body.textContent = text;
    } else {
      body.innerHTML = ConnectFormatter.formatMarkdown(formatAssistantResponse(text));
    }
    chat.appendChild(el);
    scrollToBottom();
    return el;
  }

  // 첨부 줄 — 보낼 때와 다시 열었을 때 같은 모양이다(📎 이름).
  function attachmentLine(text, names) {
    if (!names.length) return text;
    return `${text ? `${text}\n` : ""}📎 ${names.join(", ")}`;
  }

  /*
   * 저장된 지시에는 첨부가 모델에게 간 모양(파일 원문 · 저장 경로)으로 남는다. 화면은 보낼 때처럼 이름만 보인다 —
   * 모델의 대화는 바꾸지 않는다 (49차 BUG-081). 모양은 엔진 `ui-attach` 가 만든다. 끝까지 첨부로 읽히지 않으면
   * 사용자가 친 글이므로 그대로 둔다.
   */
  function restoredPromptText(content) {
    const source = String(content ?? "");
    const first = /(?:^|\n\n)### [^\r\n/\\]+ \([\w.+-]+\/[\w.+-]+\)\n\n```\n|(?<=^|\n)\[Attachment: [^\r\n]+\](?=\n|$)/.exec(source);
    if (!first) return source;
    // 첨부 원문 속의 코드 펜스 · 제목에서 끝나지 않는다 — 다음 첨부의 머리, 첨부 줄들, 글의 끝 앞에서만 끝난다.
    const block = /\n*(?:### ([^\r\n/\\]+) \([\w.+-]+\/[\w.+-]+\)\n\n```\n[\s\S]*?\n```(?=\n\n### [^\r\n/\\]+ \([\w.+-]+\/[\w.+-]+\)\n\n```\n|(?:\n+\[Attachment: [^\r\n]+\])+(?=\n\n### |\s*$)|\s*$)|\[Attachment: ([^\r\n]+)\](?=\n|$))/y;
    block.lastIndex = first.index;
    const names = [];
    let end = first.index;
    for (let m = block.exec(source); m; m = block.exec(source)) {
      names.push(m[1] || m[2].split(/[\\/]/).pop());
      end = block.lastIndex;
    }
    if (!names.length || source.slice(end).trim()) return source;
    // 글 없이 첨부만 보내면 화면이 대신 넣은 문장은 보이지 않는다.
    const typed = source.slice(0, first.index).trim().replace(/^Please inspect these files( after the active task finishes)?\.$/, "");
    return attachmentLine(typed, names);
  }

  /**
   * 저장본에서 되살린 한 줄 (QA1029 VSCODE-BUG-009). 사람 · 모델의 말은 시각 없이, 도구 호출은 이름과 결말 한 줄로 — 실행 중의
   * 도구 카드(입력 · 출력)는 저장본에 화면 모양으로 남지 않으므로 지어내지 않는다.
   */
  function addRestoredMessage(item) {
    if (!item) return;
    if (item.role === "tool") {
      clearWelcome();
      const mark = item.toolStatus === "failed" ? "✗" : item.toolStatus === "interrupted" ? "⏹" : "✓";
      const el = document.createElement("div");
      el.className = `task-entry ${item.toolStatus === "failed" ? "failed" : "completed"}`;
      const label = document.createElement("span");
      label.className = "task-entry-label";
      label.dataset.i18n = "label.task";
      label.textContent = t("label.task");
      const titleEl = document.createElement("span");
      titleEl.className = "task-entry-title";
      titleEl.textContent = `${mark} ${item.content}`;
      el.append(label, titleEl);
      chat.appendChild(el);
      return;
    }
    const text = item.text ?? item.content;
    addMessage(item.role === "user" ? restoredPromptText(text) : text, item.role, true);
  }

  // Append a system notice describing a settings change in place — never wipes the chat.
  // Reuse ONE notice card: repeated changes (or a cascade that writes several keys) refresh the same
  // card instead of stacking a new one per change (the "변경내용이 계속 갱신되어 나오는" clutter).
  function renderConfigNotice(changes) {
    if (!changes.length) return;
    clearWelcome();
    const items = changes.map((line) => `<li>${ConnectFormatter.escapeHtml(line)}</li>`).join("");
    if (!configNoticeEl || !configNoticeEl.isConnected) {
      configNoticeEl = document.createElement("article");
      configNoticeEl.className = "msg msg-config-notice";
    }
    configNoticeEl.innerHTML = `
      <div class="msg-head">
        <span class="avatar">⚙</span>
        <span data-i18n="notice.configChanged">${t("notice.configChanged")}</span>
        ${timeSpan()}
      </div>
      <div class="msg-body"><ul class="config-change-list">${items}</ul></div>
    `;
    // appendChild moves the existing node to the end, so the latest change stays at the bottom.
    chat.appendChild(configNoticeEl);
    scrollToBottom();
  }

  function createStreamArticle() {
    const el = document.createElement("article");
    el.className = "msg";
    el.innerHTML = `
      <div class="msg-head">
        <span class="avatar">*</span>
        <span data-i18n="label.assistant">${t("label.assistant")}</span>
        ${timeSpan()}
      </div>
      <div class="output-sequence"></div>
    `;
    return el;
  }

  function startStream(options = {}) {
    const forceNew = options.forceNew === true;
    const preserveAssistant = options.preserveAssistant !== false;
    const resetAssistant = options.resetAssistant !== false;
    if (streamEl && outputSequenceEl && !forceNew) {
      return;
    }
    clearWelcome();
    if (preserveAssistant) {
      preserveAssistantOutputBeforeUserMessage();
    }
    resetOutputSequence();
    if (resetAssistant) {
      resetAssistantPanel();
    }
    // `reuse`: 보낼 때 그 말풍선 아래에 미리 연 묶음을 이 실행의 묶음으로 쓴다. `after`: 새 묶음을 대화 끝이 아니라 그 말풍선 바로 아래에 둔다 (R183-07).
    streamEl = options.reuse && options.reuse.isConnected ? options.reuse : createStreamArticle();
    outputSequenceEl = streamEl.querySelector(".output-sequence");
    if (streamEl !== options.reuse) {
      if (options.after && options.after.isConnected) options.after.after(streamEl);
      else chat.appendChild(streamEl);
    }
    scrollToBottom();
  }

  function ensureOutputSequence() {
    if (!streamEl || !outputSequenceEl) {
      startStream({ preserveAssistant: false, resetAssistant: false });
    }
  }

  function appendTaskEntry(title, options = {}) {
    if (shouldHideTask(options.kind || "task", options.status || "running")) {
      /*
       * 같은 카드의 **갱신**은 다시 세지 않는다 (QA v57).
       *
       * 이 분기는 키를 등록하기 전에 `null` 을 돌려주므로 호출부가 카드를 캐시하지 못한다
       * (워크플로 렌더러의 `workflowEls.set` 은 `if (entryEl)` 안에 있다). 그래서 이후
       * 스냅샷마다 생성 분기로 다시 들어와 **같은 카드 하나를 새 hidden 으로** 세었고,
       * 요약의 숫자가 실제로 가려진 것의 개수가 아니게 됐다.
       *
       * 보이는 쪽의 `taskKeys` 와 섞지 않는다 — 한 집합을 공유하면 숨김 상태에서 등록된 키가
       * 나중에 보이는 카드의 생성을 막는다.
       */
      const hiddenKey = options.key;
      if (hiddenKey) {
        if (hiddenTaskKeys.has(hiddenKey)) return null;
        hiddenTaskKeys.add(hiddenKey);
      }
      recordHidden("tasks");
      return null;
    }
    ensureOutputSequence();
    const key = options.key;
    if (key && taskKeys.has(key)) {
      return null;
    }
    if (key) {
      taskKeys.add(key);
    }
    const entry = document.createElement("div");
    entry._taskKey = key; // 상한이 카드를 지울 때 키도 놓는다 (검토 M-2)
    entry.className = `task-entry ${options.status || "running"}`;
    const meta = options.meta ? `<span class="task-entry-meta">${ConnectFormatter.escapeHtml(options.meta)}</span>` : "";
    entry.innerHTML = `<span class="task-entry-label" data-i18n="label.task">${t("label.task")}</span><span class="task-entry-title"></span>${meta}`;
    const titleEl = entry.querySelector(".task-entry-title");
    titleEl.textContent = title;
    if (options.titleI18n) titleEl.setAttribute("data-i18n", options.titleI18n);
    // 상한이 응답 글과 활동 카드를 따로 센다 — className 은 상태 전환마다 통째로 바뀌므로 속성으로 둔다.
    entry._cardKind = options.kind || "task";
    markAux(entry, entry._cardKind, options.status || "running");
    outputSequenceEl.appendChild(entry);
    currentTaskOutputEl = null;
    enforceCardCap();
    scrollToBottom();
    return entry;
  }

  /*
   * 상한을 넘었으면 가장 오래된 카드부터 지운다 (종합 QA 2026-10-17, VSIX 웹뷰 메모리 — 위 상수 머리말).
   *
   * 카드를 세려면 DOM 을 한 번 훑어야 한다. 추가마다 세면 그것이 다시 카드 수에 비례한 비용이 된다
   * (첫 구현을 jsdom 에서 잰 값: 3,000 호출에 23초). 그래서 **넘을 수 있을 때만** 세고, 넘었으면 상한보다
   * 한 묶음(`CARD_PRUNE_BATCH`) 아래까지 한 번에 지운다 — 다음 검사는 그만큼 뒤로 미뤄진다.
   */
  function enforceCardCap() {
    cardsAddedSinceCheck += 1;
    // 보호 카드 때문에 지난번에 상한 아래로 못 내렸으면 한 묶음 동안 다시 세지 않는다 — 세는 것은 O(카드 수)다 (검토 H-1).
    if (cardsAddedSinceCheck <= cardCheckBackoff) return;
    if (lastActivityCount + cardsAddedSinceCheck <= MAX_ACTIVITY_CARDS
      && lastResponseCount + cardsAddedSinceCheck <= MAX_RESPONSE_CARDS) return;
    cardsAddedSinceCheck = 0;
    cardCheckBackoff = 0;
    const heads = collectCardHeads();
    let responses = 0;
    for (const head of heads) if (head._cardKind === "assistant") responses += 1;
    let activities = heads.length - responses;
    const activityTarget = MAX_ACTIVITY_CARDS - CARD_PRUNE_BATCH;
    if (activities > MAX_ACTIVITY_CARDS) activities -= pruneOldestCards(heads, false, activities - activityTarget, false);
    /*
     * 안전판 (검토 H-1): 끝나지 않은 채 남은 카드만으로 상한의 두 배를 넘으면, 그 카드들의 손잡이는 이미 낡았다
     * (끝 이벤트가 오지 않은 레인 · 중단된 도구 · 아무도 누르지 않은 버튼). 오래된 것부터 강제로 접고 표식이 그렇게 말한다.
     * 사용자의 답을 기다리는 승인 · 질문과 지금 흐르는 답은 이때도 지우지 않는다.
     */
    if (activities > MAX_ACTIVITY_CARDS * 2) activities -= pruneOldestCards(heads, false, activities - activityTarget, true);
    if (responses > MAX_RESPONSE_CARDS) responses -= pruneOldestCards(heads, true, responses - (MAX_RESPONSE_CARDS - CARD_PRUNE_BATCH), false);
    lastActivityCount = activities;
    lastResponseCount = responses;
    if (activities > MAX_ACTIVITY_CARDS || responses > MAX_RESPONSE_CARDS) cardCheckBackoff = CARD_PRUNE_BATCH;
  }

  /** 화면 상한 계수를 비운다 — chat 을 통째로 비우는 자리에서만 부른다(이전 article 이 남는 새 실행에서는 부르지 않는다). */
  function resetCardCounters() {
    lastActivityCount = 0;
    lastResponseCount = 0;
    cardsAddedSinceCheck = 0;
    cardCheckBackoff = 0;
  }

  function pruneOldestCards(heads, wantResponse, wanted, forceLive) {
    // 방금 붙은 맨 끝 카드는 고르지 않는다 — 사용자가 지금 보는 것이다.
    const newest = heads[heads.length - 1];
    let removed = 0;
    // 훑기 한도를 두지 않는다 (검토 H-1). 한도가 보호 카드 수보다 작으면 정리가 영영 멈추고, 세는 비용은 이미 묶음당 한 번이다.
    for (const head of heads) {
      if (removed >= wanted || head === newest) break;
      if ((head._cardKind === "assistant") !== wantResponse || !head.isConnected) continue;
      const nodes = cardNodes(head);
      const protection = cardProtection(head, nodes);
      if (protection === "user" || (protection === "live" && !forceLive)) continue;
      const sequenceEl = head.parentNode;
      for (const node of nodes) node.remove();
      // 키를 놓아야 같은 키의 카드(같은 명령의 레인 · 다시 살아난 워크플로)가 맨 아래에 새로 생긴다 (검토 M-2).
      if (head._taskKey) taskKeys.delete(head._taskKey);
      if (sequenceEl) noteElidedCard(sequenceEl, protection === "live");
      removed += 1;
    }
    if (removed > 0) {
      if (currentTaskOutputEl && !currentTaskOutputEl.isConnected) currentTaskOutputEl = null;
      forgetDetachedCards();
    }
    return removed;
  }

  /** 오래된 것부터 모든 카드 머리. 카드는 `.output-sequence` 의 직계 자식으로만 붙는다. */
  function collectCardHeads() {
    const heads = [];
    for (const sequenceEl of chat.querySelectorAll(".output-sequence")) {
      for (let child = sequenceEl.firstElementChild; child; child = child.nextElementSibling) {
        if (child.classList.contains("task-entry")) heads.push(child);
      }
    }
    return heads;
  }

  /** 카드 = 머리(`.task-entry`)와 다음 머리 전까지의 형제들. */
  function cardNodes(head) {
    const nodes = [head];
    for (let next = head.nextElementSibling; next; next = next.nextElementSibling) {
      if (next.classList.contains("task-entry") || next.classList.contains("output-elided")) break;
      nodes.push(next);
    }
    return nodes;
  }

  /*
   * 지우면 안 되는 카드: 사용자가 아직 무언가를 해야 하거나, 아직 바뀔 것.
   * `.running` 클래스로 판단하지 않는다 — 진행 · 재시도 카드는 끝나도 running 으로 남아,
   * 그것으로 보호하면 긴 plan 에서 아무것도 지우지 못한다.
   */
  /*
   * 카드를 지워도 되는가: "none" 이면 지운다, "live" 는 아직 바뀔 카드(안전판에서만 지운다), "user" 는 사용자가
   * 지금 볼 · 답할 것(지우지 않는다). `.running` 클래스로 판단하지 않는다 — 진행 · 재시도 카드는 끝나도 running 으로
   * 남아, 그것으로 보호하면 긴 plan 에서 아무것도 지우지 못한다.
   */
  function cardProtection(head, nodes) {
    let live = false;
    if (head._toolId && toolTaskEls.get(head._toolId) === head) live = true; // 끝나지 않은 도구
    // 제자리에서 갱신되는 카드(워크플로 · 레인 · 멀티에딧)가 아직 끝나지 않았다. 멈춘 · 취소된 워크플로는 끝난 것으로 본다 (검토 L-4).
    if (head._liveCard && !/\b(completed|failed|canceled|cancelled|paused)\b/.test(head.className)) live = true;
    for (const el of updateKeyEls.values()) if (el === head) live = true;
    for (const node of nodes) {
      if (node === assistantOutputEl || node === responseEntryEl || node === hiddenSummaryEl) return "user";
      const list = node.classList;
      if ((list.contains("permission-output") || list.contains("question-output")) && (list.contains("paused") || list.contains("pending"))) return "user";
      if (list.contains("workflow-detail")) live = true;
      if (list.contains("continue-output") && node.querySelector("button:not([disabled])")) live = true;
      // 그 plan 의 가장 최근 멈춤 카드에 아직 누를 수 있는 되살리기 버튼이 있다 (검토 L-3). 옛 멈춤 카드의 버튼은 낡았으므로 보호하지 않는다.
      if (node._planId && planRecoveryEls.get(node._planId) === node && node.querySelector(".plan-recovery-actions button:not([disabled])")) live = true;
    }
    return live ? "live" : "none";
  }

  /** article 맨 앞의 접힘 표식 하나에 수를 더한다 — 표식을 카드마다 쌓지 않는다. */
  function noteElidedCard(sequenceEl, forcedLive) {
    let marker = sequenceEl.firstElementChild;
    if (!marker || !marker.classList.contains("output-elided")) {
      marker = document.createElement("div");
      marker.className = "output-elided";
      marker._count = 0;
      marker._forced = 0;
      sequenceEl.insertBefore(marker, sequenceEl.firstChild);
    }
    marker._count += 1;
    if (forcedLive) marker._forced += 1;
    renderElidedMarker(marker);
  }

  function renderElidedMarker(marker) {
    const count = t("output.elided").replace("{count}", Number(marker._count || 0).toLocaleString(uiLocale));
    marker.textContent = marker._forced
      ? `${count} ${t("output.elidedLive").replace("{count}", Number(marker._forced).toLocaleString(uiLocale))}`
      : count;
  }

  /*
   * 지운 카드를 가리키는 지도 항목을 놓는다. 놓지 않으면 화면에서 지운 노드가 지도에 붙들려
   * **메모리는 그대로** 남는다 — 상한의 목적이 사라진다. 정리는 묶음으로 하므로 이것도 묶음마다 한 번이다.
   *   - 도구: 다시 받은 끝 이벤트는 새 "Tool result" 카드로 그려진다(지운 지 500 장 뒤의 일이다).
   *   - 워크플로 버튼 지도는 "이미 붙였다" 는 표시로도 쓰이므로 키를 남기고 노드만 놓는다. 그 워크플로의 카드가
   *     새로 생기면 `renderWorkflowStatus` 가 빈 키를 지워 버튼이 다시 붙게 한다.
   *   - 레인 · 멀티에딧도 놓는다 (검토 M-2) — 카드의 `taskKeys` 키도 함께 놓였으므로 같은 키의 갱신은 맨 아래에 새 카드를 만든다.
   */
  function forgetDetachedCards() {
    for (const [id, el] of toolOutputEls) {
      if (el && !el.isConnected) {
        toolOutputEls.delete(id);
        toolUsesById.delete(id);
      }
    }
    for (const [id, el] of toolTaskEls) if (!el.isConnected) toolTaskEls.delete(id);
    for (const [id, record] of permissionEls) if (!record.card.isConnected) permissionEls.delete(id);
    for (const [id, record] of questionEls) {
      if (!record.card.isConnected) {
        if (record.countdownTimer) clearInterval(record.countdownTimer);
        questionEls.delete(id);
      }
    }
    for (const [key, record] of laneEventEls) if (!record.entry.isConnected) laneEventEls.delete(key);
    for (const [key, record] of multiEditEls) if (!record.entry.isConnected) multiEditEls.delete(key);
    for (const [id, el] of planRecoveryEls) if (!el.isConnected) planRecoveryEls.delete(id);
    for (const [id, el] of workflowEls) if (!el.isConnected) workflowEls.delete(id);
    for (const [id, el] of workflowDetailShown) if (!el.isConnected) workflowDetailShown.delete(id);
    for (const [key, el] of workflowCancelShown) if (el && !el.isConnected) workflowCancelShown.set(key, null);
    for (const [key, el] of continueShownByTask) if (el && el.isConnected === false) continueShownByTask.set(key, true);
  }

  function appendTaskOutput(content, options = {}) {
    if (shouldHideMessage(options.kind || "task", options.status || "running", options.level)) {
      recordHidden("messages");
      return null;
    }
    ensureOutputSequence();
    if (!content && !options.allowEmpty) {
      return null;
    }
    const output = document.createElement(options.pre ? "pre" : "div");
    output.className = `${options.className || "task-output"} ${options.status || ""}`.trim();
    markAux(output, options.kind || "task", options.status || "running", options.level);
    outputSequenceEl.appendChild(output);
    if (output.classList.contains("tool-output")) addToolOutputFold(output);
    // 도구 출력은 앞부분만 DOM 에 넣는다 — 전문(최대 128KB)이 카드마다 레이아웃을 키웠다.
    if (output.classList.contains("tool-output")) setToolOutputText(output, content || "");
    else output.textContent = content || "";
    currentTaskOutputEl = output;
    scrollToBottom();
    return output;
  }

  /** "상태 메시지 표시" 를 끄면 가릴 줄에 표시를 남긴다 — 이미 그린 것에도 바로 듣게 가리기는 CSS 가 한다. */
  function markAux(el, kind, status, level) {
    if (!isEssentialOutput(kind, status, level)) el.setAttribute("data-aux", "");
  }

  /** "도구 원문 출력 표시" 를 껐을 때 끝난 도구의 원문을 여닫는 단추. 켜져 있거나 실행 중·실패면 CSS 가 감춘다. */
  function addToolOutputFold(output) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "tool-output-fold";
    const label = () => {
      const open = Boolean(button.nextElementSibling && button.nextElementSibling.classList.contains("is-open"));
      const key = open ? "output.hideFolded" : "output.showFolded";
      button.setAttribute("data-i18n", key);
      button.textContent = t(key);
      button.setAttribute("aria-expanded", String(open));
    };
    button.addEventListener("click", () => {
      button.nextElementSibling.classList.toggle("is-open");
      label();
    });
    output.insertAdjacentElement("beforebegin", button);
    label();
  }

  /*
   * 도구 출력의 글을 넣는다 — 길면 앞 8KB 만 (종합 QA 2026-10-17, VSIX 웹뷰 메모리).
   *
   * 전문은 DOM 이 아니라 JS 문자열(`_fullText`)로 들고 있다가 "더 보기" 를 누를 때만 그린다.
   * 문자열은 레이아웃 비용이 없고, 카드가 상한으로 지워지면 함께 놓인다. 접힌 상태의 DOM 크기는
   * 출력 길이와 무관하다. 손잡이는 `<pre>` 밖 형제다 — 안에 두면 `textContent` 가 지운다.
   */
  function setToolOutputText(el, text) {
    if (!el) return;
    const value = text || "";
    if (value.length <= TOOL_OUTPUT_PREVIEW_CHARS) {
      el.textContent = value;
      el._fullText = undefined;
      if (el._moreButton) {
        el._moreButton.remove();
        el._moreButton = undefined;
      }
      return;
    }
    el._fullText = value;
    el._expanded = false;
    el.textContent = toolOutputPreview(value);
    if (!el._moreButton) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "tool-output-more";
      button._output = el;
      button.addEventListener("click", () => {
        if (typeof el._fullText !== "string") return;
        el._expanded = !el._expanded;
        el.textContent = el._expanded ? el._fullText : toolOutputPreview(el._fullText);
        renderToolOutputMore(button);
      });
      el._moreButton = button;
    }
    if (el.isConnected && el.nextElementSibling !== el._moreButton) el.insertAdjacentElement("afterend", el._moreButton);
    renderToolOutputMore(el._moreButton);
  }

  function toolOutputPreview(value) {
    let end = TOOL_OUTPUT_PREVIEW_CHARS;
    // 서로게이트 쌍 가운데서 자르지 않는다 — 깨진 글자 하나가 남는다.
    const code = value.charCodeAt(end - 1);
    if (code >= 0xd800 && code <= 0xdbff) end -= 1;
    return `${value.slice(0, end)}\n…`;
  }

  function renderToolOutputMore(button) {
    const el = button._output;
    if (!el || typeof el._fullText !== "string") return;
    const hidden = Math.max(0, el._fullText.length - TOOL_OUTPUT_PREVIEW_CHARS);
    button.textContent = el._expanded
      ? t("output.showLess")
      : t("output.showMore").replace("{count}", hidden.toLocaleString(uiLocale));
    button.setAttribute("aria-expanded", String(Boolean(el._expanded)));
  }

  function configureOutputVisibility(value) {
    /*
     * 빠진 값은 **보이는 쪽**으로 읽는다 (QA v57). 종전에는 `value` 가 없거나 필드가
     * `undefined` 면 `!== false` 가 참이 되어 숨김이 켜졌다 — 설정의 기본값은 `false` 인데
     * 전달이 한 번 새면 사용자가 켠 적 없는 숨김이 걸렸다. 숨기는 쪽이 기본값이 되면
     * 그 실수는 "아무것도 실행되지 않았다" 로 보인다.
     */
    outputVisibility = {
      hideNonEssentialTasks: Boolean(value && value.hideNonEssentialTasks),
      hideNonEssentialMessages: Boolean(value && value.hideNonEssentialMessages),
      showHiddenSummary: Boolean(value && value.showHiddenSummary)
    };
    // 49차 BUG-051: 아래 두 설정은 저장만 되고 화면이 읽지 않았다. 빠진 값은 위와 같이 보이는 쪽이다.
    document.body.classList.toggle("hide-status", Boolean(value) && value.showStatus === false);
    document.body.classList.toggle("fold-tool-output", Boolean(value) && value.showToolOutput === false);
    updateHiddenSummary();
  }

  function syncVimUi() {
    if (!vimModeBadgeEl && vimButton && vimButton.parentNode) {
      vimModeBadgeEl = document.createElement("span");
      vimModeBadgeEl.id = "vimModeBadge";
      vimModeBadgeEl.className = "vim-mode-badge";
      vimModeBadgeEl.setAttribute("aria-live", "polite");
      vimModeBadgeEl.hidden = true;
      vimButton.parentNode.insertBefore(vimModeBadgeEl, vimButton);
    }
    if (!optionalUi.vimModeEnabled || !vimMode) {
      vimSubMode = "insert";
      vimPendingOp = "";
      vimButton.classList.remove("is-active");
      input.classList.remove("vim-normal");
      if (vimModeBadgeEl) {
        vimModeBadgeEl.hidden = true;
        vimModeBadgeEl.textContent = "";
        vimModeBadgeEl.classList.remove("is-normal", "is-insert");
      }
      return;
    }
    const isNormal = vimSubMode === "normal";
    vimButton.classList.add("is-active");
    input.classList.toggle("vim-normal", isNormal);
    if (vimModeBadgeEl) {
      vimModeBadgeEl.hidden = false;
      vimModeBadgeEl.textContent = isNormal
        ? (vimPendingOp ? `-- NORMAL (${vimPendingOp}) --` : "-- NORMAL --")
        : "-- INSERT --";
      vimModeBadgeEl.classList.toggle("is-normal", isNormal);
      vimModeBadgeEl.classList.toggle("is-insert", !isNormal);
    }
  }

  function configureOptionalUi(value) {
    optionalUi = {
      voiceEnabled: Boolean(value && value.voiceEnabled),
      vimModeEnabled: Boolean(value && value.vimModeEnabled),
      imagePasteEnabled: Boolean(value && value.imagePasteEnabled)
    };
    document.body.classList.toggle("voice-enabled", optionalUi.voiceEnabled);
    document.body.classList.toggle("vim-enabled", optionalUi.vimModeEnabled);
    document.body.classList.toggle("image-paste-enabled", optionalUi.imagePasteEnabled);
    voiceButton.disabled = !optionalUi.voiceEnabled;
    vimButton.disabled = !optionalUi.vimModeEnabled;
    voiceButton.classList.toggle("is-disabled", !optionalUi.voiceEnabled);
    vimButton.classList.toggle("is-disabled", !optionalUi.vimModeEnabled);
    voiceButton.setAttribute("aria-disabled", String(!optionalUi.voiceEnabled));
    vimButton.setAttribute("aria-disabled", String(!optionalUi.vimModeEnabled));
    if (!optionalUi.vimModeEnabled) {
      vimMode = false;
    }
    syncVimUi();
  }

  function appendInputWarning(message) {
    appendTaskEntry(tt("card.inputOptionUnavailable", "Input option unavailable"), {
      key: `input-warning-${Date.now()}`,
      status: "warning",
      kind: "user-message"
    });
    appendTaskOutput(`${outPrefix()}${message}`, {
      className: "user-message-output warning",
      kind: "user-message",
      status: "warning",
      level: "warning"
    });
  }

  function shouldHideTask(kind, status) {
    if (!outputVisibility.hideNonEssentialTasks) {
      return false;
    }
    return !isEssentialOutput(kind, status);
  }

  function shouldHideMessage(kind, status, level) {
    if (!outputVisibility.hideNonEssentialMessages) {
      return false;
    }
    return !isEssentialOutput(kind, status, level);
  }

  /*
   * 접기의 목적은 **잡음을 줄이는 것**이지 작업을 감추는 것이 아니다 (QA v57, 사용자 보고).
   *
   * 보고: `autopilot: …` 을 걸었는데 화면에 남은 것이 "Hidden non-essential output:
   * 1 task(s), 1 message(s)." 한 줄뿐이었다. autopilot·ralph·ultragoal 카드는 전부
   * `kind: "workflow"` 로 그려지는데 그것이 이 목록에 없었다. `multi-edit`(오케스트레이션
   * 카드)과 `lane`(스폰된 레인 카드)도 같았다.
   *
   * 그래서 접기를 켜면 **실행 전체가 사라지고 요약 한 줄만 남았다.** 아래 상태 목록은
   * `failed`·`paused`… 뿐이라 정상 진행은 숨고 실패만 보였다 — 진행을 확인하려는 사람에게
   * 정확히 반대로 동작한 것이다.
   *
   * 넓히는 것은 **"작업이 있었다는 사실"** 까지다. `progress`·`retry`·`recovery`·`usage`·
   * `task-state` 는 계속 접힌다 — 하트비트마다 오는 것들이고, 그것을 줄이려고 이 기능이
   * 있다. `test/qa57-workflow-output-visibility.test.ts` 가 양쪽을 같은 무게로 고정한다.
   *
   * `user-message` 도 넣는다 — 보고된 줄의 **정확한 정체**였다(재점검에서 찾음).
   * `autopilot:` 은 라우팅됐고 핸들러가 `kind:"text"` 로 이유를 돌려줬는데(이미 활성이거나
   * 일시정지된 드라이브가 있다는 안내), 웹뷰는 슬래시 결과를 `user-message` + status
   * `completed` 로 그린다. 둘 다 목록에 없어서 **제품이 "무엇을 하라" 고 말한 문장 자체가
   * 사라졌다.** 이 kind 를 쓰는 세 자리(입력 경고·엔진 알림·슬래시 결과)는 모두 사용자에게
   * 직접 말하는 것이고 하트비트가 아니다 — 접으면 사용자는 자기가 친 명령이 아무 일도
   * 안 한 것으로 읽는다.
   */
  function isEssentialOutput(kind, status, level) {
    if (["assistant", "permission", "question", "error", "failure", "tool-call", "bash", "agent-status", "goal", "plan", "workflow", "multi-edit", "lane", "user-message"].includes(kind)) {
      return true;
    }
    if (["failed", "canceled", "paused", "denied", "warning", "blocked", "incomplete"].includes(status)) {
      return true;
    }
    if (level === "warning" || level === "error") {
      return true;
    }
    return false;
  }

  function recordHidden(target) {
    hiddenOutput[target] += 1;
    updateHiddenSummary();
  }

  function updateHiddenSummary() {
    if (!outputVisibility.showHiddenSummary || (!hiddenOutput.tasks && !hiddenOutput.messages)) {
      if (hiddenSummaryEl) {
        hiddenSummaryEl.remove();
        hiddenSummaryEl = null;
      }
      return;
    }
    ensureOutputSequence();
    if (!hiddenSummaryEl) {
      hiddenSummaryEl = document.createElement("div");
      hiddenSummaryEl.className = "visibility-summary";
      outputSequenceEl.appendChild(hiddenSummaryEl);
    }
    hiddenSummaryEl.textContent = ttFill("output.hiddenSummary", "Hidden non-essential output: {tasks} task(s), {messages} message(s).", hiddenOutput);
  }

  /*
   * 모델의 사고를 접힌 영역에 흘린다 (105회차, 사용자 요청 "화면에 보이게").
   *
   * 답 본문에 섞지 않는다 — 사고는 혼잣말이고, 섞으면 복사·내보내기·세션 이력에 그대로
   * 들어간다. `<details>` 로 두어 기본은 접혀 있고, 열어 두면 그 실행 동안 계속 열려 있다.
   *
   * 이것이 없던 동안 화면은 "백엔드 무응답" 이라고 말했다 — 서버는 1.4MB 를 보내고
   * 있었는데(105회차 실측). 그래서 이 영역의 목적은 두 가지다: 무슨 생각을 하는지 보이고,
   * **뭔가 오고 있다는 사실 자체**를 보인다.
   */
  function appendReasoning(delta) {
    if (!delta) return;
    ensureAssistantInline();
    if (!reasoningEl || !reasoningEl.isConnected || reasoningEl._owner !== assistantOutputEl) {
      reasoningEl = document.createElement("details");
      reasoningEl.className = "reasoning-block";
      reasoningEl._owner = assistantOutputEl;
      const summary = document.createElement("summary");
      summary.textContent = t("reasoning.title");
      reasoningEl.appendChild(summary);
      const body = document.createElement("div");
      body.className = "reasoning-body";
      reasoningEl.appendChild(body);
      // 답보다 **위**에 둔다 — 생각이 먼저고 답이 나중이다.
      assistantOutputEl.parentNode.insertBefore(reasoningEl, assistantOutputEl);
    }
    const body = reasoningEl.querySelector(".reasoning-body");
    body._raw = (body._raw || "") + delta;
    // 사고는 마크다운으로 해석하지 않는다 — 미완성 토큰이 서식을 깨뜨린다.
    // 글 노드 교체는 프레임당 한 번 (종합 QA 2026-10-17, VSIX 웹뷰 메모리) — 사고는 1MB 를 넘기도 한다.
    if (pendingReasoningBody && pendingReasoningBody !== body) pendingReasoningBody.textContent = pendingReasoningBody._raw || "";
    pendingReasoningBody = body;
    requestRenderFrame();
    const summary = reasoningEl.querySelector("summary");
    if (summary) summary.textContent = `${t("reasoning.title")} (${body._raw.length})`;
    // 사고가 오는 동안 상자는 "생각하는 중" 이라고 말한다 — 접힌 사고 블록만으로는 그것이
    // 진행 중인지 끝난 것인지 알 수 없다.
    setAssistantPlaceholder(`${t("response.thinking")} (${body._raw.length})`);
    if (reasoningEl.open) scrollToBottom();
  }

  /*
   * 응답 상자가 비어 있는 동안 **지금 무엇을 하는 중인지**를 그 자리에 쓴다 (105회차 3안).
   *
   * 종전에는 빈 상자만 떠 있었다. 앱은 알고 있었다 — 런타임이 "백엔드 응답 수신 중" 같은
   * 상태를 계속 내고 있었고, 그 문구는 호스트에서 **이미 번역돼** 웹뷰에 온다
   * (`SidebarChatProvider` 의 `localizeRuntimeMessage`). 다만 그것이 상자 밖 별도 줄로만
   * 흘렀다. 새 정보를 지어내지 않고 이미 아는 것을 제자리에 놓는다.
   *
   * **`_raw` 에는 절대 넣지 않는다.** 그 값은 세션 기록·복사·중복 판정
   * (`lastFinalizedResponsePrefix`)의 근거다. 안내 문구가 섞이면 저장된 대화에 UI 글자가
   * 남고, "응답이 중복입니다" 오판이 난다. 그래서 별도 노드로 두고 첫 답 델타에서 지운다.
   */
  function setAssistantPlaceholder(text) {
    if (!assistantOutputEl || !text) return;
    // 답이 한 글자라도 왔으면 자리표시자가 낄 자리가 아니다.
    if ((assistantOutputEl._raw || "").trim()) return;
    let el = assistantOutputEl.querySelector(".assistant-placeholder");
    if (!el) {
      el = document.createElement("div");
      el.className = "assistant-placeholder";
      assistantOutputEl.appendChild(el);
    }
    el.textContent = text;
  }

  function clearAssistantPlaceholder() {
    if (!assistantOutputEl) return;
    const el = assistantOutputEl.querySelector(".assistant-placeholder");
    if (el) el.remove();
  }

  function appendAssistantOutput(delta) {
    ensureAssistantInline();
    assistantOutputEl._raw = (assistantOutputEl._raw || "") + delta;
    // 그리기는 다음 프레임에 한 번 (종합 QA 2026-10-17, VSIX 웹뷰 메모리). 다른 상자가 기다리고 있었으면
    // 그것부터 그린다 — 한 자리(`pendingAssistantEl`)를 덮어쓰면 그 상자의 마지막 조각이 화면에 없다.
    if (pendingAssistantEl && pendingAssistantEl !== assistantOutputEl) flushPendingRenders();
    pendingAssistantEl = assistantOutputEl;
    scrollToBottom();
  }

  /*
   * 흐르는 답을 그린다 — 마지막 블록만 다시 (종합 QA 2026-10-17, VSIX 웹뷰 메모리).
   *
   * 예전에는 조각마다 답 전체를 마크다운으로 다시 파싱해 innerHTML 을 갈았다. 답이 길수록 조각당
   * 비용이 선형으로 늘었다(250KB 에서 ~90ms/조각). 이제 **닫힌 앞부분**(빈 줄에서 끊기고 코드 울타리가
   * 그 안에서 닫힌 구간)은 한 번만 그려 얼려 두고, 그 뒤 꼬리만 매 프레임 다시 그린다.
   *   - 블록마다 같은 `formatMarkdown` 을 지난다 — 이스케이프 규칙(XSS 방어)은 그대로다. 안전한 조각을
   *     나란히 놓는 것이므로 조각 경계가 마크업을 되살리지 못한다.
   *   - 인라인 코드 · `**` 의 짝은 보지 않는다 (검토 M-1). 답 어딘가의 짝 없는 백틱 하나(`` ` 키 ``, `2**10`)가
   *     얼리기를 끝까지 막아 185KB 답을 150배 파싱했다. 경계를 넘는 인라인 서식은 흐르는 동안만 어긋나고 끝에서 바로잡힌다.
   *   - 꼬리가 `STREAM_FORCE_FREEZE_CHARS` 를 넘으면 울타리가 열려 있어도 마지막 빈 줄(없으면 줄 끝)에서 얼린다 — 프레임
   *     비용의 상한이다. 열린 울타리는 다음 조각 앞에 여는 줄을 붙여(`_fenceOpen`) 흐르는 동안에도 코드로 보인다.
   *   - 통째로 봐야 뜻이 바뀌는 답(`<think>` · 도구 태그 · JSON 문자열로 감싼 답)과 짧은 답은 예전처럼 전체를 그린다.
   *   - 답이 끝나면(`finalizeAssistantOutput`) 한 번 전체를 다시 그려 최종 DOM 은 통째 렌더와 같다.
   */
  function renderStreamingAssistant(el) {
    const raw = el._raw || "";
    if (raw.length < STREAM_INCREMENTAL_MIN_CHARS || !canStreamIncrementally(raw)) {
      renderAssistantFull(el, raw);
      return;
    }
    if (!el._tailEl || el._tailEl.parentNode !== el) {
      // 자리표시자도 여기서 걷힌다 — 예전에 innerHTML 이 하던 일이다.
      el.innerHTML = "";
      el._frozenLen = 0;
      el._fenceOpen = false;
      el._tailEl = document.createElement("div");
      el._tailEl.className = "assistant-stream-tail";
      el.appendChild(el._tailEl);
    } else {
      clearAssistantPlaceholderIn(el);
    }
    const boundary = settledStreamBoundary(raw, el._frozenLen || 0, el._fenceOpen === true);
    if (boundary.end > el._frozenLen) {
      const block = document.createElement("div");
      block.className = "assistant-stream-block";
      block.innerHTML = renderStreamPiece(raw.slice(el._frozenLen, boundary.end), el._fenceOpen === true);
      el.insertBefore(block, el._tailEl);
      el._frozenLen = boundary.end;
      el._fenceOpen = boundary.fenceOpen;
    }
    el._tailEl.innerHTML = renderStreamPiece(raw.slice(el._frozenLen), el._fenceOpen === true);
  }

  /** 흐르는 답의 한 조각. 앞 조각에서 열린 코드 울타리 안이면 여는 줄을 붙여 코드로 그린다(닫는 줄은 formatter 가 채운다). */
  function renderStreamPiece(text, fenceOpen) {
    return ConnectFormatter.formatMarkdown(insertSentenceLineBreaks(fenceOpen ? `\`\`\`\n${text}` : text));
  }

  /** 답 전체를 한 번에 그린다. 기다리던 증분 렌더는 버린다 — 이것이 더 새롭다. */
  function renderAssistantFull(el, text) {
    if (pendingAssistantEl === el) pendingAssistantEl = null;
    el._tailEl = null;
    el._frozenLen = 0;
    el._fenceOpen = false;
    el.innerHTML = (text || "").trim() ? ConnectFormatter.formatMarkdown(formatAssistantResponse(text)) : "";
  }

  /** 블록으로 나눠 그려도 통째로 그린 것과 같은 답인가 — `formatAssistantResponse` 가 전체를 보는 경우를 뺀다. */
  function canStreamIncrementally(raw) {
    if (/<\/?think|<tool_use|<tool_result/i.test(raw)) return false;
    if (raw.trimStart().startsWith("\"")) return false; // maybeUnwrapJsonString 대상일 수 있다
    return true;
  }

  /*
   * 얼려도 되는 끝 위치와 그 지점의 코드 울타리 상태. 빈 줄은 CRLF 도 센다 (검토 M-1 — CRLF 답은 한 번도 얼지 않았다).
   *   1. 울타리가 닫힌 마지막 빈 줄 — 열린 울타리 안의 빈 줄에서 끊으면 흐르는 동안 코드가 두 상자로 쪼개진다.
   *   2. 그래도 꼬리가 `STREAM_FORCE_FREEZE_CHARS` 보다 길면 마지막 빈 줄(없으면 마지막 줄 끝)에서 울타리와 무관하게.
   * 훑는 범위는 얼리지 않은 꼬리뿐이고, 2 때문에 꼬리는 줄바꿈이 있는 한 상한 근처에 머문다.
   */
  function settledStreamBoundary(raw, from, fenceOpen) {
    const blankLine = /\r?\n\r?\n/g;
    blankLine.lastIndex = from;
    let open = fenceOpen;
    let scanned = from;
    let balanced = null;
    let latest = null;
    for (let match = blankLine.exec(raw); match; match = blankLine.exec(raw)) {
      const end = match.index + match[0].length;
      if (countFences(raw.slice(scanned, end)) % 2 !== 0) open = !open;
      scanned = end;
      latest = { end, fenceOpen: open };
      if (!open) balanced = latest;
    }
    // 이미 강제로 얼려 울타리를 넘겨받았다면(코드 상자가 이미 나뉘었다) 빈 줄마다 얼린다 — 네 백틱 한 줄로 답 전체가
    // 울타리 안이 된 경우 16KB 꼬리를 프레임마다 다시 그리지 않게(검토 p2: 13.9배).
    const pick = balanced || (fenceOpen && latest) || { end: from, fenceOpen };
    if (raw.length - pick.end <= STREAM_FORCE_FREEZE_CHARS) return pick;
    if (latest && latest.end > pick.end) return latest;
    const lineEnd = raw.lastIndexOf("\n") + 1;
    if (lineEnd > pick.end) {
      return { end: lineEnd, fenceOpen: countFences(raw.slice(pick.end, lineEnd)) % 2 !== 0 ? !pick.fenceOpen : pick.fenceOpen };
    }
    return pick;
  }

  function countFences(text) {
    return (text.match(/```/g) || []).length;
  }

  function clearAssistantPlaceholderIn(el) {
    const placeholder = el.querySelector(".assistant-placeholder");
    if (placeholder) placeholder.remove();
  }

  /** 기다리던 그리기를 지금 한다. 답을 마무리하는 경로는 프레임을 기다리지 않는다(숨겨진 웹뷰에는 오지 않는다). */
  function flushPendingRenders() {
    syncRenderHeldMarks(); // 그리면 미룸도 끝난다 — 마무리 경로(`finalizeAssistantOutput`)도 여기를 지난다.
    const el = pendingAssistantEl;
    pendingAssistantEl = null;
    if (el && el.isConnected) renderStreamingAssistant(el);
    const body = pendingReasoningBody;
    pendingReasoningBody = null;
    if (body && body.isConnected) body.textContent = body._raw || "";
  }

  function requestRenderFrame() {
    if (frameRequested) return;
    frameRequested = true;
    requestFrame(runRenderFrame);
  }

  function runRenderFrame() {
    frameRequested = false;
    // 흐르는 답 · 사고 본문 안의 글을 고르는 중이면 그 자리는 이번에 그리지 않는다 — 놓거나 선택이 풀리면 `releaseHeldStreamRender` 가
    // 다시 청한다. 사고 본문도 `textContent` 를 통째로 갈아 끼우므로 같은 판정을 탄다(독립 검토 M-1).
    const answerHeld = isStreamRenderHeld(pendingAssistantEl, streamRenderTarget);
    const reasoningHeld = isStreamRenderHeld(pendingReasoningBody, (body) => body);
    syncRenderHeldMarks(
      answerHeld && holdIsVisible(streamRenderTarget(pendingAssistantEl)) ? pendingAssistantEl : null,
      reasoningHeld && holdIsVisible(pendingReasoningBody) ? pendingReasoningBody : null,
    );
    streamRenderHeld = answerHeld || reasoningHeld;
    if (!answerHeld && !reasoningHeld) {
      flushPendingRenders();
    } else {
      if (!answerHeld) {
        const el = pendingAssistantEl;
        pendingAssistantEl = null;
        if (el && el.isConnected) renderStreamingAssistant(el);
      }
      if (!reasoningHeld) {
        const body = pendingReasoningBody;
        pendingReasoningBody = null;
        if (body && body.isConnected) body.textContent = body._raw || "";
      }
    }
    if (scrollRequested || scrollSettlePending) {
      // 끄는 중에는 내리지 않고 요청을 남긴다(놓을 때 다시 청한다). 따라가지 않는 중이면 요청을 버린다 — 나중에 몰아서 내리지 않게.
      if (chatPointerDown) return;
      // 맞추기만 남은 프레임은 앞 프레임이 내렸기 때문에 온다 — 그 사이 사용자가 올렸으면(멈춤) 맞추지 않는다.
      const follow = scrollRequested ? shouldFollowOutput() : !autoScrollPaused;
      forceScrollOnce = false;
      if (!follow) {
        scrollRequested = false;
        scrollSettlePending = false;
        return;
      }
      /*
       * 화면 밖에서 붙은 카드는 자리표시 높이(`contain-intrinsic-size`)로 세어졌다가 보이는 순간
       * 실제 높이가 된다. 그래서 내린 다음 프레임에 **한 번 더** 맞춘다 — 끝에서 몇 줄 위에 멈추지 않게.
       */
      const settle = scrollRequested;
      scrollRequested = false;
      scrollSettlePending = settle;
      chat.scrollTop = chat.scrollHeight;
      if (settle) requestRenderFrame();
    }
  }

  /** 다시 요청하는 시도가 흘렸던 부분 답을 거둔다 — 남는 글이 없으면 상자와 머리말을 없앤다 (43차 QA). */
  function discardAssistantOutput(raw) {
    const el = [...runResponseEls].reverse().find((item) => item.isConnected && (item._raw || "").endsWith(raw));
    if (!el) return;
    el._raw = el._raw.slice(0, el._raw.length - raw.length);
    el._final = undefined;
    renderAssistantFull(el, el._raw);
    if (el._raw.trim()) return;
    if (el._header) el._header.remove();
    el.remove();
    runResponseEls = runResponseEls.filter((item) => item !== el);
    if (assistantOutputEl === el) resetAssistantPanel();
  }

  function replaceAssistantOutput(rawText, replacement) {
    if (rawText && !replacement) {
      discardAssistantOutput(rawText);
      return;
    }
    // Don't create an inline element just to show nothing — only proceed when there is content.
    if (!assistantOutputEl && !(rawText || "").trim() && !(replacement || "").trim()) return;
    ensureAssistantInline();
    const current = assistantOutputEl._raw || "";
    const raw = rawText || "";
    const next = raw && current.endsWith(raw)
      ? `${current.slice(0, current.length - raw.length)}${replacement || ""}`
      : (replacement || current);
    assistantOutputEl._raw = next;
    renderAssistantFull(assistantOutputEl, next);
    scrollToBottom();
  }

  function setFinalAnswer(rawText) {
    const incoming = rawText || "";
    if (!incoming.trim()) {
      finalAnswerText = null;
      return;
    }
    finalAnswerText = incoming;
    /*
     * 이미 흐른 **그 답**이면 새 상자를 열지 않는다 (QA 2026-10-22, V-BUG-001).
     *
     * 실측(VS Code, 스텁 서버): 답 → Usage check → tokens → 같은 답이 한 번 더. usage 조각을 보내는 서버면 매 턴이었다
     * (단발 6/6, 215턴 전부) — 응답 상한 200 중 절반이 중복이라 실제 기록이 ~100개로 줄었다. 원인: 답 뒤에 usage · tokens
     * 카드가 붙으면 상자가 더 이상 마지막이 아니고, `ensureAssistantInline` 이 그것을 "새 글 덩어리" 로 읽어 흐른 답을 닫고
     * finalAnswer 를 새 상자에 다시 그렸다. 80자 접두 중복 표시는 짧은 답을 보지 못했다.
     *
     * 그래서 지금 열린 상자(또는 이 실행에서 오류로 먼저 닫힌 상자)의 글이 finalAnswer 와 같으면 그 상자를 쓴다. 비교는 이
     * 실행의 상자에만 한다 — 사용자가 같은 말을 두 번 해 같은 답이 오는 것은 다른 실행이므로 둘 다 보인다.
     */
    const open = assistantOutputEl && !assistantOutputEl._persisted ? assistantOutputEl : null;
    if (open && sameAnswer(open._raw, incoming)) {
      open._final = incoming;
      open._raw = incoming;
      renderAssistantFull(open, incoming);
      scrollToBottom();
      return;
    }
    if (!assistantOutputEl && runFinalizedResponseEl && runFinalizedResponseEl.isConnected && sameAnswer(runFinalizedResponseEl._raw, incoming)) {
      finalAnswerText = null;
      return;
    }
    /*
     * 엔진의 finalAnswer 는 도구 호출 앞의 말과 길이 이어쓰기 조각을 **이어 붙인 글**이다. 조각이 이미 상자 여러 개로
     * 보였으면 다시 그리지 않는다 — 예전엔 답 전체가 한 번 더, 띄어쓰기 없이 붙어 나왔다 (42차 QA).
     */
    const shown = runResponseEls.filter((el) => el.isConnected && (el._raw || "").trim());
    const squash = (value) => formatAssistantResponse(value || "").replace(/\s+/g, "");
    const target = squash(incoming);
    const parts = shown.map((el) => squash(el._raw));
    // 이어쓰기가 앞 글을 겹쳐 쓰면 엔진이 겹친 부분을 지운다 — 그래서 같음이 아니라 "새 글이 없는가" 로 본다 (43차 QA).
    const nothingNew = parts.includes(target) ||
      (parts.every((part) => target.includes(part)) && parts.join("").length >= target.length);
    if (shown.length > 1 && nothingNew) {
      finalAnswerText = null;
      return;
    }
    ensureAssistantInline();
    assistantOutputEl._final = finalAnswerText;
    assistantOutputEl._raw = finalAnswerText;
    renderAssistantFull(assistantOutputEl, finalAnswerText);
    scrollToBottom();
  }

  /** 화면에 그려질 모양이 같은 답인가 — 사고 태그 · JSON 감싸기 · 공백 차이는 같은 답으로 본다 (V-BUG-001). */
  function sameAnswer(a, b) {
    const norm = (value) => formatAssistantResponse(value || "").replace(/\s+/g, " ").trim();
    const left = norm(a);
    return left.length > 0 && left === norm(b);
  }

  function formatAssistantResponse(raw) {
    return replaceGoalMarker(insertSentenceLineBreaks(stripReasoningTags(maybeUnwrapJsonString(raw || ""))));
  }

  // 49차 BUG-085: /goal 의 완료 표식은 엔진이 읽는 내부 글자다. 그 줄 전체이거나 답의 맨 끝이면 화면 언어로 보인다(코드 블록 안은 그대로).
  function replaceGoalMarker(value) {
    return value.split(/(```[\s\S]*?(?:```|$))/).map((part, i) => (i % 2 ? part
      : part.replace(/^[ \t]*\**GOAL_COMPLETE\**[.!]?[ \t]*$|\**GOAL_COMPLETE\**[.!]?(?=\s*(?![\s\S]))/gm,
        () => tt("goal.completeMarker", "(goal complete)")))).join("");
  }

  function maybeUnwrapJsonString(value) {
    const trimmed = String(value).trim();
    if (trimmed.length < 2 || trimmed[0] !== "\"" || trimmed[trimmed.length - 1] !== "\"") {
      return value;
    }
    try {
      const parsed = JSON.parse(trimmed);
      if (typeof parsed === "string") return parsed;
    } catch (_) {
      return value;
    }
    return value;
  }

  function stripReasoningTags(value) {
    return String(value)
      .replace(/<think>[\s\S]*?<\/think>/gi, "")
      .replace(/<think>[\s\S]*$/gi, "")
      .replace(/<\/?think>/gi, "");
  }

  function insertSentenceLineBreaks(value) {
    const output = [];
    let inFence = false;
    for (const line of String(value).split(/\r?\n/)) {
      if (line.trim().startsWith("```")) {
        inFence = !inFence;
        output.push(line);
        continue;
      }
      if (inFence || !line.trim()) {
        output.push(line);
        continue;
      }
      // 마크다운 블록 구조(헤딩·목록·인용·구분선·표)는 문장 줄바꿈으로 깨지지 않게 그대로 둔다 (BUG-029).
      if (/^\s*(#{1,6}\s|[-*+]\s|\d+\.\s|>\s|\||([-*_]){3,}\s*$)/.test(line)) {
        output.push(line);
        continue;
      }
      output.push(line.replace(/([.!?\u3002\uff01\uff1f])\s+(?=\S)/g, "$1\n"));
    }
    return output.join("\n");
  }

  /*
   * 실행이 끝날 때 그 실행이 붙인 카드 · 답에 실행 표시와 되돌리기 체크포인트를 적는다 (QA 2026-10-22, V-BUG-004). `/undo` 가
   * 세션을 되감으면 호스트가 그 id 를 보내고, 화면은 대화를 통째로 다시 그리는 대신 그 실행의 것만 "되돌림" 으로 표시한다 —
   * 다시 그리면 도구 카드가 사라지고 시각이 지금으로 바뀐다.
   *
   * 묶음(article)이 아니라 **실행 단위**로 적는다 (독립 검토 review18-ui). 자동 이어쓰기 · Continue · 대기열 실행은 같은
   * 묶음을 쓰므로, 묶음에 적으면 마지막 실행만 되감아도 묶음 전체가 흐려지고 `/redo` 가 전체를 되살렸다. 아직 표시가 없는
   * 자식만 이 실행의 것이다(앞 실행의 것은 이미 표시됐다). 체크포인트가 없는 실행(슬래시 명령 등)도 표시해 다음 실행에
   * 섞이지 않게 한다.
   */
  function tagTurnCheckpoint(checkpointId) {
    if (!outputSequenceEl) return;
    const run = String(++runSequence);
    const id = typeof checkpointId === "string" && checkpointId ? checkpointId : "";
    for (const child of outputSequenceEl.children) {
      if (child.dataset.run) continue;
      child.dataset.run = run;
      if (id) child.dataset.checkpoint = id;
    }
  }

  function endStream(regenerationId) {
    finalizeAssistantOutput();
    /*
     * 105회차(A): 빈 응답도 `finalizeAssistantOutput` 에서 `completed` 로 넘어가므로 여기는
     * 이제 방어선이다 — `_persisted` 가 아직 false 인 경로(위가 일찍 반환한 경우)에서만
     * 흐르는 표시를 걷는다. 남겨 두는 이유는 이 함수가 그 한 가지 경로만 타지 않기 때문이다.
     */
    if (assistantOutputEl && !assistantOutputEl._persisted) {
      assistantOutputEl.classList.remove("stream-active");
    }
    if (streamEl && typeof regenerationId === "string" && regenerationId) {
      // Only one regenerate ("R") button per stream article. endStream can run again for the same
      // streamEl — multiple response blocks or an auto-continue within one run reuse it until the
      // next user message calls startStream({ forceNew: true }) — so remove any prior button instead
      // of appending a second one (the "R 버튼이 두개가 되는" bug).
      const existingRegen = streamEl.querySelector(".regen-button");
      if (existingRegen) existingRegen.remove();
      const button = document.createElement("button");
      button.type = "button";
      button.className = "icon-button regen-button";
      button.textContent = "R";
      button.title = t("action.regenerate");
      button.setAttribute("aria-label", t("action.regenerate"));
      button.addEventListener("click", () => {
        button.disabled = true;
        ConnectMessaging.post("regenerate", { regenerationId });
      }, { once: true });
      streamEl.appendChild(button);
    }
    // Keep streamEl/outputSequenceEl alive so subsequent task events and
    // new response blocks in the same run appear in the same article.
    // They are cleared only by startStream({ forceNew: true }) on a new user message.
    assistantOutputEl = null;
    responseEntryEl = null;
    currentTaskOutputEl = null;
    setSending(false);
  }

  /*
   * 되감긴 턴을 표시한다 (QA 2026-10-22, V-BUG-004).
   *
   * 실측: `/undo` 결과("Undo completed …")가 표시 직후 사라지고 대화가 요약형으로 다시 그려졌다 — 도구 카드가 없어지고
   * 시각이 지금으로 바뀌었고, 첫 턴을 되돌리면 빈 환영 화면이 됐다. 되감긴 것은 대화 기록이지 화면의 증거가 아니다.
   * 그래서 지우지 않고 흐리게 "되돌림" 으로 표시한다. undo 는 그 체크포인트의 실행부터 뒤의 실행(세션이 그 앞으로 돌아갔다)을,
   * redo 는 그 실행만 거둔다. 묶음의 첫 실행이 되감겼을 때만 그 앞의 사용자 말풍선도 흐린다. 그 실행이 화면에 없으면(창을
   * 다시 열었다 · 오래돼 상한으로 지워졌다) `false` — 다시 그린다.
   */
  function applySessionRewind(rewind) {
    if (!rewind || typeof rewind.checkpointId !== "string" || !rewind.checkpointId) return false;
    const parts = [...chat.querySelectorAll("[data-checkpoint]")];
    const at = parts.findIndex((el) => el.dataset.checkpoint === rewind.checkpointId);
    if (at < 0) return false;
    const undo = rewind.action !== "redo";
    const targets = undo ? parts.slice(at) : parts.filter((el) => el.dataset.checkpoint === rewind.checkpointId);
    const checkpoints = new Set();
    const articles = new Set();
    for (const el of targets) {
      el.classList.toggle("undone-turn", undo);
      checkpoints.add(el.dataset.checkpoint);
      const article = el.closest("article");
      if (article) articles.add(article);
    }
    for (const id of checkpoints) setRunBadge(parts.find((el) => el.dataset.checkpoint === id), id, undo);
    for (const article of articles) syncPromptUndone(article);
    return true;
  }

  /** 실행의 첫 요소 앞에 "되돌림" 표시 줄을 둔다 · 거둔다. 표시 줄은 실행 표시(`data-run`)를 미리 달아 다음 실행에 섞이지 않는다. */
  function setRunBadge(first, checkpointId, undone) {
    const existing = [...chat.querySelectorAll(".undone-badge")].find((el) => el.dataset.badgeFor === checkpointId);
    if (!undone) {
      if (existing) existing.remove();
      return;
    }
    if (existing || !first || !first.parentNode) return;
    const badge = document.createElement("div");
    badge.className = "undone-badge";
    badge.setAttribute("role", "note");
    badge.dataset.run = "badge";
    badge.dataset.badgeFor = checkpointId;
    badge.textContent = t("turn.undone");
    first.parentNode.insertBefore(badge, first);
  }

  /** 묶음의 첫 실행(체크포인트가 있는 첫 요소)이 되감겼으면 그 앞의 사용자 말풍선도 흐린다. */
  function syncPromptUndone(article) {
    const prompt = article.previousElementSibling && article.previousElementSibling.classList.contains("msg-user")
      ? article.previousElementSibling
      : null;
    if (!prompt) return;
    const first = article.querySelector("[data-checkpoint]");
    prompt.classList.toggle("undone-turn", Boolean(first && first.classList.contains("undone-turn")));
  }

  function finalizeAssistantOutput() {
    if (!assistantOutputEl || assistantOutputEl._persisted || !outputSequenceEl) {
      return;
    }
    /*
     * 프레임을 기다리던 그리기를 먼저 끝낸다 (종합 QA 2026-10-17, VSIX 웹뷰 메모리). 숨겨진 웹뷰에는
     * 프레임이 오지 않아, 맡겨 두면 마지막 조각이 화면에 없는 채로 답이 닫힌다. 블록으로 나눠
     * 그렸던 답은 여기서 한 번 통째로 다시 그려 최종 모양을 예전과 같게 한다.
     */
    if (pendingAssistantEl === assistantOutputEl || assistantOutputEl._tailEl) {
      renderAssistantFull(assistantOutputEl, assistantOutputEl._raw || "");
    }
    flushPendingRenders();
    const raw = typeof assistantOutputEl._final === "string"
      ? assistantOutputEl._final
      : finalAnswerText !== null ? finalAnswerText : assistantOutputEl._raw || "";
    if (!raw.trim()) {
      /*
       * 답이 없는 턴도 **끝난 것**이다 (105회차 A).
       *
       * 종전에는 여기서 그냥 반환했다. 그래서 사고만 하고 끝난 턴에서 머리말이
       * \`task-entry running\` 으로 남아 실행 중인 것처럼 보였다 — 실측(사용자 화면):
       * "모델의 사고 (130)" 아래 빈 상자가 초록 테두리로 계속 떠 있었다.
       *
       * 비어 있는 것보다 **아직 하는 중이라고 말하는 쪽**이 더 해롭다. 사용자는 기다린다.
       * 상자와 머리말을 지우지는 않는다 — 그 턴이 있었다는 것과 사고가 남긴 것이 증거이고,
       * 무엇을 채울지는 3안이 정한다.
       */
      if (responseEntryEl) responseEntryEl.className = "task-entry completed";
      assistantOutputEl.className = "assistant-inline-output completed";
      /*
       * 끝났으니 "…하는 중" 을 그대로 두면 그것도 거짓이다 (105회차 3안). 사고가 있었으면
       * 무슨 일이 있었는지 말하고, 아니면 답이 없었다는 사실만 말한다.
       */
      clearAssistantPlaceholder();
      const thought = reasoningEl && reasoningEl._owner === assistantOutputEl
        ? (reasoningEl.querySelector(".reasoning-body")?._raw || "")
        : "";
      const el = document.createElement("div");
      el.className = "assistant-placeholder";
      el.textContent = thought.trim() ? t("response.thinkingOnly") : t("response.noAnswer");
      assistantOutputEl.appendChild(el);
      assistantOutputEl._persisted = true;
      return;
    }
    // Check for duplicate response (same preamble as previous Response block).
    const thisPrefix = raw.trim().slice(0, 200);
    const isDuplicate = lastFinalizedResponsePrefix.length >= 80 &&
      thisPrefix.length >= 80 &&
      thisPrefix.slice(0, 80) === lastFinalizedResponsePrefix.slice(0, 80);
    if (isDuplicate) {
      duplicateResponseCount++;
    } else {
      duplicateResponseCount = 0;
    }
    lastFinalizedResponsePrefix = thisPrefix;
    // Content is already inline in the chat; just transition to completed state.
    if (responseEntryEl) {
      responseEntryEl.className = "task-entry completed";
    }
    assistantOutputEl.className = `assistant-inline-output completed${isDuplicate ? " duplicate-response" : ""}`;
    if (isDuplicate) {
      assistantOutputEl.addEventListener("click", function handler() {
        this.classList.toggle("expanded");
      });
    }
    runFinalizedResponseEl = assistantOutputEl;
    assistantOutputEl._persisted = true;
    scrollToBottom();
  }

  function preserveAssistantOutputBeforeUserMessage() {
    const source = assistantOutputEl;
    if (!source || source._persisted) {
      return;
    }
    const raw = source._raw || "";
    if (!raw.trim()) {
      return;
    }
    finalizeAssistantOutput();
  }

  function renderProgress(event) {
    if (!event || !event.stage) {
      return;
    }
    // In-place update (e.g. stall watch): reuse a single card per updateKey and just refresh its text,
    // instead of stacking a new card every tick.
    if (event.updateKey) {
      let el = updateKeyEls.get(event.updateKey);
      if (!el) {
        ensureOutputSequence();
        el = document.createElement("div");
        el.className = "task-entry running";
        el.setAttribute("data-aux", "");
        el.innerHTML = `<span class="task-entry-label" data-i18n="label.task">${t("label.task")}</span><span class="task-entry-title"></span>`;
        outputSequenceEl.appendChild(el);
        updateKeyEls.set(event.updateKey, el);
        scrollToBottom();
      }
      el.querySelector(".task-entry-title").textContent = event.title || event.stage;
      // 끝난 단계는 "실행 중" 표시를 내린다 — 엔진이 같은 updateKey 로 done · failed 를 다시 보낸다 (35차 QA 개선: 컨텍스트 요약 · 되돌리기 스냅샷).
      const state = event.status === "done" || event.status === "completed" ? "completed" : event.status === "failed" || event.status === "error" ? "failed" : "running";
      el.className = `task-entry ${state}`;
      return;
    }
    /*
     * 진행 상태를 응답 상자에도 비춘다 (105회차 3안). 상자가 이미 열려 있고 답이 아직
     * 없을 때만 — 없는 상자를 이것 때문에 만들지는 않는다.
     */
    setAssistantPlaceholder(event.title || event.stage);
    const key = `${event.taskId || "task"}:${event.stage}`;
    const meta = [
      event.iteration ? `loop ${event.iteration}` : "",
      typeof event.percent === "number" ? `${Math.max(0, Math.min(100, event.percent))}%` : "",
      event.createdAt ? new Date(event.createdAt).toLocaleTimeString(uiLocale, { hour: "2-digit", minute: "2-digit", second: "2-digit" }) : ""
    ].filter(Boolean).join(" - ");
    const entry = appendTaskEntry(event.title || event.stage, {
      key,
      status: event.status || "running",
      kind: "progress",
      meta
    });
    if (entry && event.detail) {
      const output = appendTaskOutput(`${outPrefix()}${event.detail}`, { status: event.status || "running", kind: "progress" });
      // 끝난 진행에 내용이 실린 것은 명령의 결과(답)다 — "상태 메시지 표시" 를 꺼도 보인다 (49차 BUG-051).
      if (event.status && event.status !== "running") for (const el of [entry, output]) el?.removeAttribute("data-aux");
    }
    if (entry && event.continuationPrompt && event.status !== "completed" && event.status !== "running") {
      appendContinueAction(event);
    }
  }

  function appendContinueAction(event) {
    const taskId = event.taskId || "task";
    if (continueShownByTask.has(taskId)) {
      return;
    }
    ensureOutputSequence();
    const action = document.createElement("div");
    action.className = "continue-output task-output incomplete";
    // 모델이 없어 멈췄으면 "연결을 확인하라" 가 아니라 모델을 고르는 길을 말한다 (QA 2026-10-22, V-BUG-003).
    const reason = event.hint === "modelMissing" ? t("continue.modelMissing") : continuationReason(event.stopReason);
    action.innerHTML = `
      <div class="continue-text"></div>
      <button type="button" class="continue-button">Continue</button>
    `;
    action.querySelector(".continue-text").textContent = `${outPrefix()}${reason}`;
    action.querySelector(".continue-button").textContent = tt("continue.button", "Continue");
    action.querySelector(".continue-button").addEventListener("click", () => {
      ConnectMessaging.post("continuationResume", {
        value: event.continuationPrompt,
        model: modelSelect.value
      });
      action.querySelector(".continue-button").disabled = true;
      action.querySelector(".continue-button").textContent = tt("continue.queued", "Queued");
    });
    action._continuation = event.continuationPrompt;
    continueShownByTask.set(taskId, action);
    outputSequenceEl.appendChild(action);
    scrollToBottom();
  }

  // 한도에서 멈춘 실행을 이어 갈 때는 "직전 정리에서 이어 가라"고 분명히 시킨다 — 내용 없는 "계속" 은
  // 모델이 처음부터 다시 훑다가 같은 한도에 또 닿았다.
  function continuationPromptFor(stopReason) {
    if (stopReason === "max-iterations" || stopReason === "max_iterations") {
      return tt(
        "continue.promptMaxIterations",
        "The previous run stopped at the iteration limit. Resume from your last progress summary: do not re-explore or redo finished work, start with the remaining steps, and write a short summary again if you must stop."
      );
    }
    // 이 글은 대화에 사용자 지시로 남으므로 화면 언어를 따른다 (49차 BUG-085).
    return tt("continue.promptIncomplete", "Continue from the previous incomplete run.");
  }

  function continuationReason(stopReason) {
    switch (stopReason) {
      // 엔진은 `max-iterations` 로 보낸다 — 밑줄 형태만 보면 "Stop reason: max-iterations" 원문이 보였다 (37차 QA BUG-1210-006).
      case "max_iterations":
      case "max-iterations":
        return tt("continue.maxIterations", "Task paused: maximum tool iterations reached. Continue from the saved tool results.");
      case "provider_error":
        // 이 실행(마지막 묶음)의 provider 실패만 근거로 쓴다 — 앞 실행의 429 를 다음 실행의 끝 안내에 끌어오지 않는다.
        return providerStopReason(lastProviderFailure && lastProviderFailure.sequence === outputSequenceEl ? lastProviderFailure : null, t);
      // 엔진의 일반 오류 종료 — 원문 "Stop reason: error" 대신 위의 오류 카드를 보라고 알린다 (48차 BUG-008).
      case "error":
        return tt("continue.error", "Stopped by an error. See the message above, then continue.");
      case "empty-response":
        return tt("continue.emptyResponse", "The model returned an empty answer. Press Continue to ask again.");
      case "tool_error":
        return tt("continue.toolError", "Task failed: tool execution error. Continue after reviewing the tool output.");
      case "permission_denied":
        return tt("continue.permissionDenied", "Task failed: permission denied. Continue only if you want to approve or change the required action.");
      case "context_blocked":
      case "context-blocked": // 엔진은 `context-blocked` 로 보낸다 (49차 BUG-085).
        return tt("continue.contextBlocked", "Task failed: context window blocked. Continue after narrowing or compacting the task context.");
      // Plan 167 F-03: 송신 전 예산 게이트가 보내지 않았다 — 그대로 이어 가면 같은 판정이다. 다음 행동은 런타임 i18n 문장이 말한다.
      case "context_budget_exceeded":
        return t("continue.contextBudgetExceeded");
      case "incomplete_text_only":
        return tt("continue.incompleteTextOnly", "Task incomplete: the model returned text without required tool calls. Continue from saved context.");
      case "incomplete":
        return tt("continue.incomplete", "Task did not reach a final answer. Continue to resume from the saved state.");
      case "budget-exceeded":
        return tt("continue.budgetExceeded", "Paused: the token budget set for /goal is used up. Press Continue to go on.");
      case "stagnated":
        return tt("continue.stagnated", "Stopped: /goal kept getting the same answer. Ask again with a more specific instruction.");
      case "sub-agent-failed":
        return tt("continue.subAgentFailed", "Stopped: a sub-agent could not finish its task. Check the messages above, then continue.");
      case "tool-loop":
        return tt("continue.toolLoop", "Stopped: the model kept repeating the same tool call. Rephrase the request or press Continue.");
      case "workflow-failed":
        return tt("continue.workflowFailed", "Stopped: a workflow step failed. Check the messages above, then continue.");
      case "plan-not-executed":
        return tt("continue.planNotExecuted", "The plan was not carried out: the model used no tools. Press Continue or make the request more specific.");
      case "unknown-command":
        return tt("continue.unknownCommand", "Unknown command, so nothing ran. Type /help to see the commands.");
      case "command-failed":
        return tt("continue.commandFailed", "The command could not run. Check the message above and enter it again.");
      case "aborted":
        return tt("continue.aborted", "You stopped the run.");
      // 모르는 사유라도 내부 이름("Stop reason: x")은 보이지 않는다 (49차 BUG-085).
      default:
        return tt("continue.stoppedEarly", "Task stopped before a final answer.");
    }
  }

  // Plan 62: format a token count compactly (e.g. 124000 → "124k").
  function fmtTokens(n) {
    if (typeof n !== "number" || !isFinite(n)) return "0";
    if (n >= 1000) return `${(n / 1000).toFixed(n >= 10000 ? 0 : 1)}k`;
    return String(Math.round(n));
  }

  // Plan 62: redraw the context-window donut from contextUsedTokens / contextMaxTokens.
  const CONTEXT_GAUGE_CIRCUMFERENCE = 50.265; // 2π·r, r=8 (matches index.html)
  function updateContextGauge() {
    const arc = $("contextGaugeArc");
    if (!arc) return;
    const max = contextMaxTokens > 0 ? contextMaxTokens : 200000;
    const ratio = Math.max(0, Math.min(1, contextUsedTokens / max));
    arc.style.strokeDashoffset = String(CONTEXT_GAUGE_CIRCUMFERENCE * (1 - ratio));
    const pct = Math.round(ratio * 100);
    const label = $("contextGaugeLabel");
    if (label) label.textContent = `${pct}%`;
    const gauge = $("contextGauge");
    if (gauge) {
      gauge.classList.toggle("warn", ratio >= 0.75 && ratio < 0.9);
      gauge.classList.toggle("full", ratio >= 0.9);
      // 창의 출처를 함께 말한다 — 모르면(unknown) 분모가 추측이라는 사실을 (Plan 167 F-12).
      const windowNote = contextWindowState === "unknown"
        ? t(contextProfileEngine === "openai-compat" ? "label.contextWindowUnknownProbe" : "label.contextWindowUnknown")
        : CONTEXT_WINDOW_SOURCES.includes(contextWindowSource) ? t(`label.contextWindowSource.${contextWindowSource}`) : "";
      gauge.title = ttFill("label.contextGaugeTitle", "Context: {used} — click to /compact", { used: `${fmtTokens(contextUsedTokens)} / ${fmtTokens(max)} (${pct}%)${windowNote ? ` · ${windowNote}` : ""}` });
    }
  }

  // ── Session picker modal ("+" button) ─────────────────────────────────────
  // Opening the modal asks the host for the history list; the host answers with a "sessionList"
  // message, which renderSessionList() draws into the open modal.
  function openSessionModal() {
    if (sessionModalEl) return;
    const backdrop = document.createElement("div");
    backdrop.className = "session-modal-backdrop";
    backdrop.innerHTML = `
      <div class="session-modal" role="dialog" aria-modal="true">
        <div class="session-modal-head">
          <span class="session-modal-title"></span>
          <button type="button" class="icon-button session-modal-close" aria-label="">✕</button>
        </div>
        <button type="button" class="session-new-button"></button>
        <div class="session-history-heading"></div>
        <div class="session-history-list"><div class="session-history-loading">…</div></div>
      </div>`;
    backdrop.querySelector(".session-modal-title").textContent = t("sessions.title");
    backdrop.querySelector(".session-modal-close").setAttribute("aria-label", t("action.close"));
    backdrop.querySelector(".session-new-button").textContent = `＋  ${t("sessions.new")}`;
    backdrop.querySelector(".session-history-heading").textContent = t("sessions.history");
    backdrop.addEventListener("click", (event) => {
      if (event.target === backdrop) closeSessionModal();
    });
    backdrop.querySelector(".session-modal-close").addEventListener("click", closeSessionModal);
    backdrop.querySelector(".session-new-button").addEventListener("click", () => {
      // A new chat starts with empty context — reset the gauge to 0% (mirrors the old "+" behavior).
      contextUsedTokens = 0;
      updateContextGauge();
      ConnectMessaging.post("newChat");
      closeSessionModal();
    });
    document.body.appendChild(backdrop);
    sessionModalEl = backdrop;
    document.addEventListener("keydown", onSessionModalKey);
    ConnectMessaging.post("requestSessionList");
  }

  function onSessionModalKey(event) {
    if (event.key === "Escape") closeSessionModal();
  }

  function closeSessionModal() {
    if (!sessionModalEl) return;
    // ✕ 로 닫으면 칸의 blur 가 먼저 저장한다(사용자 결정 L-7). 여기서는 남은 편집 기억만 놓는다.
    if (activeRename) activeRename.abandon();
    activeRename = null;
    sessionModalEl.remove();
    sessionModalEl = null;
    document.removeEventListener("keydown", onSessionModalKey);
  }

  /*
   * 대화 이름 바꾸기 (2026-11-18 사용자 요청). 호스트가 `sessionList.renameSupported` 로 그 길이 있다고 말할 때만 단추를 보인다 —
   * 모르는 호스트에서 누르면 아무 일도 없으므로 숨긴다. VS Code(`SidebarChatProvider`)와 VS2022(C# → CLI `ui-session rename`)가 준다. `/rename` 슬래시 명령도 같은 일을 한다.
   * 이름은 `textContent` 로만 그린다. 다듬기(제어 문자 · 길이 200 · 빈 값 = 자동 제목)는 저장하는 쪽(`normalizeSessionTitle`)이 한다.
   */
  const SESSION_TITLE_MAX = 200;
  let sessionRenameSupported = false;
  let lastSessionList = [];
  /** 이름 바꾸기를 보내고 호스트의 답(새 목록 · 오류)을 기다리는 중. */
  let renamePending = false;

  function releasePendingRename() {
    if (!renamePending) return;
    renamePending = false;
    renderSessionList(lastSessionList);
  }
  const brandNameEl = $("brandName");
  const chatTitleEl = $("chatTitle");

  /** 지금 대화의 이름을 머리글의 앱 이름 자리에 — 없으면 앱 이름으로 돌린다. 호스트가 `sessionTitle` · `sessionRestored.title` 로 준다. */
  function renderChatTitle(title) {
    if (!chatTitleEl) return;
    const text = typeof title === "string" ? title.trim() : "";
    chatTitleEl.textContent = text;
    chatTitleEl.title = text;
    chatTitleEl.hidden = !text;
    if (brandNameEl) brandNameEl.hidden = Boolean(text);
    // 좁은 폭(≤380px)은 브랜드를 감추되 이름은 남긴다 — CSS 가 이 표식으로 가른다(검토 M-2).
    if (chatTitleEl.parentElement) chatTitleEl.parentElement.classList.toggle("has-chat-title", Boolean(text));
  }

  /*
   * 지금 열린 이름 칸 `{ sessionId, field, abandon }` (사용자 결정 L-7 · 재검토 L-d). 편집 중에 새 목록이 오면 다시 그리지 않고
   * `lastSessionList` 만 바꿔 둔다 — 다시 그리면 친 글과 한글 조합(IME)이 깨진다. 편집이 끝나면(저장 안 함 · 취소) 그때 그린다.
   */
  let activeRename = null;
  let deferredSessionList = false;

  /** 선택기 안의 짧은 안내(대화 기록에 남지 않는다). 선택기가 닫혀 있으면 false. */
  function showSessionNotice(text) {
    if (!sessionModalEl) return false;
    let note = sessionModalEl.querySelector(".session-modal-notice");
    if (!note) {
      note = document.createElement("div");
      note.className = "session-modal-notice";
      note.setAttribute("role", "status");
      note.setAttribute("aria-live", "polite");
      const list = sessionModalEl.querySelector(".session-history-list");
      if (list && list.parentNode) list.parentNode.insertBefore(note, list);
      else sessionModalEl.querySelector(".session-modal").appendChild(note);
    }
    note.textContent = text;
    return true;
  }

  function clearSessionNotice() {
    const note = sessionModalEl && sessionModalEl.querySelector(".session-modal-notice");
    if (note) note.remove();
  }

  function startSessionRename(row, session) {
    const original = session.title && session.title.trim() ? session.title : "";
    const field = document.createElement("input");
    field.type = "text";
    field.className = "session-rename-input";
    field.maxLength = SESSION_TITLE_MAX;
    field.value = original;
    field.placeholder = t("sessions.renamePlaceholder");
    field.setAttribute("aria-label", t("sessions.rename"));
    row.innerHTML = "";
    row.appendChild(field);
    let finished = false;
    const editor = { sessionId: session.id, field, abandon: () => { finished = true; } };
    activeRename = editor;
    const finish = (commit) => {
      if (finished) return;
      finished = true;
      if (activeRename === editor) activeRename = null;
      // 바뀌지 않았으면 보내지 않는다 — 자동 제목을 그대로 두고 Enter 를 누른 것이 그 글을 "붙인 이름" 으로 굳히지 않게.
      if (commit && field.value.trim() !== original.trim()) {
        renamePending = true;
        field.disabled = true;
        ConnectMessaging.post("renameSession", { sessionId: session.id, title: field.value });
        return; // 호스트가 새 목록(성공) 또는 `sessionRenameFailed`(실패)를 보내 다시 그린다.
      }
      // 편집하는 동안 미뤄 둔 새 목록이 있으면 이제 그린다.
      if (deferredSessionList) {
        renderSessionList(lastSessionList);
        return;
      }
      /*
       * 이 줄만 되돌린다 — 목록 전체를 다시 그리면, 다른 줄의 ✎ 를 눌러 이 칸이 blur 로 끝난 경우 그 단추가 바뀌어 클릭이 사라졌다.
       * 칸이 이미 목록에서 빠졌으면(모달을 닫음) 할 일이 없다.
       */
      if (row.isConnected) row.replaceWith(buildSessionRow(session));
    };
    field.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && !event.isComposing && event.keyCode !== 229) {
        event.preventDefault();
        finish(true);
      } else if (event.key === "Escape") {
        // 모달의 Escape(닫기)까지 가지 않게 — 편집만 거둔다.
        event.preventDefault();
        event.stopPropagation();
        finish(false);
      }
    });
    field.addEventListener("blur", () => {
      // 창 · 웹뷰 자체가 포커스를 잃은 것(다른 앱 · VS Code 의 다른 곳)은 저장하지 않는다 — 칸과 친 글을 그대로 둔다(재검토 L-g).
      if (typeof document.hasFocus === "function" && !document.hasFocus()) return;
      // 칸 밖을 누르면(창 닫기 ✕ · 다른 줄의 ✎ · 바탕) 저장한다 — 취소는 Escape 뿐이다(사용자 결정 L-7).
      finish(true);
    });
    field.focus();
    field.select();
  }

  function renderSessionList(sessions, notice) {
    if (!sessionModalEl) return;
    const list = sessionModalEl.querySelector(".session-history-list");
    if (!list) return;
    lastSessionList = sessions;
    if (activeRename && activeRename.field.isConnected) {
      deferredSessionList = true;
      // 고치는 대화가 새 목록에서 사라졌다(다른 창에서 지움 등) — 저장해도 찾지 못한다고 미리 알린다(재검토 L-e).
      if (!sessions.some((item) => item && item.id === activeRename.sessionId)) showSessionNotice(t("sessions.renameGone"));
      return;
    }
    deferredSessionList = false;
    clearSessionNotice();
    list.innerHTML = "";
    if (!sessions.length) {
      const empty = document.createElement("div");
      empty.className = "session-history-empty";
      empty.textContent = notice || t("sessions.empty");
      list.appendChild(empty);
      return;
    }
    for (const session of sessions) list.appendChild(buildSessionRow(session));
  }

  /** 대화 한 줄 — 고르는 단추와(호스트가 받으면) 이름 바꾸기 단추. 단추 안에 단추를 둘 수 없어 한 행에 나란히 둔다. */
  function buildSessionRow(session) {
    const item = document.createElement("button");
    item.type = "button";
    item.className = `session-history-item${session.active ? " is-active" : ""}`;
    const title = session.title && session.title.trim() ? session.title : t("sessions.untitled");
    item.innerHTML = `<span class="session-item-title"></span><span class="session-item-meta"></span>`;
    item.querySelector(".session-item-title").textContent = title;
    item.title = title; // 말줄임으로 잘린 긴 이름을 끝까지 보인다.
    item.querySelector(".session-item-meta").textContent =
      `${relativeTime(session.updatedAt)} · ${session.messageCount} ${t("sessions.messages")}`;
    if (session.active) {
      const badge = document.createElement("span");
      badge.className = "session-item-badge";
      badge.textContent = t("sessions.current");
      item.appendChild(badge);
      item.disabled = true;
    } else {
      item.addEventListener("click", () => {
        ConnectMessaging.post("loadSession", { sessionId: session.id });
        closeSessionModal();
      });
    }
    const row = document.createElement("div");
    row.className = "session-history-row";
    row.dataset.sessionId = session.id;
    row.appendChild(item);
    if (sessionRenameSupported) {
      const rename = document.createElement("button");
      rename.type = "button";
      rename.className = "icon-button session-rename-button";
      rename.textContent = "✎";
      rename.title = t("sessions.rename");
      rename.setAttribute("aria-label", `${t("sessions.rename")}: ${title}`);
      rename.addEventListener("click", () => startSessionRename(row, session));
      row.appendChild(rename);
    }
    return row;
  }

  // Localized "3 minutes ago" / "yesterday" using the viewer's locale (no extra i18n keys needed).
  function relativeTime(iso) {
    const then = Date.parse(iso);
    if (!isFinite(then)) return "";
    const seconds = Math.round((then - Date.now()) / 1000); // negative = past
    const abs = Math.abs(seconds);
    try {
      // UI 언어를 먼저 따른다 — OS 로캘만 보면 영문 UI 에 "4초 전" 이 섞였다 (39차 QA BUG-005).
      const rtf = new Intl.RelativeTimeFormat(uiLocale || navigator.language || undefined, { numeric: "auto" });
      if (abs < 60) return rtf.format(Math.round(seconds), "second");
      if (abs < 3600) return rtf.format(Math.round(seconds / 60), "minute");
      if (abs < 86400) return rtf.format(Math.round(seconds / 3600), "hour");
      if (abs < 2592000) return rtf.format(Math.round(seconds / 86400), "day");
    } catch (_) {
      // Intl.RelativeTimeFormat unavailable — fall through to a plain date.
    }
    return new Date(then).toLocaleDateString(uiLocale || navigator.language || undefined);
  }

  // ── Settings modal ("S" button): open VS Code settings, or save/load settings to/from a file ──
  function openSettingsModal() {
    if (settingsModalEl) return;
    const actions = [
      { icon: "⚙", label: t("settings.openVscode"), message: "openSettings" },
      { icon: "⬇", label: t("settings.export"), message: "exportSettings" },
      { icon: "⬆", label: t("settings.import"), message: "importSettings" },
    ];
    const backdrop = document.createElement("div");
    backdrop.className = "session-modal-backdrop";
    backdrop.innerHTML = `
      <div class="session-modal" role="dialog" aria-modal="true">
        <div class="session-modal-head">
          <span class="session-modal-title"></span>
          <button type="button" class="icon-button session-modal-close" aria-label="">✕</button>
        </div>
        <div class="session-history-list"></div>
      </div>`;
    backdrop.querySelector(".session-modal-title").textContent = t("settings.title");
    backdrop.querySelector(".session-modal-close").setAttribute("aria-label", t("action.close"));
    const list = backdrop.querySelector(".session-history-list");
    for (const action of actions) {
      const item = document.createElement("button");
      item.type = "button";
      item.className = "session-history-item";
      item.innerHTML = `<span class="session-item-title"></span>`;
      item.querySelector(".session-item-title").textContent = `${action.icon}  ${action.label}`;
      item.addEventListener("click", () => {
        ConnectMessaging.post(action.message);
        closeSettingsModal();
      });
      list.appendChild(item);
    }
    backdrop.addEventListener("click", (event) => {
      if (event.target === backdrop) closeSettingsModal();
    });
    backdrop.querySelector(".session-modal-close").addEventListener("click", closeSettingsModal);
    document.body.appendChild(backdrop);
    settingsModalEl = backdrop;
    document.addEventListener("keydown", onSettingsModalKey);
  }

  function onSettingsModalKey(event) {
    if (event.key === "Escape") closeSettingsModal();
  }

  function closeSettingsModal() {
    if (!settingsModalEl) return;
    settingsModalEl.remove();
    settingsModalEl = null;
    document.removeEventListener("keydown", onSettingsModalKey);
  }

  function renderUsage(event) {
    // Plan 62: feed the bottom context-window gauge. inputTokens = the prompt actually sent =
    // current KV cache occupancy; maxTokens (when present) updates the denominator — but only until a
    // run's `contextWindow` event has stated the real window (that one carries the host's settings ceiling).
    if (!contextMaxFromRun && typeof event.maxTokens === "number" && event.maxTokens > 0) contextMaxTokens = event.maxTokens;
    if (typeof event.inputTokens === "number") {
      contextUsedTokens = event.inputTokens;
      updateContextGauge();
    }
    const parts = [];
    if (typeof event.inputTokens === "number") {
      parts.push(`input=${event.inputTokens}`);
    }
    if (typeof event.outputTokens === "number") {
      parts.push(`output=${event.outputTokens}`);
    }
    if (typeof event.cacheCreationInputTokens === "number") {
      parts.push(`cache_write=${event.cacheCreationInputTokens}`);
    }
    if (typeof event.cacheReadInputTokens === "number") {
      parts.push(`cache_read=${event.cacheReadInputTokens}`);
    }
    if (parts.length) {
      appendTaskEntry(tt("card.usage", "Usage check"), { key: `usage-${parts.join("-")}`, status: "completed", kind: "usage" });
      appendTaskOutput(`${outPrefix()}${parts.join(" / ")}`, { className: "usage-output", status: "completed", kind: "usage" });
    }
  }

  /*
   * 한 실행(출력 묶음)의 재시도 카드 하나 — QA1029 T2 인계(VSCODE/DESKTOP 재시도 줄 반복).
   *
   * 예전에는 재시도마다 키가 달라(`retry-<createdAt>-…`) 카드가 시도 수만큼 쌓였다. 엔진은 이제 같은 사실을 `updateKey: "stall"`
   * 한 줄로 제자리 갱신하므로, 이 카드도 같은 묶음 안에서는 제목 · 출력만 바꾼다. 묶음이 바뀌면(`resetOutputSequence` 뒤 새 묶음)
   * 새 카드를 세운다 — 요소가 묶음 안에 그대로 있는지(`isConnected` · 부모)로 판정한다. 같은 재시도 연속(분모 · 도구가 같다)일 때만
   * 갱신한다 — 다른 연속(예: 분모를 모르는 재시도)은 제 카드를 가져 그 제목이 사라지지 않는다(V-BUG-006 시험).
   */
  let retryEntryEl = null;
  let retryOutputEl = null;
  let retrySeries = "";

  function renderRetry(event) {
    if (!event) {
      return;
    }
    // 분모는 최대 시도 횟수다. 모르면 쓰지 않는다 — 현재 번호를 분모로 쓰면 "Retry 2/2" 가 된다 (QA 2026-10-22, V-BUG-006).
    const total = typeof event.total === "number" && event.total > 0 ? `/${event.total}` : "";
    const title = `${tt("card.retry", "Retry")} ${event.attempt}${total}${event.tool ? ` - ${event.tool}` : ""}`;
    const summary = `${outPrefix()}${event.errorSummary || tt("card.transientRetry", "Transient error detected. Retrying.")}`;
    const series = `${total}|${event.tool || ""}`;
    // 재시도 카드가 묶음의 **마지막** 항목일 때만 갱신한다(T4 독립 검토) — 그 뒤에 도구 · 답 카드가 섰으면 옛 카드를 위에서 몰래 바꾸지
    // 않고 시간 순서대로 새 카드를 세운다.
    const retryTail = retryOutputEl || retryEntryEl;
    if (retryEntryEl && retrySeries === series && retryEntryEl.isConnected && outputSequenceEl && retryEntryEl.parentNode === outputSequenceEl
      && outputSequenceEl.lastElementChild === retryTail) {
      const titleEl = retryEntryEl.querySelector(".task-entry-title");
      if (titleEl) titleEl.textContent = title;
      const metaEl = retryEntryEl.querySelector(".task-entry-meta");
      if (metaEl) metaEl.textContent = event.nextDelayMs ? `${event.nextDelayMs}ms` : "";
      if (retryOutputEl && retryOutputEl.isConnected) retryOutputEl.textContent = summary;
      return;
    }
    retrySeries = series;
    retryEntryEl = appendTaskEntry(title, {
      key: `retry-${event.createdAt || Date.now()}-${event.attempt}-${event.tool || "operation"}`,
      status: "running",
      kind: "retry",
      meta: event.nextDelayMs ? `${event.nextDelayMs}ms` : ""
    });
    retryOutputEl = retryEntryEl ? appendTaskOutput(summary, {
      className: "retry-output",
      kind: "retry",
      status: "running"
    }) : null;
  }

  function renderRecovery(event) {
    if (!event) {
      return;
    }
    const title = `AI error recovery${event.tool ? ` - ${event.tool}` : ""}`;
    appendTaskEntry(title, {
      key: `recovery-${event.createdAt || Date.now()}-${event.tool || "operation"}`,
      status: "running",
      kind: "recovery"
    });
    appendTaskOutput(`${outPrefix()}${event.errorSummary || tt("card.errorPassedBack", "Error details were passed back to the AI for diagnosis.")}`, {
      className: "recovery-output",
      kind: "recovery",
      status: "running"
    });
  }

  function renderContextWindow(event) {
    if (!event) {
      return;
    }
    // Plan 62: preflight estimate updates the bottom gauge before the request is even sent.
    if (typeof event.maxTokens === "number" && event.maxTokens > 0) {
      contextMaxTokens = event.maxTokens;
      contextMaxFromRun = true;
      contextWindowSource = typeof event.windowSource === "string" ? event.windowSource : "";
      contextWindowState = typeof event.windowState === "string" ? event.windowState : "";
    }
    if (typeof event.estimatedTokens === "number") {
      contextUsedTokens = event.estimatedTokens;
      updateContextGauge();
    }
    // Routine per-prompt estimates only feed the gauge — surfacing a chat card every prompt would
    // flood the conversation. Only a genuine overflow ("blocked") warrants a visible card.
    if (event.status !== "blocked") {
      return;
    }
    appendTaskEntry(tt("card.contextBlocked", "Context window blocked"), {
      key: `context-window-${event.taskId}-${event.status}`,
      status: "failed",
      kind: "context-window",
      meta: event.detail || `${event.estimatedTokens}/${event.maxTokens}`
    });
    if (event.detail) {
      appendTaskOutput(`${outPrefix()}${event.detail}`, {
        className: "task-state-output",
        status: "failed",
        kind: "context-window"
      });
    }
  }

  function renderPromptDelivery(event) {
    if (!event) {
      return;
    }
    appendTaskEntry(`Prompt delivery - ${event.agentId}`, {
      key: `prompt-delivery-${event.taskId}-${event.agentId}-${event.status}`,
      status: event.status === "failed" ? "failed" : "running",
      kind: "prompt-delivery",
      meta: event.status
    });
    appendTaskOutput(`${outPrefix()}${event.detail}`, {
      className: "task-state-output",
      status: event.status === "failed" ? "failed" : "running",
      kind: "prompt-delivery"
    });
  }

  /*
   * 한 출력 묶음의 실패 카드 — 1.7.4 재검증 VSCODE-R-004. 429 한 번의 실행에서 재시도마다 "Failure - rate_limit" 카드가 쌓였다(9장).
   * 같은 묶음 · 같은 종류의 실패는 카드 하나를 갱신해 맨 아래로 옮기고 시도 수(×N)를 단다 — 화면에는 마지막 결과 하나가 남는다.
   * `lastProviderFailure` 는 끝 안내(`continuationReason`)가 실제 원인을 말하는 근거다.
   */
  let failureEntryEl = null;
  let failureOutputEl = null;
  let failureKind = "";
  let failureAttempts = 0;
  let lastProviderFailure = null;

  function renderFailure(event) {
    if (!event || !event.failure) {
      return;
    }
    const failure = event.failure;
    if (failure.source === "provider") lastProviderFailure = { sequence: outputSequenceEl, kind: failure.kind, httpStatus: failure.httpStatus, attempts: 0 };
    /*
     * 같은 구간일 때만 합친다(T4 2차 검토): 종류 + HTTP 상태가 같고(500 과 502 는 다른 실패), 실패 카드 뒤에 재시도 줄(재시도 카드 ·
     * 그 출력 · 제자리 갱신 대기 줄)만 있을 때다. 그 사이에 도구 · 답 같은 정상 진행이 끼었으면 새 구간이므로 새 카드를 세운다.
     */
    const failureKey = `${failure.kind}|${failure.httpStatus ?? ""}`;
    if (failureEntryEl && failureKind === failureKey && outputSequenceEl && failureEntryEl.parentNode === outputSequenceEl
      && onlyRetryNoiseAfter(failureOutputEl && failureOutputEl.parentNode === outputSequenceEl ? failureOutputEl : failureEntryEl)) {
      failureAttempts += 1;
      const titleEl = failureEntryEl.querySelector(".task-entry-title");
      if (titleEl) titleEl.textContent = `Failure - ${failure.kind} (×${failureAttempts})`;
      // 제자리에서 고친다 — 뒤에는 재시도 줄뿐이라 옮길 이유가 없고, 옮기면 재시도 카드가 마지막이 아니게 되어 시도마다 새로 섰다.
      if (failureOutputEl && failureOutputEl.parentNode === outputSequenceEl) failureOutputEl.textContent = `${outPrefix()}${failure.message}`;
      if (lastProviderFailure && failure.source === "provider") lastProviderFailure.attempts = failureAttempts;
      lastFailureMessage = failure.message;
      if (failureOutputEl) lastErrorCard = { entry: failureEntryEl, output: failureOutputEl, message: failure.message, absorbs: failure.source === "provider" };
      return;
    }
    failureEntryEl = appendTaskEntry(`Failure - ${failure.kind}`, {
      key: `failure-${event.taskId || "runtime"}-${failure.createdAt || Date.now()}`,
      status: "failed",
      kind: "failure",
      meta: failure.source || ""
    });
    failureKind = failureKey;
    failureAttempts = 1;
    if (lastProviderFailure && failure.source === "provider") lastProviderFailure.attempts = 1;
    failureOutputEl = appendTaskOutput(`${outPrefix()}${failure.message}`, {
      className: "error-output",
      status: "failed",
      kind: "failure"
    });
    // 뒤따르는 같은 문장의 error 카드를 거르는 근거 — 실제로 그려졌을 때만 (V-BUG-003).
    if (failureOutputEl) {
      lastFailureMessage = failure.message;
      // 제공자 오류만 친절한 안내 · 종료 코드 줄을 받는다 — 앞의 무관한 도구 실패 카드가 그것을 삼키면 종료 코드가 화면에서 사라진다 (독립 검토 B-M1).
      lastErrorCard = { entry: failureEntryEl, output: failureOutputEl, message: failure.message, absorbs: failure.source === "provider" };
    }
  }

  /** `el` 뒤의 형제가 모두 재시도 줄(재시도 카드 · 재시도 출력 · 제자리 갱신 대기 줄)인가 — 실패 구간이 이어지는지의 판정. */
  function onlyRetryNoiseAfter(el) {
    // 재시도 · 대기 줄의 제자리 갱신 키만 잡음으로 본다(최종 검토 LOW) — 다른 updateKey 줄(진행 상황 등)은 정상 진행이다.
    const live = new Set([...updateKeyEls.entries()].filter(([key]) => /^(stall|retry)/.test(String(key))).map(([, el]) => el));
    for (let next = el.nextElementSibling; next; next = next.nextElementSibling) {
      const retryCard = next._cardKind === "retry" || next.classList.contains("retry-output");
      if (!retryCard && !live.has(next)) return false;
    }
    return true;
  }

  /**
   * provider_error 로 끝났을 때의 안내 — 마지막 provider 실패가 429 · 5xx 면 그 원인과 시도 수를 말한다(VSCODE-R-004). 예전에는 언제나
   * "provider stream error … check the provider connection" 이라 rate limit 을 연결 문제로 안내했다. 원인을 모르면 종전 문장이다.
   * 순수 함수로 둔다(시험이 잘라 부를 수 있게).
   */
  function providerStopReason(failure, translate) {
    const attempts = failure && failure.attempts > 0 ? String(failure.attempts) : "?";
    if (failure && (failure.kind === "rate_limit" || failure.httpStatus === 429)) return translate("continue.providerRateLimited").replace("{attempts}", attempts);
    if (failure && typeof failure.httpStatus === "number" && failure.httpStatus >= 500) {
      return translate("continue.providerServerError").replace("{status}", String(failure.httpStatus)).replace("{attempts}", attempts);
    }
    // 한국어 화면에서도 영어로 남던 문장 (1.8.3 회귀 R183-01) — 번역 키로.
    return translate("continue.providerStreamError");
  }

  function renderTaskState(event) {
    if (!event || !event.itemType || !event.id) {
      return;
    }
    const title = `${event.itemType} ${event.action || "state"} - ${event.id}`;
    const status = event.status || "running";
    const meta = event.createdAt ? new Date(event.createdAt).toLocaleTimeString(uiLocale, { hour: "2-digit", minute: "2-digit", second: "2-digit" }) : "";
    appendTaskEntry(title, {
      key: `task-state-${event.itemType}-${event.id}-${event.action || "state"}-${event.createdAt || Date.now()}`,
      status,
      kind: "task-state",
      meta
    });
    appendTaskOutput(`${outPrefix()}${event.detail || status}`, {
      className: "task-state-output",
      kind: "task-state",
      status
    });
  }

  // 실행 중인 에이전트 카드 — 끝 상태가 오면 새 카드를 덧붙이지 않고 이 카드를 바꾼다.
  // 덧붙이기만 하던 때에는 "running" 카드가 남아 중지한 뒤에도 도는 것처럼 보였다.
  const openAgentCards = new Map(); // `agentId|stage` → [{ entry, output, agentId }]
  const AGENT_CARD_END = { done: "completed", completed: "completed", error: "failed", fallback: "failed", canceled: "canceled", cancelled: "canceled", stopped: "canceled" };

  function formatAgentStatusTitle(agentId, status) {
    const sKey = status === "completed" ? "done" : (status === "canceled" || status === "cancelled" ? "stopped" : (status === "failed" ? "error" : status));
    const sLabel = tt(`agent.status.${sKey}`, status);
    return tt("card.agentStatus", "Agent {0} - {1}").replace("{0}", String(agentId || "")).replace("{1}", sLabel);
  }

  function settleAgentCard(card, status, className, detail) {
    if (!card.entry.isConnected) return;
    card.entry.className = `task-entry ${className}`;
    card.entry.querySelector(".task-entry-title").textContent = formatAgentStatusTitle(card.agentId, status);
    if (card.output && card.output.isConnected) {
      card.output.className = `agent-status-output ${status}`;
      const sKey = status === "completed" ? "done" : (status === "canceled" || status === "cancelled" ? "stopped" : (status === "failed" ? "error" : status));
      card.output.textContent = `${outPrefix()}${detail || tt(`agent.status.${sKey}`, status)}`;
    }
  }

  // 중지 · 턴 종료: 끝 이벤트를 받지 못한 카드를 남기지 않는다.
  function closeOpenAgentCards() {
    for (const cards of openAgentCards.values()) {
      for (const card of cards) settleAgentCard(card, "stopped", "canceled");
    }
    openAgentCards.clear();
  }

  function renderAgentStatus(event) {
    if (!event || !event.agentId) {
      return;
    }
    // 사용자가 멈춘 실행도 `status: "error"` 로 온다 — 취소는 a2aState 로 가린다.
    const status = event.a2aState === "TASK_STATE_CANCELED" ? "stopped" : event.status || "idle";
    const cardKey = `${event.agentId}|${event.stage || ""}`;
    const endClass = AGENT_CARD_END[status];
    const waiting = openAgentCards.get(cardKey);
    if (endClass && waiting && waiting.length) {
      settleAgentCard(waiting.shift(), status, endClass, event.detail);
      return;
    }
    const entry = appendTaskEntry(formatAgentStatusTitle(event.agentId, status), {
      key: `agent-status-${event.agentId}-${event.createdAt || Date.now()}`,
      status: endClass || "running",
      kind: "agent-status",
      meta: event.createdAt ? new Date(event.createdAt).toLocaleTimeString(uiLocale, { hour: "2-digit", minute: "2-digit", second: "2-digit" }) : ""
    });
    const sKey = status === "completed" ? "done" : (status === "canceled" || status === "cancelled" ? "stopped" : (status === "failed" ? "error" : status));
    const output = appendTaskOutput(`${outPrefix()}${event.detail || tt(`agent.status.${sKey}`, status)}`, {
      className: "agent-status-output",
      kind: "agent-status",
      status
    });
    if (entry && !endClass) {
      if (!openAgentCards.has(cardKey)) openAgentCards.set(cardKey, []);
      openAgentCards.get(cardKey).push({ entry, output, agentId: event.agentId });
    }
  }

  // Plan 53 §6 / Plan 59: workflow card — stage pipeline, error inline, cancel/resume actions.
  const workflowCancelShown = new Map();
  // Plan 122 RC-02: workflowId → the one stable workflow card element. Keyed by id alone so
  // status/stage/evidence changes update the same card in place instead of appending a new one per
  // snapshot (which left stale cards stuck in the running state).
  const workflowEls = new Map();
  // Plan 83 (W-1): one in-place progress line per active workflow, plus a ticker that keeps the
  // "last activity Ns ago" text moving even when no new events arrive — a visible stall indicator.
  const workflowDetailShown = new Map();
  function renderWorkflowDetailText(el) {
    const detail = el.getAttribute("data-detail") || "";
    const heartbeatAt = el.getAttribute("data-heartbeat-at");
    let ago = "";
    if (heartbeatAt) {
      const seconds = Math.max(0, Math.round((Date.now() - Date.parse(heartbeatAt)) / 1000));
      ago = detail ? ` — last activity ${seconds}s ago` : `last activity ${seconds}s ago`;
    }
    el.textContent = `⏱ ${detail}${ago}`;
  }
  setInterval(() => {
    for (const el of workflowDetailShown.values()) {
      if (el && el.parentNode && el.getAttribute("data-heartbeat-at")) renderWorkflowDetailText(el);
    }
  }, 5000);
  const STAGE_ICONS = { completed: "✓", running: "▶", pending: "○", failed: "✗", skipped: "—" };
  function renderStagePipeline(stages) {
    if (!Array.isArray(stages) || stages.length === 0) return "";
    return stages
      .map((s) => {
        const icon = STAGE_ICONS[s.status] ?? "○";
        const rawName = String(s.name || "");
        const name = ConnectFormatter.escapeHtml(rawName);
        const label = ConnectFormatter.escapeHtml(rawName.slice(0, 12));
        const cls = s.status === "running" ? " stage-running" : s.status === "paused" ? " stage-paused" : s.status === "failed" ? " stage-failed" : s.status === "completed" ? " stage-done" : "";
        return `<span class="stage-chip${cls}" title="${name}">${icon} ${label}</span>`;
      })
      .join(" ");
  }
  function renderWorkflowStatus(workflows) {
    if (!Array.isArray(workflows)) {
      return;
    }
    for (const wf of workflows) {
      if (!wf || !wf.id) {
        continue;
      }
      const stages = Array.isArray(wf.stages) ? wf.stages : [];
      const pipelineHtml = renderStagePipeline(stages);
      const metaParts = [`stage ${wf.stage}`, `evidence ${wf.evidenceCount}`];
      // Plan 107 (F-2b): ultragoal is artifact-only by design (Plan 53 §4.6) — it never runs a loop, so
      // "active" here just means "not yet cleared", not a stalled/stuck pipeline. Label it distinctly
      // so it is not mistaken for the same "active" the audit's other autonomous workflows show.
      const titleLabel = wf.kind === "ultragoal" ? `/${wf.kind} - ${wf.status} (artifact-only — no loop)` : `/${wf.kind} - ${wf.status}`;
      // 취소된 워크플로를 running 으로 그리면 끝난 것이 진행 중으로 보이고 상한도 지우지 못한다 (검토 L-4).
      const status = wf.status === "failed" ? "failed"
        : wf.status === "completed" ? "completed"
        : wf.status === "paused" ? "paused"
        : wf.status === "cancelled" || wf.status === "canceled" ? "canceled"
        : "running";
      const metaText = metaParts.join(" | ");
      // Plan 122 RC-02: one stable card per workflow. Update the existing card in place on later
      // snapshots (status/stage/evidence transitions) instead of appending a new task entry each time.
      let entryEl = workflowEls.get(wf.id);
      if (entryEl && entryEl.parentNode) {
        entryEl.className = `task-entry ${status}`;
        entryEl.querySelector(".task-entry-title").textContent = titleLabel;
        let metaEl = entryEl.querySelector(".task-entry-meta");
        if (!metaEl) {
          metaEl = document.createElement("span");
          metaEl.className = "task-entry-meta";
          entryEl.appendChild(metaEl);
        }
        metaEl.textContent = metaText;
        let pipeEl = entryEl.querySelector(".stage-pipeline");
        if (pipelineHtml) {
          if (!pipeEl) {
            pipeEl = document.createElement("div");
            pipeEl.className = "stage-pipeline";
            entryEl.appendChild(pipeEl);
          }
          pipeEl.innerHTML = pipelineHtml;
        } else if (pipeEl && pipeEl.parentNode) {
          pipeEl.parentNode.removeChild(pipeEl);
        }
      } else {
        entryEl = appendTaskEntry(titleLabel, {
          key: `workflow-${wf.id}`,
          status,
          kind: "workflow",
          meta: metaText,
        });
        if (entryEl) {
          workflowEls.set(wf.id, entryEl);
          entryEl._liveCard = true; // 제자리 갱신 카드 — 끝나기 전에는 상한이 지우지 않는다
          // 상한이 지운 옛 카드의 버튼 표시(값이 null 인 키)를 놓는다 — 새 카드에 취소 · 재개 버튼이 다시 붙게 (검토 M-2).
          for (const actionKey of [wf.id, `resume-${wf.id}`]) {
            if (workflowCancelShown.get(actionKey) === null) workflowCancelShown.delete(actionKey);
          }
          if (pipelineHtml) {
            const pipeEl = document.createElement("div");
            pipeEl.className = "stage-pipeline";
            pipeEl.innerHTML = pipelineHtml;
            entryEl.appendChild(pipeEl);
          }
        }
      }
      // Plan 83 (W-1): live progress line — updated IN PLACE (not one entry per heartbeat) so long
      // execution stages show current phase/wait state and how long ago the pipeline last moved.
      if (wf.status === "active" && (wf.detail || wf.heartbeatAt)) {
        let detailEl = workflowDetailShown.get(wf.id);
        if (!detailEl || !detailEl.parentNode) {
          ensureOutputSequence();
          detailEl = document.createElement("div");
          detailEl.className = "task-output workflow-detail";
          workflowDetailShown.set(wf.id, detailEl);
          outputSequenceEl.appendChild(detailEl);
        }
        if (wf.heartbeatAt) detailEl.setAttribute("data-heartbeat-at", wf.heartbeatAt);
        detailEl.setAttribute("data-detail", wf.detail || "");
        renderWorkflowDetailText(detailEl);
      }
      if (wf.status !== "active" && workflowDetailShown.has(wf.id)) {
        const detailEl = workflowDetailShown.get(wf.id);
        if (detailEl && detailEl.parentNode) {
          detailEl.parentNode.removeChild(detailEl);
        }
        workflowDetailShown.delete(wf.id);
      }
      // Error inline display for failed workflows
      if (wf.status === "failed" && wf.errorMessage) {
        const errKey = `workflow-err-${wf.id}`;
        ensureOutputSequence();
        if (!outputSequenceEl.querySelector(`[data-err-key="${errKey}"]`)) {
          const errEl = document.createElement("div");
          errEl.className = "task-output workflow-error";
          errEl.setAttribute("data-err-key", errKey);
          errEl.textContent = `⚠ ${wf.errorMessage}`;
          outputSequenceEl.appendChild(errEl);
        }
      }
      // Cancel button for active workflows (not ultragoal — artifact-only, nothing running to cancel)
      if (wf.status === "active" && wf.kind !== "ultragoal" && !workflowCancelShown.has(wf.id)) {
        ensureOutputSequence();
        const action = document.createElement("div");
        action.className = "continue-output task-output";
        action.innerHTML = `
          <div class="continue-text"></div>
          <button type="button" class="continue-button">${tt("workflow.cancel", "Cancel workflow")}</button>
        `;
        action.querySelector(".continue-text").textContent = `${outPrefix()}${ttFill("workflow.active", "{kind} workflow is active.", { kind: wf.kind })}`;
        action.querySelector(".continue-button").addEventListener("click", () => {
          ConnectMessaging.post("prompt", { value: "/cancel", model: modelSelect.value });
          action.querySelector(".continue-button").disabled = true;
          action.querySelector(".continue-button").textContent = tt("workflow.cancelling", "Cancelling…");
        });
        workflowCancelShown.set(wf.id, action);
        outputSequenceEl.appendChild(action);
        scrollToBottom();
      }
      if (wf.status !== "active" && workflowCancelShown.has(wf.id)) {
        const action = workflowCancelShown.get(wf.id);
        if (action && action.parentNode) {
          action.parentNode.removeChild(action);
        }
        workflowCancelShown.delete(wf.id);
      }
      // Resume button for failed or cancelled workflows
      if ((wf.status === "failed" || wf.status === "cancelled") && !workflowCancelShown.has(`resume-${wf.id}`)) {
        ensureOutputSequence();
        const resumeEl = document.createElement("div");
        resumeEl.className = "continue-output task-output";
        resumeEl.innerHTML = `
          <div class="continue-text"></div>
          <button type="button" class="continue-button resume-button">${tt("workflow.resume", "Resume workflow")}</button>
        `;
        resumeEl.querySelector(".continue-text").textContent = `${outPrefix()}${ttFill(`workflow.${wf.status}`, "{kind} workflow {status}.", { kind: wf.kind, status: wf.status })}`;
        resumeEl.querySelector(".resume-button").addEventListener("click", () => {
          ConnectMessaging.post("prompt", { value: `/workflow resume ${wf.id}`, model: modelSelect.value });
          resumeEl.querySelector(".resume-button").disabled = true;
          resumeEl.querySelector(".resume-button").textContent = tt("workflow.resuming", "Resuming…");
        });
        workflowCancelShown.set(`resume-${wf.id}`, resumeEl);
        outputSequenceEl.appendChild(resumeEl);
        scrollToBottom();
      }
    }
  }

  // goal · plan 카드의 토큰 표시. 예산 0(또는 없음) = 무제한 (2026-10-23) — 예전에는 "~5k/0k tok" 로 그려 다 쓴 것처럼 보였다.
  function tokenMetaOf(event) {
    if (typeof event.tokenEstimateUsed !== "number") {
      return "";
    }
    const budget = event.tokenBudget > 0 ? `${Math.round(event.tokenBudget / 1000)}k` : "∞";
    return ` | ~${Math.round(event.tokenEstimateUsed / 1000)}k/${budget} tok`;
  }

  function renderGoalEvent(event) {
    if (!event || !event.goalId) {
      return;
    }
    const status = event.status || "running";
    const entryStatus = status === "failed" || status === "blocked" || status === "verifier-failed" ? "failed"
      : status === "completed" ? "completed"
      : status === "paused" ? "paused"
      : "running";
    const iterMeta = `iter ${event.iteration || 0}/${event.maxIterations || 0}`;
    const autoContinueMeta = typeof event.autoContinues === "number" ? ` | cont ${event.autoContinues}/${event.maxAutoContinues || 0}` : "";
    const tokenMeta = tokenMetaOf(event);
    appendTaskEntry(`/goal - ${status}`, {
      key: `goal-${event.goalId}-${status}-${event.createdAt || Date.now()}`,
      status: entryStatus,
      kind: "goal",
      meta: `${iterMeta}${autoContinueMeta}${tokenMeta}`
    });
    appendTaskOutput(`${outPrefix()}${event.detail || event.objective || status}`, {
      className: `goal-output goal-output-${entryStatus}`,
      kind: "goal",
      status
    });
  }

  function renderPlanEvent(event) {
    if (!event || !event.planId) {
      return;
    }
    const status = event.status || "running";
    const entryStatus = status === "failed" ? "failed"
      : status === "completed" ? "completed"
      : status === "paused" || status === "canceled" ? "paused"
      : "running";
    // Plan 119 (F-09): `|| 0` treated a genuinely MISSING phaseCount the same as a legitimate 0, so
    // Math.max(0, 1) fabricated "1/1" for a plan event that carried no phase metadata at all. Only
    // render real numbers; show "?/?" when they are truly absent instead of inventing a count.
    const hasPhaseCount = typeof event.phaseCount === "number" && event.phaseCount > 0;
    const hasPhaseIndex = typeof event.currentPhaseIndex === "number";
    const phaseMeta = hasPhaseCount
      ? `phase ${Math.min((hasPhaseIndex ? event.currentPhaseIndex : 0) + 1, event.phaseCount)}/${event.phaseCount}`
      : "phase ?/?";
    const tokenMeta = tokenMetaOf(event);
    // Plan 124 (R-10): the same terminal state (paused/completed/failed) is emitted more than once for a
    // single step — the mid-loop inner event, the handler's returned event, and the hard-bound demotion
    // all carry it. Key those on the plan's stable `updateRevision` (one per step()) so they collapse to
    // ONE card+body instead of stacking duplicate "paused" updates. Running/progress lines keep the
    // volatile key so each narration line still appends. phaseIndex is dropped from the terminal key
    // because the inner emission (exact phase) and outer emission (currentPhaseId, which lags) can differ.
    const isTerminalState = entryStatus === "paused" || entryStatus === "completed" || entryStatus === "failed";
    const dedupByRevision = isTerminalState && typeof event.updateRevision === "number";
    const key = dedupByRevision
      ? `plan-${event.planId}-${entryStatus}-${event.updateRevision}`
      : `plan-${event.planId}-${status}-${event.phaseIndex ?? "x"}-${event.createdAt || Date.now()}`;
    // Skip the WHOLE update (card + output body below) when this revision's terminal state already
    // rendered — appendTaskEntry alone would still let the output line through on a dedup hit.
    if (dedupByRevision && taskKeys.has(key)) {
      return;
    }
    appendTaskEntry(`/plan-execute - ${status}`, {
      key,
      status: entryStatus,
      kind: "plan",
      meta: `${phaseMeta}${tokenMeta}`
    });
    // The `Output:` summary is appended LAST (as a child element) instead of being the card's own
    // textContent, so the phase list / decision gate / graph trace read top-down and the summary
    // closes the card. Only this renderer changes; appendTaskOutput() stays shared and untouched.
    const summaryText = `${outPrefix()}${event.detail || event.objective || status}`;
    const output = appendTaskOutput("", {
      className: `plan-output plan-output-${entryStatus}`,
      kind: "plan",
      status: entryStatus,
      allowEmpty: true
    });
    if (output && Array.isArray(event.phases) && event.phases.length) {
      const list = document.createElement("ol");
      list.className = "plan-phase-list";
      for (const phase of event.phases) {
        const item = document.createElement("li");
        item.className = `phase ${phase.status || "pending"}`;
        const kind = phase.kind ? `/${phase.kind}` : "";
        item.textContent = `${phase.index + 1}. [${phase.status || "pending"}${kind}] ${phase.title || "Phase"}`;
        list.appendChild(item);
      }
      output.appendChild(list);
    }
    /*
     * 104회차: `event.graph.pendingDecision` 을 그리던 분기를 지웠다. 이 필드를 채우는
     * producer 가 `src/` 어디에도 없다 — `buildPlanRuntimeEvent` 는 graph 에
     * `{previousNode, currentNode}` 만 넣는다. 즉 이 분기는 한 번도 발화한 적이 없고,
     * "결정 게이트는 화면에 나온다"는 인상만 남겼다. 결정은 실제로는 questionHandler
     * (승인/질문 카드)로 오므로 여기서 그릴 것이 아니다. 다시 필요해지면 producer 를
     * 먼저 만들고 그때 렌더러를 되살린다.
     */
    if (output && event.graph && event.graph.currentNode) {
      const trace = document.createElement("div");
      trace.className = "plan-graph-trace";
      trace.textContent = `Graph: ${event.graph.previousNode || "start"} -> ${event.graph.currentNode}`;
      output.appendChild(trace);
    }
    if (output) {
      const summary = document.createElement("div");
      summary.className = "plan-output-summary";
      summary.textContent = summaryText;
      output.appendChild(summary);
    }
    if (output && isTerminalState && entryStatus !== "completed") {
      appendPlanRecoveryActions(output, event);
      // 이 plan 의 가장 최근 멈춤 — 버튼을 누르기 전에는 상한이 지우지 않는다 (검토 L-3).
      output._planId = event.planId;
      planRecoveryEls.set(event.planId, output);
    }
  }

  /*
   * 멈춘/실패한 plan 을 화면에서 되살린다 (104회차).
   *
   * 회복 방법은 원래도 있었다 — `/plan-execute resume` 은 상한으로 failed 가 된 plan 까지
   * 되살린다(실측). 없던 것은 **그 방법에 닿는 손잡이**다. 사용자는 카드가 멈춘 것을 보고
   * 무엇을 쳐야 하는지 몰랐고, 안내 문구는 영어 한 줄로 요약 안에 섞여 있었다.
   *
   * 같은 파일의 `/workflow` 가 이미 옳은 모양을 하고 있다 — 실패한 workflow 에
   * "Resume workflow" 버튼을 붙이고 `/workflow resume <id>` 를 보낸다. 한쪽만 고쳐 둔
   * 상태였다(AGENTS §9). 같은 패턴을 plan 에도 쓴다.
   *
   * 어떤 버튼을 낼지는 **phase 의 승인 대기 여부**로 갈린다. 둘 다 phase.status 는
   * "paused" 라서 상태만으로는 구분되지 않으므로 이벤트가 `pendingReviewApproval` 을
   * 함께 싣는다(PlanStore.buildPlanRuntimeEvent).
   *   승인 대기 → [승인] / [다시 시도]   (blind resume 은 엔진이 거부한다)
   *   그 외     → [이어서 실행]
   */
  function appendPlanRecoveryActions(output, event) {
    /*
     * 엔진이 받는 명령을 그대로 손잡이로 (2026-10-22 QA 후속, V-BUG-015). 엔진이 `event.recovery`(PendingGate.planRecoveryOf —
     * 데스크톱 · CLI status 와 같은 표)를 실어 보내면 그것만 그린다. 진척 없이 반복 상한에 닿은 단계도 [이 단계 이어서] 를 받고,
     * 변경 뒤 멈춘 단계는 [승인] / [다시 시도] 를 받는다. 값이 없으면(옛 기록) 아래의 예전 판정을 쓴다.
     */
    const recovery = event.recovery;
    // 단계 id 는 그대로 입력이 된다 — 데스크톱(`planPhaseCommandsOf`)과 같은 모양 검사를 거친다 (review19 L-10).
    if (recovery && typeof recovery.phaseId === "string" && /^\S{1,64}$/.test(recovery.phaseId) && Array.isArray(recovery.actions) && recovery.actions.length) {
      const byAction = {
        resume: { label: t("plan.resumePhase"), busy: t("plan.resumingPhase"), command: `/plan-execute resume ${recovery.phaseId}` },
        approve: { label: t("plan.approve"), busy: t("plan.approving"), command: `/plan-execute approve ${recovery.phaseId}` },
        // 이미 파일을 바꾼 단계는 다시 하기 전에 묻는다 — 버튼이 그 사실을 말한다 (review19 L-1).
        "retry-phase": { label: t(recovery.retryNeedsConfirmation ? "plan.retryPhaseConfirm" : "plan.retryPhase"), busy: t("plan.retrying"), command: `/plan-execute retry-phase ${recovery.phaseId}` },
      };
      const mapped = recovery.actions.map((action) => byAction[action]).filter(Boolean);
      if (mapped.length) {
        appendActionButtons(output, mapped);
        return;
      }
    }
    const phases = Array.isArray(event.phases) ? event.phases : [];
    const review = phases.find((phase) => phase && phase.pendingReviewApproval && phase.id);
    /*
     * 반복 예산(연장까지)을 다 쓰고 멈춘 단계는 **그 단계를** 새 예산으로 잇는다 (종합 QA 2026-10-17, 단계마다 멈춤).
     * 엔진이 이 멈춤은 검토 게이트로 보내지 않으므로 `/plan-execute resume <id>` 한 번이면 이어 간다.
     */
    const exhausted = review ? undefined : phases.find((phase) => phase && phase.budgetExhausted && phase.id);
    const actions = review
      ? [
          { label: t("plan.approve"), busy: t("plan.approving"), command: `/plan-execute approve ${review.id}` },
          { label: t("plan.retryPhase"), busy: t("plan.retrying"), command: `/plan-execute retry-phase ${review.id}` },
        ]
      : exhausted
        ? [
            { label: t("plan.resumePhase"), busy: t("plan.resumingPhase"), command: `/plan-execute resume ${exhausted.id}` },
            // 지금 상태 그대로 받아들이는 길 — 엔진이 이 멈춤의 approve 를 받는다 (종합 QA 2026-10-17, 검토 M-4).
            { label: t("plan.approve"), busy: t("plan.approving"), command: `/plan-execute approve ${exhausted.id}` },
          ]
        : [{ label: t("plan.resume"), busy: t("plan.resuming"), command: "/plan-execute resume" }];
    appendActionButtons(output, actions);
  }

  /*
   * 손잡이 한 줄을 그린다 (QA v58 에서 `appendPlanRecoveryActions` 에서 추출).
   *
   * plan 카드가 쓰던 것을 그대로 떼어냈다 — DOM 구조·클래스 이름·한 번만 누르게 하는 잠금이
   * 모두 같다. 슬래시 결과(`slashResult`)도 같은 손잡이를 쓰기 위해서다: 거부 문구가
   * "`/cancel` 을 쓰라" 고 알려줘도 사용자가 손으로 다시 쳐야 했고, 실측에서 `/cancle` 로
   * 한 글자 틀려 또 한 왕복을 잃었다.
   *
   * `action.label` 은 이미 번역된 글자다. 호스트에서 오는 것은 **키**이므로 부르는 쪽이
   * `t()` 로 풀어서 넘긴다.
   */
  function appendActionButtons(output, actions) {
    if (!output || !Array.isArray(actions) || actions.length === 0) return;
    const row = document.createElement("div");
    row.className = "plan-recovery-actions";
    for (const action of actions) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "continue-button plan-recovery-button";
      button.textContent = action.label;
      button.title = action.command;
      button.addEventListener("click", () => {
        ConnectMessaging.post("prompt", { value: action.command, model: modelSelect.value });
        // 한 번만 누르게 한다 — 같은 카드에서 두 번 보내면 엔진이 같은 phase 를 두 번 돌린다.
        for (const sibling of row.querySelectorAll("button")) sibling.disabled = true;
        button.textContent = action.busy;
      });
      row.appendChild(button);
    }
    output.appendChild(row);
  }

  function renderMultiEditEvent(event) {
    if (!event || !event.multiEditId) return;
    const status = event.status || "running";
    const entryStatus = status === "failed" ? "failed"
      : status === "completed" ? "completed"
      : status === "paused" ? "paused"
      : "running";
    const tasks = Array.isArray(event.tasks) ? event.tasks : [];
    const taskMeta = `${tasks.length} task(s)`;
    const existing = multiEditEls.get(event.multiEditId);
    if (existing) {
      existing.entry.className = `task-entry ${entryStatus}`;
      existing.output.className = `multi-edit-output multi-edit-output-${entryStatus}`;
      existing.output.textContent = `${outPrefix()}${event.detail || event.objective || status}`;
      buildMultiEditTable(existing.output, tasks);
      scrollToBottom();
      return;
    }
    const entry = appendTaskEntry(`/multi-edit - ${status}`, {
      key: `medit-${event.multiEditId}`,
      status: entryStatus,
      kind: "multi-edit",
      meta: taskMeta
    });
    const output = appendTaskOutput(`${outPrefix()}${event.detail || event.objective || status}`, {
      className: `multi-edit-output multi-edit-output-${entryStatus}`,
      kind: "multi-edit",
      status: entryStatus
    });
    if (output) {
      buildMultiEditTable(output, tasks);
    }
    if (entry && output) {
      multiEditEls.set(event.multiEditId, { entry, output });
      entry._liveCard = true;
    }
  }

  function buildMultiEditTable(container, tasks) {
    const old = container.querySelector(".multi-edit-task-table");
    if (old) old.remove();
    if (!tasks.length) return;
    const table = document.createElement("div");
    table.className = "multi-edit-task-table";
    for (const t of tasks) {
      const row = document.createElement("div");
      row.className = `multi-edit-task-row multi-edit-task-${t.status || "pending"}`;
      const scope = Array.isArray(t.writeScope) ? t.writeScope.join(", ") : "";
      row.textContent = `[${t.status || "pending"}] ${t.title || "task"} (${t.category || "?"}) scope: ${scope}`;
      table.appendChild(row);
    }
    container.appendChild(table);
  }

  function renderLaneEvent(event) {
    if (!event || !event.dedupKey) {
      return;
    }
    const existing = laneEventEls.get(event.dedupKey);
    const content = `${outPrefix()}${event.detail || event.status || ""}`;
    if (existing) {
      existing.entry.className = `task-entry ${event.status || "running"}`;
      existing.output.className = `lane-event-output ${event.status || ""}`.trim();
      existing.output.textContent = content;
      scrollToBottom();
      return;
    }
    const entry = appendTaskEntry(event.title || `${event.kind || "lane"} ${event.status || ""}`, {
      key: `lane-${event.dedupKey}`,
      status: event.status || "running",
      kind: "lane",
      meta: event.lane || ""
    });
    const output = appendTaskOutput(content, {
      className: "lane-event-output",
      kind: "lane",
      status: event.status || "running"
    });
    if (entry && output) {
      laneEventEls.set(event.dedupKey, { entry, output });
      entry._liveCard = true;
    }
  }

  function renderUserMessage(event) {
    if (!event || !event.message) {
      return;
    }
    const lvl = event.level || "info";
    appendTaskEntry(event.title || tt("card.userMessage", "User message"), {
      key: `user-message-${event.createdAt || Date.now()}`,
      status: lvl === "error" ? "failed" : "completed",
      kind: "user-message",
      meta: tt(`level.${lvl}`, lvl)
    });
    appendTaskOutput(`${outPrefix()}${event.message}`, {
      className: "user-message-output",
      kind: "user-message",
      level: event.level || "info",
      status: event.level || "info"
    });
  }

  function renderUserQuestion(event) {
    if (!event || !event.requestId) {
      return;
    }
    const existing = questionEls.get(event.requestId);
    if (event.status === "answered" || event.status === "canceled") {
      if (existing) {
        // 엔진의 `user-answer`(answered:true)는 답 글을 싣지 않는다 — 카드가 기억한 답을 쓴다 (4차 QA Q4-16: 답했는데 "Canceled" 로 읽혔다).
        if (event.status === "canceled" && isQuestionSettled(existing)) return;
        if (event.status === "answered") {
          const answer = event.answer || existing.answer;
          setQuestionState(existing, "completed", `${outPrefix()}${answer ? `${tt("question.answered", "Answered")}: ${answer}` : tt("question.answeredNoText", "Answered.")}`);
        } else {
          setQuestionState(existing, "canceled", `${outPrefix()}${tt("question.canceled", "Question canceled — no answer was given.")}`);
        }
      }
      return;
    }
    if (existing) {
      return;
    }
    const entry = appendTaskEntry(tt("card.questionForUser", "Question for user"), {
      key: `question-${event.requestId}`,
      status: "paused",
      kind: "question",
      meta: tt("task.metaPaused", "paused")
    });
    const card = document.createElement("div");
    card.className = "question-output task-output paused";
    // Plan 112 (F-2): options render as buttons; a free-form question (no options) gets a real text
    // input instead of the old fabricated ["OK"] button that could not carry an actual answer.
    const options = Array.isArray(event.options) && event.options.length ? event.options : null;
    card.innerHTML = `
      <div class="question-status">${ConnectFormatter.escapeHtml(outPrefix())}${ConnectFormatter.escapeHtml(tt("question.paused", "Task paused. Answer to continue."))}</div>
      <div class="question-text"></div>
      <div class="question-actions"></div>
      <div class="question-input-row" hidden>
        <textarea class="question-input" rows="2" placeholder="${ConnectFormatter.escapeHtml(tt("question.typePlaceholder", "Type your answer..."))}"></textarea>
        <button type="button" class="question-button question-send">${ConnectFormatter.escapeHtml(tt("question.send", "Send"))}</button>
      </div>
      <div class="question-countdown" hidden></div>
    `;
    card.querySelector(".question-text").textContent = event.question;
    const actions = card.querySelector(".question-actions");
    const inputRow = card.querySelector(".question-input-row");
    const input = card.querySelector(".question-input");
    const sendButton = card.querySelector(".question-send");
    const countdownEl = card.querySelector(".question-countdown");
    const record = {
      requestId: event.requestId,
      entry,
      card,
      status: card.querySelector(".question-status"),
      buttons: [],
      countdownTimer: undefined
    };
    if (options) {
      options.forEach((option) => {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "question-button";
        button.textContent = option;
        button.addEventListener("click", () => chooseQuestion(record, option));
        record.buttons.push(button);
        actions.appendChild(button);
      });
      // Plan 112 (F-1): options stay primary, but a custom typed answer is always available.
      const customToggle = document.createElement("button");
      customToggle.type = "button";
      customToggle.className = "question-button question-custom-toggle";
      customToggle.textContent = tt("question.custom", "Custom answer…");
      customToggle.addEventListener("click", () => {
        inputRow.hidden = false;
        customToggle.hidden = true;
        input.focus();
      });
      record.buttons.push(customToggle);
      actions.appendChild(customToggle);
    } else {
      inputRow.hidden = false;
    }
    const sendTyped = () => {
      const value = input.value.trim();
      if (!value) {
        return;
      }
      chooseQuestion(record, value);
    };
    sendButton.addEventListener("click", sendTyped);
    input.addEventListener("keydown", (keyEvent) => {
      if (keyEvent.key === "Enter" && !keyEvent.shiftKey) {
        keyEvent.preventDefault();
        sendTyped();
      }
    });
    record.buttons.push(sendButton);
    // Plan 112 (F-4): visible countdown so an unanswered question reads as a bounded wait, not a hang.
    if (typeof event.timeoutMs === "number" && event.timeoutMs > 0) {
      countdownEl.hidden = false;
      const deadline = Date.now() + event.timeoutMs;
      const autoNote = event.defaultAnswer
        ? tt("question.autoDefault", 'continues with "{0}"').replace("{0}", event.defaultAnswer)
        : tt("question.autoContinue", "the task continues automatically");
      const tick = () => {
        const remain = Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
        countdownEl.textContent = tt("question.countdown", "No answer in {0}s → {1}.").replace("{0}", String(remain)).replace("{1}", autoNote);
        if (remain <= 0 && record.countdownTimer) {
          clearInterval(record.countdownTimer);
          record.countdownTimer = undefined;
        }
      };
      tick();
      record.countdownTimer = setInterval(tick, 1000);
    }
    outputSequenceEl.appendChild(card);
    questionEls.set(event.requestId, record);
    scrollToBottom();
  }

  /** 이미 답했거나 답을 보내 기다리는 카드인가 — 늦게 온 취소 · 중복 답이 상태를 덮지 않게 한다. */
  function isQuestionSettled(record) {
    return record.card.classList.contains("completed") || record.card.classList.contains("pending");
  }

  function chooseQuestion(record, answer) {
    record.answer = answer;
    setQuestionState(record, "pending", `${outPrefix()}${tt("question.sending", "Answer sent. Waiting for the paused task to resume.")}`);
    ConnectMessaging.post("userQuestionDecision", { requestId: record.requestId, answer });
  }

  function setQuestionState(record, status, message) {
    if (!record) {
      return;
    }
    record.buttons.forEach((button) => {
      button.disabled = true;
    });
    // Plan 112: stop the countdown and freeze the free-text input once the question is settled.
    if (record.countdownTimer) {
      clearInterval(record.countdownTimer);
      record.countdownTimer = undefined;
    }
    const questionInput = record.card.querySelector(".question-input");
    if (questionInput) {
      questionInput.disabled = true;
    }
    // BUG-008: 답한 뒤에는 쓸 수 없는 입력칸 · "보내기" 단추를 남기지 않는다 (선택지 단추는 고른 것을 보여 주므로 둔다).
    const settledInputRow = record.card.querySelector(".question-input-row");
    if (settledInputRow) {
      settledInputRow.hidden = true;
    }
    const questionCountdown = record.card.querySelector(".question-countdown");
    if (questionCountdown) {
      questionCountdown.hidden = true;
      // 감추기만 하면 끝난 질문의 "0초 안에 답이 없으면 …" 이 카드 글(복사 · 읽기)에 남는다 (1.8.3 회귀 R183-06).
      questionCountdown.textContent = "";
    }
    record.card.classList.remove("paused", "pending", "completed", "failed", "canceled");
    record.card.classList.add(status);
    if (record.entry) {
      record.entry.classList.remove("paused", "running", "completed", "failed", "canceled");
      record.entry.classList.add(status === "pending" ? "running" : status);
    }
    // 제목 줄의 "paused" 도 같이 바꾼다 — 답한 카드가 계속 멈춘 것으로 읽혔다 (4차 QA Q4-16).
    const meta = record.entry && record.entry.querySelector(".task-entry-meta");
    if (meta) {
      meta.textContent = status === "completed" ? tt("question.metaAnswered", "answered") : status === "canceled" ? tt("question.metaCanceled", "canceled") : status === "pending" ? "" : meta.textContent;
    }
    record.status.textContent = message;
  }

  function renderToolStart(toolUse) {
    const kind = toolUse.name === "bash" ? "bash" : "tool-call";
    toolUsesById.set(toolUse.id, toolUse);
    const startEntry = appendTaskEntry(tt("card.toolRun", "Tool run - {0}").replace("{0}", () => toolUse.name), { key: `tool-start-${toolUse.id}`, status: "running", kind });
    if (startEntry) toolTaskEls.set(toolUse.id, startEntry);
    if (startEntry) startEntry._toolId = toolUse.id; // 끝나기 전에는 상한이 지우지 않는다 (cardProtection)
    const inputText = formatToolInput(toolUse);
    toolOutputEls.set(toolUse.id, appendTaskOutput(inputText, { className: `tool-output ${isShellTool(toolUse.name) ? "command-output" : ""}`, kind, pre: true, allowEmpty: true }));
  }

  function renderToolEnd(toolUse, result) {
    toolUse = toolUsesById.get(toolUse.id) || toolUse;
    const kind = toolUse.name === "bash" ? "bash" : "tool-call";
    // 엔진이 안내로 표시한 결과(큰 파일을 나눠 읽도록 돌려보냄)는 실패 색으로 그리지 않는다.
    const status = result.ok ? "completed" : result.guided === true ? "paused" : "failed";
    // Plan 122 RC-01: transition the start task entry out of `running` and drop the ref (idempotent —
    // a re-received toolEnd finds nothing left to flip).
    const startEntry = toolTaskEls.get(toolUse.id);
    if (startEntry) {
      startEntry.className = `task-entry ${status}`;
      toolTaskEls.delete(toolUse.id);
    }
    const existing = toolOutputEls.get(toolUse.id);
    const text = formatToolResult(toolUse, result);
    const stored = storedArtifactOf(result);
    if (existing) {
      existing.className = `tool-output ${isShellTool(toolUse.name) ? "command-output " : ""}${status}`.trim();
      setToolOutputText(existing, text);
      syncArtifactCopyButton(existing, stored);
      toolOutputEls.set(toolUse.id, renderContextStoreOutput(existing, toolUse, result));
      scrollToBottom();
      return;
    }
    appendTaskEntry(tt("card.toolResult", "Tool result - {0}").replace("{0}", () => toolUse.name), { key: `tool-end-${toolUse.id}`, status, kind });
    const output = appendTaskOutput(text, { className: `tool-output ${isShellTool(toolUse.name) ? "command-output" : ""}`, status, kind, pre: true, allowEmpty: true });
    if (output) syncArtifactCopyButton(output, stored);
    if (output) toolOutputEls.set(toolUse.id, renderContextStoreOutput(output, toolUse, result));
  }

  /** Dedicated bounded source cards; all stored text is data and is assigned with textContent. */
  function renderContextStoreOutput(el, toolUse, result) {
    if (toolUse.name !== "context_search" && toolUse.name !== "context_restore") return el;
    const value = result && result.data && typeof result.data === "object" ? result.data : undefined;
    if (!value || typeof value.ok !== "boolean") return el;
    const container = document.createElement("div");
    container.className = `${el.className} tool-context-result`;
    if (el._moreButton) el._moreButton.remove();
    if (el._artifactButton) el._artifactButton.remove();
    el.replaceWith(container);
    const title = document.createElement("p");
    title.className = "tool-context-title";
    container.appendChild(title);
    const short = (value, max) => typeof value === "string" ? value.slice(0, max) : "";
    const disclosure = (label, text) => {
      const details = document.createElement("details");
      const summary = document.createElement("summary");
      summary.textContent = label;
      const body = document.createElement("pre");
      details.append(summary, body);
      // Large restored bodies do not enter the DOM until the user opens them.
      details.addEventListener("toggle", () => { body.textContent = details.open ? short(text, 262144) : ""; });
      container.appendChild(details);
    };
    if (!value.ok) {
      title.textContent = `${t("context.resultFailed")}: ${short(value.error, 80)}`;
      const error = document.createElement("p");
      error.setAttribute("role", "alert");
      error.textContent = short(value.message, 1000);
      container.appendChild(error);
      return container;
    }
    const flags = data => [data.stale && t("context.stale"), data.redacted && t("context.redacted")].filter(Boolean).join(" · ");
    if (toolUse.name === "context_search" && Array.isArray(value.hits)) {
      title.textContent = `${t("context.searchResults")}: ${value.hits.length}${value.truncated || value.hits.length > 20 ? ` · ${t("context.moreResults")}` : ""}`;
      if (value.hits.length === 0) title.textContent += ` · ${t("context.empty")}`;
      for (const hit of value.hits.slice(0, 20)) {
        if (!hit || typeof hit !== "object") continue;
        const span = Number.isFinite(hit.lineStart) && Number.isFinite(hit.lineEnd) ? ` L${hit.lineStart}–${hit.lineEnd}` : "";
        const label = `${short(hit.source, 500) || short(hit.id, 100)}${span} · SHA ${short(hit.sha256, 12)}${flags(hit) ? ` · ${flags(hit)}` : ""}`;
        disclosure(label, short(hit.snippet, 8000));
      }
    } else if (toolUse.name === "context_restore" && typeof value.text === "string") {
      title.textContent = `${t("context.restored")}: ${short(value.source, 500)} · SHA ${short(value.sha256, 12)} · ${value.verified === "full" ? t("context.verified") : t("context.partial")}${flags(value) ? ` · ${flags(value)}` : ""}${value.hasMore ? ` · ${t("context.moreResults")}` : ""}`;
      disclosure(t("context.showRestored"), value.text);
    } else {
      container.textContent = formatToolResult(toolUse, result).slice(0, TOOL_OUTPUT_PREVIEW_CHARS);
    }
    return container;
  }

  /*
   * Plan 169 §5.7 · §9: 도구 출력 게이트의 envelope. 성공은 `data` 가 envelope, 실패는 `data.result` 일 수 있다. 권위는 구조화 필드
   * (`gate.original.artifactId`, `stored: true`)뿐이다 — 출력 글자 속 `art_…` 는 보지 않는다. 게이트가 꺼져 있으면 `gate` 가 없어 아무것도
   * 바뀌지 않는다.
   */
  function gateHolderOf(result) {
    const data = result && typeof result.data === "object" && result.data ? result.data : undefined;
    if (!data) return undefined;
    if (data.gate && typeof data.gate === "object") return data;
    if (data.result && typeof data.result === "object" && data.result.gate && typeof data.result.gate === "object") return data.result;
    return undefined;
  }

  function storedArtifactOf(result) {
    // 22차 QA(BUG-001): 엔진의 실제 `ToolOutputGate` envelope(`gate.rs`)은 `{truncated:true,
    // totalChars, head, tail, artifactId:"art-<tool>-<32hex>", note}`를 `data`에 직접 둔다 —
    // 아래 `gate.original.stored` + `art_XXXXXXXXX_XXXXXXXX` 포맷은 쓰인 적 없는 예전 계약이다.
    // 둘 다 인식한다(새 계약을 우선 확인).
    const data = result && typeof result.data === "object" && result.data ? result.data : undefined;
    if (data && data.truncated === true && typeof data.artifactId === "string" && data.artifactId) {
      const bytes = typeof data.totalChars === "number" ? data.totalChars : 0;
      return { artifactId: data.artifactId, bytes };
    }
    const holder = gateHolderOf(result);
    const original = holder && holder.gate ? holder.gate.original : undefined;
    if (!original || original.stored !== true || typeof original.artifactId !== "string" || !/^art_[0-9a-z]{9}_[0-9a-f]{8}$/.test(original.artifactId)) return undefined;
    return { artifactId: original.artifactId, bytes: typeof original.bytes === "number" ? original.bytes : 0 };
  }

  function formatStoredBytes(bytes) {
    if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${bytes} B`;
  }

  function withStoredLine(text, result) {
    const stored = storedArtifactOf(result);
    if (!stored) return text;
    const line = ttFill("output.stored", "Full output stored: {size} ({id})", { size: formatStoredBytes(stored.bytes), id: stored.artifactId });
    return `${text}\n\n${line}`;
  }

  /** 보관된 원본의 ID 복사 버튼 — 출력 상자 바로 아래("전체 보기" 손잡이와 같은 자리 규칙). 없으면 지운다. */
  function syncArtifactCopyButton(el, stored) {
    if (!el) return;
    if (!stored) {
      if (el._artifactButton) {
        el._artifactButton.remove();
        el._artifactButton = undefined;
      }
      return;
    }
    if (!el._artifactButton) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "tool-output-artifact";
      button.addEventListener("click", () => {
        const id = button._artifactId;
        if (typeof id !== "string" || !navigator.clipboard) return;
        navigator.clipboard.writeText(id).catch(() => undefined);
      });
      el._artifactButton = button;
    }
    el._artifactButton._artifactId = stored.artifactId;
    renderArtifactCopyButton(el._artifactButton);
    const anchor = el._moreButton && el._moreButton.isConnected ? el._moreButton : el;
    if (el.isConnected && anchor.nextElementSibling !== el._artifactButton) anchor.insertAdjacentElement("afterend", el._artifactButton);
  }

  function renderArtifactCopyButton(button) {
    button.textContent = ttFill("output.copyStoredId", "Copy {id}", { id: button._artifactId });
  }

  function isShellTool(name) {
    return name === "bash" || name === "powershell";
  }

  function formatToolInput(toolUse) {
    if (isShellTool(toolUse.name)) {
      const command = typeof toolUse.input?.command === "string" ? toolUse.input.command : "";
      return `${tt("shell.command", "Command:")} ${command || tt("shell.empty", "(empty)")}`;
    }
    // BUG-008: 질문 도구의 입력은 JSON 덩어리 대신 질문 글로 — 선택지는 아래 질문 카드가 단추로 보인다.
    if (toolUse.name === "ask_user_question" && typeof toolUse.input?.question === "string" && toolUse.input.question.trim()) {
      return toolUse.input.question;
    }
    return JSON.stringify(toolUse.input, null, 2);
  }

  function formatToolResult(toolUse, result) {
    /*
     * QA1029 VSCODE-R2-001 · VSCODE-BUG-011: 실행되지 않은 호출(정책 · 사람의 거부, 계획 전 확인 턴, 사전 훅)은 거절로 그린다. 셸 카드는
     * 구조화 결과가 없으면 "Exit: unknown … may have failed to launch" 를 붙여, 실행하지 않은 명령이 실행에 실패한 것처럼 읽혔다(2/2).
     * 판정은 호스트가 번역 전 원문으로 한다(`toolErrorWasNotRun`) — 여기서 화면 문구를 다시 맞춰 보지 않는다.
     */
    if (result && result.refused === true) {
      const reason = `🚫 ${typeof result.content === "string" ? result.content : stringify(result.content)}`;
      if (!isShellTool(toolUse.name)) return reason;
      const command = typeof toolUse.input?.command === "string" ? toolUse.input.command : "";
      return `${tt("shell.command", "Command:")} ${command || tt("shell.unknown", "(unknown)")}\n${reason}`;
    }
    if (!isShellTool(toolUse.name)) {
      // Plan 169 V-21: 게이트가 줄인 문자열 결과(`{ output, gate }`)는 `output` 을 문자열 결과처럼 그린다.
      const holder = gateHolderOf(result);
      if (holder && typeof holder.output === "string") return withStoredLine(holder.output, result);
      // 8차 QA(F-1, 2026-12-04): `tool_result_view()`(엔진)는 결과가 이미 `content`/`data` 키를
      // 쓰지 않는 일반 객체(`skill_lookup`의 `{matches,total}` 등)면 `content:""`(빈 문자열)에
      // 실제 값을 `data`에 담아 보낸다. 여기가 `typeof === "string"`만 보면 그 빈 문자열을
      // "진짜 결과"로 받아들여 그려버려 `data`를 영원히 못 본다 — 셸 도구 분기(아래
      // `formatCommandToolResult`)는 이미 `result.content || ""`로 빈 문자열을 falsy 로
      // 다루는데 이 분기만 안 그랬다. 빈 문자열이면 `data`로 넘어간다.
      if (typeof result.content === "string" && result.content !== "") return withStoredLine(result.content, result);
      const value = result.content ? result.content : result.data;
      return value === undefined ? "" : stringify(value);
    }
    return withStoredLine(formatCommandToolResult(toolUse, result), result);
  }

  function formatCommandToolResult(toolUse, result) {
    const data = result && typeof result.data === "object" && result.data ? result.data : {};
    const content = result.content || "";
    const command = stringValue(data.command) || (typeof toolUse.input?.command === "string" ? toolUse.input.command : sectionValue(content, "command").replace(/^\$\s*/, ""));
    const refused = typeof content === "string" && content.startsWith("bash refused:");
    if (refused) {
      return `${tt("shell.command", "Command:")} ${command || tt("shell.unknown", "(unknown)")}\n${tt("shell.refused", "Refused:")} ${content}`;
    }
    // 22차 QA(BUG-001): 출력이 커서 `ToolOutputGate`가 `{truncated:true,...}` envelope으로
    // 바꿔치기하면 `exitCode`/`stdout`/`stderr` 필드 자체가 없다 — 아래의 "모르면 실패로 추정"
    // 로직을 타면 성공한 명령도 "실행 실패(may have failed to launch)"로 잘못 보인다. 이
    // envelope 자체가 "성공/실패와 무관하게 출력이 컸다"는 신호이므로 전용 문구로 그린다.
    if (data.truncated === true && typeof data.artifactId === "string" && data.artifactId) {
      const lines = [`${tt("shell.command", "Command:")} ${command || tt("shell.unknown", "(unknown)")}`, "", ttFill("shell.tooLarge", "Output too large to show in full ({chars} chars) — showing the start and end.", { chars: typeof data.totalChars === "number" ? data.totalChars.toLocaleString() : "?" })];
      if (typeof data.head === "string" && data.head) lines.push("", tt("shell.head", "Head:"), trimEnd(data.head));
      if (typeof data.tail === "string" && data.tail) lines.push("", tt("shell.tail", "Tail:"), trimEnd(data.tail));
      // 호출부 formatToolResult 가 이 반환값을 withStoredLine()으로 한 번 더 감싸 "Full output
      // stored: ..." 줄을 덧붙인다 — 여기서 같은 줄을 또 쓰면 두 번 찍힌다(실측으로 발견, 2026-12-05).
      return lines.join("\n");
    }
    const shell = stringValue(data.shell) || sectionValue(content, "shell");
    const stdout = stringValue(data.stdout) || sectionValue(content, "stdout");
    const stderr = stringValue(data.stderr) || sectionValue(content, "stderr");
    const exitCode = data.exitCode ?? data.code ?? exitValue(content);
    const timedOut = Boolean(data.timedOut) || /\(timed out\)/i.test(content);
    const lines = [];
    lines.push(`${tt("shell.command", "Command:")} ${command || tt("shell.unknown", "(unknown)")}`);
    if (shell) {
      lines.push(`${tt("shell.shell", "Shell:")} ${shell}`);
    }
    lines.push(`${tt("shell.exit", "Exit:")} ${exitCode === null || exitCode === undefined || exitCode === "" ? tt("shell.exitUnknown", "unknown") : exitCode}${timedOut ? tt("shell.timedOut", " (timed out)") : ""}`);
    // 2026-10-29: 종료 코드를 모르는 이유(`Select-Object -First` 가 앞 명령을 멈춤)를 사용자에게도 보인다.
    const note = stringValue(data.note);
    if (note) {
      lines.push(`${tt("shell.note", "Note:")} ${note}`);
    }
    if (stdout) {
      lines.push("", tt("shell.stdout", "Stdout:"), trimEnd(stdout));
    }
    if (stderr) {
      lines.push("", tt("shell.stderr", "Stderr:"), trimEnd(stderr));
    }
    if (!stdout && !stderr) {
      lines.push("", tt("shell.noOutput", "(no stdout or stderr)"));
      // F-2 (Plan 77): an unknown exit code with no output usually means the executable/module is not
      // present in this environment (e.g. pytest not installed, or a venv was never created), or the
      // process was killed before producing output. Make that explicit so it is not mistaken for success.
      if (exitCode === null || exitCode === undefined || exitCode === "") {
        lines.push(tt("shell.noteNoExit", "Note: no exit code and no output — the command may have failed to launch (missing executable/module, e.g. a tool not installed in this environment) or was terminated early."));
      }
    }
    if (!timedOut && exitCode !== null && exitCode !== undefined && Number(exitCode) !== 0) {
      lines.push("", tt("shell.noteNonZero", "Note: the command exited non-zero; inspect the output before retrying."));
    }
    return lines.join("\n");
  }

  function stringValue(value) {
    return typeof value === "string" ? value : "";
  }

  function sectionValue(content, name) {
    const pattern = new RegExp(`(?:^|\\n)\\[${name}\\]\\n([\\s\\S]*?)(?=\\n\\[[a-z-]+\\]|$)`, "i");
    const match = String(content || "").match(pattern);
    return match ? trimEnd(match[1]) : "";
  }

  function exitValue(content) {
    const match = String(content || "").match(/(?:^|\n)\[exit\]\s*([^\n]+)/i);
    if (!match) {
      return undefined;
    }
    return match[1].replace(/\s*\(timed out\)\s*/i, "").trim();
  }

  function trimEnd(value) {
    return String(value || "").replace(/\s+$/g, "");
  }

  // 엔진의 신뢰 범위(`tool:bash:cmd:git status` 등)를 사람이 읽는 말로 바꾼다.
  function describeAllowAlwaysScope(scope) {
    const text = String(scope || "");
    const fill = (key, fallback, values) => Object.entries(values || {})
      .reduce((out, [name, value]) => out.split(`{${name}}`).join(value), tt(key, fallback));
    if (text.startsWith("exec-all:")) {
      return tt("permission.scope.execAll", "Allow Always: run this in every folder until its content changes.");
    }
    if (text.startsWith("exec:")) {
      return tt("permission.scope.exec", "Allow Always: run this in this folder until its content changes.");
    }
    if (text.startsWith("tool:bash:cmd:")) {
      return fill("permission.scope.command", "Allow Always: commands starting with \"{value}\" in this folder.", { value: text.slice("tool:bash:cmd:".length) });
    }
    const match = text.match(/^tool:([^:]+)(?::(.*))?$/);
    if (match && match[2]) {
      return fill("permission.scope.path", "Allow Always: {tool} on \"{value}\" (and below) in this folder.", { tool: match[1], value: match[2] });
    }
    if (match) {
      return fill("permission.scope.tool", "Allow Always: every {tool} call in this folder.", { tool: match[1] });
    }
    return tt("permission.allowAlwaysScope", "Remembers only this exact path or command. Anything else still asks.");
  }

  function renderPermissionRequest(request) {
    if (!request || !request.requestId || !request.toolUse) {
      return;
    }
    const toolUse = request.toolUse;
    const entry = appendTaskEntry(ttFill("permission.entryTitle", "Permission required - {tool}", { tool: toolUse.name }), {
      key: `permission-${request.requestId}`,
      status: "paused",
      kind: "permission",
      meta: tt("task.metaPaused", "paused")
    });
    const card = document.createElement("div");
    card.className = "permission-output task-output paused";
    card.innerHTML = `
      <div class="permission-status"></div>
      <div class="permission-reason"></div>
      <pre class="permission-detail"></pre>
      <textarea class="permission-note" rows="2"></textarea>
      <div class="permission-actions">
        <button type="button" class="permission-button allow-once"></button>
        <button type="button" class="permission-button allow-always"></button>
        <button type="button" class="permission-button deny"></button>
      </div>
      <div class="permission-scope"></div>
    `;
    card.querySelector(".permission-status").textContent = `${outPrefix()}${tt("permission.paused", "Task paused. Review this permission request to continue.")}`;
    card.querySelector(".permission-note").setAttribute("placeholder", tt("permission.notePlaceholder", "Optional: add direction for the AI before this task continues"));
    card.querySelector(".allow-once").textContent = tt("permission.allowOnce", "Allow Once");
    card.querySelector(".deny").textContent = tt("permission.deny", "Deny");
    // "항상 허용" 이 무엇을 기억하는지 말한다 (BUG-013).
    const allowAlwaysButton = card.querySelector(".allow-always");
    allowAlwaysButton.textContent = tt("permission.allowAlways", "Allow Always");
    const allowAlwaysScope = describeAllowAlwaysScope(request.allowAlwaysScope);
    allowAlwaysButton.setAttribute("title", allowAlwaysScope);
    allowAlwaysButton.setAttribute("aria-label", `${allowAlwaysButton.textContent} — ${allowAlwaysScope}`);
    card.querySelector(".permission-scope").textContent = allowAlwaysScope;
    card.querySelector(".permission-reason").textContent = request.reason || tt("permission.defaultReason", "This tool needs approval before it can run.");
    card.querySelector(".permission-detail").textContent = request.detail || "{}";
    // Plan 103 (F-4): critical approvals are intentionally never remembered (the host approves them
    // once at most), so offering "Allow Always" here promised something the backend would not honor —
    // the reported "always를 선택해도 계속 승인해야 하는" bug. Remove the button for critical requests.
    if (request.critical || request.cannotRemember) {
      card.querySelector(".allow-always").remove();
      card.querySelector(".permission-scope").remove();
    }
    // VS2022 전용: 파일에 남기지 않고 이번 실행 동안만 기억한다. 호스트가 글자를 보낼 때만 나온다 — VS Code 카드는 그대로다.
    if (request.allowForRunLabel && !request.critical) {
      const allowForRun = document.createElement("button");
      allowForRun.type = "button";
      allowForRun.className = "permission-button allow-run";
      allowForRun.textContent = request.allowForRunLabel;
      card.querySelector(".allow-once").after(allowForRun);
    }
    const record = {
      requestId: request.requestId,
      toolUseId: toolUse.id,
      entry,
      card,
      status: card.querySelector(".permission-status"),
      note: card.querySelector(".permission-note"),
      buttons: Array.from(card.querySelectorAll("button"))
    };
    card.querySelector(".allow-once").addEventListener("click", () => choosePermission(record, "allowOnce"));
    card.querySelector(".allow-always")?.addEventListener("click", () => choosePermission(record, "allowAlways"));
    card.querySelector(".allow-run")?.addEventListener("click", () => choosePermission(record, "allowForRun"));
    card.querySelector(".deny").addEventListener("click", () => choosePermission(record, "deny"));
    // 응답이 없으면 상한 뒤 거부로 처리된다 — 남은 시간을 보여 "멈춘 것"이 아니라 한정된 대기로 읽히게 한다 (plan/09 N-6).
    if (typeof request.timeoutMs === "number" && request.timeoutMs > 0) {
      const countdownEl = document.createElement("div");
      countdownEl.className = "permission-countdown";
      countdownEl.setAttribute("role", "timer");
      card.appendChild(countdownEl);
      const deadline = Date.now() + request.timeoutMs;
      const tick = () => {
        const remain = Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
        countdownEl.textContent = tt("permission.countdown", "No answer in {0}s → the request is denied.").replace("{0}", String(remain));
        if (remain <= 0 && record.countdownTimer) {
          clearInterval(record.countdownTimer);
          record.countdownTimer = undefined;
        }
      };
      tick();
      record.countdownTimer = setInterval(tick, 1000);
    }
    outputSequenceEl.appendChild(card);
    permissionEls.set(request.requestId, record);
    scrollToBottom();
  }

  function choosePermission(record, decision) {
    setPermissionState(record, "pending", `${outPrefix()}${tt("permission.sending", "Selection sent. Waiting for the paused task to resume.")}`);
    ConnectMessaging.post("permissionDecision", {
      requestId: record.requestId,
      decision,
      note: record.note ? record.note.value : ""
    });
  }

  function setPermissionState(record, status, message) {
    if (!record) {
      return;
    }
    record.buttons.forEach((button) => {
      button.disabled = true;
    });
    // 결정이 났으면 남은 시간 표시는 지운다 (끝난 카드에 "n초 안에 거부" 가 남지 않게).
    if (record.countdownTimer) {
      clearInterval(record.countdownTimer);
      record.countdownTimer = undefined;
    }
    const permissionCountdown = record.card.querySelector(".permission-countdown");
    if (permissionCountdown) {
      permissionCountdown.remove();
    }
    record.card.classList.remove("paused", "pending", "completed", "failed", "canceled");
    record.card.classList.add(status);
    if (record.entry) {
      record.entry.classList.remove("paused", "running", "completed", "failed", "canceled");
      record.entry.classList.add(status === "pending" ? "running" : status);
    }
    record.status.textContent = message;
  }

  function renderPermissionResolved(message) {
    const record = permissionEls.get(message.requestId);
    if (!record) {
      return;
    }
    if (message.decision === "deny") {
      setPermissionState(record, "failed", `${outPrefix()}${tt("permission.deniedContinue", "Permission denied. The task will continue with a denied tool result.")}`);
      return;
    }
    setPermissionState(record, "completed", `${outPrefix()}${tt("permission.approved", "Permission approved. The paused task is resuming.")}`);
  }

  function renderPermissionDenied(message) {
    const record = findPermissionByToolUseId(message.toolUse && message.toolUse.id);
    if (record) {
      setPermissionState(record, "failed", `${outPrefix()}${message.reason || tt("permission.denied", "Permission denied.")}`);
      return;
    }
    appendTaskEntry(ttFill("card.permissionDenied", "Permission denied - {tool}", { tool: message.toolUse ? message.toolUse.name : "tool" }), { key: `permission-denied-${Date.now()}`, status: "failed", kind: "permission" });
    appendTaskOutput(`${outPrefix()}${message.reason || tt("permission.denied", "Permission denied.")}`, { className: "error-output", status: "failed", kind: "permission" });
  }

  function renderPermissionCanceled(message) {
    const record = permissionEls.get(message.requestId);
    if (record) {
      setPermissionState(record, "canceled", `${outPrefix()}${tt("permission.canceled", "Permission request canceled.")}`);
    }
  }

  function findPermissionByToolUseId(toolUseId) {
    if (!toolUseId) {
      return null;
    }
    for (const record of permissionEls.values()) {
      if (record.toolUseId === toolUseId) {
        return record;
      }
    }
    return null;
  }

  /** 오류 카드. `stopped` 이면 사용자가 멈춘 것이라 "오류"가 아니라 "중지됨"으로 그린다 (36차 QA). */
  function appendErrorOutput(message, stopped = false, kind = "stopped") {
    // 반복 한도는 오류도 사용자 중지도 아닌 "일시 중지"다 — 카드 제목만 다르다.
    const title = stopped
      ? (kind === "paused" ? tt("card.paused", "Paused") : tt("card.stopped", "Stopped"))
      : tt("card.errorHandling", "Error handling");
    const status = stopped ? "canceled" : "failed";
    const entry = appendTaskEntry(title, { key: `error-${Date.now()}`, status, kind: "error" });
    const output = appendTaskOutput(`${outPrefix()}${message}`, { className: stopped ? "task-output" : "error-output", status, kind: "error" });
    lastErrorCard = output ? { entry, output, message, absorbs: true } : null;
  }

  /** 오류 카드에 접힌 상세(원문)를 붙인다. 이미 있으면 줄을 덧붙인다. */
  function addErrorDetails(output, text) {
    if (!output || !text) return;
    // 같은 문장은 한 번만 — 카드 본문과 같거나 상세에 이미 있으면 덧붙이지 않는다.
    const existing = output.querySelector("details.error-details pre");
    if (existing && existing.textContent.split("\n").includes(text)) return;
    if (output.firstChild && output.firstChild.nodeType === 3 && output.firstChild.textContent === `${outPrefix()}${text}`) return;
    let details = output.querySelector("details.error-details");
    if (!details) {
      details = document.createElement("details");
      details.className = "error-details";
      const summary = document.createElement("summary");
      summary.setAttribute("data-i18n", "error.details");
      summary.textContent = tt("error.details", "Details");
      details.append(summary, document.createElement("pre"));
      output.appendChild(details);
    }
    const pre = details.querySelector("pre");
    pre.textContent = pre.textContent ? `${pre.textContent}\n${text}` : text;
  }

  /**
   * 제공자 오류가 카드 3장(원문 / 원인 · 다음 행동 / "엔진이 종료 코드 1 로 끝났습니다")으로 나왔다 (4차 QA Q4-32).
   * 친절한 안내가 오면 앞서 그린 원문 카드를 그 안내로 바꾸고 원문은 접힌 상세로 둔다.
   */
  function renderFriendlyError(message, cause) {
    const card = lastErrorCard;
    // 합치는 대상은 같은 실행의 마지막 오류 카드(제공자 오류 · error)다. 카드 글이 현지화돼 원문(`cause`)과 달라도 같은 사건이다 (독립 검토 B-M1).
    if (card && card.absorbs && card.output.isConnected) {
      card.output.textContent = `${outPrefix()}${message}`;
      card.message = message;
      addErrorDetails(card.output, cause);
      return;
    }
    appendErrorOutput(message);
    if (lastErrorCard) addErrorDetails(lastErrorCard.output, cause);
  }

  const ENGINE_EXIT_NOTICE = /^(?:엔진이 종료 코드 -?\d+ (?:로|으로) 끝났습니다|The engine exited with code -?\d+)/;

  const ATTACH_PREPARING_NOTICE = "첨부를 준비하는 중입니다…";

  /** 호스트 안내 한 줄. 첨부 준비 안내는 임시라 엔진이 시작하면 지운다 — 최종 대화에 남지 않는다 (4차 QA Q4-31). */
  function appendHostNotice(notice, transient) {
    const preparing = notice === ATTACH_PREPARING_NOTICE;
    const shown = preparing ? (i18n["notice.attachPreparing"] || notice) : notice;
    const el = appendTaskOutput(`${outPrefix()}${shown}`, { className: "user-message-output", kind: "user-message" });
    if (el && (preparing || transient === true)) transientNotices.push(el);
  }

  function dropTransientNotices() {
    for (const el of transientNotices) el.remove();
    transientNotices = [];
  }

  function scrollToBottom() {
    // `scrollHeight` 를 읽는 순간 레이아웃이 돈다 — 이벤트마다가 아니라 프레임당 한 번 (종합 QA 2026-10-17, VSIX 웹뷰 메모리).
    scrollRequested = true;
    requestRenderFrame();
  }

  function autosize() {
    input.style.height = "auto";
    input.style.height = `${Math.min(input.scrollHeight, 150)}px`;
  }

  /*
   * 49회차 QA: 여기에 드롭다운을 더했다.
   *
   * 종전에는 Shift(inject) · Ctrl/Cmd(abort-redirect) 키 조합만 있어서, 그 기능이
   * 있다는 것을 알 길이 화면에 없었다. 데스크톱은 같은 세 모드를 명시적으로 고른다.
   *
   * 키 조합을 없애지 않는다 — 익힌 사람에게는 그쪽이 빠르다. **누른 키가 있으면
   * 그것을, 없으면 드롭다운을** 따른다.
   */
  function promptMode(event) {
    if (event && (event.metaKey || event.ctrlKey)) return "abort-redirect";
    if (event && event.shiftKey) return "inject";
    const picked = steerSelect && steerSelect.value;
    return picked === "inject" || picked === "abort-redirect" ? picked : "queue";
  }

  const STOP_WORD_PATTERN = /^\/?(?:cancel|cancelomc|stopomc)$/i;

  function send(event) {
    const text = input.value.trim();
    if (!text && pendingFiles.length === 0) {
      // BUG-005: 빈 입력에 아무 반응이 없으면 고장으로 보인다 — 입력칸에 잠깐 안내한다.
      const hint = tt("composer.empty", "Type a message first.");
      const prev = input.getAttribute("placeholder");
      input.setAttribute("placeholder", hint);
      input.focus();
      setTimeout(() => { if (input.getAttribute("placeholder") === hint) input.setAttribute("placeholder", prev || ""); }, 1800);
      return;
    }
    const mode = promptMode(event);
    // 쉬는 중의 `/new` 는 "새 채팅" 단추와 같다 — 엔진에 지시로 보내면 대화만 바뀌고 앞 대화의 카드는 화면에 남는다.
    if (!sending && !runInFlight && !pendingFiles.length && /^\/new$/i.test(text)) {
      input.value = "";
      autosize();
      contextUsedTokens = 0;
      updateContextGauge();
      ConnectMessaging.post("newChat");
      return;
    }
    // 실행 중의 중지 낱말(`/cancel` 등)은 일감이 아니라 중지 명령이다 — 말풍선도 "전달했습니다" 줄도 남기지 않고, 정지 안내는 호스트가 낸다 (4차 QA Q4-18).
    const stopWord = sending && !pendingFiles.length && STOP_WORD_PATTERN.test(text);
    // 도는 실행의 답 상자는 닫지 않는다 — 닫으면 뒤에 오는 `finalAnswer` 가 같은 답을 새 상자에 한 번 더 그렸다 (49차 BUG-034).
    if (!sending && !runInFlight) preserveAssistantOutputBeforeUserMessage();
    const displayText = attachmentLine(text, pendingFiles.map((file) => file.name));
    // 실행 중의 "지금 반영" 은 도는 실행에 들어가는 말이다 — 맨 아래 말풍선으로 두면 이후 출력이 전부 그 위에 쌓인다. 그 자리에 한 줄로 남긴다.
    const steering = sending && mode === "inject" && !stopWord;
    const bubble = steering || stopWord ? null : addMessage(displayText, "user");
    // 자기가 보낸 말은 보여야 한다 — 자동 스크롤이 꺼져 있거나 위로 올려 둔 중이어도 한 번 내리고 멈춤을 푼다.
    if (bubble) scrollToBottomForUser();
    // 이 지시의 id — 호스트가 그 실행의 `streamStart.promptIds` 로 돌려준다 (R183-07). 말풍선이 없는 것(지금 반영 · 중지 낱말)에는 싣지 않는다.
    const promptId = bubble ? nextPromptId() : undefined;
    if (bubble) bubble._promptId = promptId;
    input.value = "";
    autosize();
    if (sending) {
      const value = text || "Please inspect these files after the active task finishes.";
      ConnectMessaging.post("queuePrompt", {
        value,
        model: modelSelect.value,
        files: pendingFiles,
        mode,
        ...(promptId ? { promptId } : {})
      });
      pendingFiles = [];
      renderAttachments();
      if (steering) {
        appendTaskEntry(t("queue.steered"), { key: `steered-${Date.now()}-${chat.childElementCount}-${outputSequenceEl ? outputSequenceEl.childElementCount : 0}`, status: "completed", kind: "user-message" });
        appendTaskOutput(displayText, { className: "user-message-output", kind: "user-message", status: "completed" });
        return;
      }
      // 대기 지시가 아닌 것: VS Code 가 실행 중에도 바로 답하는 명령(호스트의 `answerWhileRunning` 과 같은 목록, 2026-11-04 QA BUG-015)과 중지 낱말(`/cancel` — 두 호스트 모두 일감이 아니라 중지로 읽는다).
      if (stopWord || /^(?:\/(?:status|plan-execute\s+(?:status|pause)|goal\s+(?:status|pause)))$/i.test(text)) return;
      markQueued(bubble, value, mode);
      return;
    }
    lastErrorCard = null;
    setSending(true);
    if (runInFlight) {
      // 실행 표시가 잠깐 꺼진 사이(비치명 오류 뒤 등)에 바로 보냈다 — 도는 실행의 묶음을 빼앗지 않고, 이 말풍선 아래에 자리만 연다.
      const placeholder = createStreamArticle();
      placeholder._ownerBubble = bubble;
      bubble.after(placeholder);
    } else {
      startStream({ forceNew: true });
      streamEl._ownerBubble = bubble;
    }
    // 아직 시작하지 않은 지시다 — 호스트가 대기열에 넣었다가 멈춤으로 돌려줄 수 있다(`dropReturnedBubbles`).
    bubble._queuedText = text;
    queuedBubbles.push(bubble);
    if (pendingFiles.length) {
      ConnectMessaging.post("promptWithFile", {
        value: text || "Please inspect these files.",
        model: modelSelect.value,
        files: pendingFiles,
        mode,
        promptId
      });
      pendingFiles = [];
      renderAttachments();
    } else {
      ConnectMessaging.post("prompt", { value: text, model: modelSelect.value, mode, promptId });
    }
  }

  function nextPromptId() {
    promptSequence += 1;
    return `p-${Date.now().toString(36)}-${promptSequence}`;
  }

  /*
   * 실행 중에 보내 아직 돌지 않은 지시 (2026-11-12 사용자 보고: "중간에 넣은 명령어가 계속 웹뷰에 남는다").
   *
   * 종전에는 `running` 상태의 "Follow-up queued" 카드를 답 묶음에 붙였는데 어떤 메시지도 그것을 닫지 않았고, 말풍선은 대화 맨 끝에 있는데
   * 그 지시의 답은 그 앞의 묶음에 그려져 말풍선이 끝까지 맨 아래에 남았다. 이제 대기 표시는 말풍선이 들고, 그 지시가 시작되면(`streamStart`)
   * 표시를 떼고 답 묶음을 말풍선 아래에 새로 연다. 멈춰서 입력칸으로 돌아간 지시는 실행된 적이 없으므로 말풍선도 거둔다.
   */
  function markQueued(bubble, value, mode) {
    if (!bubble) return;
    bubble.classList.add("msg-queued");
    bubble._queuedText = value;
    const tag = document.createElement("div");
    tag.className = "msg-queued-tag";
    tag.dataset.i18n = mode === "abort-redirect" ? "queue.redirecting" : "queue.pending";
    tag.textContent = t(tag.dataset.i18n);
    bubble.appendChild(tag);
    queuedBubbles.push(bubble);
  }

  function unmarkQueued(bubble) {
    bubble.classList.remove("msg-queued");
    const tag = bubble.querySelector(".msg-queued-tag");
    if (tag) tag.remove();
  }

  function releaseQueuedBubbles() {
    for (const bubble of queuedBubbles) unmarkQueued(bubble);
    queuedBubbles = [];
  }

  /** 실행되지 못하고 돌아온 "이어서 진행" 의 단추를 다시 누를 수 있게 한다 — 두면 영영 "대기 중" 이다. */
  function releaseReturnedContinue(restoreText) {
    for (const action of continueShownByTask.values()) {
      const button = action._continuation && String(restoreText).includes(action._continuation) && action.querySelector(".continue-button");
      if (!button || !button.disabled) continue;
      button.disabled = false;
      button.textContent = tt("continue.button", "Continue");
    }
  }

  /**
   * 입력칸으로 되돌아온 지시의 말풍선을 거둔다(그 아래에 미리 연 빈 묶음도). 그 뒤에 친 지시(되돌리지 않고 실행한다)는 남긴다.
   *
   * 호스트가 돌려준 지시의 id(`restoredPromptIds`)를 주면 그 id 의 말풍선만 거둔다 (2차 검토 N2). 글자 일치로 고르면 같은 글 · 부분 문자열인
   * 남의 말풍선을 거둬, 실행될 지시가 사라지고 돌아온 지시는 "대기 중" 으로 남았다(두 번 실행될 수 있다).
   * id 가 없는 옛 호스트에만 글자로 고른다 — 돌아온 글을 `\n\n` 경계로 나눠 조각과 **완전히 같은** 말풍선을, **오래된 것부터** 하나씩.
   */
  function dropReturnedBubbles(restoreText, restoredPromptIds) {
    const drop = new Set();
    // 돌아온 글의 조각 — id 로 거둔 말풍선의 글은 빼고, 남은 조각(id 가 없던 지시)만 글자로 고른다(3차 검토 L1: id 가 일부만 오는 되돌림).
    const pieces = String(restoreText).split("\n\n");
    if (Array.isArray(restoredPromptIds)) {
      for (const id of restoredPromptIds) {
        const bubble = typeof id === "string" ? bubbleForPrompt(id) : null;
        if (!bubble) continue;
        drop.add(bubble);
        const at = pieces.indexOf(bubble._queuedText);
        if (at >= 0) pieces.splice(at, 1);
      }
    }
    if (pieces.length) {
      // 아직 시작하지 않은 말풍선 — 드라이브 끝 정리(`settleUnstartedBubbles`)가 기억을 비운 뒤에 온 되돌림도 찾도록 화면의 "대기 중" · "실행되지 않음" 도 본다(L1).
      const candidates = [...queuedBubbles, ...chat.querySelectorAll(".msg-user.msg-queued, .msg-user.msg-not-run")].filter((bubble, index, all) => bubble.isConnected && all.indexOf(bubble) === index);
      /*
       * 아직 기다리는 것(대기 표시가 있거나 바로 보낸 것)을 먼저, 오래된 것부터. 드라이브 끝에 정리된 것(`settleUnstartedBubbles`)은 그 뒤에,
       * 최근 것부터 — 정리된 무리에는 예전에 시작도 못 하고 끝난 같은 글의 말풍선이 섞여 있을 수 있고, 지금 돌아온 것은 대개 가장 최근 것이다.
       * id 없이 글자로만 고르는 것은 본디 모호하다 — id 를 아는 호스트는 `restoredPromptIds` 로 피한다.
       */
      const settled = (bubble) => bubble.classList.contains("msg-not-run") || bubble._settled === true;
      const before = (a, b) => (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1);
      candidates.sort((a, b) => (settled(a) === settled(b) ? (settled(a) ? -before(a, b) : before(a, b)) : settled(a) ? 1 : -1));
      for (const piece of pieces) {
        const bubble = candidates.find((candidate) => !drop.has(candidate) && candidate._queuedText === piece);
        if (bubble) drop.add(bubble);
      }
    }
    for (const bubble of drop) {
      removeEmptyOwnedStream(bubble);
      bubble.remove();
    }
    queuedBubbles = queuedBubbles.filter((bubble) => bubble.isConnected && !drop.has(bubble));
  }

  /** 이 말풍선 아래에 보낼 때 미리 열어 둔 빈 묶음을 지운다 — 그 지시는 이 묶음에 그릴 일이 없다. */
  function removeEmptyOwnedStream(bubble) {
    const next = bubble.nextElementSibling;
    if (!next || next._ownerBubble !== bubble || next.querySelector(".output-sequence").childElementCount) return;
    if (next === streamEl) resetOutputSequence();
    if (next === lastRunStreamEl) lastRunStreamEl = null;
    next.remove();
  }

  /**
   * 드라이브가 끝났는데 아직 시작하지 않은 말풍선 (2차 검토 N1 의 안전망). 호스트가 그 지시를 돌려주지도 돌리지도 않았다(엔진이 끝남 ·
   * 알리지 않은 실패) — "대기 중" 으로 두면 영영 오지 않을 실행을 기다리는 것처럼 보인다. "실행되지 않음" 으로 바꾸고 빈 묶음을 지운다.
   * 그 뒤 그 지시가 실제로 시작하면(`streamStart.promptIds`) 표시를 뗀다.
   */
  function settleUnstartedBubbles() {
    const keep = [];
    for (const bubble of queuedBubbles) {
      if (!bubble.isConnected) continue;
      removeEmptyOwnedStream(bubble);
      // 대기 표시가 없던 것(실행 사이에 바로 보낸 지시)은 표시를 바꾸지 않고 "정리됨" 으로만 기억에 남긴다 — 뒤늦은 되돌림이 글자로 찾을 수 있게(3차 검토 L1).
      if (!bubble.classList.contains("msg-queued")) { bubble._settled = true; keep.push(bubble); continue; }
      unmarkQueued(bubble);
      bubble.classList.add("msg-not-run");
      const tag = document.createElement("div");
      tag.className = "msg-not-run-tag";
      tag.dataset.i18n = "queue.notRun";
      tag.textContent = t("queue.notRun");
      bubble.appendChild(tag);
    }
    queuedBubbles = keep;
  }

  function unmarkNotRun(bubble) {
    bubble.classList.remove("msg-not-run");
    const tag = bubble.querySelector(".msg-not-run-tag");
    if (tag) tag.remove();
  }

  /** 대화를 지우거나 다시 그렸다 — 그 말풍선들의 기억도 버린다(2차 검토 OQ-a). 도는 실행의 `runInFlight` 는 그 실행의 `streamEnd` 가 내린다. */
  function forgetPendingPrompts() {
    queuedBubbles = [];
    lastRunStreamEl = null;
  }

  /**
   * 보냈지만 아직 시작하지 않은 지시의 말풍선과 그 아래 빈 묶음. 새 대화 · 불러오기의 다시 그리기는 늦게 올 수 있어,
   * 그 사이 보낸 지시를 지우면 질문이 화면에서 사라진다(49차 BUG-035).
   */
  function unsentBubbles() {
    if (!sending) return [];
    const kept = [];
    for (const bubble of queuedBubbles) {
      if (!bubble.isConnected || bubble._settled || bubble.classList.contains("msg-not-run")) continue;
      const next = bubble.nextElementSibling;
      const opened = next && next._ownerBubble === bubble ? next : null;
      if (opened && opened.querySelector(".output-sequence").childElementCount) continue;
      kept.push({ bubble, opened });
    }
    return kept;
  }

  /** 다시 그린 대화 아래에 `unsentBubbles` 를 되붙인다 — `streamStart.promptIds` 가 찾을 수 있게 기억에도 넣는다. */
  function restoreUnsentBubbles(kept) {
    if (!kept.length) return;
    if (document.body.classList.contains("is-empty")) {
      document.body.classList.remove("is-empty");
      chat.innerHTML = "";
    }
    for (const { bubble, opened } of kept) {
      chat.appendChild(bubble);
      if (opened) chat.appendChild(opened);
      queuedBubbles.push(bubble);
    }
    scrollToBottomForUser();
  }

  /** 이 id 의 말풍선 — 대화에 없으면(지웠거나 다시 그렸다) null. */
  function bubbleForPrompt(promptId) {
    for (const el of chat.querySelectorAll(".msg-user")) if (el._promptId === promptId) return el;
    return null;
  }

  /**
   * 실행이 시작됐다 — 그 실행이 처리하는 지시의 id 로 묶음을 정한다 (R183-07, 불변식은 `queuedBubbles` 머리말).
   * - 지시가 있으면: 그 말풍선들만 대기 표시를 떼고, 마지막 말풍선 바로 아래 묶음(보낼 때 미리 연 것이 있으면 그것)에 그린다.
   * - 빈 배열(체계가 시작한 실행): 표시를 떼지 않고 앞 실행의 묶음에 잇는다.
   * - 모르는 id(말풍선이 없다): 표시는 두고 종전 자리 규칙을 따른다.
   */
  function beginOwnedRun(promptIds) {
    const owners = promptIds.map(bubbleForPrompt).filter(Boolean);
    if (owners.length) {
      for (const bubble of owners) {
        unmarkQueued(bubble);
        unmarkNotRun(bubble);
      }
      queuedBubbles = queuedBubbles.filter((bubble) => bubble.isConnected && !owners.includes(bubble));
      const target = owners[owners.length - 1];
      moveAheadOfWaiting(owners, target);
      // 한 실행으로 묶인 앞 지시들이 보낼 때 열어 둔 빈 묶음은 쓰이지 않는다 — 답은 마지막 말풍선 아래 하나에 그린다.
      for (const bubble of owners) {
        const opened = bubble.nextElementSibling;
        if (bubble === target || !opened || opened._ownerBubble !== bubble || opened.querySelector(".output-sequence").childElementCount) continue;
        if (opened === streamEl) resetOutputSequence();
        opened.remove();
      }
      if (streamEl && streamEl._ownerBubble === target && streamEl.isConnected) return;
      const opened = target.nextElementSibling && target.nextElementSibling._ownerBubble === target ? target.nextElementSibling : null;
      startStream({ forceNew: true, reuse: opened, after: target });
      streamEl._ownerBubble = target;
      return;
    }
    if (!promptIds.length) {
      // 체계가 시작한 실행 — 그 사이 바로 보낸 지시가 새 묶음을 열었어도 앞 실행의 묶음으로 돌아간다.
      if (lastRunStreamEl && lastRunStreamEl.isConnected) {
        if (streamEl !== lastRunStreamEl) {
          streamEl = lastRunStreamEl;
          outputSequenceEl = streamEl.querySelector(".output-sequence");
          assistantOutputEl = null;
          responseEntryEl = null;
          currentTaskOutputEl = null;
        }
      } else if (!streamEl) startStream({ forceNew: true });
      return;
    }
    if (!streamEl || userBubbleAfterStream()) startStream({ forceNew: true });
  }

  /**
   * 화면의 순서를 실행 순서에 맞춘다. "바로 실행" 은 뒤에 기다리던 지시를 앞당기므로, 그 말풍선(과 미리 연 묶음)을
   * 아직 기다리는 앞 지시들 위로 옮긴다 (49차 BUG-078).
   */
  function moveAheadOfWaiting(owners, target) {
    const waiting = queuedBubbles.find((bubble) => bubble.isConnected && bubble.classList.contains("msg-queued")
      && bubble.compareDocumentPosition(target) & Node.DOCUMENT_POSITION_FOLLOWING);
    if (!waiting) return;
    for (const bubble of owners) {
      const opened = bubble.nextElementSibling;
      chat.insertBefore(bubble, waiting);
      if (opened && opened._ownerBubble === bubble) chat.insertBefore(opened, waiting);
    }
  }

  /** 지금의 답 묶음 뒤에 사용자 말풍선이 있나 — 있으면 다음 실행의 출력은 그 아래 새 묶음으로 가야 한다. */
  function userBubbleAfterStream() {
    for (let el = streamEl && streamEl.nextElementSibling; el; el = el.nextElementSibling) {
      if (el.classList.contains("msg-user")) return true;
    }
    return false;
  }

  function renderAttachments() {
    attachPreview.innerHTML = "";
    attachPreview.classList.toggle("is-visible", pendingFiles.length > 0);
    pendingFiles.forEach((file, index) => {
      const chip = document.createElement("span");
      chip.className = "attach-chip";
      chip.innerHTML = `<span>file</span><span class="attach-name"></span><span class="attach-remove">x</span>`;
      chip.querySelector(".attach-name").textContent = file.name;
      chip.querySelector(".attach-remove").addEventListener("click", () => {
        pendingFiles.splice(index, 1);
        renderAttachments();
      });
      attachPreview.appendChild(chip);
    });
  }

  function readFile(file) {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => {
        const value = String(reader.result);
        resolve({
          name: file.name,
          type: file.type || "application/octet-stream",
          data: value.includes(",") ? value.split(",")[1] : value
        });
      };
      reader.onerror = () => reject(new Error(ttFill("input.readFailed", "Failed to read file: {name}", { name: file.name })));
      reader.readAsDataURL(file);
    });
  }

  function vimLineBounds(val, pos) {
    const clamped = Math.max(0, Math.min(pos, val.length));
    const nlBefore = val.lastIndexOf("\n", Math.max(0, clamped - 1));
    const start = clamped > 0 && val[clamped - 1] === "\n" ? clamped : (nlBefore === -1 ? 0 : nlBefore + 1);
    const nlAfter = val.indexOf("\n", start);
    const end = nlAfter === -1 ? val.length : nlAfter;
    return { start, end };
  }

  function vimFirstNonSpace(val, start, end) {
    let i = start;
    while (i < end && (val[i] === " " || val[i] === "\t")) i += 1;
    return i;
  }

  function vimNextWordStart(val, pos) {
    let i = pos;
    const n = val.length;
    if (i >= n) return n;
    const isWord = (ch) => /[A-Za-z0-9_\u3131-\uD79D]/.test(ch);
    if (isWord(val[i])) {
      while (i < n && isWord(val[i])) i += 1;
    } else if (!/\s/.test(val[i])) {
      while (i < n && !/\s/.test(val[i]) && !isWord(val[i])) i += 1;
    }
    while (i < n && /\s/.test(val[i])) i += 1;
    return i;
  }

  function vimPrevWordStart(val, pos) {
    let i = Math.max(0, Math.min(pos, val.length));
    if (i === 0) return 0;
    const isWord = (ch) => /[A-Za-z0-9_\u3131-\uD79D]/.test(ch);
    i -= 1;
    while (i > 0 && /\s/.test(val[i])) i -= 1;
    if (isWord(val[i])) {
      while (i > 0 && isWord(val[i - 1])) i -= 1;
    } else if (!/\s/.test(val[i])) {
      while (i > 0 && !/\s/.test(val[i - 1]) && !isWord(val[i - 1])) i -= 1;
    }
    return i;
  }

  function pushVimUndo() {
    vimUndoStack.push({ value: input.value, pos: input.selectionStart || 0 });
    if (vimUndoStack.length > 50) vimUndoStack.shift();
  }

  function setVimCaret(pos) {
    const p = Math.max(0, Math.min(pos, input.value.length));
    input.setSelectionRange(p, p);
  }

  function applyVimTextChange(nextVal, nextPos) {
    pushVimUndo();
    input.value = nextVal;
    setVimCaret(nextPos);
    autosize();
  }

  function handleVimNormalKey(event) {
    const key = event.key;
    const val = input.value;
    const pos = input.selectionStart || 0;
    const bounds = vimLineBounds(val, pos);

    if (vimPendingOp === "d") {
      vimPendingOp = "";
      if (key === "d") {
        let delStart = bounds.start;
        let delEnd = bounds.end;
        if (delEnd < val.length && val[delEnd] === "\n") {
          delEnd += 1;
        } else if (delStart > 0 && val[delStart - 1] === "\n") {
          delStart -= 1;
        }
        const nextVal = val.slice(0, delStart) + val.slice(delEnd);
        const nb = vimLineBounds(nextVal, Math.min(delStart, nextVal.length));
        applyVimTextChange(nextVal, nb.start);
      } else if (key === "w") {
        const nextW = Math.min(vimNextWordStart(val, pos), bounds.end);
        const cutEnd = nextW > pos ? nextW : bounds.end;
        applyVimTextChange(val.slice(0, pos) + val.slice(cutEnd), pos);
      } else if (key === "$") {
        applyVimTextChange(val.slice(0, pos) + val.slice(bounds.end), Math.max(bounds.start, pos - 1));
      } else if (key === "0") {
        applyVimTextChange(val.slice(0, bounds.start) + val.slice(pos), bounds.start);
      }
      syncVimUi();
      return true;
    }

    if (vimPendingOp === "g") {
      vimPendingOp = "";
      if (key === "g") {
        setVimCaret(0);
      }
      syncVimUi();
      return true;
    }

    switch (key) {
      case "h":
      case "ArrowLeft":
        setVimCaret(Math.max(bounds.start, pos - 1));
        break;
      case "l":
      case "ArrowRight":
        setVimCaret(Math.min(Math.max(bounds.start, bounds.end - 1), pos + 1));
        break;
      case "j":
      case "ArrowDown": {
        if (bounds.end < val.length) {
          const col = pos - bounds.start;
          const nextBounds = vimLineBounds(val, bounds.end + 1);
          const nextMax = Math.max(nextBounds.start, nextBounds.end - 1);
          setVimCaret(Math.min(nextMax, nextBounds.start + col));
        }
        break;
      }
      case "k":
      case "ArrowUp": {
        if (bounds.start > 0) {
          const col = pos - bounds.start;
          const prevBounds = vimLineBounds(val, bounds.start - 1);
          const prevMax = Math.max(prevBounds.start, prevBounds.end - 1);
          setVimCaret(Math.min(prevMax, prevBounds.start + col));
        }
        break;
      }
      case "0":
        setVimCaret(bounds.start);
        break;
      case "^":
        setVimCaret(vimFirstNonSpace(val, bounds.start, bounds.end));
        break;
      case "$":
        setVimCaret(Math.max(bounds.start, bounds.end - 1));
        break;
      case "w":
        setVimCaret(vimNextWordStart(val, pos));
        break;
      case "b":
        setVimCaret(vimPrevWordStart(val, pos));
        break;
      case "G": {
        const lastStart = val.lastIndexOf("\n");
        setVimCaret(lastStart === -1 ? 0 : lastStart + 1);
        break;
      }
      case "g":
        vimPendingOp = "g";
        break;
      case "d":
        vimPendingOp = "d";
        break;
      case "x":
      case "Delete":
        if (pos < bounds.end) {
          const nextVal = val.slice(0, pos) + val.slice(pos + 1);
          const nb = vimLineBounds(nextVal, pos);
          applyVimTextChange(nextVal, Math.min(pos, Math.max(nb.start, nb.end - 1)));
        }
        break;
      case "D":
        if (pos < bounds.end) {
          applyVimTextChange(val.slice(0, pos) + val.slice(bounds.end), Math.max(bounds.start, pos - 1));
        }
        break;
      case "C":
        if (pos < bounds.end) {
          applyVimTextChange(val.slice(0, pos) + val.slice(bounds.end), pos);
        }
        vimSubMode = "insert";
        break;
      case "u": {
        const snap = vimUndoStack.pop();
        if (snap) {
          input.value = snap.value;
          setVimCaret(snap.pos);
          autosize();
        }
        break;
      }
      case "i":
        vimSubMode = "insert";
        break;
      case "a":
        setVimCaret(Math.min(bounds.end, pos + 1));
        vimSubMode = "insert";
        break;
      case "I":
        setVimCaret(vimFirstNonSpace(val, bounds.start, bounds.end));
        vimSubMode = "insert";
        break;
      case "A":
        setVimCaret(bounds.end);
        vimSubMode = "insert";
        break;
      case "o":
        applyVimTextChange(val.slice(0, bounds.end) + "\n" + val.slice(bounds.end), bounds.end + 1);
        vimSubMode = "insert";
        break;
      case "O":
        applyVimTextChange(val.slice(0, bounds.start) + "\n" + val.slice(bounds.start), bounds.start);
        vimSubMode = "insert";
        break;
      default:
        if (key === "Backspace") {
          setVimCaret(Math.max(0, pos - 1));
        }
        break;
    }
    syncVimUi();
    return true;
  }

  input.addEventListener("input", autosize);
  input.addEventListener("keydown", (event) => {
    if (optionalUi.vimModeEnabled && vimMode) {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Escape") {
        event.preventDefault();
        vimPendingOp = "";
        vimSubMode = "normal";
        const pos = input.selectionStart || 0;
        const b = vimLineBounds(input.value, pos);
        if (pos > b.start) setVimCaret(pos - 1);
        syncVimUi();
        return;
      }
      if (vimSubMode === "normal") {
        if (event.ctrlKey || event.metaKey || event.altKey || event.key === "Tab") {
          return;
        }
        if (event.key === "Enter" && !event.shiftKey) {
          event.preventDefault();
          send(event);
          return;
        }
        if (event.key.length === 1 || event.key === "Backspace" || event.key === "Delete" || event.key.startsWith("Arrow")) {
          event.preventDefault();
          handleVimNormalKey(event);
          return;
        }
      }
    }
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
      event.preventDefault();
      send(event);
    }
  });
  document.addEventListener("keydown", (event) => {
    // 다른 입력 칸(이름 바꾸기 칸 · 질문 카드 입력 · 드롭다운)에 친 'i' 는 그 칸의 글이다 — 가로채면 그 칸이 blur 로 확정됐다(검토 L-2).
    const target = event.target;
    if (isTextEntry(target)) return; // 재검토 L-f: 포커스 보호와 같은 판정
    if (optionalUi.vimModeEnabled && vimMode && document.activeElement !== input && event.key === "i" && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      vimPendingOp = "";
      vimSubMode = "insert";
      input.focus();
      syncVimUi();
    }
  });
  /*
   * 더블클릭의 둘째 클릭은 버린다 (49차 BUG-079). 중지 단추는 누르면 사라져 그 자리에 온 첨부 단추가 둘째 클릭을 받아
   * 파일 선택 창이 열렸고, 내보내기는 저장 창이 둘 떴다.
   */
  let singleShotClicked = false;
  document.addEventListener("click", (event) => {
    if (event.detail > 1 && singleShotClicked) {
      event.preventDefault();
      event.stopImmediatePropagation();
      return;
    }
    const button = event.target && event.target.closest ? event.target.closest("button") : null;
    singleShotClicked = Boolean(button && (button.id === "stopButton" || button.id === "exportButton"));
  }, true);
  sendButton.addEventListener("click", send);
  stopButton.addEventListener("click", () => {
    ConnectMessaging.post("stopGeneration");
    setSending(false);
    endStream();
  });
  vimButton.addEventListener("click", () => {
    if (!optionalUi.vimModeEnabled) {
      appendInputWarning(tt("input.vimDisabled", "VIM input mode is disabled."));
      return;
    }
    vimMode = !vimMode;
    vimSubMode = "insert";
    vimPendingOp = "";
    syncVimUi();
    input.focus();
  });
  voiceButton.addEventListener("click", () => {
    if (!optionalUi.voiceEnabled) {
      appendInputWarning(tt("input.voiceDisabled", "Voice input is disabled."));
      return;
    }
    const Recognition = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!Recognition) {
      appendInputWarning(tt("input.voiceUnavailable", "Voice input is not available in this window."));
      return;
    }
    if (!voiceRecognition) {
      voiceRecognition = new Recognition();
      voiceRecognition.continuous = false;
      voiceRecognition.interimResults = false;
      voiceRecognition.onresult = (event) => {
        const transcript = Array.from(event.results || [])
          .map((result) => result[0]?.transcript || "")
          .join(" ")
          .trim();
        input.value = [input.value, transcript].filter(Boolean).join(input.value ? " " : "");
        autosize();
      };
      voiceRecognition.onend = () => voiceButton.classList.remove("is-active");
    }
    voiceButton.classList.add("is-active");
    try {
      voiceRecognition.start();
    } catch (_error) {
      voiceButton.classList.remove("is-active");
      appendInputWarning(tt("input.voiceStartFailed", "Voice input could not start in this window."));
    }
  });
  // plan/41 Q-47: 파일 하나가 읽히지 않아도 나머지 첨부는 살리고, 못 읽은 파일만 알린다
  // (예전에는 하나만 실패해도 전체 첨부가 소리 없이 사라졌다).
  async function readAttachments(files) {
    const settled = await Promise.allSettled(files.map(readFile));
    const loaded = [];
    settled.forEach((result, index) => {
      if (result.status === "fulfilled" && result.value) {
        loaded.push(result.value);
      } else {
        appendInputWarning(ttFill("input.attachFailed", "Could not read attachment: {name}", { name: (files[index] && files[index].name) || "(unnamed)" }));
      }
    });
    return loaded;
  }
  attachButton.addEventListener("click", () => fileInput.click());
  fileInput.addEventListener("change", async () => {
    const files = Array.from(fileInput.files || []);
    const loaded = await readAttachments(files);
    pendingFiles.push(...loaded);
    fileInput.value = "";
    renderAttachments();
  });
  input.addEventListener("paste", async (event) => {
    if (!optionalUi.imagePasteEnabled) {
      return;
    }
    const clipboardFiles = Array.from(event.clipboardData?.items || [])
      .filter((item) => item.kind === "file" && item.type.startsWith("image/"))
      .map((item) => item.getAsFile())
      .filter(Boolean);
    if (clipboardFiles.length === 0) {
      return;
    }
    event.preventDefault();
    const loaded = await readAttachments(clipboardFiles);
    pendingFiles.push(...loaded);
    renderAttachments();
  });
  $("newChatButton").addEventListener("click", () => {
    // The "+" no longer starts a new chat directly — it opens the session picker so the user can
    // either load a past chat or start a fresh one.
    openSessionModal();
  });
  // Plan 62: clicking the context gauge runs /compact to shrink the working context immediately.
  const contextGaugeEl = $("contextGauge");
  if (contextGaugeEl) {
    let compactClickAt = 0;
    contextGaugeEl.addEventListener("click", () => {
      const nowTs = Date.now();
      if (nowTs - compactClickAt < 1200) return; // 연타로 /compact가 중복 큐잉되는 것 방지
      compactClickAt = nowTs;
      ConnectMessaging.post("prompt", { value: "/compact", model: modelSelect.value });
    });
  }
  $("settingsButton").addEventListener("click", () => openSettingsModal());
  $("exportButton").addEventListener("click", () => ConnectMessaging.post("exportChat"));
  $("engineButton").addEventListener("click", () => ConnectMessaging.post("pickEngine"));
  $("skillsButton").addEventListener("click", () => ConnectMessaging.post("manageSkills"));
  modeSelect.addEventListener("change", () => {
    describeSelectedMode(); // 사용자가 고른 경로 — 호스트 경로와 같은 규칙을 탄다.
    ConnectMessaging.post("modeSelected", { mode: modeSelect.value });
  });
  modelSelect.addEventListener("change", () => ConnectMessaging.post("modelSelected", { model: modelSelect.value }));
  // Plan 130: optimistic-lock (not optimistic-value) — disable immediately, but keep showing the
  // last authoritative option until the host resends state, per the no-optimistic-update contract.
  $("thinkModeSelect").addEventListener("change", (event) => {
    thinkModePending = true;
    ConnectMessaging.post("setThinkMode", { mode: event.target.value });
    renderThinkMode();
  });
  chat.addEventListener("click", (event) => {
    const button = event.target.closest("[data-copy-code]");
    if (!button) {
      return;
    }
    const code = button.parentElement.querySelector("code");
    navigator.clipboard.writeText(code ? code.innerText : "").then(() => {
      button.textContent = tt("code.copied", "Copied");
      setTimeout(() => { button.textContent = ConnectFormatter.labels.copy; }, 1000);
    });
  });

  ConnectMessaging.onMessage((msg) => {
    // Any message other than a same-key stall update finalizes the in-place card.
    if (!(msg.type === "progress" && msg.event && msg.event.updateKey)) {
      finalizeUpdateKeys();
    }
    switch (msg.type) {
      case "i18n:update":
        applyI18n(msg.bundle, msg.locale);
        renderModeSource(lastModeSource);
        break;
      case "modelsList":
        modelSelect.innerHTML = "";
        (msg.value || []).forEach((model) => {
          const option = document.createElement("option");
          option.value = model;
          option.textContent = model;
          option.selected = model === msg.selected;
          modelSelect.appendChild(option);
        });
        break;
      case "modeState":
        applyModeToSelect(msg.mode, msg.modeSource);
        break;
      case "outputVisibility":
        configureOutputVisibility(msg.value);
        break;
      case "optionalUi":
        configureOptionalUi(msg.value);
        break;
      case "restoreMessages": {
        const unsent = unsentBubbles();
        resetOutputSequence();
        resetAssistantPanel();
        resetCardCounters();
        forgetPendingPrompts();
        chat.innerHTML = "";
        if (msg.value && msg.value.length) {
          document.body.classList.remove("is-empty");
          msg.value.forEach((item) => addRestoredMessage(item));
          if (typeof msg.estimatedTokens === "number" && msg.estimatedTokens > 0) {
            contextUsedTokens = msg.estimatedTokens;
            updateContextGauge();
          }
        } else {
          document.body.classList.add("is-empty");
          chat.innerHTML = welcomeHtml();
          contextUsedTokens = 0;
          updateContextGauge();
        }
        scrollToBottomForUser(); // 대화를 새로 그렸다 — 자동 스크롤이 꺼져 있어도 끝에서 시작한다.
        if (msg.notice) appendHostNotice(msg.notice);
        restoreUnsentBubbles(unsent);
        break;
      }
      case "clearChat": {
        const unsent = unsentBubbles();
        resetOutputSequence();
        resetAssistantPanel();
        resetCardCounters();
        forgetPendingPrompts();
        document.body.classList.add("is-empty");
        chat.innerHTML = welcomeHtml();
        setAutoScrollPaused(false);
        restoreUnsentBubbles(unsent);
        break;
      }
      case "sessionTitle":
        renderChatTitle(msg.title);
        break;
      case "sessionRenameFailed":
        // 이름 바꾸기 실패는 대화의 오류가 아니다 — 실행 중인 답을 끊거나 대화에 오류 카드를 남기지 않고 선택기 안에 알린다(재검토 M-B).
        releasePendingRename();
        if (!showSessionNotice(msg.message || t("sessions.renameFailed"))) appendHostNotice(msg.message || t("sessions.renameFailed"), true);
        break;
      case "sessionNotice":
        if (!showSessionNotice(msg.message)) appendHostNotice(msg.message, true);
        break;
      case "sessionList":
        sessionRenameSupported = msg.renameSupported === true;
        renamePending = false;
        {
          // 목록의 지금 대화(`active`)가 곧 지금 대화의 이름이다 — VS2022 는 실행이 끝날 때 목록을 다시 받아 머리글을 맞춘다(사용자 결정 L-5).
          const active = Array.isArray(msg.sessions) ? msg.sessions.find((item) => item && item.active) : null;
          if (active) renderChatTitle(active.title);
        }
        renderSessionList(Array.isArray(msg.sessions) ? msg.sessions : [], msg.notice);
        break;
      case "focusInput":
        // 대기하던 지시가 돌아올 때는 첨부도 함께 온다 — 지금 붙여 둔 것 앞에, 대기한 순서대로 놓는다 (49차 BUG-033).
        if (Array.isArray(msg.restoreFiles) && msg.restoreFiles.length) {
          pendingFiles = [...msg.restoreFiles, ...pendingFiles];
          renderAttachments();
          if (!msg.restoreText && !msg.notice) break;
        }
        // 보내지 못한 글을 입력칸으로 되돌린다 — 그 사이 친 글이 있으면 그 앞에 놓는다. 사용자가 부른 것이 아니라 포커스는 옮기지 않는다 (2026-11-04 QA BUG-013 · BUG-017).
        if (msg.restoreText) {
          dropReturnedBubbles(msg.restoreText, msg.restoredPromptIds);
          releaseReturnedContinue(msg.restoreText);
          input.value = input.value.trim() ? `${msg.restoreText}\n\n${input.value}` : msg.restoreText;
          autosize();
          if (msg.notice) appendHostNotice(msg.notice, msg.transient);
          break;
        }
        // 호스트 안내만 — 오류가 아니므로 `error`(빨간 카드 · 실행 표시 끔)로 보내지 않고 포커스도 옮기지 않는다 (2026-11-04 QA BUG-009, VS2022).
        if (msg.notice) {
          appendHostNotice(msg.notice, msg.transient);
          break;
        }
        // 사용자가 직접 부른 것(Focus Chat 명령 · 창 열기 · 대화 바꾸기)이라 고른 글이 있어도 입력칸으로 간다 (독립 검토 MEDIUM).
        input.focus();
        break;
      case "injectPrompt": {
        if (sending) {
          ConnectMessaging.post("queuePrompt", {
            value: msg.value || "",
            model: modelSelect.value,
            files: [],
            mode: "queue"
          });
          break;
        }
        // 다시 생성 · 선택 코드 질문은 사용자가 쓰던 것이 아니다 — 작성 중인 글과 대기 첨부는 빼 두었다가 되돌린다.
        const draftText = input.value;
        const draftFiles = pendingFiles;
        pendingFiles = [];
        input.value = msg.value || "";
        autosize();
        send({ shiftKey: false, metaKey: false, ctrlKey: false });
        pendingFiles = draftFiles;
        renderAttachments();
        input.value = draftText;
        autosize();
        break;
      }
      case "init":
      case "settingsChanged":
        if (msg.optionalUi) {
          configureOptionalUi(msg.optionalUi);
        }
        if (msg.activeProfile) {
          modelSelect.innerHTML = "";
          const option = document.createElement("option");
          option.value = msg.activeProfile.model || "";
          option.textContent = msg.activeProfile.model || "model";
          option.selected = true;
          modelSelect.appendChild(option);
          /*
           * 얼굴은 마크업이 갖고, 여기서는 **툴팁만** 갱신한다 (13회차 R13-4).
           *
           * 이 자리에 `textContent = "~"` 가 있었다. 1.5.31이 버튼 얼굴 10개를 이모지로 바꿀
           * 때 마크업 두 벌은 고쳤는데 이 줄이 프로필 갱신마다 되돌려서, 화면에서는 이
           * 버튼만 `~` 로 남았다 — 실제 확장을 띄워 보고서야 드러났다.
           *
           * 1.5.28의 aria-label 이 "렌더되지 않는 파일만 고쳐진" 것과 같은 부류이고,
           * 그것을 고치면서 다시 같은 실수를 한 것이다. 마크업이 이미 얼굴을 갖고 있으므로
           * 여기서 할 일은 툴팁뿐이다.
           */
          /*
           * 폴백만 영어로 남아 있었다 (QA v54). 프로필 이름이 있으면 그것이 더 쓸모 있으므로
           * 마크업에는 `data-i18n-title` 을 두지 않는다 — 두면 번역 패스가 이 정보를 덮는다.
           * 번역이 필요한 것은 이름을 모를 때 내는 이 한 단어뿐이다.
           */
          $("engineButton").title = [msg.activeProfile.label, msg.activeProfile.model].filter(Boolean).join(" - ") || t("action.profile");
        }
        /* 모드를 싣지 않은 `settingsChanged`(사고 수준 등)가 선택을 EDIT 으로 바꾸지 않게 한다. */
        if (msg.type === "init" || msg.mode !== undefined) applyModeToSelect(msg.mode, msg.modeSource);
        if (msg.thinkMode) renderThinkMode(msg.thinkMode);
        // Plan 62: learn the context-window limit so the gauge has a denominator before any usage.
        // Plan 167 F-12: a run's reported window wins for the same profile; switching profile drops it.
        if (msg.activeProfile) contextProfileEngine = typeof msg.activeProfile.engine === "string" ? msg.activeProfile.engine : "";
        const profileKey = msg.activeProfile ? `${msg.activeProfile.id || ""}\u0000${msg.activeProfile.model || ""}` : contextProfileKey;
        if (profileKey !== contextProfileKey) {
          contextProfileKey = profileKey;
          contextMaxFromRun = false;
          contextWindowSource = "";
          contextWindowState = "";
        }
        if (!contextMaxFromRun && typeof msg.contextMaxTokens === "number" && msg.contextMaxTokens > 0) {
          contextMaxTokens = msg.contextMaxTokens;
          updateContextGauge();
        }
        break;
      case "configNotice":
        renderConfigNotice(msg.changes || []);
        break;
      case "sessionRestored": {
        /*
         * chat 을 비우는 다른 두 자리(restoreMessages · clearChat)처럼 실행 상태도 비운다 (검토 L-5). 비우지 않으면
         * `streamEl` 이 떨어진 article 을 가리킨 채 남아, 다음 `streamStart` 가 새 article 을 만들지 않고 그 답이
         * 화면 밖에 그려졌다.
         */
        // `/undo` · `/redo` 가 세션을 되감았고 그 턴이 화면에 있으면 표시만 바꾼다 — 다시 그리지 않는다 (V-BUG-004).
        if (msg.rewind && applySessionRewind(msg.rewind)) break;
        // 다른 대화로 바뀌었다 — 그 대화의 이름(빈 글이면 앱 이름). `title` 필드가 없는 옛 호스트면 머리글을 그대로 둔다(재검토 L-k).
        if (msg.title !== undefined) renderChatTitle(msg.title);
        const unsent = unsentBubbles();
        resetOutputSequence();
        resetAssistantPanel();
        resetCardCounters();
        forgetPendingPrompts();
        chat.innerHTML = "";
        if (msg.messages && msg.messages.length) {
          document.body.classList.remove("is-empty");
          msg.messages.forEach((item) => addRestoredMessage(item));
          if (typeof msg.estimatedTokens === "number" && msg.estimatedTokens > 0) {
            contextUsedTokens = msg.estimatedTokens;
            updateContextGauge();
          }
        } else {
          document.body.classList.add("is-empty");
          chat.innerHTML = welcomeHtml();
          contextUsedTokens = 0;
          updateContextGauge();
        }
        scrollToBottomForUser();
        restoreUnsentBubbles(unsent);
        break;
      }
      case "runtimeEvent":
        renderLegacyRuntimeEvent(msg.event);
        break;
      case "slashResult":
        // 실행 중에 답한 명령 (2026-11-04 QA BUG-015): 도는 턴의 묶음에 넣으면 방금 친 말풍선 **위에** 붙어 보이지 않는다. 대화 맨 아래에 놓고 실행 상태는 건드리지 않는다.
        if (msg.result && msg.result.kind === "text" && !msg.result.text && !(Array.isArray(msg.result.actions) && msg.result.actions.length)) {
          // 보여 줄 글이 없는 결과(이미 카드로 안내한 이벤트 · 다시 돌릴 프롬프트)는 카드 없이 실행 표시만 끈다 (4차 QA Q4-09).
          if (!msg.keepSending) setSending(false);
        } else if (msg.keepSending) {
          const busyAnswer = document.createElement("div");
          busyAnswer.className = `task-output busy-answer${msg.result && msg.result.kind === "error" ? " failed" : ""}`;
          busyAnswer.textContent = legacySlashText(msg.result);
          chat.appendChild(busyAnswer);
          scrollToBottom();
        } else {
        setSending(false);
        appendTaskEntry(tt("card.slashCommand", "Slash command"), { key: `slash-${Date.now()}`, status: msg.result && msg.result.kind === "error" ? "failed" : "completed", kind: "user-message" });
        {
          const slashOutput = appendTaskOutput(`${outPrefix()}${legacySlashText(msg.result)}`, { className: msg.result && msg.result.kind === "error" ? "error-output" : "user-message-output", status: msg.result && msg.result.kind === "error" ? "failed" : "completed", kind: "user-message" });
          // 오류 결과 뒤에 따라오는 호스트의 종료 코드 안내는 이 카드의 상세로 접힌다 (Q4-32).
          if (slashOutput && msg.result && msg.result.kind === "error") lastErrorCard = { entry: null, output: slashOutput, message: legacySlashText(msg.result), absorbs: true };
          /*
           * 안내가 있는 자리에 **그 안내를 실행하는 버튼**을 붙인다 (QA v58, 사용자 요청).
           *
           * 실측: autopilot 이 "이미 다른 목표의 드라이브가 있다 — /cancel 을 쓰라" 고
           * 정확히 알려줬는데, 사용자가 `/cancle` 로 한 글자 틀려 또 막혔다. 문구가 옳아도
           * 손으로 다시 쳐야 하면 거기서 왕복이 하나 더 생긴다.
           *
           * 라벨은 키로 오므로 여기서 `t()` 로 푼다 — 언어를 바꾸면 다음 카드부터 반영된다.
           */
          const slashActions = msg.result && Array.isArray(msg.result.actions) ? msg.result.actions : [];
          if (slashOutput && slashActions.length) {
            appendActionButtons(slashOutput, slashActions.map((action) => ({
              label: t(action.labelKey),
              busy: t(action.busyKey),
              command: action.command,
            })));
          }
        }
        }
        break;
      case "incompleteRun":
        appendContinueAction({ taskId: msg.runId, stopReason: msg.stopReason || "incomplete", hint: msg.hint, continuationPrompt: continuationPromptFor(msg.stopReason) });
        break;
      case "queue":
        // 중지 버튼은 `streamEnd` 없이 대기열 상태만 보낼 수 있다.
        if (msg.running === false) closeOpenAgentCards();
        setQueueState(msg);
        break;
      case "streamStart":
        setSending(true);
        if (Array.isArray(msg.promptIds)) {
          // 이 실행이 처리하는 지시의 id 로 정한다 (R183-07) — `beginOwnedRun`.
          hostSendsPromptIds = true;
          beginOwnedRun(msg.promptIds.filter((id) => typeof id === "string"));
        } else {
          // 옛 호스트: 대기하던 지시가 돈다 — 표시를 떼고, 그 답은 말풍선 아래 새 묶음에 그린다.
          releaseQueuedBubbles();
          if (!streamEl || userBubbleAfterStream()) startStream({ forceNew: true });
        }
        runInFlight = true;
        lastRunStreamEl = streamEl;
        // 실행 단위의 기억은 실행마다 새로 — 자동 이어쓰기는 같은 묶음을 쓰지만 다른 실행이다 (V-BUG-001 · V-BUG-003).
        runFinalizedResponseEl = null;
        runResponseEls = [];
        lastFailureMessage = null;
        lastErrorCard = null;
        dropTransientNotices();
        break;
      case "progress":
        renderProgress(msg.event);
        break;
      case "streamChunk":
        appendAssistantOutput(msg.value || "");
        break;
      case "reasoningChunk":
        appendReasoning(msg.value || "");
        break;
      case "streamReplace":
        replaceAssistantOutput(msg.rawText || "", msg.replacement || "");
        break;
      case "finalAnswer":
        setFinalAnswer(msg.value || "");
        break;
      case "streamEnd":
        closeOpenAgentCards();
        runInFlight = false;
        dropTransientNotices();
        tagTurnCheckpoint(msg.checkpointId);
        endStream(msg.regenerationId);
        break;
      case "usage":
        renderUsage(msg);
        break;
      case "retry":
        renderRetry(msg.event);
        break;
      case "recovery":
        renderRecovery(msg.event);
        break;
      case "contextWindow":
        renderContextWindow(msg.event);
        break;
      case "promptDelivery":
        renderPromptDelivery(msg.event);
        break;
      case "failure":
        renderFailure(msg.event);
        break;
      case "taskState":
        renderTaskState(msg.event);
        break;
      case "agentStatus":
        renderAgentStatus(msg.event);
        break;
      case "goal":
        renderGoalEvent(msg.event);
        break;
      case "plan":
        renderPlanEvent(msg.event);
        break;
      case "multi-edit":
        renderMultiEditEvent(msg.event);
        break;
      case "workflow":
        renderWorkflowStatus(msg.workflows);
        break;
      case "laneEvent":
        renderLaneEvent(msg.event);
        break;
      case "userMessage":
        renderUserMessage(msg.event);
        break;
      case "userQuestion":
        renderUserQuestion(msg.event);
        break;
      case "userQuestionCanceled": {
        const record = questionEls.get(msg.requestId);
        if (record && !isQuestionSettled(record)) {
          setQuestionState(record, "canceled", `${outPrefix()}${tt("question.canceled", "Question canceled — no answer was given.")}`);
        }
        break;
      }
      case "toolStart":
        renderToolStart(msg.toolUse);
        break;
      case "toolEnd":
        renderToolEnd(msg.toolUse, msg.result);
        break;
      case "permissionPreparing":
        break;
      case "permissionRequest":
        renderPermissionRequest(msg.request);
        break;
      case "permissionResolved":
        renderPermissionResolved(msg);
        break;
      case "permissionDenied":
        renderPermissionDenied(msg);
        break;
      case "permissionCanceled":
        renderPermissionCanceled(msg);
        break;
      case "error":
        // 이름 바꾸기를 보낸 뒤 호스트가 실패를 알렸다 — 이름 칸을 거두고 목록으로(검토 L-6: 칸이 편집 중인 채 멈추지 않게).
        releasePendingRename();
        endStream();
        /*
         * 방금 그린 실패 카드와 같은 말이면 또 붙이지 않는다 (QA 2026-10-22, V-BUG-003). 엔진은 provider 실패를 `failure`
         * (분류된 원인)와 `error`(실행을 멈춘 오류)로 두 번 내고 둘은 같은 문장이다 — 모델이 없어 실패한 첫 질문에 같은
         * 오류 카드가 두 장 떴다. 실패 카드가 숨김 설정으로 그려지지 않았으면 이 카드가 유일한 표시이므로 그린다.
         */
        if (msg.message && msg.message === lastFailureMessage) break;
        // 앞에 오류 카드가 이미 있으면 호스트의 "엔진이 종료 코드 N 로 끝났습니다" 는 새 카드 없이 접힌 상세로만 둔다 (Q4-32).
        // 종료 코드 줄도 상세에 남긴다 — 숫자가 화면에서 사라지지 않게. 무관한 도구 실패 카드에는 합치지 않는다 (독립 검토 B-M1).
        if (msg.message && ENGINE_EXIT_NOTICE.test(msg.message) && lastErrorCard && lastErrorCard.absorbs && lastErrorCard.output.isConnected) {
          addErrorDetails(lastErrorCard.output, msg.message.trim());
          break;
        }
        if (msg.cause) {
          renderFriendlyError(msg.message || t("error.generic"), msg.cause);
          break;
        }
        appendErrorOutput(msg.message || t("error.generic"), msg.stopReason === "aborted" || msg.stopReason === "max-iterations", msg.stopReason === "max-iterations" ? "paused" : "stopped");
        break;
    }
  });

  function renderLegacyRuntimeEvent(event) {
    if (!event) {
      return;
    }
    switch (event.type) {
      case "text-delta":
        appendAssistantOutput(event.text || "");
        break;
      case "reasoning-delta":
        appendReasoning(event.text || "");
        break;
      case "message-stop":
        // Modern host always sends streamEnd in its finally block.
        // For legacy paths that only emit runtimeEvent without streamEnd, fall back to endStream
        // so the UI doesn't get permanently stuck with stream-active and sending=true.
        if (streamEl) endStream();
        break;
      case "usage":
        renderUsage(event.usage || event);
        break;
      case "tool-call":
        renderToolStart({ id: event.toolCallId, name: event.name, input: event.input });
        break;
      case "tool-result":
        renderToolEnd({ id: event.toolCallId, name: event.name, input: {} }, { ok: true, content: stringify(event.result), data: event.result });
        break;
      case "tool-error":
        renderToolEnd({ id: event.toolCallId, name: event.name, input: {} }, { ok: false, content: event.message, data: event.result && typeof event.result === "object" ? event.result : { message: event.message } });
        break;
      case "permission-request":
        renderPermissionRequest({
          requestId: event.requestId,
          reason: event.reason,
          detail: stringify(event.input),
          toolUse: { id: event.requestId, name: event.tool, input: event.input }
        });
        break;
      case "permission-result":
        renderPermissionResolved({ requestId: event.requestId, decision: event.approved ? "allowOnce" : "deny" });
        break;
      case "user-question":
        renderUserQuestion({ requestId: event.questionId, question: event.question, options: event.choices, status: "paused" });
        break;
      case "user-answer":
        if (event.answered) {
          setQuestionState(questionEls.get(event.questionId), "completed", `${outPrefix()}${tt("question.answeredNoText", "Answered.")}`);
        } else {
          setQuestionState(questionEls.get(event.questionId), "canceled", `${outPrefix()}${event.reason || tt("question.noAnswer", "No answer provided.")}`);
        }
        break;
      case "retry":
        renderRetry({ attempt: event.attempt, errorSummary: event.message });
        break;
      case "error":
        setSending(false);
        appendErrorOutput(event.message);
        break;
      case "status":
        if (event.updateKey) {
          // In-place update: find/create a single DOM element for this key and update its text.
          let el = updateKeyEls.get(event.updateKey);
          if (!el) {
            ensureOutputSequence();
            el = document.createElement("div");
            el.className = "task-entry running";
            el.setAttribute("data-aux", "");
            el.innerHTML = `<span class="task-entry-label" data-i18n="label.task">${t("label.task")}</span><span class="task-entry-title"></span>`;
            outputSequenceEl.appendChild(el);
            updateKeyEls.set(event.updateKey, el);
            scrollToBottom();
          }
          el.querySelector(".task-entry-title").textContent = event.message;
        } else {
          renderProgress({ taskId: event.runId, stage: event.message, status: "running", detail: event.message });
        }
        break;
      case "session":
        renderTaskState({ itemType: "session", id: event.sessionId, action: event.action, status: "completed", detail: event.action });
        break;
      case "goal":
        renderGoalEvent({ goalId: event.goalId || event.runId, status: event.status, detail: event.message });
        break;
      case "plan":
        renderPlanEvent({ planId: event.planId || event.runId, phaseId: event.phaseId, status: event.status, detail: event.message });
        break;
    }
  }

  function legacySlashText(result) {
    if (!result) return "";
    if (result.kind === "text") return result.text || "";
    if (result.kind === "error") return result.message || "";
    return stringify(result.value || result);
  }

  function setQueueState(message = {}) {
    const running = Boolean(message.running);
    // SH-01(코드감사 2026-12-01): 엔진이 streamEnd 없이 죽으면(크래시) `runInFlight` 는 그걸로만
    // 꺼지므로 영구 true 로 남아, 복구 뒤 새 프롬프트를 보내도 죽은 말풍선 아래에 자리만
    // 만들고(L3802 분기) 새 스트림을 시작하지 않는다. 호스트가 "아무것도 안 돈다"(running:false)
    // 고 말하면 그 자체가 진실이므로 여기서도 같이 꺼 둔다.
    if (!running) runInFlight = false;
    const queued = Number.isFinite(Number(message.queued)) ? Math.max(0, Number(message.queued)) : 0;
    const runLbl = tt("status.running", "running");
    const qLbl = queued ? tt("status.queue", "queue: {0}").replace("{0}", String(queued)) : "";
    const text = running ? `${runLbl}${qLbl ? ` · ${qLbl}` : ""}` : qLbl;
    let chip = $("queueChip");
    if (!chip) {
      chip = document.createElement("span");
      chip.id = "queueChip";
      chip.className = "status-pill";
      // Place chip after the thin progress bar, not inside it
      statusBar.insertAdjacentElement("afterend", chip);
    }
    chip.textContent = text;
    chip.style.display = text ? "inline-block" : "none";
    setSending(running);
    /*
     * 드라이브가 끝났다 — 아직 시작하지 않은 말풍선을 정리한다(2차 검토 N1 안전망). 지시 id 를 아는 호스트는 드라이브 끝에만
     * `driveEnded` 를 싣는다(VS2022 CLI 는 실행 사이에도 `running:false` 를 보낸다). 모르는 옛 호스트는 `running:false · queued:0` 을 끝으로 읽는다.
     */
    if (!running && queued === 0 && (message.driveEnded === true || !hostSendsPromptIds)) settleUnstartedBubbles();
  }

  function stringify(value) {
    return typeof value === "string" ? value : JSON.stringify(value, null, 2);
  }
})();
