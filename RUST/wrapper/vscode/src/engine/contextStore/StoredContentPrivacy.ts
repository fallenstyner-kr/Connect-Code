/** Read-time protection for originals written with earlier redaction rules.
 * Log contract: no content, credentials or paths logged; verdicts only, no source mutation.
 * Long physical lines use overlapping bounded windows; ordinary cursor coordinates remain unchanged.
 */
import { isKeyBodyLine, redactSecretValues } from "../runtime/LogRedaction.js";
import { StreamSecretRedactor } from "../tools/output/StreamSecretRedactor.js";

export type StoredPrivacyVerdict = "safe" | "restricted" | "unreviewable";
const LINE_LIMIT = 256 * 1024;

/** Canonicalize only the program's exact quoted mask marker, never arbitrary user text. */
function canonicalMask(text: string): string {
  return text.replace(/(["'])\[REDACTED\]\1/g, "[REDACTED]");
}

export async function inspectStoredContent(chunks: AsyncIterable<Uint8Array>, signal?: AbortSignal): Promise<StoredPrivacyVerdict> {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const stream = new StreamSecretRedactor();
  let carry = "";
  let keyBodyLines = 0;
  const inspect = (line: string): boolean => {
    if (/-----BEGIN [^-]*PRIVATE KEY-----/.test(line)) return false;
    keyBodyLines = isKeyBodyLine(line) ? keyBodyLines + 1 : 0;
    if (keyBodyLines >= 4) return false;
    const wasOpen = stream.hasOpenCredential;
    const masked = stream.line(line);
    if (masked === line) return true;
    if (/^\s*\[REDACTED(?: STREAM LINE)?\]\s*$/.test(line)) return true;
    const normalized = canonicalMask(line);
    return !wasOpen && normalized.includes("[REDACTED]") && canonicalMask(redactSecretValues(line)) === normalized;
  };
  try {
    for await (const chunk of chunks) {
      signal?.throwIfAborted();
      carry += decoder.decode(chunk, { stream: true });
      let newline: number;
      while ((newline = carry.indexOf("\n")) >= 0) {
        while (newline > LINE_LIMIT) {
          if (!inspect(carry.slice(0, LINE_LIMIT))) return "restricted";
          carry = carry.slice(LINE_LIMIT - 512); newline = carry.indexOf("\n");
        }
        if (!inspect(carry.slice(0, newline))) return "restricted";
        carry = carry.slice(newline + 1);
      }
      while (carry.length > LINE_LIMIT) {
        if (!inspect(carry.slice(0, LINE_LIMIT))) return "restricted";
        carry = carry.slice(LINE_LIMIT - 512);
      }
      await new Promise<void>(resolve => setImmediate(resolve));
    }
    carry += decoder.decode();
    return inspect(carry) ? "safe" : "restricted";
  } catch (error) {
    if (signal?.aborted) throw error;
    return "unreviewable";
  }
}
