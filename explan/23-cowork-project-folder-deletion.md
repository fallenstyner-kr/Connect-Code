# Cowork project and connected-folder deletion

## Scope

This feature exposes the deletion controls that the Cowork IPC contract already
defined but the renderer did not previously surface.

There are two deliberately different operations:

1. **Connected-folder deletion** means revoking a Cowork folder grant. It removes
   the opaque `rootId` from the project manifest and the main-process
   `ConnectedFolderRegistry`. It never removes, moves, or edits the original
   directory selected by the user.
2. **Project permanent deletion** removes the Cowork project directory under
   the workspace Cowork store, its task/artifact/revision data, and the index
   entry. It does not touch the workspace's ordinary files or any connected
   folder source directory.

## Renderer flow

`CoworkTopBar` displays a `프로젝트 관리` action for the active project. The
permanent-delete form requires the user to retype the exact project name before
submitting. The connected-folder list uses a native confirmation prompt that
states the source folder is preserved. `CoworkContext.deleteProject` clears the
active project, task/artifact selections, event/run maps, and persisted active
project key only after the IPC call succeeds; failures leave the existing view
usable.

## IPC and main/agent flow

`cowork.requestPermanentDelete` continues to use `PermanentDeletePayload` with
`workspaceId`, `projectId`, and `confirmName`. The agent enforces workspace
trust, exact-name equality, a per-workspace/project deletion guard, and a
running Cowork run/job check. Project-scoped requests arriving after deletion
starts fail with `COWORK_PROJECT_DELETING`; active work fails deletion with
`COWORK_PROJECT_ACTIVE_WORK` rather than deleting files beneath a live run.

Cowork runs now carry `projectId` in their in-memory `ActiveRun` record, so the
agent can detect active project work. On successful storage deletion the agent
emits `cowork.project.deleted`. The main IPC post-hook then calls
`ConnectedFolderRegistry.revokeProject`, removing all opaque grants for that
workspace/project. The post-hook only edits the grant registry; it does not
delete the resolved absolute paths.

The same post-hook calls `SchedulerService.cancelProject`, removing app-open
schedules and timers that point at the deleted project. A stale schedule cannot
continue retrying a task after its project directory is gone.
The cleanup emits `cowork.project.schedulesCancelled`, which is included in the
typed `IpcEventType` contract.

## Persistence and safety invariants

- The project name confirmation is case-sensitive and is checked again in the
  agent; renderer validation is only a usability guard.
- A project deletion cannot be triggered in an untrusted workspace because the
  existing agent trust gate applies before dispatch.
- Double-submit is serialized by `deletingCoworkProjects`.
- `CoworkStore.deleteProject` retains its existing projects-root containment,
  symlink, `realpath`, and recursive-delete checks.
- Grant cleanup is scoped by both workspace and project ID, so a project cannot
  remove another project's connected-folder authorization.
- The source folder remains available on disk and can be connected to another
  project later through the normal native folder picker.

## Verification

- `npm run cowork:desktop:typecheck`
- `npm run cowork:typecheck`
- `npm run cowork:desktop:test`
- `npx vitest run --config vitest.config.ts test/unit/connected-folder.test.ts`
- `npm run cowork:test`

Regression coverage includes exact-name confirmation and project index removal
in `desktop/test/unit/desktop-agent-runtime.test.ts`, and multi-grant cleanup
in `desktop/test/unit/connected-folder.test.ts`.
