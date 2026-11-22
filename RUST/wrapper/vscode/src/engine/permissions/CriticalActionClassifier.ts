import { existsSync, realpathSync } from "node:fs";
import * as path from "node:path";
import { classifyBashCommand, manifestsToProbe, mentionsPythonInstaller, type BashValidationLane } from "../tools/impls/Bash/BashValidation.js";

export type { BashValidationLane } from "../tools/impls/Bash/BashValidation.js";

export interface CriticalAction {
  critical: boolean;
  lane: BashValidationLane;
  reason: string;
  /** 파일 영향 범위를 명령 문자열에서 읽을 수 없다 (종합 QA 2026-10-17, A2) — `BashValidationResult.opaqueEffects`. */
  opaqueEffects?: true;
  /** 스크립트 파일을 실행한다 (종합 QA 2026-10-17, P2-7) — `BashValidationResult.scriptFile`. 엄격 모드만 본다. */
  scriptFile?: true;
}

/**
 * 작업공간에 있는 매니페스트를 실제로 확인해 분류기에 넘긴다 (57회차 R57-A).
 *
 * `classifyBashCommand` 는 순수 함수로 남긴다 — 문자열을 넣으면 판정이 나오고, 테스트가
 * 디스크를 만들 필요가 없다. 파일시스템을 아는 자리는 권한 쪽인 여기다.
 *
 * `manifestsToProbe` 가 빈 배열을 주면 stat 을 한 번도 하지 않는다. 설치 명령이 아닌
 * 명령 — 즉 거의 전부 — 은 종전과 똑같은 비용으로 지나간다. 캐시는 두지 않는다:
 * 대상은 실행당 많아야 한 번의 `existsSync` 이고, 캐시가 틀리는 쪽(사이에 매니페스트가
 * 생기거나 사라진 경우)은 승인을 **덜** 묻는 방향으로 틀릴 수 있다.
 */
export function classifyCommand(command: string, workspaceRoot?: string): CriticalAction {
  const probe = workspaceRoot ? manifestsToProbe(command) : [];
  const workspaceManifests = probe.length > 0 && workspaceRoot
    ? probe.filter((name) => existsSync(path.join(workspaceRoot, name)))
    : undefined;
  const pythonEnvironment = workspaceRoot && mentionsPythonInstaller(command)
    ? {
        activeVirtualEnvInWorkspace: activeVirtualEnvInWorkspace(workspaceRoot),
        workspaceVenv: existsSync(path.join(workspaceRoot, ".venv")) && isInsideWorkspace(workspaceRoot, path.join(workspaceRoot, ".venv")) && uvPicksWorkspaceVenv(workspaceRoot),
        isWorkspaceVenvActivation: (script: string) => isVenvActivationScript(workspaceRoot, script),
        pathStaysInWorkspaceOnDisk: (raw: string) => {
          const target = resolveInWorkspace(workspaceRoot, raw);
          return path.resolve(workspaceRoot) === path.resolve(target) || isInsideWorkspace(workspaceRoot, target);
        },
      }
    : {};
  return classifyBashCommand(command, { workspaceRoot, workspaceManifests, ...pythonEnvironment });
}

/**
 * 맨 `pip` 가 작업 폴더 안의 가상환경으로 가는가 (2026-11-04 QA BUG-005). 활성화는 VIRTUAL_ENV 를 정하고 그 실행 파일 폴더를 PATH 맨 앞에 넣는다.
 * VIRTUAL_ENV 만으로는 pip 이 바뀌지 않고 PATH 가 고른다 — 그래서 둘 다 본다. 어긋나면 어디로 갈지 모르므로 묻는다.
 */
function activeVirtualEnvInWorkspace(workspaceRoot: string): boolean {
  const venv = process.env.VIRTUAL_ENV?.trim();
  if (!venv || !isInsideWorkspace(workspaceRoot, venv)) return false;
  const first = (process.env.PATH ?? "").split(path.delimiter)[0]?.trim();
  if (!first) return false;
  const expected = path.join(path.resolve(venv), process.platform === "win32" ? "Scripts" : "bin");
  const actual = path.resolve(first);
  return process.platform === "win32" ? actual.toLowerCase() === expected.toLowerCase() : actual === expected;
}

/** 글자가 아니라 디스크로 본다 — `.venv` 가 정션 · 심볼릭 링크로 밖의 공유 환경을 가리키면 안이 아니다(2차 검토 R6, QA 사고 1번과 같은 결과). */
function isInsideWorkspace(workspaceRoot: string, target: string): boolean {
  const relative = path.relative(realLocation(workspaceRoot), realLocation(target));
  return relative !== "" && relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}

const REAL_LOCATION_MAX_LENGTH = 32767;
const REAL_LOCATION_MAX_SEGMENTS = 256;

/** 경로의 실제 위치. 없는 경로는 있는 데까지 풀고 나머지를 붙인다 — Windows 의 `.venv/Scripts/pip` 은 실제 파일이 `pip.exe` 라 통째로는 풀리지 않는다. */
export function realLocation(target: string): string {
  // 깊은 경로는 풀지 않는다 — 세그먼트마다 `realpathSync` 가 돌아 O(n²) 이고(10만 자 32초) 동기 호출이라 이벤트 루프를 막는다. Windows 경로 상한 안쪽만 디스크로 본다 (독립 검토 B LOW-6).
  if (target.length > REAL_LOCATION_MAX_LENGTH || target.split(/[\\/]/, REAL_LOCATION_MAX_SEGMENTS + 1).length > REAL_LOCATION_MAX_SEGMENTS) return path.resolve(target);
  const missing: string[] = [];
  for (let current = path.resolve(target); ; current = path.dirname(current)) {
    try {
      return path.join(realpathSync(current), ...missing);
    } catch {
      if (path.dirname(current) === current) return path.resolve(target);
      missing.unshift(path.basename(current));
    }
  }
}

function resolveInWorkspace(workspaceRoot: string, raw: string): string {
  return path.resolve(workspaceRoot, process.platform === "win32" ? raw : raw.replace(/\\/g, "/"));
}

/** `uv` 는 `VIRTUAL_ENV` → `CONDA_PREFIX` → `.venv` 순으로 찾는다 (독립 검토 M1). 앞의 둘이 밖을 가리키면 작업 폴더의 `.venv` 가 있어도 밖에 설치한다. */
function uvPicksWorkspaceVenv(workspaceRoot: string): boolean {
  return [process.env.VIRTUAL_ENV, process.env.CONDA_PREFIX].every((value) => !value?.trim() || isInsideWorkspace(workspaceRoot, value.trim()));
}

/** 활성화 스크립트가 실제 있고 옆에(`<venv>/pyvenv.cfg`) 가상환경 표식이 있는가 (독립 검토 H4). 없으면 활성화가 실패하고 뒤의 `pip` 이 그대로 돈다. */
function isVenvActivationScript(workspaceRoot: string, script: string): boolean {
  const resolved = resolveInWorkspace(workspaceRoot, script);
  return existsSync(resolved) && existsSync(path.join(path.dirname(path.dirname(resolved)), "pyvenv.cfg")) && isInsideWorkspace(workspaceRoot, resolved);
}
