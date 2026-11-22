/**
 * `connectCode.language`의 `auto`를 VS Code가 실제로 쓰는 표시 언어로 푼다 (10회차 R10-3).
 *
 * 설정 설명은 두 언어 모두 "auto는 호스트 환경을 따릅니다"라고 적는데, 그 호스트 조회가
 * 없었다 — `vscode.env.language`는 저장소 어디에서도 읽히지 않았고 `auto`는 언제나 영어로
 * 떨어졌다. 그래서 한국어 언어 팩을 깐 사용자도 영어 화면을 봤고, 같은 화면의 시각은
 * `toLocaleTimeString([])`이라 OS 로캘을 따라 `오전 08:58`로 찍혔다 — 한 화면에 두 로캘.
 *
 * 이 파일이 `vscode`를 import하는 유일한 언어 조회 지점이다. 해석 자체는 코어의 순수 함수
 * (`resolveLanguageSetting`)가 하고, 여기서는 호스트 값을 건네주기만 한다 — 그 함수는
 * CLI도 쓰기 때문에 `vscode`를 알 수 없다.
 *
 * Log contract: none. 순수 조회이고 실패할 수 없다.
 */

import * as vscode from "vscode";
import type { LanguageSetting, OutputLanguageSetting } from "../config/schema.js";
import { resolveLanguageSetting, type ResolvedLanguage } from "../i18n/index.js";

export function hostLanguage(setting: LanguageSetting | OutputLanguageSetting | undefined): ResolvedLanguage {
  return resolveLanguageSetting(setting, vscode.env.language);
}
