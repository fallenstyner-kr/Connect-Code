# Cowork project recreation input-state hardening

## Defect

After deleting a Cowork project and creating another project in the same
workspace, an older `loadProject`/`refreshProject` response or a late task/run
event could update the new renderer state. `TaskThread` derives Composer's
`isRunning` from the selected task and `activeRunByTask`; stale state therefore
left the textarea disabled, while a missing active task omitted the Composer
entirely.

## Fix

`CoworkContext` now maintains a project lifecycle generation in addition to the
workspace generation. Every project load increments it, and delete invalidates
it before clearing state. `loadProject` and `loadArtifact` check both tokens
after every asynchronous boundary. The event subscription also requires the
current project id, or (for older events that carry only taskId) a task that is
still present in the current project snapshot.

`CoworkTab` keys the project-scoped sidebar, thread and artifact panel by
project id. This guarantees that Composer's local message, IME and sending
state cannot leak across deletion/recreation while preserving the existing
`isRunning || isSending` safety lock.

## Verification

- `npm run typecheck`
- `npm run cowork:desktop:typecheck`
- `npm run cowork:desktop:test`

All commands passed after the change.
