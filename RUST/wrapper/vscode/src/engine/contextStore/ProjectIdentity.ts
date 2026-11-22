/**
 * 작업공간 정규 경로 → `project_id` — Plan 168 §9(INV-07).
 *
 * - `canonicalRoot`: `realpath` 를 거친 루트(호출자가 푼다)를 사람이 읽는 꼴로 — Windows 는 드라이브 문자 대문자 · 구분자 `/`.
 * - `comparisonKey`: 같은 프로젝트인지 비교하는 열쇠 — Windows 는 대소문자를 무시하므로 소문자, **POSIX 는 대소문자를 보존한다**
 *   (`/work/App` 과 `/work/app` 은 다른 프로젝트다).
 * - `project_id` = `p_` + sha256(comparisonKey) 앞 16 hex.
 *
 * 순수 함수다 — 파일계를 만지지 않는다(정규화 입력은 호출자가 `realpath` 로 만든다).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 문자열 변환이다.
 */
import { createHash } from "node:crypto";

export interface CanonicalRoot {
  canonicalRoot: string;
  comparisonKey: string;
}

/** `realpath` 로 푼 루트를 정규형으로. `platform` 은 시험이 주입한다. */
export function canonicalizeRoot(realRoot: string, platform: NodeJS.Platform = process.platform): CanonicalRoot {
  if (platform === "win32") {
    let value = realRoot.replace(/\\/g, "/");
    value = value.replace(/^([a-zA-Z]):/, (_match, drive: string) => `${drive.toUpperCase()}:`);
    if (value.length > 3 && value.endsWith("/")) value = value.replace(/\/+$/, "");
    return { canonicalRoot: value, comparisonKey: value.toLowerCase() };
  }
  let value = realRoot;
  if (value.length > 1 && value.endsWith("/")) value = value.replace(/\/+$/, "");
  return { canonicalRoot: value, comparisonKey: value };
}

export function projectIdFor(root: CanonicalRoot): string {
  return `p_${createHash("sha256").update(root.comparisonKey, "utf8").digest("hex").slice(0, 16)}`;
}

/** 프로젝트 표시 이름 — 루트의 마지막 조각. 경로 원문 대신 doctor 가 보인다. */
export function projectDisplayName(root: CanonicalRoot): string {
  const parts = root.canonicalRoot.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? root.canonicalRoot;
}
