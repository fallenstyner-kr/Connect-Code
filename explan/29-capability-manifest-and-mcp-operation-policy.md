# Capability manifest layer and MCP operation policy (2026-08-06)

Implements the parts of `GUI_Plan/38-built-in-mcp-server-suite-plan.md` and
`GUI_Plan/39-cowork-capability-manifest-router-and-expansion-plan.md` that are
software. The two plans also require a Hyper-V guest image, four packaged
sidecars, an Office installation and a clean-VM matrix; none of that is in this
change and §"Not done" says so precisely.

## What the layer looked like before

Both plans carry a "구현 추적 — 2026-08-02" section claiming P0-01/P0-02 were
done. The code told a different story:

| Claim | Actual |
| --- | --- |
| Capability manifest is the single source | 4 manifests, all managed MCP; no native tool had one |
| Provider/UI/Executor share one snapshot | Nothing imported `CapabilityCatalog` outside its own tests |
| Router prefers structured tools | Score formula subtracted determinism, cancellability and auditability |
| Validator enforces manifest invariants | No range check; §3.2(8) and §3.2(12) unenforced |
| MCP permissions are per-operation | stdio = `execute`, HTTP = `network`, as before |

A grep for `BUILTIN_CAPABILITIES`, `CapabilityCatalog` and `routeCapabilities`
outside `src/engine/capabilities/` returned nothing. The layer type-checked and
was tested, and no production path consumed a byte of it.

## Manifests for the twelve native Cowork tools

`src/engine/capabilities/builtins/cowork.ts` declares one manifest per tool in
`ToolVisibilityPolicy.COWORK_ALLOW` — the same twelve, no more. The set is not
widened; what is added is the risk, approval, cancellation and audit policy that
was previously re-derived by hand at each call site.

Three of them (`cowork_image_generate`, `cowork_image_edit`,
`cowork_image_analyze`) declare `network: "remote"`, which the validator then
forces to `externalTransferApproval: "explicit"` and `persistentAllowed: false`.
That is not a new restriction — it is the existing digest-bound image consent
written down where the router and the approval UI can read it.

### Making the manifest load-bearing

`isToolAllowedForRunPurpose` now requires the tool to be in **both** the
compiled manifest set and `COWORK_ALLOW`. The constant stays for one release as
the deny-only fallback GUI_Plan 39 §4.3 step 4 prescribes: it can narrow the
manifest set, never widen it.

QA1029 1.7.4 retest (DESKTOP-R-001): `ambiguity-gate` runs are limited to tools
whose declared permission is `read`, plus `ask_user_question`, at execution
time and in the provider schema (`isToolAllowedForRunPurpose(name, purpose,
permission)`; a caller that does not pass the permission is refused). The gate
used to run every tool, and with the install default `ambiguityGate.enabled=true`
`/plan-execute` changed files before any plan existed, with no card or log.
The gate also forwards tool-call/result/error events and is capped at
`AMBIGUITY_GATE_MAX_ITERATIONS` (4) iterations per round, and the whole gate is
capped at `AMBIGUITY_GATE_MODEL_BUDGET_MS` (120 s) of model time (time spent
waiting for the user's answer is not counted); on expiry the in-flight call is
aborted and the gate fails open with `stopReason: "time-budget"`.

QA1029 (DESKTOP-BUG-001): for `plan-decomposition` the function now also
enforces `DECOMPOSITION_ALLOW` (`plan_decompose`, `ask_user_question`) at
execution time, not only in the provider schema. A model that fabricated
`bash`/`write_file` calls during the decomposition turn used to change workspace
files before any plan existed (outside phase checkpoints and undo). `ToolExecutor`
refuses them with a message that tells the model to call `plan_decompose`.

The two sets are equal today, so this changes no current behaviour and no test
can distinguish it — the honest statement is that its effect is on the next
edit. A Cowork tool added to the constant without a manifest is now not
callable, and `test/capability-projection.test.ts` fails first, which is the
point.

## Defects found and fixed

### The router preferred vague tools

`RouterScoring.score` computed

```text
accuracy×4 − determinism×3 − cancellability×2 − auditability×2 − …
```

against a plan (§10.2) that adds the middle three. Given two capabilities with
identical risk, the less deterministic, less cancellable, less auditable one
scored higher. It never produced a visibly wrong route because `priority`
(100 vs 60) dominated the ±25 the inverted terms could move — which is also why
the "native outranks browser" test still passes with the bug reintroduced, and
why the new test asserts the term contributions directly instead.

### Routing inputs were on the wrong scale

The plan specifies 0–5 integers; the manifests used 0.9-style floats. With
weights of 4/3/2/2/4/5, every term contributed under 5 points against a
`priority` of 60–100, so the safety weighting was effectively off. The validator
now rejects a non-integer or out-of-range value, and the manifests were
converted.

### A hard-denied transfer reported the wrong error

`ExternalTransferGate.approve` threw `TRANSFER_DIGEST_MISMATCH` for a payload
blocked for containing a credential. That code tells the user to retry with a
fresh preview — the one action that cannot work. It now throws
`TRANSFER_SECRET_BLOCKED` (§20), with `TRANSFER_APPROVAL_EXPIRED` split out too.

### Redaction collapsed distinct secrets to one digest

The string branch of `redact()` used `$1` against a non-capturing group, so
every match became the literal `"$1:[REDACTED]"`. The secret was removed, but
two different credentials produced the *same* sanitized digest — and that digest
is what binds an approval to a payload.

## MCP operation policy (GUI_Plan 38 MCP-G06/G07, 39 P1-04)

`src/engine/mcp/McpCapabilityPolicy.ts` holds an exact `server + tool` table.

Two properties make it a boundary rather than documentation:

- **Unlisted means unrunnable.** `classifyMcpCall` throws
  `MCP_OPERATION_UNCLASSIFIED` rather than returning an `"unknown"` value a
  caller could ignore. An upstream release that adds `browser_file_upload`
  fails closed instead of inheriting the browsing grant.
- **Targets are declared, not guessed.** Each row names its path and origin
  argument fields. An extractor that inferred which argument was a path would
  miss the one the next release renames, and the authorizer would approve a
  call whose real target it never saw.

Mutating Filesystem tools, Playwright upload/evaluate and ImageSorcery `config`
are listed as explicit `deny` rather than omitted: an omission reads as "the app
is out of date", a deny says the operation is routed elsewhere on purpose.

`diffToolInventory` compares a live `tools/list` against the pinned rows and
reports additions separately from removals.

## Context7 de-identification (GUI_Plan 38 §8.5)

`McpQueryDeidentifier` strips credentials, emails, absolute paths, private IPs,
internal hostnames and git remotes before a question can leave the machine.

The design decision that matters is what it does **not** return: no caller
receives the placeholder→original map, so the original cannot be logged, cached,
put in a support bundle or written to a VM disk. Restoring it is not a feature.

Confidence is counted in surviving *words* against the number of redactions, not
in characters. The first implementation used a character ratio and refused a
perfectly clear question because the one path it removed happened to be long —
the redaction had worked exactly as intended and the question was blocked
anyway. A question that redaction emptied keeps
`MCP_DEIDENTIFICATION_LOW_CONFIDENCE`; only blank input gets `MCP_QUERY_EMPTY`,
because the two need different fixes.

## Result bounds and audit

`McpResultValidator` caps items, per-item bytes, total bytes and decoded base64
size. Base64 is measured **decoded**: checking the encoded length would let a
payload a third over the limit through. The per-item cap alone is not enough —
sixty-four items just under it still blow the context window — so the total is
checked separately.

`CapabilityAudit` takes digests, never values, so there is nothing to redact.
`writeAuditRecord` throws on a forbidden pattern instead of dropping the record:
dropping it would make a leak look like a gap in the log while the run continued
as though the call had been audited.

## Plan progress reducer (GUI_Plan 39 §8.4)

`CoworkPlanProgressReducer` maps runtime events onto plan steps. Two rules keep
progress from becoming actively wrong:

- A tool success does **not** complete a mutating step. The step goes to
  `waiting` until `proposal.ready`. A model that calls `create_proposal` and
  gets an ok back has not produced anything reviewable yet.
- Terminal states never reopen, and events from an earlier attempt are rejected
  by `planId` + `attempt` rather than trusted by arrival order.

`CoworkTaskPlanStep` gained `ready`, `waiting` and `cancelled` plus optional v2
fields. Plans written before this contain only the original five values and read
without migration — but a plan written *now* can contain a value an older build
does not know, which is why Cowork went to 0.3.0.

## Verification

| Check | Result |
| --- | --- |
| `npm run typecheck` | pass |
| `npm run cowork:typecheck` | pass |
| `npm run desktop:typecheck` | pass |
| root `npm test` | 1297 pass / 0 fail |
| desktop unit / component / contract / security | 564 / 77 / 20 / 5 pass |
| `npm run cowork:verify` | 148 pass / 0 fail |

Falsification: the router sign fix, the routing range check, the MCP
fail-closed throw, the mutating-step rule and the de-identifier hard deny were
each reverted in turn; each produced a failure in its own test and no others.

## Not done

Most of both plans. Stating it by name rather than by percentage:

**GUI_Plan 38** — no sidecar is packaged (`scripts/prepare-builtin-mcp.mjs` and
the whole `resources/mcp/` tree do not exist), so the four managed servers have
no runtime. No internet-isolated VM broker, no signed VHDX, no guest agent, no
egress proxy. No confidential-local sandbox, Job Object or per-project ACL. No
`McpZoneAttestationService`, `BuiltinMcpProcessBroker` or external-requirement
probe. Protocol work (§7.1–7.4 negotiation, roots, pagination, Streamable HTTP)
is unchanged. No SBOM, notices, clean-VM or packet-capture evidence.

**GUI_Plan 39** — the capability layer still has exactly one consumer.
`ToolExecutor` does not check availability, the provider schema is not built
from a projection, and the Integrations UI does not read one. No
`CapabilityService`, `CapabilityGrantStore` or health cache. No
`CapabilityRouter` lifecycle around the scoring function. Planner is still the
deterministic keyword planner, not plan v2 with dependencies. No delegation
(P1-02), no Computer Use (P2-04), no background monitor or cross-device (P2-06).
The MCP operation policy is not yet consulted by `McpBridgeTools`.

**Known drift, deliberately not resolved.** `cowork_image_analyze` sends an
image to a provider but is registered as `permission: "read"`, so the coarse
policy auto-approves it and the only gate is the Cowork transfer consent.
GUI_Plan 39 §3.4 says this contradiction must fail the build; §4.3 step 2 says
to record it as a diagnostic during migration. It is recorded as a diagnostic —
a test asserts this exact drift and no other. Resolving it means either
promoting the spec to `network`, which adds a second approval prompt on top of
the digest-bound consent the image path already has, or routing the call through
the host transfer gate. Both change the behaviour of a working feature.
