import { normalizeShellOs, type ShellOs } from "../../../../config/schema.js";

export type ShellKind = "powershell" | "sh";

/**
 * Resolved tool execution environment. `os` is the user's selection; `platform` drives path/tokenizer
 * semantics (win32 = backslash paths + drive letters; posix = "/" + escapes); `shell` is how a shell
 * command is launched (windows → PowerShell, mac/linux → sh). This lets the bash tooling classify and
 * run commands for the configured environment instead of only the host's `process.platform`.
 */
export interface CommandEnvironment {
  os: ShellOs;
  platform: "win32" | "posix";
  shell: ShellKind;
}

/** Map a ShellOs to its execution environment. windows → PowerShell + win32; mac/linux → sh + posix. */
export function describeEnvironment(os: ShellOs): CommandEnvironment {
  if (os === "windows") return { os, platform: "win32", shell: "powershell" };
  return { os, platform: "posix", shell: "sh" };
}

/**
 * Resolve the configured tool environment from settings (default "windows" → PowerShell). Structurally
 * typed + defensive so it also accepts older settings objects that predate `tools.shell`.
 */
export function resolveCommandEnvironment(settings?: { tools?: { shell?: { os?: unknown } } }): CommandEnvironment {
  return describeEnvironment(normalizeShellOs(settings?.tools?.shell?.os));
}
