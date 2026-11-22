# Final hardening notes (2026-08-01)

## Agent and approval boundary

`DesktopAgentRuntime` validates Cowork document/canvas content twice: the storage schema prevents persistence/path mistakes and the domain validators catch malformed AST/object structures. `DesktopInteractiveBridge` carries the decision scope and critical bit, and a workspace-scoped `TrustStore` is injected into `createRuntimeEnvironment`; `allowAlways` is remembered only for non-critical decisions with a concrete scope. A trust downgrade is forwarded as the host-free `agent.revokeWorkspace` control command, aborting active runs/jobs that captured the old trusted host.

## Renderer event safety

Code editor, Explorer, SearchBar, Cowork context, and Plan/Goal panels use workspace generations or exact workspace IDs before applying asynchronous results. Plan update revisions are monotonic, terminal run events close stale cards, approval/question expiry removes pending entries, and the event reducer retains at most 500 events per run.

## Provider and asset ingress

Image providers use `ProviderFetch.readBodyJson`/`providerErrorMessage`, which enforce redirect rejection, timeout, and an 8 MiB body ceiling. Endpoint classification is shared with the transmission preview and parses exact hostnames/RFC1918 ranges. `AssetUrlRegistry` binds reads to the issuing window when the protocol supplies a webContents id, checks file size with `stat` before reading, and revalidates containment/digest.

## Release boundary

The packaged executable/installer is reproducible with the GUI scripts and all local test gates pass. Windows certificate, clean-VM, update-feed, and legal acceptance remain external release gates. Native PTY, production LSP process adapter, scheduler, advanced plan lifecycle, and file-level multi-edit undo are deliberately not enabled by default.
## Final ingress/consent fixes (2026-08-01)

`CoworkAssetStore.ingest` now derives dimensions from bytes for every raster MIME (PNG/JPEG/WebP/GIF). Invalid headers are rejected fail-closed, supplied dimensions must match the header, and a file written before index/quota failure is removed. This closes image-bomb bypass and orphaned-file failure modes.

`CoworkComposer` now performs the same remote-provider and secret-shaped content confirmation used by Code before document/image dispatch. A cancelled confirmation returns before `onSend`, so no Cowork IPC request is created.

Trust downgrade returns `WORKSPACE_REVOKE_PENDING` when the live agent cannot acknowledge revocation. Timeline rendering filters expired actionable cards and uses stable identity keys.
