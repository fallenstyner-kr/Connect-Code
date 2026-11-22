# Plan 37 desktop refinement implementation notes

This document records the runtime ownership and safety boundaries for the provider, Cowork recovery, Code history, layout, and first-window refinements introduced by GUI Plan 37.

## Provider and UI defaults

- `src/config/schema.ts` owns `DEFAULT_PROFILES`. It supplies only fresh settings; it must never remove an explicit profile saved by an existing user.
- `src/config/settingsRegistry.ts`, `desktop/src/main/IpcRouter.ts`, and `desktop/src/renderer/state/uiSettings.ts` all use `light` as the fresh-install theme fallback. `readUiSettings()` preserves valid saved `dark` and `system` preferences.

## Cowork task retry and deletion

- `CoworkTaskRepository.transition()` records `retryCount` and `lastRetriedAt` only for the `retry` event, retaining the task history's previous state transitions.
- `CoworkTaskService.retry(taskId)` permits only a `failed` task and reuses the normal transition slot. `DesktopAgentRuntime.retryCoworkTask()` then calls the ordinary start path, so provider routing, document/image execution, event emission, approval checks, and cancellation behavior remain identical to a manually started task.
- `CoworkTaskService.delete(taskId)` accepts only `draft`, `completed`, `failed`, or `cancelled` task states. `CoworkTaskRepository.delete()` removes the task directory and index entry but deliberately does not touch project-level artifacts, exported files, assets, or documents.
- `DesktopAgentRuntime.deleteCoworkTask()` rejects deletion while a matching runtime run or queued/running/cancel-requested job exists. `deletingCoworkTasks` also prevents a start/retry race from recreating work during the deletion window.
- `CoworkContext` invokes the new IPC methods and refreshes only after their successful completion. `TaskSidebar` asks for confirmation before deletion and presents retry only for failed tasks.

## Code recent conversation deletion

- `FileSessionStore.deleteById()` resolves the workspace session directory, lists parsed session files, and removes every file carrying the requested record ID. This removes the current/latest and archived copy of the same conversation without treating the session id as a path.
- `DesktopAgentRuntime.deleteSession()` rejects an id that has an active run. A resumed but not-yet-running staged session is cleared from memory only after the storage deletion succeeds.
- `RecentsList` requires a browser confirmation, removes stale backfill state when necessary, and reloads the recent list. Deletion errors leave the displayed item unchanged.

## Resizable panes and first-run sizing

- `CodeTab` persists three independently clamped dimensions in renderer local storage: left explorer/search, central chat height, and right context/changes. Pointer capture, `lostpointercapture`, keyboard controls, and `window` resize clamping prevent a drag from becoming stuck or collapsing the editor below its usable minimum.
- Narrow layouts hide the side panes and their separators through `layout.css`; their stored desktop values remain available when the window becomes wide again.
- `resolveInitialWindowBounds(workArea)` constrains the new Electron window to the primary display's usable work area (not the physical display). It maintains a small inset where possible, centers the result, and reduces minimum dimensions for very small work areas. It is pure and covered by unit tests before `createAppWindow()` passes its result to `BrowserWindow`.

## Verification ownership

- `test/schema.test.ts` prevents the retired provider from reappearing in default selection while allowing an explicit custom model string.
- `test/cowork-task-actions.test.ts` covers failed-only retry, retry metadata, legal deletion, and active-task rejection.
- `test/session-history.test.ts` covers removal of both current and archive session records.
- `desktop/test/unit/ui-settings.test.ts` checks first-run light and stored-theme preservation.
- `desktop/test/unit/app-window.test.ts` checks normal, constrained, and negative-coordinate work areas.

See `GUI_Plan/37-provider-cowork-history-layout-startup-refinement-plan.md` for acceptance criteria and `gui_replace/16-plan37-implementation-completion-2026-08-02.md` for the implementation result.
