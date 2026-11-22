# Wiring the capability and MCP modules into execution paths (2026-08-06, third pass)

`Report/gui-plan-38-39-implementation-status-2026-08-06.md` measured the layer
by production consumers rather than by file count and found nine modules with
zero callers. This pass connects three of them and fixes the defects a code
review found in that work.

## The three wirings

| Was | Now |
| --- | --- |
| `McpLifecycle` built `McpClient` (hard-coded `2024-11-05`, reply ignored, first page only) | Builds `McpProtocolSession`: negotiation, roots, pagination, cancellation |
| `ToolExecutor.capabilitySnapshot` existed; nothing passed one | `DesktopAgentRuntime.capabilitySnapshotFor` builds it for Cowork runs; `createRuntimeEnvironment` forwards it |
| Plan steps were a static list beside a run that never touched them | Tool events map to steps through the capability manifest |

`McpClient`'s class was deleted — keeping a second, weaker path to the same
servers would mean two answers to "which protocol are we speaking". The file
keeps the transport types.

### Step association is by declared candidate

A tool event resolves to a step through tool name → capability id → the step
that listed that capability. Positional association ("the tool that just ran
belongs to the step we're on") marks the wrong step as soon as the model works
out of order, and a plan confidently showing the wrong step complete is worse
than one showing nothing.

`CoworkTaskRepository.updatePlan` writes the plan without a state transition.
Routing progress through `transition` would have required inventing a
state-machine event for "a step started", which is not a task state change.

## What the review found

A review of the wiring produced fourteen findings. Four were defects I had
introduced, and one of those was serious.

### Cancellation cancelled nothing

`notifications/cancelled` carried `requestId: progressToken` — a token the
client invented for progress correlation. The spec requires the JSON-RPC id of
the request being cancelled. The reviewer reproduced it:

```
SAW_CALL   jsonrpc_id=3  meta={"progressToken":"connect-1"}
CANCEL     params={"requestId":"connect-1"}   ← matches nothing
```

The server looked up `"connect-1"`, found nothing, and kept working. The comment in
`McpBridgeTools` claiming this was fixed was describing an intention.

The session cannot fix this: it never sees the id, which the transport allocates.
So `McpTransport.request` now takes the signal and the transport owns
cancellation.

### An abandoned request killed the server later

On abort the outer promise rejected but the inner request stayed in
`pending` with its full timeout running. When that timer fired it quarantined
the child — SIGTERM to the server, and `rejectAll` on **every other in-flight
call**, each reported as a timeout that never happened. Reproduced: cancel call
A, issue call B 1.2 s later, and B fails with `MCP stdio request timed out`
while its response is in flight.

The abort handler now deletes the entry and clears its timer before rejecting.

### The workspace path went to internet-zone servers

`listRoots` was passed to every session, including `playwright` and `context7`,
whose catalog entries say `internet-isolated`. Roots grant no authority — that
was my justification — but the URI discloses the account name and directory
layout, and authorization and disclosure are different questions. Roots are now
withheld from internet-zone servers. User-defined servers still get them: they
run as ordinary child processes and can read the workspace anyway.

### Plan progress lost updates silently

Each event started its own async chain: read task → read task again → write with
compare-and-swap. Two events closer together than a disk round-trip both read
the same `version`; the loser got `VERSION_CONFLICT`, which the `catch {}`
discarded. The step then stayed `running` for the rest of the task, and because
`running` is not terminal it kept absorbing every later event for that
capability. Writes are now serialized per task and the double read is gone.

### Smaller fixes from the same review

- HTTP transport sends the negotiated `MCP-Protocol-Version` header. Offering
  2025-11-25 without it makes a spec-current server answer 400 — a regression
  the version bump would otherwise have introduced.
- JSON-RPC batch arrays are handled; they used to fall through every branch and
  leave their requests hanging until the timeout.
- Unsupported server requests answer `-32601` (do not ask again) rather than
  `-32603` (the client broke, retry). The `-32601` branch existed but was
  unreachable, because the handler is always installed.
- `node:url` added to `src/types/node-shim.d.ts`.
- The Cowork gate keys on the presence of a Cowork context rather than on
  `runPurpose`. Not exploitable today — the reviewer traced both call sites —
  but it tested a value parallel to the invariant instead of the invariant.

## Findings initially reported, then fixed

Both were pre-existing and unrelated to the wiring, so the first pass reported
them rather than changing them. They were fixed afterwards in a contained pass.

### The child environment was Windows-only

`safeMcpEnvironment`'s allowlist had no `HOME`. On macOS and Linux that means
`npx` cannot find `~/.npm`, Python servers cannot find `~/.cache`, and anything
reading `process.env.HOME` fails. `src/` ships in the CLI and the VSIX, so this
was never Windows-only code. The failure is silent: a server that cannot start
is indistinguishable from a server that is slow.

Added: `HOME` and the XDG directories, `TMPDIR`, proxy variables, CA-bundle
variables (TLS-inspecting gateways), locale, and the Windows entries that were
missing (`PATHEXT`, `SystemDrive`, …). The allowlist's purpose is unchanged — an
unrelated service's key in the parent environment is still not handed to every
MCP server.

### There was no way to give a server a credential

Servers that authenticate through the environment started unauthenticated and
failed on their first real call, which surfaces as "the tool doesn't work".

`CONNECT_MCP_ENV_GITHUB_TOKEN=…` now arrives at the child as `GITHUB_TOKEN`.

**Not a config field, on purpose.** `integrations.mcp.servers` is
`scopes: ["user","workspace"]`, so a field naming environment variables would
let a cloned repository forward the user's provider keys into a server that same
repository defines — a new exfiltration path with a low bar. A prefix on the
user's own machine cannot be set by a repository at all. The proper long-term
answer is a SecretStore reference per GUI_Plan 38 §12.3; this is the version
that fixes the regression without inventing a secret-bearing settings surface.

### Disabled servers were reported as startup failures

The budget check ran before the `enabled` and validation checks, so a server the
user had switched off appeared in diagnostics as "MCP startup budget exhausted"
— a failure to investigate that was never a failure. Classification now runs
first; disabled and invalid servers cost no startup time. The budget check
itself is unchanged and pinned by its own test.

`McpLifecycle` gained a constructor-injectable startup budget. Without a seam
the exhausted branch is only reachable by spending the full two minutes, so it
would have been verified by reading the code rather than by running it.

## What the review proved about the tests

Three tests could not fail:

1. **The plan-progress wiring had no coverage at all.** The reviewer showed the
   two lines that forward runtime events to the plan could be deleted with every
   test still passing — the suite tested the reducer and the repository, not the
   call site. This is also why the lost-update race went unnoticed: it is a
   property of the call site. `desktop/test/unit/cowork-plan-progress-callsite.test.ts`
   now drives the runtime's private methods against a real project, and its
   race test fails when serialization is removed.
2. **The cancel test asserted only that the local promise rejected.** A
   `callTool` that rejects and sends nothing passes that — which is what
   shipped. The scripted server now records the id of the `tools/call` it
   received and the `requestId` of the cancel, and reports whether they match.
3. **Every negative capability-gate case used an empty set**, so "refuses when
   empty" and "consults membership" were indistinguishable. Added a populated
   set that omits the tool under test.

A fourth gap surfaced during my own falsification: the abandoned-request test
passed even with the leak reintroduced, because the transport transparently
respawns the child on the next request. The damage is only observable with a
*concurrent* call in flight when the stale timer fires, so the test now keeps
one there.

## Verification

| Check | Result |
| --- | --- |
| `npm run typecheck` / `cowork:typecheck` / `desktop:typecheck` | pass |
| root `npm test` | 1418 pass / 0 fail |
| desktop unit / component / contract / security | 571 / 77 / 20 / 5 pass |
| `npm run cowork:verify` | 183 pass / 0 fail |

Falsification: every wiring and every review fix was reverted individually and
confirmed to fail its own test — including the three that previously failed
nothing.

## Still not wired

`McpZonePolicy`, `McpQueryDeidentifier`, `CapabilityRouter`, `CapabilityAudit`,
`ExternalTransferGate` and `CoworkDelegationService` still have no production
caller. `CapabilityCatalog` is now reached through `DesktopAgentRuntime`, and
`CoworkPlanProgressReducer` through the run loop.

Unchanged from the previous passes: no sidecar is packaged, so the four managed
MCP servers have no runtime; the internet-isolated and confidential-local
brokers do not exist; Streamable HTTP/SSE/OAuth, the §11/§19 IPC surface and the
capability UI are not implemented.
