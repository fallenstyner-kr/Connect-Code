import { mkdir, readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { createId, isPermissionError, isVolatileFallbackPath, volatileFallbackOrThrow, withFileLock, writeJsonAtomic } from "../runtime/AtomicFile.js";
import { userDataRoot } from "../runtime/WorkspaceDataPaths.js";
import { classifyBashCommand } from "../tools/impls/Bash/BashValidation.js";
import type { PermissionScope } from "./PermissionPolicy.js";

export interface TrustRule extends PermissionScope {
  id: string;
  createdAt: string;
  workspaceRoot: string;
  expiresAt?: string;
}

export class TrustStore {
  constructor(private filePath = defaultTrustPath()) {}

  async list(): Promise<TrustRule[]> {
    if (!existsSync(this.filePath)) return [];
    const raw = await readFile(this.filePath, "utf8");
    try {
      return JSON.parse(raw) as TrustRule[];
    } catch (error) {
      throw new Error(`Failed to parse trust store at ${this.filePath}: ${(error as Error).message}`);
    }
  }

  async remember(scope: PermissionScope, workspaceRoot: string, ttlMs?: number): Promise<TrustRule> {
    if (!scope.tool) throw new Error("trust scope requires a tool");
    if (scope.tool === "bash") {
      const prefix = scope.commandPrefix?.trim();
      if (!prefix) throw new Error("bash trust requires a command prefix");
      const classified = classifyBashCommand(prefix, { workspaceRoot });
      if (classified.critical) throw new Error(`bash trust refused for critical command (${classified.lane})`);
    }
    const now = Date.now();
    const rule: TrustRule = {
      ...scope,
      id: createId("trust"),
      createdAt: new Date(now).toISOString(),
      workspaceRoot,
      expiresAt: ttlMs ? new Date(now + ttlMs).toISOString() : undefined,
    };
    await this.lockedMutate(async () => {
      const rules = [...(await this.list()).filter((item) => !expired(item)), rule];
      await this.saveAll(rules);
    });
    return rule;
  }

  /** Run a read-modify-write under the trust-file lock. M-02: if acquiring the lock itself fails
   * with a permission error (read-only primary dir), redirect to the volatile fallback path (1.8.0 S3a — never the
   * workspace or cwd) — where saveAll's own write-fallback would otherwise be unreachable because the lock was never held. */
  private async lockedMutate(fn: () => Promise<void>): Promise<void> {
    try {
      await withFileLock(`${this.filePath}.lock`, fn);
      return;
    } catch (error) {
      if (!isPermissionError(error) || isVolatileFallbackPath(this.filePath)) throw error;
      this.filePath = relocateTrust(this.filePath, error);
    }
    await withFileLock(`${this.filePath}.lock`, fn);
  }

  async isTrusted(scope: PermissionScope, workspaceRoot: string): Promise<boolean> {
    // Read under the same file lock used for writes so a concurrent remember() doesn't expose
    // a partially-updated trust file. The lock is short-lived; trust checks are infrequent. M-02: a
    // permission error acquiring the lock (read-only primary dir) falls back to an unlocked read —
    // trust is fail-closed, so a transient read race can only deny, never wrongly grant.
    let rules: TrustRule[];
    try {
      rules = await withFileLock(`${this.filePath}.lock`, async () =>
        (await this.list()).filter((item) => !expired(item))
      );
    } catch (error) {
      if (!isPermissionError(error)) throw error;
      rules = (await this.list()).filter((item) => !expired(item));
    }
    if (rules.length === 0) return false;
    return rules.some((rule) => matches(rule, scope, workspaceRoot));
  }

  private async saveAll(rules: TrustRule[]): Promise<void> {
    try {
      await mkdir(path.dirname(this.filePath), { recursive: true });
      await writeJsonAtomic(this.filePath, rules);
    } catch (error) {
      if (!isPermissionError(error) || isVolatileFallbackPath(this.filePath)) throw error;
      const fallback = relocateTrust(this.filePath, error);
      this.filePath = fallback;
      await mkdir(path.dirname(fallback), { recursive: true });
      await writeJsonAtomic(fallback, rules);
    }
  }
}

/** bash 범위 비교 — 신뢰 규칙과 "이번 실행 동안 허용" 이 같은 선을 쓴다. */
export function commandPrefixMatches(rulePrefix: string, commandPrefix: string): boolean {
  const prefix = rulePrefix.trim();
  const command = commandPrefix.trim();
  return prefix.length > 0 && (command === prefix || command.startsWith(`${prefix} `));
}

function matches(rule: TrustRule, scope: PermissionScope, workspaceRoot: string): boolean {
  if (rule.workspaceRoot !== workspaceRoot) return false;
  if (rule.tool !== scope.tool) return false;
  if (rule.workspaceOnly !== scope.workspaceOnly) return false;
  if (rule.tool === "bash") {
    if (!rule.commandPrefix || !scope.commandPrefix) return false;
    return commandPrefixMatches(rule.commandPrefix, scope.commandPrefix);
  }
  /*
   * 경로를 담지 않은 규칙은 **"이 작업공간에서 이 도구"** 를 뜻한다 (2026-08-31 사용자 보고).
   *
   * 종전에는 이 자리에서 `return false` 로 떨어졌다. 그래서 `pathPrefix` 가 없는 규칙은
   * 어떤 경우에도 참이 되지 못했는데, 그런 범위를 만드는 경로가 여럿이다 —
   * `PermissionPolicy` 가 범위를 제안하지 않는 갈래(네트워크 접근 · RUN(auto)+careful ·
   * readOnly 의 interactive · interactive 기본값)와, 입력에 `path` 키가 없어
   * `pathFromInput` 이 비는 도구(`move_path` 의 from/to, `ast_grep_replace` 의 paths[]).
   *
   * 세 호스트 모두 그 경우 `{ tool, workspaceOnly: true }` 를 만들어 `remember()` 에
   * 넘기고 있었다(`ToolExecutor` · `SidebarChatProvider` · 데스크톱 `agentRunShared`).
   * `remember()` 는 받아서 `trust.json` 에 규칙을 쓰고, 데스크톱 카드는 "이 작업공간에
   * 기억했습니다" 라고 적었다. **셋 다 성공했다고 말하는데 다음 호출에서 또 물었다** —
   * 이 저장소가 반복해서 경계해 온 "되는 것처럼 보이는 죽은 버튼"이 여기 있었다.
   *
   * 넓히는 것이 아니라 **이미 준 것을 실제로 주는 것**이다. 폭발 반경은 세 겹으로 남는다.
   *
   *   - `workspaceOnly` 가 여전히 일치해야 하므로 작업공간 밖으로 새지 않는다.
   *   - `critical` 은 애초에 기억되지 않고(`remember` 호출부의 조건),
   *     보호된 도구는 `ToolExecutor` 가 신뢰 규칙을 아예 보지 않는다(`trustBypassable`).
   *   - 결정적으로 **`critical` 은 호출마다 다시 판정된다.** 도구 단위 규칙이 있어도
   *     `.git/` 이나 비밀 파일을 건드리는 그 호출은 `trustBypassable` 이 false 라
   *     신뢰 지름길을 타지 못하고 다시 묻는다. 도구를 통째로 기억해도 위험한 개별
   *     동작은 그대로 걸린다.
   *
   * 반대 방향은 닫아 둔다: 규칙이 경로를 특정하고 있는데 이번 호출의 대상을 모르면
   * 그 대상이 규칙 안에 있다고 **증명할 수 없으므로** 허용하지 않는다.
   */
  if (!rule.pathPrefix) return true;
  if (!scope.pathPrefix) return false;
  const prefix = normalizePathPrefix(rule.pathPrefix);
  const target = normalizePathPrefix(scope.pathPrefix);
  return target === prefix || target.startsWith(`${prefix}/`);
}

function normalizePathPrefix(value: string): string {
  return value.replace(/\\/g, "/").replace(/\/+$/, "");
}

function expired(rule: TrustRule): boolean {
  return !!rule.expiresAt && Date.parse(rule.expiresAt) <= Date.now();
}

/**
 * 신뢰 규칙은 **데이터 루트 하나**에만 산다 — `userDataRoot()/trust.json` (1.8.0 S3a, DESIGN F3).
 *
 * 예전 기본값은 `<cwd>/.connect-code/trust.json` 이 **있으면 그것을 먼저** 골랐다(권한 오류 폴백 자리를 다음 프로세스가 다시 찾으려고).
 * 그래서 clone 한 저장소에 커밋된 `trust.json` 이 그 저장소에서 연 창의 신뢰 규칙이 됐다 — 저장소가 "항상 허용" 을 공급하는 길이다.
 * 그 갈래를 없앴다. 폴백 자리는 이제 OS 임시 폴더의 휘발성 폴더이고(`volatileFallbackFor`), 그곳은 다시 읽지 않는다 — 신뢰는 닫힌 쪽으로 실패한다.
 * `CONNECT_CODE_DATA_DIR` 가 없으면 `userDataRoot()` 는 예전 `~/.connect-code` 와 글자까지 같다.
 */
function defaultTrustPath(): string {
  return path.join(userDataRoot(), "trust.json");
}

/** 권한 오류 폴백 — 휘발성 폴더. 물러날 수 없으면 원래 오류. */
function relocateTrust(filePath: string, cause: unknown): string {
  return volatileFallbackOrThrow(filePath, cause, "trust.json");
}
