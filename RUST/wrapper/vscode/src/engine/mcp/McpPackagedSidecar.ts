/**
 * Running a bundled sidecar in-process by loading the *packaged artifact*
 * (GUI_Plan 45 S4).
 *
 * ## Why this exists
 *
 * The packaged desktop app is fused against `RunAsNode`, so a Node sidecar can
 * only run inside the host process. Until now that meant importing the server's
 * TypeScript directly — fine for `filesystem` and `comfyui`, which are a few
 * hundred lines with no dependencies.
 *
 * It is not fine for the browser sidecar. A static import of it pulls
 * `playwright-core` into the Electron **main** bundle, and Rollup fails
 * outright: `[vite]: Rollup failed to resolve import "kerberos" from
 * playwright-core/lib/utilsBundle.js`. Marking such things external is what
 * `desktop/scripts/verify-main-externals.mjs` exists to forbid — an external in
 * the main bundle is a module that will not be there at run time.
 *
 * So the browser sidecar is loaded the way it is *shipped*: as the built
 * `.cjs` under `resources/mcp`, required by absolute path at run time.
 *
 * ## Why this is not the failure `resolveInProcessServer` warns about
 *
 * That comment rules out a dynamic import for the first-party servers, and it is
 * right: a path computed at run time is not traced into the bundle, so the
 * module would simply be absent from the shipped app. The distinction is where
 * the code is supposed to live. Those servers belong *in* the host bundle. This
 * one belongs *outside* it, in `extraResource`, where the packaging step already
 * puts it with a manifest digest and its two runtime data files. Requiring it by
 * path is reading the artifact that was shipped, not hoping a bundler kept
 * something.
 *
 * Preflight has verified that digest before this is called, so what is loaded is
 * the file the release recorded.
 */

import type { InProcessMcpServer } from "./McpInProcessTransport.js";
import { resolveSidecarEntry } from "./McpSidecarRuntime.js";

/** The shape a packaged Node sidecar exports. Names follow the source module's. */
interface PackagedSidecarModule {
  setEmit: (emit: (message: Record<string, unknown>) => void) => void;
  reset: () => void | Promise<void>;
  handle: (message: Record<string, unknown>) => void | Promise<void>;
  configure?: (config: Record<string, unknown>) => void;
}

/**
 * Load a packaged sidecar and adapt it to the in-process transport.
 *
 * Returns `undefined` when the artifact is absent, rather than throwing: a
 * source checkout that has never run `npm run mcp:prepare` has no artifact, and
 * the caller turns that into a preflight status the settings screen renders.
 */
export function loadPackagedNodeSidecar(
  entry: string,
  exportNames: { setEmit: string; reset: string; handle: string; configure?: string },
  config?: Record<string, unknown>,
): InProcessMcpServer | undefined {
  const resolved = resolveSidecarEntry(entry);
  if (!resolved) return undefined;

  /*
   * `createRequire` rather than a bare `require`: the host is bundled, and a
   * literal `require(...)` with a computed argument is exactly the pattern
   * bundlers rewrite or warn about. Going through `node:module` keeps this a
   * plain filesystem load in every host — Electron main, the agent process, and
   * the CLI.
   */
  const { createRequire } = require("node:module") as typeof import("node:module");
  const load = createRequire(__filename);
  const loaded = load(resolved) as Record<string, unknown>;

  const setEmit = loaded[exportNames.setEmit];
  const reset = loaded[exportNames.reset];
  const handle = loaded[exportNames.handle];
  if (typeof setEmit !== "function" || typeof reset !== "function" || typeof handle !== "function") {
    // The artifact exists but is not the module this build expects — a stale
    // `resources/mcp` from an older release. Absent is the honest answer, and it
    // renders as `missing-sidecar` rather than crashing at the first tool call.
    return undefined;
  }

  const configure = exportNames.configure === undefined ? undefined : loaded[exportNames.configure];
  const module_: PackagedSidecarModule = {
    setEmit: setEmit as PackagedSidecarModule["setEmit"],
    reset: reset as PackagedSidecarModule["reset"],
    handle: handle as PackagedSidecarModule["handle"],
    configure: typeof configure === "function" ? configure as PackagedSidecarModule["configure"] : undefined,
  };

  return {
    setEmit: (emit) => module_.setEmit(emit),
    reset: () => {
      // `reset` may be async (the browser sidecar closes a browser); the
      // transport's contract is synchronous, so the close runs in the
      // background. Nothing after it depends on completion — a new session
      // installs its own emit and state before any message flows.
      // …and a background close can fail (a browser that already died). Nothing
      // waits on it, so the only thing an escaped rejection could do is take the
      // host down through Node's default unhandled-rejection behaviour.
      void Promise.resolve(module_.reset()).catch(() => undefined);
      if (config) module_.configure?.(config);
    },
    handle: (message) => module_.handle(message),
  };
}
