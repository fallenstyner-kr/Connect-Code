import * as path from "node:path";
import { workspaceDataDir, type DataPathDeps } from "./WorkspaceDataPaths.js";

/**
 * `memory.longTerm.path` 판정의 **단일 출처** (4차 QA Q4-03 · 04 · 05 · 20).
 *
 * 사용자 결정: 이 값은 언제나 **중앙 데이터 폴더 기준 상대 경로**다. 그런데 실행 쪽 네 곳(CLI · VS Code 의 기억 기록, 과거 실행 회상 훅,
 * `run_lookup` 도구)이 `path.join(<data>, 설정값)` 으로 검증 없이 이어 붙여, 절대 경로는 데이터 폴더 뒤에 드라이브를 붙여 매번 ENOENT,
 * `..` 는 데이터 폴더 밖 파일에 프롬프트와 답을 덧붙였고, `D:mem.md` · `a:b.md` 는 EINVAL 과 0바이트 파일을 남겼다. 이주 쪽만 같은 값을
 * 거절하고 있었다. 이제 이주(`WorkspaceDataMigration`)와 실행 쪽, `doctor`(`workspaceFootprint`) · `/storage` 가 모두 이 함수의 결과를 쓴다.
 *
 * 잘못된 값이면 기본값 `memory.md` 로 물러난다(기록을 끊지 않는다) — 그 사실은 호스트가 사용자에게 **한 번** 알린다
 * (`takeMemoryLogPathWarning`). 명시 플래그(CLI `--memory-log`)는 이 판정 밖이다(지금 동작 유지).
 *
 * 로그 계약: 아무것도 기록하지 않는다. 순수 판정 + 프로세스 안의 "이미 알렸다" 집합뿐이다.
 */

/** 기본값(`schema.ts` 의 `memory.longTerm.path`). */
export const DEFAULT_MEMORY_LOG_PATH = "memory.md";
/** 조각 수 상한 — 이주의 판정과 같다. */
const MEMORY_LOG_MAX_SEGMENTS = 8;

export type MemoryLogPathRejection = "empty" | "absolute" | "drive" | "parent" | "unsafe-name" | "too-deep";

export interface MemoryLogPathResolution {
  /** 실제로 쓰는 데이터 폴더 기준 조각(잘못된 값이면 기본값의 조각). */
  segments: string[];
  /** `segments` 를 `/` 로 이은 표시용 상대 경로. */
  relative: string;
  /** 설정에 적힌 값(앞뒤 공백 제거). */
  setting: string;
  /** 설정값을 쓰지 않은 이유 — 있으면 기본값으로 물러났다. */
  rejected?: MemoryLogPathRejection;
}

/**
 * 복사 · 기록해도 되는 이름 조각인가(§7 — 경로 구분자 · `..` · 장치 이름 거부). 이주가 `readdir` 한 이름에 쓰고, 기억 로그 경로의 조각에도 쓴다.
 * 거부: 빈 이름, `.`/`..`, `/` `\` NUL `:` 제어 문자, Windows 금지 문자 `<>"|?*`, 끝 점 · 공백, 255자 초과, 예약 장치 이름(확장자 무관).
 */
export function isSafeMigrationName(name: string): boolean {
  if (name.length === 0 || name.length > 255 || name === "." || name === "..") return false;
  if (/[\\/:\u0000-\u001f<>"|?*]/.test(name)) return false;
  if (/[. ]$/.test(name)) return false;
  const stem = name.split(".")[0] ?? "";
  return !/^(con|prn|aux|nul|conin\$|conout\$|com[0-9¹²³]|lpt[0-9¹²³])$/i.test(stem.trimEnd());
}

function rejectionOf(setting: string): { segments?: string[]; rejected?: MemoryLogPathRejection } {
  if (!setting) return { rejected: "empty" };
  if (/^[a-zA-Z]:/.test(setting)) return { rejected: path.win32.isAbsolute(setting) ? "absolute" : "drive" };
  if (path.isAbsolute(setting) || path.win32.isAbsolute(setting) || path.posix.isAbsolute(setting)) return { rejected: "absolute" };
  const segments = setting.split(/[\\/]+/).filter((segment) => segment !== "" && segment !== ".");
  if (segments.length === 0) return { rejected: "empty" };
  if (segments.some((segment) => segment === "..")) return { rejected: "parent" };
  if (segments.length > MEMORY_LOG_MAX_SEGMENTS) return { rejected: "too-deep" };
  if (segments.some((segment) => !isSafeMigrationName(segment))) return { rejected: "unsafe-name" };
  return { segments };
}

/** 설정값을 판정한다. 던지지 않는다. `undefined` 는 기본값이다(거절이 아니다). */
export function resolveMemoryLogSetting(setting: string | undefined): MemoryLogPathResolution {
  const value = (setting ?? DEFAULT_MEMORY_LOG_PATH).trim();
  const verdict = rejectionOf(value);
  const segments = verdict.segments ?? [DEFAULT_MEMORY_LOG_PATH];
  return { segments, relative: segments.join("/"), setting: value, ...(verdict.rejected ? { rejected: verdict.rejected } : {}) };
}

/** 이 작업공간의 기억 로그 파일 — 데이터 폴더 아래만 가리킨다. 실행 쪽 모든 자리가 이것을 쓴다. */
export function memoryLogFile(workspaceRoot: string, setting: string | undefined, env: NodeJS.ProcessEnv = process.env, deps: DataPathDeps = {}): { file: string } & MemoryLogPathResolution {
  const resolution = resolveMemoryLogSetting(setting);
  return { file: path.join(workspaceDataDir(workspaceRoot, env, deps), ...resolution.segments), ...resolution };
}

const REASON_TEXT: Record<MemoryLogPathRejection, { en: string; ko: string }> = {
  empty: { en: "it is empty", ko: "값이 비어 있습니다" },
  absolute: { en: "it is an absolute path", ko: "절대 경로입니다" },
  drive: { en: "it names a drive", ko: "드라이브를 가리킵니다" },
  parent: { en: "it contains '..'", ko: "'..' 가 들어 있습니다" },
  "unsafe-name": { en: "it contains a character or name that cannot be used in a file name", ko: "파일 이름에 쓸 수 없는 문자나 이름이 들어 있습니다" },
  "too-deep": { en: "it has too many folder levels", ko: "폴더 단계가 너무 많습니다" },
};

/** 물러난 이유 한 구절(doctor · 알림 공용). */
export function memoryLogRejectionText(reason: MemoryLogPathRejection, language: "en" | "ko"): string {
  return REASON_TEXT[reason][language];
}

/** 사용자 알림 한 줄. 거절이 없으면 `undefined`. 설정값 원문(경로 · 계정명이 들 수 있다)은 싣지 않고 이유만 말한다(검토 L1). */
export function memoryLogPathWarning(resolution: MemoryLogPathResolution): { en: string; ko: string } | undefined {
  if (!resolution.rejected) return undefined;
  const reason = REASON_TEXT[resolution.rejected];
  return {
    en: `The memory.longTerm.path setting was not used because ${reason.en}; the memory log is written to ${DEFAULT_MEMORY_LOG_PATH} in the data folder. Use a path relative to the data folder.`,
    ko: `memory.longTerm.path 설정값은 ${reason.ko}. 그래서 쓰지 않고 데이터 폴더의 ${DEFAULT_MEMORY_LOG_PATH} 에 기억 로그를 씁니다. 데이터 폴더 기준 상대 경로로 정하세요.`,
  };
}

const warned = new Set<string>();

/** 이 설정값을 이 프로세스에서 처음 알리는가 — 처음이면 true 를 돌려주고 기억한다(같은 값은 다시 알리지 않는다). */
export function takeMemoryLogPathWarning(resolution: MemoryLogPathResolution): boolean {
  if (!resolution.rejected || warned.has(resolution.setting)) return false;
  warned.add(resolution.setting);
  return true;
}

/** 시험 전용 — "이미 알림" 집합을 비운다. */
export function resetMemoryLogPathWarnings(): void {
  warned.clear();
}
