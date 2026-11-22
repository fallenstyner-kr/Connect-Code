/**
 * How long a single MCP request may take (GUI_Plan 45 감사 F1, 2026-08-14).
 *
 * ## The failure this replaces
 *
 * `requestTimeoutMs` was a **total** deadline, fixed at the moment the request
 * was written, and nothing could move it. That is right for a request that
 * either answers or is dead, and wrong for the servers this build now ships:
 *
 * | server | its own limit | transport's |
 * | --- | --- | --- |
 * | `comfyui-image` | 5 min (image), 20 min (video), 30 min max | 60 s |
 * | `playwright` | 45 s navigation, up to 120 s waits | 30 s |
 *
 * So a GPU generation that was progressing normally was reported to the user as
 * a timeout at 60 seconds, and the server kept working on a result nobody would
 * read. The measurement that found it is in the audit: every ComfyUI run longer
 * than a minute failed, which is most real ones — invisible in tests because the
 * fake backend answers instantly.
 *
 * ## What it is instead
 *
 * An **idle** deadline. `notifications/progress` for this request resets it,
 * which is what the notification is for: MCP defines progress as the signal that
 * a long call is still alive. A server that keeps reporting keeps its request;
 * one that goes quiet for `idleMs` is treated as dead, exactly as before.
 *
 * A hard ceiling sits above it, because "resets on progress" with no bound is a
 * request a chatty-but-stuck server can hold forever, and this repository does
 * not ship unbounded waits. One hour: longer than any bundled server's own
 * maximum (ComfyUI video caps itself at 30 minutes, and the *server's* limit is
 * what a user should see), short enough that a wedged run is still bounded.
 *
 * Shared by both transports rather than written twice. The stdio and in-process
 * routes are the same protocol with different plumbing, and a deadline rule that
 * differed between them would mean the packaged app and the CLI disagreed about
 * when a call is dead — the packaged app takes the in-process route for every
 * bundled server.
 */

/** Absolute bound on one request, however much progress arrives. */
export const MCP_REQUEST_CEILING_MS = 60 * 60_000;

/**
 * The progress token a request declares, if any.
 *
 * Read from the outgoing `params` rather than passed separately: `callTool`
 * already puts it in `_meta.progressToken` because that is where the protocol
 * puts it, and a second channel carrying the same value is a second thing that
 * can disagree. A request without one — `initialize`, `tools/list` — simply
 * never resets, which is correct: those answer immediately or not at all.
 */
export function progressTokenOf(params: unknown): string | number | undefined {
  if (!params || typeof params !== "object") return undefined;
  const meta = (params as { _meta?: unknown })._meta;
  if (!meta || typeof meta !== "object") return undefined;
  const token = (meta as { progressToken?: unknown }).progressToken;
  return typeof token === "string" || typeof token === "number" ? token : undefined;
}

export interface McpRequestDeadline {
  /** Restart the idle window. Ignored once the ceiling has passed. */
  touch(): void;
  /** Stop both timers. Safe to call more than once. */
  clear(): void;
}

/**
 * Start an idle deadline for one request.
 *
 * `onExpire` fires at most once, from whichever timer wins. The caller decides
 * what expiry means — the stdio transport quarantines the child, the in-process
 * one rejects — because those are genuinely different consequences and folding
 * them in here would make this module know about processes.
 */
export function startRequestDeadline(
  idleMs: number,
  onExpire: (kind: "idle" | "ceiling") => void,
  ceilingMs = MCP_REQUEST_CEILING_MS,
): McpRequestDeadline {
  let done = false;
  let idle: ReturnType<typeof setTimeout> | undefined;

  const fire = (kind: "idle" | "ceiling") => {
    if (done) return;
    done = true;
    if (idle) clearTimeout(idle);
    clearTimeout(ceiling);
    onExpire(kind);
  };

  // Never rescheduled, so progress cannot extend it.
  const ceiling = setTimeout(() => fire("ceiling"), Math.max(idleMs, ceilingMs));
  ceiling.unref?.();

  const arm = () => {
    idle = setTimeout(() => fire("idle"), idleMs);
    idle.unref?.();
  };
  arm();

  return {
    touch() {
      if (done) return;
      if (idle) clearTimeout(idle);
      arm();
    },
    clear() {
      done = true;
      if (idle) clearTimeout(idle);
      clearTimeout(ceiling);
    },
  };
}
