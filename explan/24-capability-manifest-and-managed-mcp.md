# Capability Manifest and Managed MCP Boundary

<!-- app-layer-decision-2026-08-08 -->
> **[2026-08-08 사용자 결정] 이 문서가 기술하는 `src/application/` 호스트 공용 계층
> (`AgentApplicationService` / `HostPorts` / `RunRegistry` / `ApprovalCoordinator` /
> `QuestionCoordinator` / `CoworkRunPurposeRouter`)은 채택하지 않기로 사용자가 결정했으며,
> 미배선 모듈 9개는 삭제되었습니다. 각 호스트는 `createRuntimeEnvironment`를 직접 호출합니다.
> 아래 내용은 폐기된 설계의 이력으로 보존된 것이며 현재 코드의 구조가 아닙니다.
> 결정 기록: [GUI_Replace/24-application-layer-decision-2026-08-08.md](../GUI_Replace/24-application-layer-decision-2026-08-08.md)**

## Scope

`src/engine/capabilities/` is the host-neutral policy layer introduced for GUI_Plan 38 and 39. It is intentionally independent of Electron, React and provider implementations so Code and Cowork can make the same availability and approval decision.

## Modules

- `types.ts`: versioned manifest, availability, health, route, projection and grant contracts.
- `manifestSchema.ts`: fail-closed invariant validation, duplicate ID/tool detection and MCP/computer/destructive policy checks.
- `AvailabilityEvaluator.ts`: evaluates status, surface, platform, trust, feature flag, health, safe mode and scope requirements.
- `CapabilityCatalog.ts`: immutable catalog and renderer/provider/approval projection from one snapshot revision.
- `RouterScoring.ts`: deterministic structured-tool-first scoring using accuracy, determinism, cancellation, auditability, exfiltration and irreversibility penalties.
- `builtins/mcp.ts`: six managed MCP capability manifests (Playwright, Filesystem, PowerPoint, Excel, Context7 and ImageSorcery).
- `src/application/ExternalTransferGate.ts`: common digest-bound, expiry-aware remote transfer approval state machine with secret hard-deny and cancellation.
- `src/cowork/business/CoworkPlanner.ts`: deterministic bounded goal-aware plan generation used by the Cowork planning transition.

`src/engine/mcp/BuiltinMcpCatalog.ts` is the release catalog for managed MCP server metadata. Managed entries carry a source, pinned-sidecar/end-point version marker, license, execution zone and deny-by-default policy. The runtime must treat an unavailable sidecar as failed/unavailable; it must not download a floating package during a run.

MCP client/stdio/HTTP transports send `notifications/initialized` after initialize negotiation and advertise roots capability. Notification writes do not create pending request entries, preserving timeout and shutdown accounting.

## Desktop integration

- `SchedulerService` accepts an `enabled` gate. Desktop production reads `coworkSchedulerEnabled` (default `false`) before constructing the service; disabled mode does not expose schedules or run timers and returns `SCHEDULER_DISABLED` for mutations.
- Scheduler mutations now include validated `update`, `pause` and `resume` IPC methods. Update refuses running/terminal jobs, preserves execution history, and recomputes the next run under the stored timezone.
- `IntegrationsSettingsPanel` preserves managed metadata and prevents editing/deleting managed catalog command, URL or identity fields. Custom MCP entries retain the existing editor flow.
- `integrationInventory` now distinguishes installed managed entries from merely configured custom entries while retaining trust-first blocking.
- `McpLifecycle` revalidates managed launch command, endpoint, transport, catalog id and execution zone against the immutable catalog before starting a process, so a hand-edited settings file cannot silently replace a built-in sidecar.

## Verification

- `test/capabilities.test.ts` verifies all six manifests, duplicate protection, untrusted fail-closed behavior, projection revision consistency and router selection.
- `npm run typecheck` and `npm run desktop:typecheck` pass.
- The full core test command requires child-process creation; in the restricted sandbox it returns `spawn EPERM`. The focused capability test passes outside that restriction.
