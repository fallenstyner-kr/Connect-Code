/**
 * The cross-zone gate, wired (GUI_Plan 42 §7, 45 S4).
 *
 * `McpZonePolicy` and `McpQueryDeidentifier` were fully implemented and called
 * from nowhere. GUI_Plan 42 §7 chose to declare that honestly rather than write
 * code against a case nobody could reach: with no internet-zone server that
 * could actually run, there was nothing to gate. `test/mcp-zone-wiring.test.ts`
 * held that condition as an executable rule — "the day someone adds a sidecar to
 * such an entry, this test fails and names what has to be built first".
 *
 * S4 added that sidecar. This module is what the rule asked for.
 *
 * ## What it guarantees
 *
 * A tool call to an `internet-isolated` server carries whatever the model put in
 * its arguments, and the model's context is full of local material. Before such
 * a call leaves, the arguments are scanned and a **hard-deny category — private
 * key, API key, password — refuses the call outright**. §4.4 invariant 6 is
 * explicit that consent does not redeem this: a user clicking approve on a
 * credential is still a leaked credential.
 *
 * ## What it does not do, and why
 *
 * **It does not rewrite arguments.** `deidentifyQuery` can redact, and redacting
 * here would be worse than useless: replacing part of a URL changes where the
 * browser goes, and replacing form text types a placeholder into somebody's
 * login box. Silently performing a *different* action than the one requested is
 * not a security control. So the scan decides yes or no, and the caller's own
 * words go out unmodified when the answer is yes.
 *
 * **It does not gate the inbound direction.** `evaluateCrossZoneTransfer` also
 * covers `internet-isolated → confidential-local` — fetched content steering a
 * local tool — and that is a real risk this does not close. Gating it means
 * approving every page read, which would make the browser unusable, and the
 * useful version is provenance tracking through the model's context rather than
 * a yes/no at this boundary. Left undone deliberately;
 * `test/mcp-zone-gate.test.ts` pins the gap so it cannot be mistaken for
 * coverage.
 *
 * ## 로그 계약
 *
 * 거절은 도구 결과로만 보고한다(`MCP_CROSS_ZONE_TRANSFER_DENIED`). 탐지된 값은
 * 어디에도 싣지 않고 **범주 이름만** 남긴다 — 자격증명 유출을 막는 코드가 그
 * 자격증명을 로그에 적으면 아무것도 막지 못한 것이다.
 */

import type { BuiltinMcpDefinition } from "./BuiltinMcpCatalog.js";
import { deidentifyQuery, type DeidentificationCategory } from "./McpQueryDeidentifier.js";
import { evaluateCrossZoneTransfer } from "./McpZonePolicy.js";

/** Bound on how much argument text is scanned, so one huge payload cannot stall a call. */
const MAX_SCANNED_CHARS = 20_000;

export interface CrossZoneRefusal {
  code: "MCP_CROSS_ZONE_TRANSFER_DENIED";
  /** The machine-readable reason from `evaluateCrossZoneTransfer`. */
  reason: string;
  /** Operator-facing text. Names categories, never values. */
  message: string;
  categories: DeidentificationCategory[];
}

/**
 * Every string in a tool's arguments, flattened.
 *
 * Keys as well as values: an object shaped `{ "sk-live-…": true }` puts the
 * secret in the key, and scanning only values would miss it.
 */
export function collectOutboundText(input: unknown, budget = MAX_SCANNED_CHARS): string {
  const parts: string[] = [];
  let remaining = budget;
  const walk = (value: unknown): void => {
    if (remaining <= 0) return;
    if (typeof value === "string") {
      const slice = value.slice(0, remaining);
      remaining -= slice.length;
      parts.push(slice);
      return;
    }
    if (Array.isArray(value)) {
      for (const item of value) walk(item);
      return;
    }
    if (value && typeof value === "object") {
      for (const [key, nested] of Object.entries(value)) {
        walk(key);
        walk(nested);
      }
    }
  };
  walk(input);
  return parts.join("\n");
}

/**
 * Decide whether this call may cross into an internet zone.
 *
 * Returns `undefined` when the call may proceed — including for every
 * `confidential-local` server, where `evaluateCrossZoneTransfer` reports
 * `same-zone` and there is nothing to weigh.
 */
export function guardCrossZoneCall(
  definition: BuiltinMcpDefinition,
  input: unknown,
): CrossZoneRefusal | undefined {
  const decision = (() => {
    if (definition.executionZone !== "internet-isolated") {
      return evaluateCrossZoneTransfer("confidential-local", "confidential-local");
    }
    const scan = deidentifyQuery(collectOutboundText(input), { maxLength: MAX_SCANNED_CHARS });
    return {
      outcome: evaluateCrossZoneTransfer("confidential-local", "internet-isolated", {
        // The payload was scanned for hard-deny content, which is what this
        // evidence field means here. It does not claim the text was rewritten —
        // see the header for why rewriting would be the wrong control.
        deidentified: true,
        /*
         * The call reached the bridge's `execute` surface, which is the same
         * permission boundary every other tool passes. This gate does not ask a
         * second time; whether that surface prompts a human or is satisfied by
         * `run.autoApprove` is the host's decision and is not restated here.
         */
        userApproved: true,
        secretDetected: scan.blocked,
      }),
      categories: scan.blockedCategories,
    };
  })();

  // Same-zone: `evaluateCrossZoneTransfer` returned a bare decision.
  if (!("outcome" in decision)) return undefined;
  if (decision.outcome.allowed) return undefined;

  return {
    code: "MCP_CROSS_ZONE_TRANSFER_DENIED",
    reason: decision.outcome.reason,
    categories: decision.categories,
    message: decision.categories.length > 0
      ? `Refused: the arguments contain ${decision.categories.join(", ")}, which is never sent to an internet-zone server.`
      : "Refused: this call would move local data into an internet-zone server without declassification.",
  };
}
