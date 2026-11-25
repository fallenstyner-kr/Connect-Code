import { createHash } from "node:crypto";
import { readdir, readFile } from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";

/**
 * 중앙 데이터 폴더 경로 해석기 (1.8.0 S1) — 작업공간별 앱 데이터를 `<data>/workspaces/<slug>-<key>/` 로 모으기 위한 **유일한**
 * 경로 계산 지점이다. 모든 호스트(VS Code · CLI) · 사이드카 · 작업자가 이 모듈만 쓴다. vscode/electron 을 import 하지 않는다.
 *
 * 이 모듈은 **어떤 디렉터리도 만들지 않는다.** 순수 계산과 (비동기 · 실패 허용 · 부수효과 없는) 읽기만 한다. 만들기 · 이주는
 * 이주 모듈(S2)의 일이다. 동기 디스크 접근도 하지 않는다 — 도달할 수 없는 UNC 에서 동기 `mkdir` 하나가 3.3초 막혔다(S0 ④).
 *
 * 규칙의 근거는 `Debug/central-data-20261109/DESIGN.md` §2 와 `IMPL-BRIEF.md` 의 "S0 보정":
 * - 키는 `Session.ts` 의 기존 세션 키와 **같은 알고리즘**이다(`\\?\` 를 떼지 않음, realpath 를 쓰지 않음). 바꾸면 기존
 *   `latest-<key>.json` 이 고아가 된다.
 * - 데이터 루트 환경변수는 절대 경로만 받는다. 상대값을 그대로 쓰면 cwd 기준이 되어 작업공간 안에 쓰게 된다.
 * - 존재하지 않는 드라이브 · 도달할 수 없는 UNC 를 기본 홈으로 **조용히 물러나 대신하지 않는다** — 데이터가 두 곳으로
 *   갈라진다. 그 경우는 첫 쓰기 실패로 드러나고, 처리는 쓰는 쪽(결정 7: 휘발성 임시 폴더 + 경고)이 한다.
 * - 홈에 쓸 수 없을 때 물러날 곳(`volatileFallbackDir`)은 OS 임시 폴더(`<TEMP>/connect-code-volatile`)이고, **작업공간으로는 절대
 *   되돌아가지 않는다.**
 *
 * **VS2022 C# 호스트(`SessionPaths.cs`)와의 계약** — 두 호스트가 같은 작업공간에서 같은 폴더를 보려면 다음이 같아야 한다:
 * - 키: `workspaceKey`(공유 벡터 `test/fixtures/workspace-key-vectors.json`, 알려진 차이는 벡터 파일에 고정).
 * - slug: `workspaceSlug` 의 4단계(끝 점 · 공백 제거 → 문자 치환 → 24 코드 포인트 → 예약어 줄기 + 상위첨자 변형에 `_`)
 *   — 공유 벡터 `test/fixtures/workspace-slug-vectors.json`.
 * - `CONNECT_CODE_DATA_DIR` 해석: `parseAbsoluteDirValue`(앞뒤 공백 trim, 값 어디든 `%…%` 거부, 완전한 UNC · `\\?\X:\` ·
 *   `\\?\UNC\…` 외의 `\\` 접두 거부, 드라이브 문자 뒤가 아닌 `:` 거부). 휘발성 루트 이름은 `<TEMP>\connect-code-volatile`.
 * - 폴더 이름 찾기: 같은 키 접미사 + `workspace.json.normalizedRoot`(`chooseWorkspaceDirName`).
 *
 * **호출 규약:** 동기 `workspaceDataDir()` · `workspaceStatePaths()` 는 `findWorkspaceDataDir()` 가 한 번 확정한 뒤에야 `-2` 나
 * 다른 호스트가 만든 이름을 안다. store 를 만드는 쪽은 먼저 `findWorkspaceDataDir()` 를 프로세스당 한 번 await 한다(그 함수 주석 참조).
 *
 * 로그 계약: 이 모듈은 아무것도 기록하지 않는다. 문제는 `DataPathWarning` 의 **코드와 변수 이름만** 돌려준다 — 값(경로)은
 * 계정명을 담을 수 있으므로 싣지 않는다. 호출자(doctor)가 자기 채널로 보고한다. 실패는 무해하다(읽기 실패 = 후보 없음).
 */

/** 데이터 루트 재정의(시험 · 격리 QA · VS2022 호스트가 엔진에 넘김). 절대 경로만. */
export const DATA_DIR_ENV = "CONNECT_CODE_DATA_DIR";
/** 작업자(CLI 서브에이전트) 전용 — 부모가 정해 준 이 작업공간의 데이터 폴더. 절대 경로만. */
export const WORKSPACE_DATA_DIR_ENV = "CONNECT_CODE_WORKSPACE_DATA_DIR";
/** 홈 아래 데이터 루트(공용 `Connect Code` 폴더)와 작업공간 레거시 상태 폴더(.connect-code)의 이름. */
export const DATA_DIR_NAME = "Connect Code";
/** 레거시 로그 폴더 이름 — `ExecutionLogStore.LOGS_DIR_NAME` 과 같다(시험이 고정). import 하지 않는 것은 순환을 피하려고. */
export const LEGACY_LOGS_DIR_NAME = "LOG";
/** 데이터 루트 아래 작업공간별 폴더들의 부모. */
export const WORKSPACES_DIR_NAME = "workspaces";
/** 작업공간 데이터 폴더 안의 정체성 기록(`normalizedRoot` 등). 쓰기는 S2. */
export const WORKSPACE_MANIFEST_NAME = "workspace.json";
/** 이보다 긴 데이터 루트는 doctor 가 긴 경로 경고를 낸다(S0 보정). */
export const LONG_DATA_ROOT_CHARS = 100;
/** 데이터 폴더 이름 찾기에서 디스크 읽기를 기다리는 상한. 넘으면 기본 이름을 쓰고 캐시하지 않는다. */
export const DATA_DIR_LOOKUP_TIMEOUT_MS = 2000;

const SLUG_MAX_CHARS = 24;
/** Windows 예약 장치 이름(상위첨자 숫자 변형 포함 — Windows 가 이것도 장치로 연다). */
const WINDOWS_RESERVED = /^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])$/i;

export type DataPathWarningCode =
  /** 상대 경로(`data\x`, `./x`). */
  | "env-relative"
  /** 루트 상대(`\x\y`) — 현재 드라이브에 붙는다. */
  | "env-root-relative"
  /** 드라이브 상대(`D:x`) — 그 드라이브의 cwd 에 붙는다. */
  | "env-drive-relative"
  /** 따옴표가 들어 있음(셸에서 따옴표째 넣은 값). */
  | "env-quoted"
  /** NUL 문자. */
  | "env-nul"
  /** 펼쳐지지 않은 `%…%` — 값의 어디에 있든(`D:\%TEMP%\x`, `D:\a%b%c`). */
  | "env-unexpanded-variable"
  /** `~` 로 시작 — 셸만 펼친다. */
  | "env-tilde"
  /** `\\host` · `\\?\` · `\\.\` 처럼 완전하지 않은 UNC/장치 접두 — 현재 드라이브에 붙어 `D:\host` 류로 풀린다. */
  | "env-incomplete-unc"
  /** 드라이브 문자 뒤가 아닌 곳의 `:`(`C:\x:s` — NTFS 대체 데이터 스트림 꼴). */
  | "env-colon"
  /** `os.homedir()` 가 던졌다(USERPROFILE="" 등). */
  | "home-unavailable"
  /** `os.homedir()` 가 상대 경로를 돌려줬다(USERPROFILE 이 상대값). */
  | "home-relative"
  /** 데이터 루트가 `LONG_DATA_ROOT_CHARS` 보다 길다. */
  | "long-path"
  /** 데이터 루트가 작업공간 안에 있다 — 앱 데이터가 저장소에 들어갈 수 있다. */
  | "data-root-inside-workspace";

export interface DataPathWarning {
  code: DataPathWarningCode;
  /** 문제가 된 환경변수의 **이름**(값은 싣지 않는다). */
  variable?: string;
}

export type DataRootSource = "env" | "home" | "volatile";

export interface DataRootResolution {
  /** 절대 경로. 존재 여부는 확인하지 않는다(동기 probe 금지). */
  root: string;
  source: DataRootSource;
  warnings: DataPathWarning[];
}

/** 시험이 홈 · 임시 폴더 · 플랫폼을 바꿔 끼우는 통로. 운영 코드는 넘기지 않는다. */
export interface DataPathDeps {
  homedir?: () => string;
  tmpdir?: () => string;
  platform?: NodeJS.Platform;
  /** POSIX 에서 휘발성 폴더 이름에 붙이는 uid. 기본은 `process.getuid?.()`. */
  uid?: number | undefined;
}

export class WorkspaceDataPathError extends Error {
  constructor(readonly code: "data-root-unavailable" | "volatile-unavailable" | "volatile-inside-workspace") {
    super(`workspace data path unavailable: ${code}`);
    this.name = "WorkspaceDataPathError";
  }
}

export type AbsoluteDirParse =
  | { kind: "unset" }
  | { kind: "ok"; path: string }
  | { kind: "rejected"; code: DataPathWarningCode };

/**
 * win32 에서 cwd · 현재 드라이브와 무관하게 하나로 풀리는 절대 경로인가. 받아들이는 꼴은 셋뿐이다(VS2022 C# 과 같은 계약):
 * `X:\…`(또는 `X:/…`), 완전한 UNC `\\server\share[\…]`(server 가 `?` · `.` 가 아님), `\\?\X:\…` 와 `\\?\UNC\server\share[\…]`.
 * 돌려주는 값은 드라이브 문자 뒤 `:` 를 뺀 나머지가 시작하는 위치 — 그 뒤에 `:` 가 또 있으면 대체 스트림 꼴이다.
 * `\\host` · `\\?\` · `\\.\…` 는 `incomplete` 다(`path.win32.resolve` 가 현재 드라이브에 붙여 `D:\host` 로 푼다).
 */
function classifyWin32Absolute(value: string): { kind: "absolute"; rest: number } | { kind: "incomplete" } | { kind: "not-absolute" } {
  if (/^[A-Za-z]:[\\/]/.test(value)) return { kind: "absolute", rest: 2 };
  if (/^\\\\\?\\[A-Za-z]:\\/.test(value)) return { kind: "absolute", rest: 6 };
  if (/^\\\\\?\\UNC\\[^\\/]+\\[^\\/]+/i.test(value)) return { kind: "absolute", rest: 0 };
  const unc = /^[\\/]{2}([^\\/]+)[\\/]([^\\/]+)/.exec(value);
  if (unc && unc[1] !== "?" && unc[1] !== ".") return { kind: "absolute", rest: 0 };
  if (/^[\\/]{2}/.test(value)) return { kind: "incomplete" };
  return { kind: "not-absolute" };
}

/**
 * 디렉터리를 가리키는 환경변수 값을 해석한다. 절대 경로만 받는다. 규칙은 VS2022 C# `SessionPaths` 와 같은 계약이다.
 *
 * - 미설정 · 빈 문자열 · 공백만 → `unset`(경고 없음). 앞뒤 공백은 **잘라서** 쓴다(cmd 의 `set X=D:\x ` 가 끝 공백을 남긴다).
 * - NUL · 따옴표 · 값 어디든 `%…%` · `~` 시작 · 상대 · 루트 상대 · 드라이브 상대 · 완전하지 않은 UNC/장치 접두 ·
 *   드라이브 문자 뒤가 아닌 `:` → `rejected` + 코드.
 * - 그 밖의 절대 경로 → `path.resolve` 로 정규화(`..` · 슬래시 방향 · 끝 구분자). 존재 여부는 보지 않는다 — 없는 드라이브도 `ok` 다.
 */
export function parseAbsoluteDirValue(raw: string | undefined, platform: NodeJS.Platform = process.platform): AbsoluteDirParse {
  if (raw === undefined) return { kind: "unset" };
  if (raw.includes("\0")) return { kind: "rejected", code: "env-nul" };
  const value = raw.trim();
  if (value.length === 0) return { kind: "unset" };
  if (/["']/.test(value)) return { kind: "rejected", code: "env-quoted" };
  if (/%[^%]+%/.test(value)) return { kind: "rejected", code: "env-unexpanded-variable" };
  if (value.startsWith("~")) return { kind: "rejected", code: "env-tilde" };
  if (platform === "win32") {
    const shape = classifyWin32Absolute(value);
    if (shape.kind === "absolute") {
      if (value.indexOf(":", shape.rest) !== -1) return { kind: "rejected", code: "env-colon" };
      return { kind: "ok", path: path.win32.resolve(value) };
    }
    if (shape.kind === "incomplete") return { kind: "rejected", code: "env-incomplete-unc" };
    if (/^[A-Za-z]:/.test(value)) return { kind: "rejected", code: "env-drive-relative" };
    if (/^[\\/]/.test(value)) return { kind: "rejected", code: "env-root-relative" };
    return { kind: "rejected", code: "env-relative" };
  }
  if (value.startsWith("/")) return { kind: "ok", path: path.posix.resolve(value) };
  return { kind: "rejected", code: "env-relative" };
}

function isAbsoluteFor(platform: NodeJS.Platform, value: string): boolean {
  if (platform === "win32") return classifyWin32Absolute(value).kind === "absolute";
  return value.startsWith("/");
}

function volatileRootName(platform: NodeJS.Platform, uid: number | undefined): string {
  // POSIX 의 /tmp 는 사용자끼리 공유하므로 uid 로 가른다. Windows 의 임시 폴더는 사용자별이다.
  return platform !== "win32" && typeof uid === "number" ? `connect-code-volatile-${uid}` : "connect-code-volatile";
}

function defaultUid(): number | undefined {
  return typeof process.getuid === "function" ? process.getuid() : undefined;
}

/** OS 임시 폴더 아래 휘발성 데이터 루트. 임시 폴더가 상대 경로면 던진다(cwd 에 쓰지 않는다). */
function volatileDataRoot(deps: DataPathDeps): string {
  const platform = deps.platform ?? process.platform;
  const base = (deps.tmpdir ?? os.tmpdir)();
  if (typeof base !== "string" || !isAbsoluteFor(platform, base)) throw new WorkspaceDataPathError("volatile-unavailable");
  return path.join(base, volatileRootName(platform, "uid" in deps ? deps.uid : defaultUid()));
}

/**
 * 휘발성 데이터 루트(`<OS 임시>/connect-code-volatile[-uid]`) — 데이터 루트에 쓸 수 없을 때 store 폴백(`AtomicFile.volatileFallbackFor`)이
 * 데이터 루트 아래 상대 위치를 그대로 비춰 둔다. 임시 폴더가 상대 경로면 던진다(cwd 에 쓰지 않는다).
 */
export function volatileUserDataRoot(deps: DataPathDeps = {}): string {
  return volatileDataRoot(deps);
}

/**
 * 데이터 루트 — `CONNECT_CODE_DATA_DIR`(절대 경로만) → `os.homedir()/.connect-code` → (홈을 모르면) OS 임시 폴더의 휘발성 루트.
 *
 * `os.homedir()` 는 USERPROFILE 이 빈 문자열이면 던지고, 상대값이면 상대 경로를 그대로 돌려준다(S0 ④) — 둘 다 받지 않는다.
 * 환경변수 값이 거부되면 기본 홈으로 가되 경고를 남긴다(doctor). 값이 문법상 맞으면 그 경로가 지금 쓸 수 있는지는 보지 않는다.
 */
export function resolveUserDataRoot(env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): DataRootResolution {
  const platform = deps.platform ?? process.platform;
  const warnings: DataPathWarning[] = [];
  const finish = (root: string, source: DataRootSource): DataRootResolution => {
    if (root.length > LONG_DATA_ROOT_CHARS) warnings.push({ code: "long-path" });
    return { root, source, warnings };
  };
  const parsed = parseAbsoluteDirValue(env[DATA_DIR_ENV], platform);
  if (parsed.kind === "ok") {
    /*
     * 4차 QA VS2022 검토 M-3: 호스트(VS2022)가 스스로 휘발성 루트로 물러난 뒤 그 경로를 이 환경변수로 넘기면, 출처가 env 여도 휘발성이다 —
     * 그렇게 판정해야 휘발 안내와 `/storage` 의 휘발 표시가 나온다.
     */
    let volatileRoot: string | undefined;
    try {
      volatileRoot = volatileDataRoot(deps);
    } catch {
      volatileRoot = undefined;
    }
    return finish(parsed.path, volatileRoot !== undefined && samePath(parsed.path, volatileRoot) ? "volatile" : "env");
  }
  if (parsed.kind === "rejected") warnings.push({ code: parsed.code, variable: DATA_DIR_ENV });

  let home: string | undefined;
  try {
    home = (deps.homedir ?? os.homedir)();
  } catch {
    warnings.push({ code: "home-unavailable" });
  }
  if (typeof home === "string" && home.length > 0) {
    // 기존 store 들의 `path.join(os.homedir(), ".connect-code")` 와 글자까지 같게 join 을 쓴다.
    if (isAbsoluteFor(platform, home)) return finish(path.join(home, DATA_DIR_NAME), "home");
    warnings.push({ code: "home-relative" });
  } else if (home !== undefined) {
    warnings.push({ code: "home-unavailable" });
  }
  try {
    return finish(volatileDataRoot(deps), "volatile");
  } catch {
    throw new WorkspaceDataPathError("data-root-unavailable");
  }
}

/** 데이터 루트 경로. 경고가 필요하면 `resolveUserDataRoot` 를 쓴다. */
export function userDataRoot(env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): string {
  return resolveUserDataRoot(env, deps).root;
}

/** 데이터 루트 아래 Claude 형식 애드온 설치 저장소의 이름 (Plan 177 §6 — 사용자 전용 관리 영역, 작업공간 밖). */
export const ADDONS_DIR_NAME = "addons";

/** 애드온 설치 저장소 `<data>/addons` (순수 계산, 만들지 않는다). 작업공간과 무관한 사용자 영역이다. */
export function userAddonsDir(env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): string {
  return path.join(userDataRoot(env, deps), ADDONS_DIR_NAME);
}

/**
 * 키에 넣는 정규화된 작업공간 경로 — `path.resolve` → 끝 구분자 제거 → win32 에서 `toLowerCase()`.
 * `workspace.json` 의 `normalizedRoot` 가 이 값이다. `\\?\` 접두사는 떼지 않고, 링크는 따라가지 않는다(S0 보정).
 */
export function normalizeWorkspaceRoot(root: string): string {
  let normalized = path.resolve(root).replace(/[\\/]+$/, "");
  if (process.platform === "win32") normalized = normalized.toLowerCase();
  return normalized;
}

/**
 * 작업공간 키 (QA1029 K) — 정규화한 작업공간 경로의 sha256 앞 16자. 경로 원문을 파일 이름에 싣지 않는다(계정명 · 폴더 이름).
 * 끝 구분자를 떼고, Windows 에서는 대소문자를 가리지 않는다(같은 폴더를 `C:\Work` 와 `c:\work\` 로 연 두 창이 같은 대화를 본다).
 * `Session.ts` 의 `latest-<key>.json` 이 이 함수를 쓴다 — 알고리즘을 바꾸면 기존 활성 대화가 보이지 않게 된다.
 */
export function workspaceKey(root: string): string {
  return createHash("sha256").update(normalizeWorkspaceRoot(root)).digest("hex").slice(0, 16);
}

/**
 * 보기 좋으라고 붙이는 폴더 이름 앞부분. 식별은 키로만 한다. **VS2022 C# `WorkspaceSlug` 와 같은 계약**이고, 공유 벡터
 * `test/fixtures/workspace-slug-vectors.json`(입력 경로 → 기대 slug)을 양쪽 시험이 읽는다. 순서:
 * 1. 마지막 경로 조각(끝 구분자 무시)에서 **끝의 점 · 공백을 지운다**(C# `GetFullPath` 가 지우는 것과 같게 — `_` 로 바꾸지 않는다).
 * 2. `\p{L}\p{N}._-` 밖의 문자는 코드 포인트마다 `_`.
 * 3. 최대 24 코드 포인트로 자르고, 그 끝에 생긴 점을 다시 지운다. 비면 `ws`.
 * 4. 첫 점 앞 부분(확장자 제외)이 Windows 예약어 — `CON PRN AUX NUL COM1-9 LPT1-9` 와 상위첨자 `COM¹ COM² COM³ LPT¹ LPT² LPT³`,
 *    대소문자 무시 — 이면 **그 부분 끝에** `_` 를 붙인다(`nul.txt` → `nul_.txt`, `CON` → `CON_`). 24자를 넘으면 다시 자르고 끝 점을 지운다.
 */
export function workspaceSlug(root: string): string {
  const base = path.basename(path.resolve(root).replace(/[\\/]+$/, "")).replace(/[. ]+$/, "");
  let chars = Array.from(base.replace(/[^\p{L}\p{N}._-]/gu, "_")).slice(0, SLUG_MAX_CHARS);
  let slug = chars.join("").replace(/\.+$/, "");
  if (slug.length === 0) return "ws";
  const dot = slug.indexOf(".");
  const stem = dot === -1 ? slug : slug.slice(0, dot);
  if (WINDOWS_RESERVED.test(stem)) {
    chars = Array.from(`${stem}_${slug.slice(stem.length)}`).slice(0, SLUG_MAX_CHARS);
    slug = chars.join("").replace(/\.+$/, "");
  }
  return slug;
}

/** `<slug>-<key>` 또는 충돌 시 `<slug>-<key>-<n>`(n ≥ 2). */
export function workspaceDirName(slug: string, key: string, suffix?: number): string {
  return suffix !== undefined && suffix >= 2 ? `${slug}-${key}-${suffix}` : `${slug}-${key}`;
}

/**
 * `path.relative` 결과가 `from` 아래(또는 같은 곳)를 가리키는가. 세그먼트 단위로 본다 — `..foo` 라는 이름의 하위 폴더는 안이다.
 * 다른 드라이브면 `relative` 가 절대 경로를 돌려준다.
 */
function relativeIsInside(rel: string): boolean {
  if (rel === "") return true;
  if (path.isAbsolute(rel)) return false;
  return rel !== ".." && !rel.startsWith(`..${path.sep}`) && !rel.startsWith("../");
}

/** win32 에서 대소문자를 가리지 않고 `child` 가 `parent` 와 같거나 그 아래인가. */
function isSameOrInside(child: string, parent: string): boolean {
  return relativeIsInside(path.relative(parent, child));
}

function samePath(a: string, b: string): boolean {
  return path.relative(a, b) === "";
}

export type WorkspaceDataKind =
  /** `CONNECT_CODE_WORKSPACE_DATA_DIR` — 부모가 정해 준 작업자 폴더. */
  | "override"
  /** 작업공간이 `<data>/workspaces/*\/worktrees/*` 아래 — `<wt>/.connect-code` 를 제자리에서 쓴다(안전망). */
  | "worktree-in-place"
  /** `<data>/workspaces/<slug>-<key>`. */
  | "central";

export type LegacyMigrationVerdict =
  | { migrate: true }
  /**
   * home-workspace: 작업공간의 `.connect-code` 가 곧 데이터 루트(홈을 작업공간으로 연 경우) — 복사하면 홈 최상위의 sessions/trust 가
   * workspaces 아래로 들어간다. override/worktree: 부모나 제자리 폴더가 주인이다.
   */
  | { migrate: false; reason: "home-workspace" | "override" | "worktree" };

export interface WorkspaceDataResolution {
  /** `normalizeWorkspaceRoot(root)` — manifest 의 `normalizedRoot`. */
  normalizedRoot: string;
  key: string;
  slug: string;
  dataRoot: string;
  dataRootSource: DataRootSource;
  kind: WorkspaceDataKind;
  /** 이 작업공간의 데이터 폴더(절대). 만들지 않았다. */
  dir: string;
  /** 레거시 `<ws>/.connect-code` 를 이주 대상으로 볼 것인가. */
  legacy: LegacyMigrationVerdict;
  warnings: DataPathWarning[];
}

/** 프로세스 캐시 — `findWorkspaceDataDir` 가 디스크에서 확정한 폴더 이름. 키: `<dataRoot>\0<key>`. */
const dirNameCache = new Map<string, string>();

function cacheKey(dataRoot: string, key: string): string {
  const root = process.platform === "win32" ? dataRoot.toLowerCase() : dataRoot;
  return `${root}\0${key}`;
}

/**
 * 프로세스 레지스트리 (1.8.0 S3) — `prepareWorkspaceData` 가 이 작업공간에 **실제로 쓰기로 정한** 데이터 폴더. 키: `cacheKey`.
 * 중앙 폴더를 쓸 수 없어 휘발성 폴더(`volatileFallbackDir`)로 간 경우에도 그 폴더가 들어간다 — 그래야 prepare 결과를 받지 못하는
 * 동기 호출부(도구 · 슬래시 명령 · 작업자)가 `workspaceStatePaths(root)` 만으로 같은 폴더를 보고, 데이터가 두 곳으로 갈라지지 않는다.
 */
const preparedDirs = new Map<string, string>();

/** `prepareWorkspaceData` 가 확정한 데이터 폴더를 기록한다. 이후 동기 `workspaceDataDir(root)` 가 central 갈래에서 이것을 돌려준다. */
export function rememberPreparedWorkspaceDataDir(root: string, dir: string, env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): void {
  preparedDirs.set(cacheKey(resolveUserDataRoot(env, deps).root, workspaceKey(root)), dir);
}

/** `rememberPreparedWorkspaceDataDir` 기록을 지운다(재준비 · 시험). */
export function forgetPreparedWorkspaceDataDir(root: string, env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): void {
  preparedDirs.delete(cacheKey(resolveUserDataRoot(env, deps).root, workspaceKey(root)));
}

/** 시험 전용 — 프로세스 캐시 · 준비 레지스트리 · 진행 중 열거 공유를 비운다(그 전에 시작한 열거는 끝나도 캐시를 채우지 않는다). */
export function resetWorkspaceDataDirCache(): void {
  dirNameCache.clear();
  preparedDirs.clear();
  scansInFlight.clear();
  cacheGeneration += 1;
}

/**
 * 작업공간 데이터 폴더를 순수 계산으로 정한다(디스크를 보지 않는다).
 *
 * 우선순위: ① `CONNECT_CODE_WORKSPACE_DATA_DIR`(절대만) ② 작업공간이 `<data>/workspaces/<a>/worktrees/<b>` 이거나 그 아래면
 * `<data>/workspaces/<a>/worktrees/<b>/.connect-code` ③ `<data>/workspaces/<이름>` — 이름은 `findWorkspaceDataDir` 가 확정한 것이
 * 캐시에 있으면 그것, 없으면 `<slug>-<key>`. 작업공간의 `.connect-code` 가 데이터 루트 자체이면(홈을 연 경우) 이주 대상 없음으로 표시한다.
 */
export function resolveWorkspaceData(root: string, env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): WorkspaceDataResolution {
  const platform = deps.platform ?? process.platform;
  const dataRootResolution = resolveUserDataRoot(env, deps);
  const dataRoot = dataRootResolution.root;
  const warnings = [...dataRootResolution.warnings];
  const resolvedRoot = path.resolve(root);
  const normalizedRoot = normalizeWorkspaceRoot(root);
  const key = workspaceKey(root);
  const slug = workspaceSlug(root);
  const base = { normalizedRoot, key, slug, dataRoot, dataRootSource: dataRootResolution.source };

  if (isSameOrInside(dataRoot, resolvedRoot)) warnings.push({ code: "data-root-inside-workspace" });

  const override = parseAbsoluteDirValue(env[WORKSPACE_DATA_DIR_ENV], platform);
  if (override.kind === "ok") {
    return { ...base, kind: "override", dir: override.path, legacy: { migrate: false, reason: "override" }, warnings };
  }
  if (override.kind === "rejected") warnings.push({ code: override.code, variable: WORKSPACE_DATA_DIR_ENV });

  const workspacesDir = path.join(dataRoot, WORKSPACES_DIR_NAME);
  const rel = path.relative(workspacesDir, resolvedRoot);
  if (rel !== "" && relativeIsInside(rel)) {
    const segments = rel.split(/[\\/]+/);
    const isWorktrees = platform === "win32" ? segments[1]?.toLowerCase() === "worktrees" : segments[1] === "worktrees";
    if (segments.length >= 3 && segments[0] && isWorktrees && segments[2]) {
      const worktree = path.join(workspacesDir, segments[0], segments[1], segments[2]);
      return { ...base, kind: "worktree-in-place", dir: path.join(worktree, DATA_DIR_NAME), legacy: { migrate: false, reason: "worktree" }, warnings };
    }
  }

  const name = dirNameCache.get(cacheKey(dataRoot, key)) ?? workspaceDirName(slug, key);
  const legacy: LegacyMigrationVerdict = samePath(legacyWorkspaceStateDir(root), dataRoot)
    ? { migrate: false, reason: "home-workspace" }
    : { migrate: true };
  return { ...base, kind: "central", dir: path.join(workspacesDir, name), legacy, warnings };
}

/**
 * 이 작업공간의 데이터 폴더(절대). 만들지 않는다. central 이면 `prepareWorkspaceData` 가 남긴 준비 레지스트리(휘발성 포함)를 먼저 본다.
 * 레지스트리는 **이 동기 도우미(와 `workspaceStatePaths`)에만** 적용한다 — `resolveWorkspaceData` · `findWorkspaceDataDir` 는 디스크의 중앙
 * 이름만 본다. 그래야 다음 `prepareWorkspaceData` 가 지난번 휘발성 경로가 아니라 중앙 폴더로 다시 준비 · 이주한다(S3b 실측 결함).
 */
export function workspaceDataDir(root: string, env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): string {
  const resolution = resolveWorkspaceData(root, env, deps);
  if (resolution.kind !== "central") return resolution.dir;
  return preparedDirs.get(cacheKey(resolution.dataRoot, resolution.key)) ?? resolution.dir;
}

/** 데이터 폴더 이름 찾기의 후보 하나 — `workspaces/` 아래 같은 키로 끝나는 디렉터리. */
export interface WorkspaceDirCandidate {
  name: string;
  /** 읽은 `workspace.json`. 없음 · 읽기 실패 · 형식 오류는 각각 표시한다. */
  manifest: { normalizedRoot?: unknown } | "missing" | "unreadable";
}

export interface WorkspaceDirChoice {
  name: string;
  /**
   * existing-verified: manifest 의 normalizedRoot 가 이 작업공간과 같다.
   * existing-unverified: manifest 가 없거나 읽지 못했다(만드는 중이었거나 일시 오류) — 같은 키이므로 이 작업공간 것으로 본다.
   * new: 같은 키의 폴더가 없다. collision: 같은 키인데 normalizedRoot 가 다른 폴더만 있거나, 기본 이름 자리를 후보가 아닌 것
   * (파일 · 링크 · 정션)이 차지했다 → 비어 있는 가장 작은 접미사.
   */
  reason: "existing-verified" | "existing-unverified" | "new" | "collision";
  /** normalizedRoot 가 달라서 쓰지 않은 폴더 이름(doctor 가 알린다). */
  rejected: string[];
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * 순수 계산 — 같은 키를 가진 기존 폴더 중 어느 것을 쓸지, 없으면 어떤 이름을 새로 쓸지.
 * 판별은 키와 manifest 로만 한다(slug 는 대소문자만 다르거나 C# 쪽과 어긋날 수 있으므로 보지 않는다).
 * `occupied` 는 `workspaces/` 의 모든 항목 이름(파일 포함) — 새 이름이 그것과 겹치지 않게 한다.
 */
export function chooseWorkspaceDirName(
  slug: string,
  key: string,
  normalizedRoot: string,
  candidates: readonly WorkspaceDirCandidate[],
  occupied: readonly string[] = candidates.map((candidate) => candidate.name),
): WorkspaceDirChoice {
  const pattern = new RegExp(`-${escapeRegExp(key)}(?:-([1-9]\\d*))?$`, "i");
  const sameRoot = (value: unknown): boolean => typeof value === "string" && normalizeWorkspaceRoot(value) === normalizeWorkspaceRoot(normalizedRoot);
  const defaultName = workspaceDirName(slug, key);
  const rank = (name: string): [number, number, string] => {
    const suffix = Number(pattern.exec(name)?.[1] ?? 1);
    return [name.toLowerCase() === defaultName.toLowerCase() ? 0 : 1, suffix, name];
  };
  const best = (names: string[]): string => names.sort((a, b) => {
    const [ra, rb] = [rank(a), rank(b)];
    return ra[0] - rb[0] || ra[1] - rb[1] || (ra[2] < rb[2] ? -1 : ra[2] > rb[2] ? 1 : 0);
  })[0];

  const verified: string[] = [];
  const unverified: string[] = [];
  const rejected: string[] = [];
  for (const candidate of candidates) {
    const match = pattern.exec(candidate.name);
    if (!match || (match[1] !== undefined && Number(match[1]) < 2)) continue;
    const manifest = candidate.manifest;
    if (typeof manifest === "object" && manifest !== null && typeof manifest.normalizedRoot === "string") {
      (sameRoot(manifest.normalizedRoot) ? verified : rejected).push(candidate.name);
    } else {
      unverified.push(candidate.name);
    }
  }
  if (verified.length > 0) return { name: best(verified), reason: "existing-verified", rejected };
  if (unverified.length > 0) return { name: best(unverified), reason: "existing-unverified", rejected };
  const taken = new Set(occupied.map((name) => name.toLowerCase()));
  // 기본 이름 자리가 후보가 아닌 것(파일 · 링크 · 정션)에 차지돼 있으면 그 이름도 쓰지 않는다.
  if (rejected.length === 0 && !taken.has(defaultName.toLowerCase())) return { name: defaultName, reason: "new", rejected };

  for (let suffix = 2; ; suffix += 1) {
    const name = workspaceDirName(slug, key, suffix);
    if (!taken.has(name.toLowerCase())) return { name, reason: "collision", rejected };
  }
}

async function withTimeout<T>(work: Promise<T>, ms: number): Promise<T | "timeout"> {
  let timer: NodeJS.Timeout | undefined;
  const timeout = new Promise<"timeout">((resolve) => {
    timer = setTimeout(() => resolve("timeout"), ms);
    timer.unref?.();
  });
  try {
    return await Promise.race([work, timeout]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

async function readManifest(file: string): Promise<WorkspaceDirCandidate["manifest"] | "unreadable"> {
  try {
    const parsed: unknown = JSON.parse((await readFile(file, "utf8")).replace(/^\uFEFF/, ""));
    return typeof parsed === "object" && parsed !== null ? (parsed as { normalizedRoot?: unknown }) : "unreadable";
  } catch (error) {
    return (error as { code?: string } | undefined)?.code === "ENOENT" ? "missing" : "unreadable";
  }
}

export interface WorkspaceDataLookup extends WorkspaceDataResolution {
  /** central 일 때만 — 이름을 어떻게 정했나. */
  choice?: WorkspaceDirChoice;
  /** 디스크 읽기가 끝나지 않았거나 일부 manifest 를 읽지 못해 캐시하지 않았다. */
  provisional: boolean;
}

interface DirScan {
  choice: WorkspaceDirChoice;
  /** manifest 하나라도 읽지 못했다 — 캐시하지 않는다. */
  incomplete: boolean;
}

/** 진행 중인 열거 — 같은 프로세스의 동시 호출(그리고 시간 초과 뒤의 재호출)이 하나를 공유한다. 키는 `cacheKey`. */
const scansInFlight = new Map<string, Promise<DirScan>>();
/** `resetWorkspaceDataDirCache` 뒤에 끝난 옛 열거가 캐시를 채우지 않게 하는 세대 번호. */
let cacheGeneration = 0;

function scanWorkspaceDirs(memo: string, workspacesDir: string, resolution: WorkspaceDataResolution): Promise<DirScan> {
  const running = scansInFlight.get(memo);
  if (running) return running;
  const generation = cacheGeneration;
  const scan = (async (): Promise<DirScan> => {
    const entries = await readdir(workspacesDir, { withFileTypes: true }).catch(() => []);
    const keyPattern = new RegExp(`-${escapeRegExp(resolution.key)}(?:-[1-9]\\d*)?$`, "i");
    const candidates: WorkspaceDirCandidate[] = [];
    let incomplete = false;
    // 링크 · 정션은 후보가 아니다(Dirent 는 lstat 기준 — 정션도 isDirectory() 가 false). 이주 모듈도 링크를 따라가지 않는다.
    for (const entry of entries.filter((item) => item.isDirectory() && keyPattern.test(item.name))) {
      const manifest = await readManifest(path.join(workspacesDir, entry.name, WORKSPACE_MANIFEST_NAME));
      if (manifest === "unreadable") incomplete = true;
      candidates.push({ name: entry.name, manifest });
    }
    const occupied = entries.map((entry) => entry.name);
    const choice = chooseWorkspaceDirName(resolution.slug, resolution.key, resolution.normalizedRoot, candidates, occupied);
    // 시간 초과로 호출자가 먼저 돌아갔어도, 늦게 끝난 완전한 결과는 캐시에 넣어 다음 동기 호출이 쓰게 한다.
    if (!incomplete && generation === cacheGeneration) dirNameCache.set(memo, choice.name);
    return { choice, incomplete };
  })();
  const tracked = scan.finally(() => {
    if (scansInFlight.get(memo) === tracked) scansInFlight.delete(memo);
  });
  scansInFlight.set(memo, tracked);
  return tracked;
}

/**
 * 디스크를 한 번 훑어 데이터 폴더 이름을 확정한다 — 비동기 · 실패 허용 · 부수효과 없음(만들지도 쓰지도 않는다).
 * `workspaces/` 를 읽을 수 없으면 후보 없음으로 본다. 확정되면 프로세스 캐시에 넣어 동기 `workspaceDataDir` 도 같은 이름을 쓴다.
 *
 * **호출 규약 (S2 이후 호출자):**
 * - store 를 만들기 전에 **프로세스(작업공간)당 한 번 이것을 await** 하고 그 `dir` 을 쓴다. 동기 `workspaceDataDir()` 는 이것이
 *   한 번도 확정되지 않았으면 **기본 이름 `<slug>-<key>` 만** 돌려준다 — 먼저 부르지 않으면 `-2` 나 VS2022 가 만든 이름을 놓친다.
 * - `DATA_DIR_LOOKUP_TIMEOUT_MS`(2초)를 넘으면 기본 이름으로 `provisional: true` 를 돌려준다. 그러나 **`readdir` 는 libuv
 *   스레드풀에서 계속 돈다**(취소할 수 없다 — 도달 불가 UNC 에서는 수 초). 그래서 다시 부르면 새로 열거하지 않고 진행 중인 것을
 *   공유하며, 늦게 끝난 완전한 결과는 캐시에 들어간다. 그래도 반복 호출로 스레드풀을 막지 않도록 결과를 받아 두고 재사용한다.
 * - manifest 하나라도 읽지 못하면 `provisional: true` 이고 캐시하지 않는다(다음 호출이 다시 본다).
 * - 같은 프로세스의 동시 호출은 하나의 열거를 공유한다(같은 `choice` 객체를 받는다).
 */
export async function findWorkspaceDataDir(root: string, env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): Promise<WorkspaceDataLookup> {
  const resolution = resolveWorkspaceData(root, env, deps);
  if (resolution.kind !== "central") return { ...resolution, provisional: false };
  const memo = cacheKey(resolution.dataRoot, resolution.key);
  if (dirNameCache.has(memo)) return { ...resolution, provisional: false };

  const workspacesDir = path.join(resolution.dataRoot, WORKSPACES_DIR_NAME);
  const scanned = await withTimeout(scanWorkspaceDirs(memo, workspacesDir, resolution), DATA_DIR_LOOKUP_TIMEOUT_MS);
  if (scanned === "timeout") return { ...resolution, provisional: true };
  const { choice, incomplete } = scanned;
  return { ...resolution, dir: path.join(workspacesDir, choice.name), choice, provisional: incomplete };
}

/** 작업공간 데이터 폴더 안의 상태 경로들. 이름은 레거시 `<ws>/.connect-code/…` 와 같다(이주가 이름 그대로 복사). */
export interface WorkspaceStatePaths {
  dir: string;
  goals: string;
  plans: string;
  multiEdit: string;
  agents: string;
  workerTasks: string;
  journal: string;
  undo: string;
  omc: string;
  logs: string;
  attachments: string;
  browser: string;
  comfy: string;
  worktrees: string;
  contextStore: string;
  memoryLog: string;
  tokenCalibration: string;
  serverCapabilities: string;
  contextWindows: string;
  backups: string;
  vs2022: string;
  /** 결정 8(D6): `skills/generated` 는 중앙의 `skills-generated/`. */
  skillsGenerated: string;
  manifest: string;
}

/** 주어진 데이터 폴더 기준의 상태 경로(순수 계산). `findWorkspaceDataDir` 결과의 `dir` 을 넘길 때 쓴다. */
export function statePathsForDataDir(dir: string): WorkspaceStatePaths {
  const at = (...segments: string[]) => path.join(dir, ...segments);
  return {
    dir,
    goals: at("goals.json"),
    plans: at("plans.json"),
    multiEdit: at("multi-edit.json"),
    agents: at("agents.json"),
    workerTasks: at("worker-tasks.json"),
    journal: at("execution-journal.json"),
    undo: at("undo"),
    omc: at("omc"),
    logs: at("logs"),
    attachments: at("attachments"),
    browser: at("browser"),
    comfy: at("comfy"),
    worktrees: at("worktrees"),
    contextStore: at("context-store"),
    memoryLog: at("memory.md"),
    tokenCalibration: at("token-calibration.json"),
    serverCapabilities: at("server-capabilities.json"),
    contextWindows: at("context-windows.json"),
    backups: at("backups"),
    vs2022: at("vs2022"),
    skillsGenerated: at("skills-generated"),
    manifest: at(WORKSPACE_MANIFEST_NAME),
  };
}

/** 이 작업공간의 상태 경로(순수 계산, 디렉터리를 만들지 않는다). */
export function workspaceStatePaths(root: string, env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): WorkspaceStatePaths {
  return statePathsForDataDir(workspaceDataDir(root, env, deps));
}

/** 레거시 상태 폴더 `<ws>/.connect-code` — **이주 모듈과 doctor 만** 쓴다. 새 쓰기에 쓰지 않는다. */
export function legacyWorkspaceStateDir(root: string): string {
  return path.join(path.resolve(root), DATA_DIR_NAME);
}

/** 레거시 로그 폴더 `<ws>/LOG` — **이주 모듈과 doctor 만** 쓴다. */
export function legacyLogsDir(root: string): string {
  return path.join(path.resolve(root), LEGACY_LOGS_DIR_NAME);
}

/**
 * 결정 7 — 홈에 쓸 수 없을 때 이 작업공간이 쓸 휘발성 폴더: `<OS 임시>/connect-code-volatile[-uid]/workspaces/<slug>-<key>`.
 * **작업공간으로는 절대 되돌아가지 않는다** — 임시 폴더가 상대 경로이거나 작업공간 안이면 던진다(호출자는 저장 없이 경고).
 */
export function volatileFallbackDir(root: string, deps: DataPathDeps = {}): string {
  const base = volatileDataRoot(deps);
  if (isSameOrInside(base, path.resolve(root))) throw new WorkspaceDataPathError("volatile-inside-workspace");
  return path.join(base, WORKSPACES_DIR_NAME, workspaceDirName(workspaceSlug(root), workspaceKey(root)));
}
