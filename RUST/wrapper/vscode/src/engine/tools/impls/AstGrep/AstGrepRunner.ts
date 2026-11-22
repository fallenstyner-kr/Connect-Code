import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";

const DEFAULT_TIMEOUT_MS = 30000;
const DEFAULT_MAX_MATCHES = 200;
const DEFAULT_MAX_BUFFER = 4 * 1024 * 1024;

export interface AstGrepMatch {
  file: string;
  text: string;
  range: { byteOffset: { start: number; end: number }; start: { line: number; column: number }; end: { line: number; column: number } };
}

export interface AstGrepResult {
  matches: AstGrepMatch[];
  totalMatches: number;
  truncated: boolean;
  error?: string;
}

export interface AstGrepRunOptions {
  pattern: string;
  lang?: string;
  paths?: string[];
  cwd?: string;
}

function execFileAsync(file: string, args: string[], options: { cwd?: string; timeout?: number; maxBuffer?: number }): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    execFile(file, args, { cwd: options.cwd, timeout: options.timeout, maxBuffer: options.maxBuffer }, (error, stdout, stderr) => {
      if (error) reject(Object.assign(error, { stdout, stderr }));
      else resolve({ stdout, stderr });
    });
  });
}

export class AstGrepRunner {
  private binaryPath: string | null = null;

  constructor(private readonly configuredPath?: string) {}

  async findBinary(workspaceRoot: string): Promise<string | null> {
    if (this.binaryPath) return this.binaryPath;

    const localBin = join(workspaceRoot, "node_modules", ".bin", "ast-grep");
    const candidates = [this.configuredPath, localBin].filter(Boolean) as string[];
    for (const c of candidates) {
      if (existsSync(c)) {
        this.binaryPath = c;
        return c;
      }
    }

    for (const c of ["ast-grep", "sg"]) {
      try {
        await execFileAsync(c, ["--version"], { timeout: 3000 });
        this.binaryPath = c;
        return c;
      } catch {
        continue;
      }
    }
    return null;
  }

  async search(options: AstGrepRunOptions): Promise<AstGrepResult> {
    const binaryPath = await this.findBinary(options.cwd ?? ".");
    if (!binaryPath) {
      return { matches: [], totalMatches: 0, truncated: false, error: "ast-grep binary not found. Install with: npm install -D @ast-grep/cli" };
    }

    const args = ["run", "-p", options.pattern, "--json=compact"];
    if (options.lang) args.push("--lang", options.lang);
    args.push(...(options.paths?.length ? options.paths : ["."]));

    try {
      const { stdout } = await execFileAsync(binaryPath, args, { cwd: options.cwd, timeout: DEFAULT_TIMEOUT_MS, maxBuffer: DEFAULT_MAX_BUFFER });
      if (!stdout.trim()) return { matches: [], totalMatches: 0, truncated: false };
      let matches: AstGrepMatch[];
      try {
        matches = JSON.parse(stdout) as AstGrepMatch[];
      } catch {
        return { matches: [], totalMatches: 0, truncated: false, error: "Failed to parse ast-grep output" };
      }
      const total = matches.length;
      const truncated = total > DEFAULT_MAX_MATCHES;
      return { matches: truncated ? matches.slice(0, DEFAULT_MAX_MATCHES) : matches, totalMatches: total, truncated };
    } catch (err) {
      const e = err as Error & { code?: string; stderr?: string };
      if (e.code === "ENOENT") { this.binaryPath = null; return { matches: [], totalMatches: 0, truncated: false, error: "ast-grep binary not found" }; }
      if (e.stderr?.includes("No files found")) return { matches: [], totalMatches: 0, truncated: false };
      return { matches: [], totalMatches: 0, truncated: false, error: e.message };
    }
  }

  async replace(options: AstGrepRunOptions & { rewrite: string }): Promise<{ ok: boolean; error?: string }> {
    const binaryPath = await this.findBinary(options.cwd ?? ".");
    if (!binaryPath) return { ok: false, error: "ast-grep binary not found" };

    const args = ["run", "-p", options.pattern, "-r", options.rewrite, "--update-all"];
    if (options.lang) args.push("--lang", options.lang);
    args.push(...(options.paths?.length ? options.paths : ["."]));

    try {
      // `search` 와 같은 상한을 준다 (75회차 E). 여기만 `maxBuffer` 가 없어 Node 기본값(1MB)을
      // 썼다 — 파일이 많은 재작성에서 ENOBUFS 로 실패할 수 있고, 그 실패는 "재작성이 안 됐다"
      // 가 아니라 "명령이 죽었다" 로 보인다.
      await execFileAsync(binaryPath, args, { cwd: options.cwd, timeout: DEFAULT_TIMEOUT_MS, maxBuffer: DEFAULT_MAX_BUFFER });
      return { ok: true };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }
}
