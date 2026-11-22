# MCP protocol, execution zones, router lifecycle, delegation (2026-08-06, second pass)

Follows `explan/29-capability-manifest-and-mcp-operation-policy.md`. That pass
built the declaration layer; this one implements the parts of GUI_Plan 38 and 39
that were still declarations, and connects two of them to real execution paths.

What remains out of reach is unchanged and listed at the end: it needs packaged
binaries, a hypervisor, an Office installation or a clean VM, none of which can
be produced or verified from this repository.

## The stdio transport was deaf to the server

`McpStdioTransport.handleLine` began with:

```ts
const id = (message as { id?: unknown }).id;
if (typeof id !== "number") return;
```

Every message the *server* initiated was discarded there. Two consequences:

- A server that sends `roots/list` waited for a reply that was never written,
  until its own timeout. GUI_Plan 38 §7.2 requires the client to answer.
- `notifications/progress` never arrived, so a long MCP call showed nothing
  between "started" and "finished". §7.3 asks for progress in the timeline; the
  data was on the wire the whole time and being thrown away.

`handleLine` now branches on `method` first: a message with `method` and an `id`
is a server request, one without an `id` is a notification, and only a message
with neither is a reply to correlate. Unhandled server requests get an explicit
`-32601`. Silence would leave the server hanging, and a permissive default would
let `sampling/createMessage` drive a model call nobody approved.

Notification handlers are wrapped: a notification has no reply, so a throwing
handler has nobody to report to and must not retire a healthy child process.

## McpProtocolSession (§7.1–7.4)

`McpClient` sent a hard-coded `protocolVersion: "2024-11-05"`, ignored what came
back, advertised a `roots` capability it did not serve, and read only the first
page of `tools/list`.

| Behaviour | Before | Now |
| --- | --- | --- |
| Version | Hard-coded, response ignored | Negotiated against a supported list; unsupported → `MCP_PROTOCOL_UNSUPPORTED` |
| Roots | Advertised, never served | Advertised and answered; empty list is a valid answer |
| Sampling | Not advertised, not refused | Refused by name |
| `tools/list` | First page only | Followed to the end, bounded by page count, repeated-cursor detection and a tool cap |
| Cancellation | None | `notifications/cancelled` on abort; the promise rejects immediately |

A server with two pages of tools previously *appeared* to have fewer tools than
it does — no error, just a shorter inventory, which then makes a legitimate tool
look unclassified to the policy table.

Cancellation rejects without waiting for the server to acknowledge. Waiting
would make a cancel indistinguishable from a hang; §7.4 says the lifecycle is
recycled if the server keeps working.

## Execution zones (§4.4, §5.2)

`McpZonePolicy` fixes each managed server's zone and the network/filesystem
profile that follows from it. Two independent sources — this table and the
catalog row — must agree, because drift between them means one was edited
without the other.

The gate that matters is `evaluateCrossZoneTransfer`. Neither zone is dangerous
alone; the chain is: read a confidential document locally, then "just ask
Context7 about it". Local → internet needs de-identification, a preview and an
approval, and a detected secret is refused outright — a user clicking approve on
a credential is still a leaked credential. The reverse direction is gated too:
content fetched from the internet flowing unannounced into a local tool's
arguments is how a fetched page ends up steering a filesystem call.

`evaluateZoneAvailability` reports `internet-isolated` as unavailable, because
the VM broker does not exist. §4.4 invariant 7 forbids falling back to an
ordinary child process specifically because the fallback looks like the feature
working.

## The operation policy now runs (P1-04)

`McpBridgeTools.execute` classifies the call **before** the lifecycle starts, so
a denied tool never spawns a process. Managed servers only:

```ts
if (isBuiltinMcpServer(server)) { classifyMcpCall(...) }
```

A user-defined server has no reviewed inventory. Failing those closed would
break every custom MCP configuration for a guarantee the app cannot make about
them anyway — §11.2 starts custom servers at "ask" instead. The test suite
asserts this distinction directly: a custom server calling `write_file` fails
for a *runtime* reason, never a policy one.

Results from managed servers also pass `validateMcpResult` before serialization.
The pre-existing byte check enforces the user's own `maxResultBytes`; it cannot
tell a 200 KB text answer from 200 KB of base64 in an unsupported content type.

## Router lifecycle (§10.3–10.6)

`RouterScoring` answers "which candidate scores highest right now". That is not
enough to run a step, because the interesting case is what happens when the best
candidate fails. Left to a retry loop, "try the next one" becomes "try something
more powerful", and a permission the user just denied gets routed around.

`CapabilityRouterSession` holds one step's history and refuses to escalate:

| Failure | Next |
| --- | --- |
| `permission-denied`, `transfer-denied` | Step ends. The user said no to the action, not to one implementation of it |
| `mutation-uncertain` | Step ends. A retry could apply the same change twice; reconciliation is a human decision |
| `selector-failed` | Step ends. §13.3 requires a separately approved route for Computer Use |
| `network-timeout`, `runtime-unhealthy`, `input-invalid` | Same candidate once, then the next |

Hard constraints run before scoring: remote data against a local-only
capability, a background run against a capability that always needs approval, a
retry of a non-idempotent capability with no idempotency key, a cancellable step
against a capability that cannot cancel. Budgets bound attempts, per-capability
failures and candidate switches — a router that can loop is one that can bill a
user indefinitely for the same failing step.

## ToolExecutor enforcement (§4.2, §4.5)

`ToolExecutorOptions.capabilitySnapshot` is optional. When present, a tool must
be in `executableToolNames` to run.

This is the "fabricated call" case: hiding a tool from the provider schema is
not a boundary, because a remote provider can name any tool it likes. The same
snapshot that built the schema is re-checked at execution, and the refusal
carries the snapshot revision so a refusal here and a greyed-out card cannot
disagree about why.

Optional because the Code surface has no manifest coverage yet. Omitting it
leaves the existing run-purpose gate as the only filter, which is what every
caller outside Cowork relies on today.

## Planner v2 (P1-01) and delegation (P1-02)

The planner is still deterministic. §8.3(9) permits a model-generated plan with
a deterministic fallback, but the fallback decides whether a task can start at
all, and a keyword planner that always produces a valid dependency-ordered plan
is worth more than a model call that sometimes does. `validateCoworkPlan` is
exported so a model-produced plan can be held to the same rules when that path
is added.

Steps now carry `dependsOn` and `candidateCapabilityIds`, so `readySteps` can
gate ordering and the router has candidates to score. A step whose every
candidate is unavailable is dropped at plan time rather than left to fail at
route time — the plan is what the user reads to know what will happen. A
separate validation step was split out of the proposal step, which is why the
old test's hard-coded 4–6 range moved to the plan's own 3–20 bound.

`CoworkDelegationService` computes a child's scope as the **intersection** of
what the parent holds and what the child requested, and refuses rather than
clamping when the child asks for more. Silently narrowing would let a model
discover the boundary by probing it, and would leave the child running a
different job than the plan says. Two children may not propose against the same
artifact concurrently — they would race on the same optimistic version and one
would lose work already paid for in tokens. `cancelChildren` reports a child
that did not acknowledge as `cancellation-incomplete` rather than as cancelled:
§0.2(8) forbids answering a cancel with success while the work continues.

## Verification

| Check | Result |
| --- | --- |
| `npm run typecheck` | pass |
| `npm run cowork:typecheck` | pass |
| `npm run desktop:typecheck` | pass |
| root `npm test` | 1384 pass / 0 fail |
| desktop unit / component / contract / security | 564 / 77 / 20 / 5 pass |
| `npm run cowork:verify` | 173 pass / 0 fail |

Falsification: eight changes were reverted one at a time. Seven failed their own
tests immediately. The eighth — the stdio dispatch — failed **nothing**, because
the protocol tests use a fake transport that cannot exercise `handleLine`.
`test/mcp-stdio-server-messages.test.ts` was added to run the real transport
against a scripted child process; with the dispatch reverted it fails three
tests.

## Still not done

Unchanged from the previous pass unless noted.

**Needs artifacts this repository cannot produce.** No sidecar is packaged, so
the four managed servers still have no runtime: `scripts/prepare-builtin-mcp.mjs`
and the `resources/mcp/` tree do not exist, and neither do the pinned binaries,
their SHA-256 locks or their licence staging. The internet-isolated VM (signed
VHDX, guest agent, egress proxy) and the confidential-local sandbox (restricted
token/AppContainer, Job Object, per-project ACL) have no implementation —
`evaluateZoneAvailability` reports both zones unavailable, which is the correct
behaviour but is not the feature. No SBOM, notices, clean-VM matrix, packet
capture, code signing or Office hardware run.

**Software, not done.** Streamable HTTP/SSE/OAuth (§7.5) — the HTTP transport is
still single-POST. The §11 IPC surface (19 methods, 8 events) and the §13 GUI
split. `CapabilityService`, `CapabilityGrantStore` and the health cache: health
is still a map the caller supplies, and no grant is persisted. Nothing calls
`McpProtocolSession` yet — `McpLifecycle` still drives `McpClient` directly, so
negotiation, pagination, roots and cancellation are implemented and tested but
not yet on the live path. The same is true of `CapabilityRouterSession` and
`CoworkDelegationService`: no runtime constructs them. `ToolExecutor` accepts a
capability snapshot but no caller passes one yet.

**Known drift, still deliberately unresolved.** `cowork_image_analyze` sends an
image to a provider while registered as `permission: "read"`. Recorded as a
diagnostic per §4.3 step 2; resolving it changes the approval behaviour of a
working feature, which is the user's call.
