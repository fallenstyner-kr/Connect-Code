# Cowork file browser and MCP office export

## Scope

This change keeps the existing revisioned artifact/editor flow intact while
adding a project-level file inventory. The inventory is displayed as the first
tab of the Cowork artifact surface alongside Preview/Edit, History and Export.

## Runtime flow

1. `CoworkContext.loadProject()` opens the existing project snapshot and calls
   `cowork.listFiles` through preload.
2. `DesktopAgentRuntime.listCoworkFiles()` reads the artifact index and asset
   index through the existing repositories. It returns opaque IDs and metadata,
   never absolute paths.
3. `IpcRouter.attachCoworkFileAssetUrls()` validates workspace/project scope and
   issues expiring `connect-asset://` capabilities for asset previews.
4. `ArtifactPanel` renders each artifact with Preview/Edit and Delete actions;
   imported image assets get a safe preview and Delete action. Every delete
   requires a native confirmation dialog.
5. Artifact deletion removes only the validated artifact directory and index
   entry. Asset deletion is refused while any artifact manifest references the
   asset; assets are never implicitly removed with an artifact.

## Office export flow

`pptx` and `xlsx` are document export formats in the shared capability matrix,
but are not falsely labelled as agent or BrowserWindow renderers. The main
process consumes a one-shot export destination handle and forwards the opaque
validated path to the agent. `McpOfficeExportService` (deleted 2026-08-06 —
see `explan/28-in-process-office-export.md`) then:

- selects only the managed local `ppt-mcp` or `excel-mcp` server;
- requires the MCP parent gate and server to be enabled;
- starts a single-server `McpLifecycle` with the configured workspace root;
- discovers an exact or conservative export/create/write tool name;
- passes structured artifact content, revision metadata and the already
  authorised destination path;
- verifies that a regular output file was created and records byte length and
  SHA-256; and
- stops the lifecycle in `finally`, including failure paths.

If the sidecar is not installed, disabled, not ready, or does not expose a
compatible tool, the job fails with a bounded status message. No fallback to a
different renderer is performed, so the UI cannot claim an MCP office export
was produced when it was not.

## Verification

- `npm run typecheck`
- `npm run cowork:typecheck`
- `npm run cowork:desktop:typecheck`
- `npm run cowork:test` (102 tests)
- `npm run cowork:desktop:test` (15 tests)

The test environment requires elevated process-spawn permission for Node's
parallel test runner on Windows; no source or user data is written by the
tests beyond the normal compiled `out/` directory.
