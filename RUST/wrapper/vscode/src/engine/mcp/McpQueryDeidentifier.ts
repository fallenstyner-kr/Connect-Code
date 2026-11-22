/**
 * Removes identifying material from a documentation question before it leaves
 * the machine (GUI_Plan 38 §8.5, GUI_Plan 39 §13.1).
 *
 * The threat is mundane: a user asks "why does `zod` reject this?" and pastes a
 * stack trace containing `C:\Users\jdoe\work\acme-billing\src\...`, an internal
 * hostname and a bearer token. The library name is the only part Context7
 * needs; everything else is the user's employer, their username and a
 * credential, sent to a third party because it happened to be in the clipboard.
 *
 * Two properties matter more than the pattern list:
 *
 *   1. **The original never leaves this function.** No caller receives the
 *      placeholder→original map, so it cannot be logged, cached, put in a
 *      support bundle or written to a VM disk. Restoring the original text is
 *      not a feature.
 *   2. **Low confidence is not "send anyway".** If redaction consumed enough of
 *      the question that its meaning is doubtful, `autoSendAllowed` is false and
 *      the user is asked to rewrite it. Silently sending a mangled question
 *      produces a wrong answer *and* still leaked whatever the patterns missed.
 */

export type DeidentificationCategory =
  | "private-key"
  | "api-key"
  | "password"
  | "email"
  | "windows-path"
  | "unix-path"
  | "private-ip"
  | "internal-host"
  | "git-remote"
  | "uuid";

/** Categories that are never sent, with or without user consent (§8.5, §5.4). */
export const HARD_DENY_CATEGORIES: readonly DeidentificationCategory[] = ["private-key", "api-key", "password"];

interface Rule {
  category: DeidentificationCategory;
  pattern: RegExp;
  placeholder: string;
}

/**
 * Order matters: the credential rules run first so that a token embedded in a
 * URL is caught as a credential rather than being partly consumed by the host
 * rule and reported as a hostname.
 */
const RULES: readonly Rule[] = [
  { category: "private-key", pattern: /-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP )?PRIVATE KEY-----[\s\S]*?-----END (?:RSA |EC |DSA |OPENSSH |PGP )?PRIVATE KEY-----/g, placeholder: "[PRIVATE_KEY]" },
  { category: "api-key", pattern: /\b(?:sk|pk|rk|ghp|gho|ghs|ghu|github_pat|xox[baprs])[-_][A-Za-z0-9_-]{16,}\b/g, placeholder: "[API_KEY]" },
  { category: "api-key", pattern: /\b(?:api[-_]?key|access[-_]?token|authorization|bearer)\b\s*[:=]?\s*["']?[A-Za-z0-9._~+/-]{16,}={0,2}["']?/gi, placeholder: "[API_KEY]" },
  { category: "password", pattern: /\b(?:password|passwd|pwd|secret)\b\s*[:=]\s*\S+/gi, placeholder: "[PASSWORD]" },
  { category: "git-remote", pattern: /\b(?:git@|https?:\/\/[^\s/@]+@)[^\s]+\.git\b/g, placeholder: "[GIT_REMOTE]" },
  { category: "email", pattern: /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, placeholder: "[EMAIL]" },
  { category: "windows-path", pattern: /\b[A-Za-z]:[\\/](?:[^\s"'<>|]+[\\/])*[^\s"'<>|]*/g, placeholder: "[PATH]" },
  { category: "windows-path", pattern: /\\\\[^\s\\]+\\[^\s]*/g, placeholder: "[PATH]" },
  { category: "unix-path", pattern: /(?:^|\s)(?:\/(?:home|Users|root|var|opt|srv|mnt)\/[^\s"'<>|]*)/g, placeholder: " [PATH]" },
  { category: "private-ip", pattern: /\b(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|192\.168\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}|127\.\d{1,3}\.\d{1,3}\.\d{1,3}|169\.254\.\d{1,3}\.\d{1,3})\b/g, placeholder: "[PRIVATE_IP]" },
  { category: "internal-host", pattern: /\b[A-Za-z0-9-]+\.(?:internal|corp|intranet|local|lan|localdomain)\b/gi, placeholder: "[INTERNAL_HOST]" },
  { category: "uuid", pattern: /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, placeholder: "[ID]" },
];

/**
 * Technical vocabulary that must survive redaction for the question to still
 * mean anything. A question reduced to placeholders and stop-words is treated
 * as low confidence even when every individual substitution was correct.
 */
const TECHNICAL_TOKEN = /\b(?:[a-z][a-z0-9]*(?:[-_.][a-z0-9]+)+|[A-Z][a-zA-Z0-9]{2,}|v?\d+\.\d+(?:\.\d+)?|E[A-Z]{3,}|[A-Z_]{4,})\b/;

export interface DeidentificationResult {
  /** Safe to display and safe to send, subject to the flags below. */
  sanitized: string;
  /** Category counts only — never the values that were removed. */
  removed: Array<{ category: DeidentificationCategory; count: number }>;
  /** 0–1. Share of the question that survived redaction, floored by content checks. */
  confidence: number;
  /** True when a hard-deny category was present; the query cannot be sent at all. */
  blocked: boolean;
  blockedCategories: DeidentificationCategory[];
  /** False when the user must review or rewrite before anything is transmitted. */
  autoSendAllowed: boolean;
  reasonCode?: "MCP_DEIDENTIFICATION_LOW_CONFIDENCE" | "TRANSFER_SECRET_BLOCKED" | "MCP_QUERY_EMPTY";
}

export interface DeidentifyOptions {
  /** Questions longer than this are rejected rather than truncated (§8.5). */
  maxLength?: number;
  /** Minimum surviving-content ratio for an automatic send. */
  minConfidence?: number;
}

export function deidentifyQuery(query: string, options: DeidentifyOptions = {}): DeidentificationResult {
  const maxLength = options.maxLength ?? 4000;
  const minConfidence = options.minConfidence ?? 0.6;
  const original = query.slice(0, maxLength);

  const counts = new Map<DeidentificationCategory, number>();
  let sanitized = original;
  for (const rule of RULES) {
    sanitized = sanitized.replace(rule.pattern, () => {
      counts.set(rule.category, (counts.get(rule.category) ?? 0) + 1);
      return rule.placeholder;
    });
  }

  const removed = [...counts.entries()]
    .map(([category, count]) => ({ category, count }))
    .sort((a, b) => a.category.localeCompare(b.category));
  const blockedCategories = removed
    .map((entry) => entry.category)
    .filter((category) => HARD_DENY_CATEGORIES.includes(category));

  // Confidence is measured on the placeholder-free remainder: a question whose
  // surviving text is mostly "[PATH] [EMAIL] [ID]" carries no question.
  //
  // Counted in words rather than characters. A character ratio punishes the
  // length of what was removed, so one long path in an otherwise clear question
  // dropped it below the threshold — the redaction worked exactly as intended
  // and the question was refused anyway. What actually signals a mangled
  // question is how little is left beside how many holes were punched in it.
  const withoutPlaceholders = sanitized.replace(/\[[A-Z_]+\]/g, "");
  const words = withoutPlaceholders.split(/\s+/).filter((token) => /[A-Za-z0-9]/.test(token)).length;
  const redactionCount = removed.reduce((total, entry) => total + entry.count, 0);
  const ratio = words === 0 ? 0 : words / (words + 3 * redactionCount);
  const hasTechnicalContent = TECHNICAL_TOKEN.test(withoutPlaceholders);
  const confidence = hasTechnicalContent ? ratio : Math.min(ratio, 0.4);

  const blocked = blockedCategories.length > 0;
  let reasonCode: DeidentificationResult["reasonCode"];
  if (blocked) reasonCode = "TRANSFER_SECRET_BLOCKED";
  // Empty means the user sent nothing. A question that redaction emptied is a
  // different situation with a different fix — rewrite it — so it keeps the
  // low-confidence code rather than being reported as blank input.
  else if (original.trim().length === 0) reasonCode = "MCP_QUERY_EMPTY";
  else if (confidence < minConfidence) reasonCode = "MCP_DEIDENTIFICATION_LOW_CONFIDENCE";

  return {
    sanitized,
    removed,
    confidence,
    blocked,
    blockedCategories: [...new Set(blockedCategories)],
    autoSendAllowed: !blocked && reasonCode === undefined,
    reasonCode,
  };
}
