import { execFile } from "node:child_process";
import type { PluginManifest } from "./ManifestParser.js";

export interface PluginSandboxResult {
  pluginId: string;
  tool: string;
  input: unknown;
  message: string;
  /** Raw value returned by the adapter when one is configured. */
  output?: unknown;
  /** "adapter_disabled" when no adapter is configured; otherwise omitted. */
  status?: string;
}

const DEFAULT_ADAPTER_TIMEOUT_MS = 30000;
const ADAPTER_MAX_BUFFER = 4 * 1024 * 1024;

export class PluginSandbox {
  constructor(private readonly plugin: PluginManifest) {}

  async execute(tool: string, input: unknown): Promise<PluginSandboxResult> {
    if (!(this.plugin.tools ?? []).some((spec) => spec.name === tool)) throw new Error(`Plugin tool not found: ${tool}`);
    const adapter = this.plugin.adapter;
    if (!adapter) {
      // No executable adapter configured. Keep the "register-only" behavior so manifests
      // without adapters can still surface tool catalogs without running anything.
      return {
        pluginId: this.plugin.id,
        tool,
        input,
        message: "Plugin sandbox accepted the call; executable adapters are disabled by default.",
        status: "adapter_disabled",
      };
    }
    const output = await runStdioAdapter(adapter, { plugin: this.plugin.id, tool, input });
    return {
      pluginId: this.plugin.id,
      tool,
      input,
      message: "Plugin adapter completed.",
      output,
    };
  }
}

interface StdioRequest {
  plugin: string;
  tool: string;
  input: unknown;
}

interface StdioResponse {
  ok?: boolean;
  result?: unknown;
  error?: string;
}

async function runStdioAdapter(adapter: NonNullable<PluginManifest["adapter"]>, request: StdioRequest): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const timeoutMs = adapter.timeoutMs ?? DEFAULT_ADAPTER_TIMEOUT_MS;
    let killProcess: (() => void) | undefined;
    const proc = execFile(
      adapter.command,
      adapter.args ?? [],
      { timeout: timeoutMs, maxBuffer: ADAPTER_MAX_BUFFER, shell: false },
      (error, stdout, stderr) => {
        if (error) {
          reject(new Error(`Plugin adapter failed: ${error.message}\n${stderr.toString().slice(0, 500)}`));
          return;
        }
        const text = stdout.toString().trim();
        let parsed: StdioResponse;
        try {
          parsed = JSON.parse(text) as StdioResponse;
        } catch (parseError) {
          reject(new Error(`Plugin adapter returned non-JSON output: ${parseError instanceof Error ? parseError.message : String(parseError)}`));
          return;
        }
        if (parsed.ok === false || typeof parsed.error === "string") {
          reject(new Error(parsed.error ?? "Plugin adapter reported failure"));
          return;
        }
        resolve(parsed.result);
      },
    );
    killProcess = () => {
      const child = proc as unknown as { kill?: (s: string) => boolean } | undefined;
      if (child && typeof child.kill === "function") child.kill("SIGTERM");
    };
    // Write request JSON to stdin so adapters do not need to scrape argv.
    try {
      const stdin = (proc as unknown as { stdin?: { write?: (chunk: string, cb?: (err?: Error | null) => void) => void; end?: () => void } | null }).stdin;
      if (stdin && typeof stdin.write === "function") {
        stdin.write(`${JSON.stringify(request)}\n`);
        stdin.end?.();
      }
    } catch (writeError) {
      killProcess?.();
      reject(writeError instanceof Error ? writeError : new Error(String(writeError)));
    }
  });
}
