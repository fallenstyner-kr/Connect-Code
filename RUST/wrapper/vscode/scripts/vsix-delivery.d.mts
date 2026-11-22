/**
 * `vsix-delivery.mjs` 의 타입 선언 — Plan 150.
 *
 * ## 왜 `.d.mts` 인가
 *
 * `scripts/` 는 이 저장소의 관례상 **의존성 없는 `.mjs`** 다(AGENTS.md §"scripts/"). 그
 * 관례를 깨고 TypeScript 로 옮기면 빌드 도구가 제품 컴파일에 얽히고, `src/` 로 옮기면
 * 빌드용 코드가 VSIX 안에 실려 나간다.
 *
 * 그래서 구현은 `.mjs` 로 두고 타입만 옆에 적는다. 이 저장소에서 `scripts/` 를 시험이
 * import 하는 첫 사례이므로, 다음 사람이 같은 자리에서 헤매지 않도록 이유를 남긴다.
 *
 * **선언과 구현이 갈라질 수 있다** — 이 파일은 사본이다. `vsix-delivery.mjs` 의 함수를
 * 고치면 여기도 함께 고쳐야 하고, `test/vsix-delivery.test.ts` 가 실제 동작을 재므로
 * 시그니처가 어긋나면 그 시험이 먼저 깨진다.
 */

/** 전달 폴더 이름. `.gitignore` 의 `vsix/` 와 같은 값이어야 한다. */
export declare const VSIX_DELIVERY_DIR: string;

/** 저장소 루트 기준 전달 폴더의 절대 경로. */
export declare function deliveryDir(repoRoot: string): string;

/** 산출물을 전달 폴더로 옮기고, 옮긴 뒤의 경로를 돌려준다. */
export declare function deliverVsix(sourcePath: string, repoRoot: string): Promise<string>;

/** 전달 폴더의 `.vsix` 를 지우고, 지운 이름들을 돌려준다. */
export declare function cleanDelivered(repoRoot: string, ownedPrefix?: string): Promise<string[]>;
