/** Bounded cross-line credential state for streamed artifacts.
 * Log contract: no logging or persistence; only masked lines leave this helper.
 */
import { classifyName, redactSecretValues, YamlSecretState } from "../../runtime/LogRedaction.js";

export class StreamSecretRedactor {
  private pending: "strong" | "weak" | undefined;
  private quote: string | undefined;
  private escaped = false;
  private nameBeforeSeparator: string | undefined;
  private readonly yaml = new YamlSecretState();
  /** Read-time audit needs to distinguish a new masked field from a continuing credential body. */
  get hasOpenCredential(): boolean { return !!(this.quote || this.pending || this.nameBeforeSeparator || this.yaml.active); }

  private scan(text: string): boolean {
    let masked = false;
    const yamlDecision = this.quote ? undefined : this.yaml.inspect(text);
    if (yamlDecision) {
      masked = true;
      if (yamlDecision.kind === "body") {
        this.pending = undefined;
        this.nameBeforeSeparator = undefined;
        return true;
      }
    }
    if (this.nameBeforeSeparator) {
      if (!text.trim()) return false;
      if (/^[ \t\r]*[:=]/.test(text)) {
        text = this.nameBeforeSeparator + text.trimStart();
        masked = redactSecretValues(text) !== text;
      }
      this.nameBeforeSeparator = undefined;
    }
    let offset = 0;
    if (this.quote) {
      masked = true;
      for (; offset < text.length; offset++) {
        const char = text[offset];
        if (this.escaped) this.escaped = false;
        else if (char === "\\") this.escaped = true;
        else if (char === this.quote) { this.quote = undefined; offset++; break; }
      }
      if (this.quote) return true;
    }
    if (this.pending) {
      const value = text.slice(offset).trim();
      if (!value) return masked;
      const grade = this.pending;
      masked ||= grade === "strong" || !/^-?\d+(?:\.\d+)?$/.test(value);
      if (/^(Bearer|Basic|Token|Digest)$/i.test(value)) return true;
      this.pending = undefined;
      if (value[0] === '"' || value[0] === "'") {
        offset = text.indexOf(value, offset) + 1;
        this.quote = value[0];
        return this.scanQuoted(text, offset) || masked;
      }
    }
    if (text.includes("--")) {
      const quotedFlags = /(?:^|\s)--([A-Za-z0-9_.-]{1,120})[ \t]+(["'])/g;
      let flagValue: RegExpExecArray | null;
      while ((flagValue = quotedFlags.exec(text))) {
        if (classifyName(flagValue[1]) === "none") continue;
        masked = true;
        this.quote = flagValue[2];
        if (this.scanQuoted(text, quotedFlags.lastIndex)) return true;
      }
    }
    const fields = /(["']?)([A-Za-z0-9_.-]{1,120})\1[ \t]*[:=][ \t]*/g;
    fields.lastIndex = offset;
    let match: RegExpExecArray | null;
    const hasDelimiter = text.includes(":") || text.includes("=");
    while (hasDelimiter && (match = fields.exec(text))) {
      const grade = classifyName(match[2].replace(/^--/, ""));
      if (grade === "none") continue;
      const rest = text.slice(fields.lastIndex);
      if (!rest.trim() || /^(Bearer|Basic|Token|Digest)[ \t]*$/i.test(rest)) this.pending = grade;
      if (rest[0] === '"' || rest[0] === "'") {
        masked = true;
        this.quote = rest[0];
        const unclosed = this.scanQuoted(text, fields.lastIndex + 1);
        if (unclosed) return true;
      }
    }
    const flag = /(?:^|\s)--([A-Za-z0-9_.-]{1,120})[ \t]*$/.exec(text);
    if (flag) {
      const grade = classifyName(flag[1]);
      if (grade !== "none") this.pending = grade;
    }
    if (!this.quote && !this.pending) {
      const name = /(["']?)([A-Za-z0-9_.-]{1,120})\1$/.exec(text.trimEnd().slice(-122));
      if (name && classifyName(name[2]) !== "none") this.nameBeforeSeparator = name[1] + name[2] + name[1];
    }
    return masked;
  }

  private scanQuoted(text: string, start: number): boolean {
    for (let i = start; i < text.length; i++) {
      if (this.escaped) this.escaped = false;
      else if (text[i] === "\\") this.escaped = true;
      else if (text[i] === this.quote) { this.quote = undefined; return false; }
    }
    return true;
  }

  line(text: string, forceMask = false): string {
    const mask = this.scan(text);
    // A physical newline ends a trailing escape, but not a quoted credential.
    this.escaped = false;
    return forceMask || mask ? "[REDACTED STREAM LINE]" : redactSecretValues(text);
  }

  discardFragment(text: string): void { this.scan(text); }
}
