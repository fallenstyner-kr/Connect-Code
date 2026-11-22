/**
 * 작업공간이 정한 쓰기 위치가 링크를 따라 작업공간 밖으로 나가는가 (2026-10-28 리뷰 R2).
 *
 * `memory.longTerm.path` 는 원래 프로젝트별(작업공간 스코프) 쓰기 위치이고 소비처가 모두 작업공간 루트에 결합하므로
 * 작업공간 값을 받는다(`brainPath` · `secondBrainRepo` 는 cwd 기준이라 금지 — 3차 재리뷰 N1). 다만 저장소가 쓰기 위치를 저장소 **밖**으로 정하면 안 되므로, 절대 경로와 `..` 탈출은 글자 검사
 * (`isWorkspaceContainedRelativePath`, 렌더러에도 실리는 레지스트리)가 막고, 저장소가 심어 둔 링크(심볼릭 링크 · 정션)로
 * 나가는 것은 루트를 아는 호스트가 이 모듈로 막는다 — 데스크톱 `readEffective` · VS Code `guardWorkspaceEscalation`.
 *
 * 로그 계약: 계측 없음. 판정만 돌려준다 — 경로 값은 어디에도 남기지 않는다(호출부는 키 이름만 진단에 싣는다).
 * 파일계를 읽을 수 없으면 "나간다" 로 본다(fail-closed): 확인하지 못한 쓰기 위치를 저장소가 정하게 두지 않는다.
 */
import fs from "node:fs";
import path from "node:path";
import { isWorkspaceRelativePathKey } from "./schema.js";

/** `relative` 를 `workspaceRoot` 에서 해석해, 가장 가까운 존재하는 조상의 실제 경로가 루트의 실제 경로 밖인가. */
export function escapesWorkspaceByLink(workspaceRoot: string, relative: string): boolean {
  try {
    const realRoot = fs.realpathSync.native(workspaceRoot);
    let probe = path.resolve(workspaceRoot, relative);
    // 아직 없는 파일(처음 쓰는 memory.md)은 가장 가까운 존재하는 조상으로 판정한다. lstat 이라 끊긴 링크도 "있다" 로 잡히고,
    // 그 뒤 realpath 가 실패해 나간다고 본다.
    for (;;) {
      try {
        fs.lstatSync(probe);
        break;
      } catch {
        const parent = path.dirname(probe);
        if (parent === probe) return true;
        probe = parent;
      }
    }
    const real = fs.realpathSync.native(probe);
    const rel = path.relative(realRoot, real);
    return rel === ".." || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel);
  } catch {
    return true;
  }
}

/** 이 작업공간 값이 링크로 루트를 벗어나는 경로 키 값인가. 경로 키가 아니거나 루트를 모르면 아니다(글자 검사가 따로 있다). */
export function workspaceValueEscapesByLink(key: string, value: unknown, workspaceRoot: string | undefined): boolean {
  return !!workspaceRoot && isWorkspaceRelativePathKey(key) && typeof value === "string" && escapesWorkspaceByLink(workspaceRoot, value.trim());
}

/**
 * `partitionWorkspaceSettings` 의 결과에서 링크로 나가는 경로 키를 무시 목록으로 옮긴다 — 데스크톱 읽기 경로와 진단 화면이
 * 같은 집합을 보게 한 곳에 둔다.
 */
export function dropWorkspaceLinkEscapes(
  workspaceRoot: string,
  split: { allowed: Record<string, unknown>; ignored: string[] },
): { allowed: Record<string, unknown>; ignored: string[] } {
  const allowed: Record<string, unknown> = {};
  const ignored = [...split.ignored];
  for (const [key, value] of Object.entries(split.allowed)) {
    if (workspaceValueEscapesByLink(key, value, workspaceRoot)) ignored.push(key);
    else allowed[key] = value;
  }
  return { allowed, ignored: ignored.sort() };
}
