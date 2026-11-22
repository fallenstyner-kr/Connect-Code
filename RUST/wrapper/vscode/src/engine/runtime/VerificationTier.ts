/**
 * 변경 크기에 맞춰 검증 비용을 고른다 — Plan 153 §4-D.
 *
 * ## 무엇이 비어 있었나
 *
 * 검증기 명령이 하나고, 변경 크기와 무관하게 늘 같은 것이 돌았다. 두 방향 모두에서 낭비다 —
 * 한 줄 오타 수정에 전체 검증을 돌리는 것과, **보안에 닿는 변경을 가벼운 검증으로 통과시키는
 * 것.**
 *
 * 등급 개념 자체는 이 저장소에 이미 있다(`verify:fast` 약 35초 / `npm test` / `verify:all`).
 * 없던 것은 **자동 선택**이다.
 *
 * ## 이것은 편의 기능이 아니라 판정 기능이다
 *
 * 등급을 잘못 고르면 검증을 건너뛴 것과 같다. 그래서 규칙을 한 방향으로 기울였다:
 *
 * - **의심스러우면 올린다.** 알 수 없는 입력(음수·NaN·미상 커버리지)은 낮추는 근거가 아니다.
 * - **보안은 크기를 무시한다.** 한 줄이어도 THOROUGH 다.
 * - **모든 판정은 이유를 함께 낸다.** 등급이 내려간 이유를 사람이 읽을 수 없으면, 이 기능은
 *   조용히 검증을 줄이는 장치가 된다.
 */

export type VerificationTier = "LIGHT" | "STANDARD" | "THOROUGH";

export type TestCoverage = "none" | "partial" | "full" | "unknown";

export interface ChangeMetadata {
  filesChanged: number;
  linesChanged: number;
  hasArchitecturalChanges: boolean;
  hasSecurityImplications: boolean;
  testCoverage: TestCoverage;
}

export interface TierDecision {
  tier: VerificationTier;
  /** 사람이 읽는 판정 근거. 비어 있는 경우는 없다. */
  reasons: string[];
}

const ORDER: VerificationTier[] = ["LIGHT", "STANDARD", "THOROUGH"];

function atLeast(current: VerificationTier, floor: VerificationTier): VerificationTier {
  return ORDER.indexOf(floor) > ORDER.indexOf(current) ? floor : current;
}

/** 0 이상의 정수만 신뢰한다. 그 밖의 값은 **모른다**는 뜻이고, 모르는 것은 낮출 근거가 아니다. */
function trustedCount(value: number): number | undefined {
  return Number.isFinite(value) && Number.isInteger(value) && value >= 0 ? value : undefined;
}

export function selectVerificationTier(change: ChangeMetadata): TierDecision {
  const reasons: string[] = [];

  /*
   * 보안이 먼저다. 크기·커버리지와 **무관하게** 최고 등급이고, 아래 어떤 규칙도 이것을
   * 낮추지 못한다. 비밀값 한 줄이 새는 변경은 한 줄이라서 안전한 것이 아니다.
   */
  if (change.hasSecurityImplications) {
    return { tier: "THOROUGH", reasons: ["보안에 영향을 주는 변경 — 크기와 무관하게 THOROUGH"] };
  }

  const files = trustedCount(change.filesChanged);
  const lines = trustedCount(change.linesChanged);

  if (files === undefined || lines === undefined) {
    return {
      tier: "THOROUGH",
      reasons: [`변경 규모를 읽지 못했다(files=${change.filesChanged}, lines=${change.linesChanged}) — 모르면 올린다`],
    };
  }

  let tier: VerificationTier = "LIGHT";
  reasons.push(`변경 ${files}개 파일 / ${lines}줄`);

  if (change.hasArchitecturalChanges) {
    tier = atLeast(tier, "THOROUGH");
    reasons.push("구조에 닿는 변경 — THOROUGH");
  }

  /*
   * 경계값은 크게 잡았다. 이 숫자를 넘겼다고 반드시 위험한 것은 아니지만, **아래로 틀리는
   * 비용이 위로 틀리는 비용보다 크다** — 위로 틀리면 몇 분 더 기다리고, 아래로 틀리면 결함이
   * 나간다.
   */
  if (files > 20 || lines > 500) {
    tier = atLeast(tier, "THOROUGH");
    reasons.push(`큰 변경(파일 20 초과 또는 500줄 초과) — THOROUGH`);
  } else if (files > 5 || lines > 100) {
    tier = atLeast(tier, "STANDARD");
    reasons.push("중간 규모 변경 — STANDARD 이상");
  }

  if (change.testCoverage === "none") {
    tier = atLeast(tier, "THOROUGH");
    reasons.push("이 변경을 덮는 시험이 없다 — THOROUGH");
  } else if (change.testCoverage === "partial" || change.testCoverage === "unknown") {
    tier = atLeast(tier, "STANDARD");
    reasons.push(
      change.testCoverage === "unknown"
        ? "시험 커버리지를 모른다 — STANDARD 이상"
        : "시험이 일부만 덮는다 — STANDARD 이상",
    );
  }

  return { tier, reasons };
}

/**
 * 경로만 보고 보안·구조 관련 여부를 추정한다.
 *
 * **추정이지 판정이 아니다.** 놓치는 쪽이 아니라 과하게 잡는 쪽으로 틀리도록 골랐다 —
 * 이 함수가 틀려서 등급이 올라가면 몇 분을 더 쓰고, 틀려서 내려가면 검증을 건너뛴다.
 */
export function classifyChangedPaths(paths: readonly string[]): {
  hasSecurityImplications: boolean;
  hasArchitecturalChanges: boolean;
} {
  const normalized = paths.map((p) => p.replace(/\\/g, "/").toLowerCase());
  const security = /(^|\/)(auth|secret|credential|permission|trust|token|crypto|sanitiz|password)|secretstore|safefetch|dpapi|\.env/;
  const architectural = /(^|\/)(schema|migration|createruntimeenvironment|package\.json|tsconfig)|runtime\/[a-z]*store\.ts$|^src\/config\//;
  return {
    hasSecurityImplications: normalized.some((p) => security.test(p)),
    hasArchitecturalChanges: normalized.some((p) => architectural.test(p)),
  };
}

export interface TierCommands {
  /** LIGHT 등급에서 돌릴 명령. 없으면 STANDARD 명령으로 올라간다. */
  light?: string;
  /** 기준 명령. 지금까지 늘 돌던 그것이다. */
  standard?: string;
  /** THOROUGH 등급에서 돌릴 명령. 없으면 STANDARD 로 내려가며, 그 사실이 이유에 남는다. */
  thorough?: string;
}

export interface ResolvedTierCommand {
  command?: string;
  /** 실제로 쓰인 등급. 요청한 등급과 다를 수 있다(명령이 없어서). */
  effectiveTier: VerificationTier;
  reasons: string[];
}

/**
 * 고른 등급을 실제 명령으로 바꾼다.
 *
 * 등급에 맞는 명령이 없을 때 **조용히 내려가지 않는다.** 내려간 사실과 이유를 `reasons` 에
 * 담아, 호출부가 그것을 기록에 남길 수 있게 한다 — 이 기능이 조용히 검증을 줄이는 장치가
 * 되지 않게 막는 유일한 장치가 그 한 줄이다.
 */
export function resolveTierCommand(tier: VerificationTier, commands: TierCommands): ResolvedTierCommand {
  const reasons: string[] = [];
  const pick = (t: VerificationTier): string | undefined =>
    t === "LIGHT" ? commands.light : t === "STANDARD" ? commands.standard : commands.thorough;

  const direct = pick(tier);
  if (direct && direct.trim().length > 0) return { command: direct, effectiveTier: tier, reasons };

  /*
   * LIGHT 는 **위로** 떨어진다(더 무거운 검증은 안전한 방향), THOROUGH 는 **아래로** 떨어질
   * 수밖에 없다(더 무거운 것이 없다). 후자는 위험하므로 반드시 이유를 남긴다.
   */
  if (tier === "LIGHT") {
    const fallback = commands.standard ?? commands.thorough;
    if (fallback) reasons.push("LIGHT 명령이 없어 기준 명령으로 올렸다");
    return { command: fallback, effectiveTier: fallback === commands.thorough && !commands.standard ? "THOROUGH" : "STANDARD", reasons };
  }

  const fallback = commands.standard ?? commands.light;
  if (fallback) {
    reasons.push(`${tier} 명령이 설정되지 않아 더 가벼운 검증으로 내려갔다 — 이 변경은 ${tier} 를 요구했다`);
    return { command: fallback, effectiveTier: commands.standard ? "STANDARD" : "LIGHT", reasons };
  }
  reasons.push("등급별 명령이 하나도 설정되지 않았다");
  return { command: undefined, effectiveTier: tier, reasons };
}
