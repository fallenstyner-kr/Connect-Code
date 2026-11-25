import { renderWebviewHtml } from "../ui/webview/WebviewHtml.js";
import { webviewI18nBundle, resolveLanguageSetting } from "../i18n/index.js";
import { activeProfile, type ConnectSettings } from "../config/schema.js";
import { resolveThinkModeViewState } from "../ui/ThinkModeViewState.js";
import { gaugeFallbackMaxTokens, optionalUiForWebview, outputVisibilityForWebview } from "../ui/host/WebviewState.js";
import { CONNECT_CODE_VERSION } from "../version.js";

/**
 * 웹뷰 페이지를 표준 출력으로 낸다 — Plan 141 ②-A.
 *
 * ## 왜 CLI 가 이것을 내나
 *
 * VS2022 확장은 엔진에 자식 프로세스로 닿는다(Plan 134 D-1). 그 확장이 채팅 화면을
 * 그리려면 마크업이 필요한데, **C# 이 마크업을 갖게 하면 사본이 하나 더 생긴다.**
 *
 * 이 저장소는 그 사고를 이미 겪었다. `src/ui/webview/index.html` 과 `WebviewHtml.ts` 가
 * 같은 화면을 두 번 적고 있었고, 1.5.22 가 `data-i18n-aria-label` 을 **`index.html` 에만**
 * 더했다 — 고친 것으로 기록됐지만 화면에는 도달하지 않았다(실제로 렌더되는 것은
 * `WebviewHtml.ts` 뿐이다). `test/webview-i18n-parity.test.ts` 머리말이 그 일을 적어 두었다.
 *
 * 그래서 마크업의 출처를 하나로 둔다. 네 번째 호스트는 그것을 **받아 쓴다.**
 *
 * ## 자산은 왜 따로인가
 *
 * `main.js`·`main.css`·`messaging.js`·`formatter.js` 는 호스트가 직접 서빙한다
 * (WebView2 는 가상 호스트 매핑, VS Code 는 `asWebviewUri`). 여기서는 그 주소를 받아
 * 페이지에 박아 줄 뿐이다 — 파일 내용을 인라인하면 4,000줄이 매 실행마다 파이프를 지난다.
 */
export interface UiHtmlOptions {
  /** 자산이 서빙되는 기준 주소. 끝의 `/` 는 있어도 없어도 된다. */
  assetBase: string;
  /**
   * CSP `default-src` 등에 들어갈 출처. 보통 `assetBase` 의 출처와 같다.
   * 주지 않으면 `assetBase` 에서 유도한다.
   */
  cspSource?: string;
  nonce?: string;
}

/** `https://host/a/` + `main.js` → `https://host/a/main.js` (슬래시를 겹치지 않는다) */
function join(base: string, file: string): string {
  return `${base.replace(/\/+$/, "")}/${file}`;
}

/**
 * 주소에서 출처만 뽑는다.
 *
 * CSP 에 경로까지 넣으면 그 경로 **밑의 것만** 허용되는데, 호스트마다 자산을 어디에 두는지가
 * 달라 조용히 막히기 쉽다. 막히면 화면은 뜨는데 스타일이 없는 상태가 되고, 그것은 결함처럼
 * 보이지 않는다 — 그냥 못생긴 화면으로 보인다.
 */
function originOf(url: string): string {
  try {
    return new URL(url).origin;
  } catch {
    // 상대 주소를 준 호스트도 있을 수 있다. 그때는 그대로 쓴다 — 여기서 추측하지 않는다.
    return url;
  }
}

export function renderUiHtml(options: UiHtmlOptions): string {
  const base = options.assetBase;
  return renderWebviewHtml({
    cspSource: options.cspSource ?? originOf(base),
    styleUri: join(base, "main.css"),
    messagingUri: join(base, "messaging.js"),
    formatterUri: join(base, "formatter.js"),
    mainUri: join(base, "main.js"),
    agentManagerUri: join(base, "agentManagerModal.js"),
    ...(options.nonce ? { nonce: options.nonce } : {}),
  });
}

/**
 * 웹뷰가 쓸 번역 번들 — Plan 141 ②-A.
 *
 * 웹뷰는 뜨자마자 `i18n:get` 을 보내고, 호스트가 `i18n:update` 로 답해야 화면이 그 언어가
 * 된다. 답하지 않으면 마크업에 박힌 영어가 그대로 남는다 — <b>고장처럼 보이지 않는다.</b>
 * 한국어 사용자에게는 그냥 "번역이 안 된 확장" 으로 보인다.
 *
 * 번들을 C# 이 갖지 않는 이유는 마크업과 같다. 문자열 수백 개를 옮겨 적으면 사본이 되고,
 * 새 문자열이 생길 때마다 네 번째 호스트만 조용히 낡는다.
 *
 * `locale` 을 함께 내는 이유는 12회차 R12-7 이다 — 번들만 보내면 웹뷰가 문자열은 골라
 * 쓰면서 날짜·시각은 OS 로캘로 짓고, 그러면 한 줄 안에서 언어가 섞인다("영어 라벨 옆의
 * 오후 07:45").
 */
export function renderUiI18n(settings: ConnectSettings, hostLanguage?: string): string {
  /*
   * `auto` 를 푸는 호스트 값은 **호스트만 안다.** `src/ui/hostLanguage.ts` 는 그것을
   * `vscode.env.language` 에서 읽는데, 그 파일은 `vscode` 를 import 하므로 CLI 가 부를 수
   * 없다(그 파일 머리말이 "해석 자체는 코어의 순수 함수가 한다" 고 적어 둔 이유다).
   *
   * 그래서 네 번째 호스트는 자기 값을 넘긴다 — VS 의 UI 문화권이다. 넘기지 않으면
   * `resolveLanguageSetting` 이 `auto` 를 영어로 떨어뜨린다, VS Code 가 그랬던 것처럼.
   */
  const locale = resolveLanguageSetting(settings.language, hostLanguage);
  return JSON.stringify({
    type: "i18n:update",
    bundle: webviewI18nBundle(locale),
    locale,
  });
}

/**
 * 웹뷰 헤더가 필요로 하는 첫 상태 — Plan 141 ②-B.
 *
 * `init` 이 없으면 모델 드롭다운이 **비어 있다.** 전송 자체는 되지만 화면이 어느 프로필에
 * 붙어 있는지 말하지 않으므로, 사용자는 자기가 무엇에 말을 걸고 있는지 모른 채 보내게 된다.
 *
 * 프로필을 C# 이 조립하지 않고 엔진이 내는 이유: 활성 프로필 결정은
 * `activeProfile(settings)` 한 곳에 있고, 그 규칙(프로필 목록·활성 id·일회성 덮어쓰기)을
 * 옮겨 적으면 네 번째 호스트만 다른 프로필을 보여 주는 날이 온다.
 */
export function renderUiInit(settings: ConnectSettings): string {
  const profile = activeProfile(settings);
  return JSON.stringify({
    type: "init",
    activeProfile: { id: profile.id, label: profile.label, engine: profile.engine, model: profile.model },
    mode: settings.mode,
    version: CONNECT_CODE_VERSION,
    contextMaxTokens: gaugeFallbackMaxTokens(settings),
    /*
     * Plan 141 ②-D: Think 선택기의 **자물쇠를 푸는 열쇠**다.
     *
     * 웹뷰는 사용자가 단계를 바꾸면 그 칸을 곧바로 잠그고, 호스트가 권위 있는 상태를
     * 되보낼 때까지 기다린다(Plan 130 의 "낙관적 잠금, 낙관적 값 아님" 계약). 호스트가
     * 되보내지 않으면 **그 칸은 영원히 잠긴 채로 남는다.**
     *
     * 계산은 엔진이 한다 — 어떤 단계가 가능한지는 Smart Router 후보와 훅 게이트를 봐야
     * 알 수 있고, 웹뷰는 `activeProfile.engine` 밖에 모른다.
     */
    thinkMode: resolveThinkModeViewState(settings),
    // 꺼 둔 입력 기능의 버튼이 뜨지 않게 한다. 보내지 않으면 웹뷰가 자기 기본값으로 그리고,
    // 그러면 누를 수 있는데 아무 일도 없는 버튼이 생긴다.
    optionalUi: optionalUiForWebview(settings),
  });
}

/**
 * 헤더 상태가 바뀌었다고 알린다 — Plan 141 ②-D 후속.
 *
 * 내용은 `init` 과 같다. 웹뷰도 두 타입을 같은 갈래에서 처리한다. 그래도 따로 내는 이유는
 * **읽는 사람 때문**이다 — 로그에 `init` 이 여러 번 찍히면 창이 여러 번 열린 것처럼 보이고,
 * 무엇이 갱신을 일으켰는지 추적할 수 없다.
 */
export function renderUiSettingsChanged(settings: ConnectSettings): string {
  const profile = activeProfile(settings);
  return JSON.stringify({
    type: "settingsChanged",
    activeProfile: { id: profile.id, label: profile.label, engine: profile.engine, model: profile.model },
    mode: settings.mode,
    contextMaxTokens: gaugeFallbackMaxTokens(settings),
    thinkMode: resolveThinkModeViewState(settings),
    optionalUi: optionalUiForWebview(settings),
  });
}

/** 어떤 카드를 접어 둘 것인가 — 설정에서 곧바로 나온다. */
export function renderUiOutputVisibility(settings: ConnectSettings): string {
  return JSON.stringify({ type: "outputVisibility", value: outputVisibilityForWebview(settings) });
}

/** 어떤 입력 버튼을 보일 것인가(음성·VIM·이미지 붙여넣기). */
export function renderUiOptionalUi(settings: ConnectSettings): string {
  return JSON.stringify({ type: "optionalUi", value: optionalUiForWebview(settings) });
}

/**
 * 설정이 이번 실행에 어떻게 반영되는지 한 줄로 — Plan 141 ②-D 후속.
 *
 * 호스트가 설정을 바꿨을 때 웹뷰에 띄우는 알림이다. 무엇이 바뀌었는지 사람이 읽을 문장으로
 * 받는다 — 여기서 만들어 내면 호스트마다 다른 문장이 되고, 그러면 같은 변경이 창마다 다르게
 * 설명된다.
 */
export function renderUiConfigNotice(changes: readonly string[]): string {
  return JSON.stringify({ type: "configNotice", changes: changes.filter((item) => item.trim().length > 0) });
}

/**
 * 헤더가 현재 모드를 말하게 한다 — Plan 141 ②-D.
 *
 * `init` 에도 `mode` 가 있지만 `modeState` 는 모드 하나만 바뀌었을 때 쓰는 가벼운 갱신이다.
 * 둘 다 같은 셀렉터를 움직이므로, 내보내는 쪽에서 굳이 가려 쓰지 않고 함께 낸다.
 */
export function renderUiModeState(settings: ConnectSettings): string {
  return JSON.stringify({ type: "modeState", mode: settings.mode });
}

/** 웹뷰의 `getModels` 에 답할 목록. 설정이 아는 모델만 낸다 — 공급자 조회는 ②-D 에서. */
/**
 * 화면의 모델 드롭다운에 무엇을 넣을지 — Plan 157 ①.
 *
 * ## 왜 함수로 뺐나
 *
 * VS Code 는 `SidebarChatProvider.postModelsList()` 에서 provider 에게 물어본 목록을 쓰고,
 * VS2022 는 `renderUiModels(settings)` 로 **설정 프로필만** 보고 있었다. 그래서 사용자 보고:
 *
 *   "서버 연결시에 없는 모델일 경우에 모델 변경 및 리스트 출력이 안된다"
 *
 * 설정 모델이 `llama3` 이고 서버가 `qwen_3.8` 만 제공하면, VS2022 의 드롭다운에는 `llama3`
 * 하나만 뜬다. 화면 어디에도 실제 모델이 없으니 **바꿀 방법이 없다.** VS Code 에서는 같은
 * 상황에 서버 목록이 떠서 그냥 고르면 됐다.
 *
 * 규칙을 두 벌로 두면 이렇게 갈린다. 그래서 판정은 여기 하나만 두고, 두 호스트가 **목록을
 * 구해 오는 일**만 각자 한다(그쪽은 호스트마다 다를 수밖에 없다 — VS Code 는 인프로세스,
 * VS2022 는 CLI 자식 프로세스).
 *
 * ## 규칙
 *
 *   · 서버가 목록을 주면 **그것을 쓴다** — 화면에 없는 모델은 고를 수 없기 때문이다.
 *   · 못 주면(미지원·연결 실패) 설정 프로필로 돌아간다 — 빈 드롭다운보다 낫다.
 *   · 고른 값은 설정 모델이 목록에 있을 때만 그것, 없으면 첫 번째다. 목록에 없는 이름을
 *     선택값으로 두면 드롭다운이 빈 칸으로 보이고, 사용자는 무엇에 말을 거는지 모른다.
 */
export function modelsListPayload(
  settings: ConnectSettings,
  providerModels: readonly string[],
): { value: string[]; selected: string | undefined } {
  const profile = activeProfile(settings);
  const configured = settings.profiles.filter((item) => item.engine === profile.engine).map((item) => item.model);
  const served = [...new Set(providerModels.filter(Boolean))];
  const models = served.length > 0
    ? served
    : [...new Set([profile.model, ...configured].filter(Boolean))] as string[];
  const selected = profile.model && models.includes(profile.model) ? profile.model : models[0];
  return { value: models, selected };
}

export function renderUiModels(settings: ConnectSettings, providerModels: readonly string[] = []): string {
  return JSON.stringify({ type: "modelsList", ...modelsListPayload(settings, providerModels) });
}
