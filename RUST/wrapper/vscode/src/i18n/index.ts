import type { LanguageSetting, OutputLanguageSetting } from "../config/schema.js";
import { en } from "./en.js";
import { ko } from "./ko.js";

export { localizeRuntimeMessage } from "./runtimeMessages.js";

export type I18nBundle = Record<string, string>;

/** A language that has actually been decided — no `auto` left to resolve. */
export type ResolvedLanguage = "ko" | "en";

/**
 * Turn the `auto` setting into a real language, using the locale the host reports.
 *
 * ## 왜 여기에서 해석하지 않고 인자로 받는가
 *
 * 설정 설명은 두 언어 모두 "auto는 호스트 환경을 따릅니다"라고 적는데, 10회차 R10-3의
 * 실측은 **`vscode.env.language`가 저장소 어디에서도 읽히지 않는다**는 것이었다(전수 grep
 * 0건). 즉 `auto`는 구현된 적이 없고 언제나 영어였다.
 *
 * 그런데 이 모듈은 **코어**다 — CLI와 VSIX가 함께 쓰고, `vscode`를 import하는 순간 CLI가
 * 죽는다. 그래서 호스트가 자기 로캘을 알려 주고, 해석은 여기서 순수하게 한다.
 *
 * 아래 `webviewI18nBundle`과 `localizeRuntimeMessage`의 계약은 **바뀌지 않는다**:
 * `"ko"`면 한국어, 나머지는 영어. `auto`가 그 함수들까지 도달했다는 것은 아무도 해석하지
 * 않았다는 뜻이고, 그때 영어가 안전한 기본값이다.
 *
 * 판정은 접두사로 한다. VS Code는 `ko`를, OS는 `ko-KR`이나 `ko_KR.UTF-8`을 준다.
 */
export function resolveLanguageSetting(
  setting: LanguageSetting | OutputLanguageSetting | undefined,
  hostLocale: string | undefined,
): ResolvedLanguage {
  if (setting === "ko" || setting === "en") return setting;
  return (hostLocale ?? "").toLowerCase().startsWith("ko") ? "ko" : "en";
}

export function webviewI18nBundle(language: LanguageSetting | OutputLanguageSetting = "auto"): I18nBundle {
  return language === "ko" ? { ...en, ...ko } : { ...en };
}
