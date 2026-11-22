/**
 * Plan 121 §3.7 (Plan 120 §6.3): coverage ledger. Accounts every cold-history source unit as exactly
 * one of `mapped` (shown to the semantic summarizer), `extractive` (covered by the deterministic
 * fallback), or `omitted` (deliberately not covered, with a reason). The point is that a call-cap or
 * deadline must NEVER silently drop a chunk — an uncovered unit is an explicit `omitted` entry with a
 * reason, and `summary().balanced` is true only when every unit is accounted for.
 */
export type CoverageDisposition = "mapped" | "extractive" | "omitted";

export interface CoverageEntry {
  unitId: string;
  disposition: CoverageDisposition;
  reason?: string;
}

export interface CoverageSummary {
  total: number;
  mapped: number;
  extractive: number;
  omitted: number;
  /** Distinct units with any disposition recorded. */
  accounted: number;
  /** True when every known unit has a disposition (no silent gap). */
  balanced: boolean;
}

// Upgrade-only precedence: once a unit is `mapped` it stays mapped even if a later pass would have
// recorded it `omitted` (a unit shown to the summarizer is covered regardless of a later deadline).
const PRECEDENCE: Record<CoverageDisposition, number> = { omitted: 0, extractive: 1, mapped: 2 };

export class CoverageLedger {
  private readonly entries = new Map<string, CoverageEntry>();

  constructor(private readonly allUnitIds: readonly string[]) {}

  /** Record a unit's disposition. A stronger disposition never downgrades to a weaker one. */
  record(unitId: string, disposition: CoverageDisposition, reason?: string): void {
    const prev = this.entries.get(unitId);
    if (prev && PRECEDENCE[prev.disposition] >= PRECEDENCE[disposition]) return;
    this.entries.set(unitId, { unitId, disposition, reason });
  }

  recordMany(unitIds: Iterable<string>, disposition: CoverageDisposition, reason?: string): void {
    for (const id of unitIds) this.record(id, disposition, reason);
  }

  omittedEntries(): CoverageEntry[] {
    return [...this.entries.values()].filter((entry) => entry.disposition === "omitted");
  }

  summary(): CoverageSummary {
    let mapped = 0;
    let extractive = 0;
    let omitted = 0;
    for (const entry of this.entries.values()) {
      if (entry.disposition === "mapped") mapped += 1;
      else if (entry.disposition === "extractive") extractive += 1;
      else omitted += 1;
    }
    return {
      total: this.allUnitIds.length,
      mapped,
      extractive,
      omitted,
      accounted: this.entries.size,
      balanced: this.entries.size === this.allUnitIds.length,
    };
  }

  /** One-line telemetry describing any coverage gap, or undefined when everything is covered. */
  warning(): string | undefined {
    const summary = this.summary();
    const uncovered = summary.total - summary.accounted;
    if (summary.omitted === 0 && uncovered === 0) return undefined;
    const gaps = summary.omitted + uncovered;
    const reason = this.omittedEntries()[0]?.reason;
    return `coverage-incomplete: ${gaps} of ${summary.total} source units not mapped${reason ? ` (${reason})` : ""}`;
  }
}
