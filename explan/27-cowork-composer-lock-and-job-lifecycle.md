# Cowork composer lock, job lifecycle and tool outcome (2026-08-04)

Follow-up to `explan/26-cowork-project-recreation-input-state.md`. That document
fixed one way the composer could be left disabled (stale state after project
recreation). This one fixes the two remaining ways, which have nothing to do
with staleness — the composer was reading the wrong signal, and it was not
listening to half the events that end a task's work.

Source: `Report/cowork-functional-audit-2026-08-04.md` §3.1 (F-1, F-2, F-5, F-13).

## Defect 1 — `running` is not a busy signal (F-1)

`TaskThread` computed:

```ts
const isRunning = Boolean(task && (activeRunByTask[task.taskId] || task.status === "running"));
```

The second operand contradicts what the backend means by `running`.
`transitionTaskState` (`src/cowork/contracts/project.ts`) sends a task back to
`running` on `reject` (waiting → running) and on `resume` (paused → running),
and `DesktopAgentRuntime.rejectCoworkProposal` states the intent in its own
comment: *"A rejected proposal returns the task to running so the user can send
a new instruction."* Neither transition starts a run.

So after rejecting a proposal the task was `running` with nothing executing.
The composer disabled itself, and because no run existed, no `run.completed`
would ever arrive to re-enable it. The only escape was cancelling the task,
which moves it to a terminal state — a different dead end.

### Fix

`isRunning` now reads `activeRunByTask[taskId]` only. A tracked run or job is
the sole busy signal; task status describes what the user may do next, not
whether the machine is working.

### Consequence handled

Dropping the status check opens a window the status check used to cover: after
a renderer reload `activeRunByTask` is empty, so a genuinely in-flight task
would accept a second instruction and start a concurrent run. The renderer
cannot close that window — it does not know what the agent is doing. The agent
does, and already had the predicate. `startDocumentAi` and `startImageJob` now
begin with:

```ts
if (this.hasActiveCoworkWork(host.workspaceId, taskId)) throw new Error("TASK_BUSY");
```

placed before `ensureCoworkTaskRunning`, so a rejected request mutates no state.
This mirrors the existing guards in `retryCoworkTask` and `deleteCoworkTask` and
reuses their error code.

## Defect 2 — image jobs end on a different event family (F-2)

Cowork runs two lifecycles. Full runtime runs emit `run.started` … `run.completed
/failed/cancelled`. Image jobs are direct provider calls that never enter
`ConversationRuntime`; they emit only `cowork.job.progress` and
`cowork.job.completed/failed/cancelled`.

`CoworkContext` set `activeRunByTask[taskId]` from **both** paths (the run id
from `startDocumentAi`, the job id from `startImageJob`) but cleared it only on
`run.*`. One image job therefore left an entry in the map permanently, and the
composer read that as "still running" forever. Cancelling did not help:
`cancelTask` updates the local status but not the run map.

### Fix

`RUN_TERMINAL_EVENTS` in `CoworkContext` names every way work can end:

```ts
const RUN_TERMINAL_EVENTS = new Set([
  "run.completed", "run.failed", "run.cancelled",
  "cowork.job.completed", "cowork.job.failed", "cowork.job.cancelled",
]);
```

`cowork.job.cancelled` was also missing from the project-refresh list, so a
cancelled job left the sidebar showing stale task state. It is now included.

Office-export jobs emit `cowork.job.completed` without a `taskId`; the existing
`&& taskId` guard means they cannot clear another task's entry, and they never
register one.

## Defect 3 — every failed tool displayed as "완료" (F-5)

`forwardRuntimeEvent` maps `tool-error` onto `run.tool.completed` with
`ok: false` — the same event type as success. `CoworkToolCard` branched on the
event type alone, so a tool that failed showed a success badge. The Code tab's
`ToolCard` already reads `ok`; the Cowork card did not.

The card now derives three states from `ok` and renders the failure reason in
`tool-card__output`.

## Defect 4 — English boundary messages in a Korean UI (F-13)

Both boundaries deliberately discard the real error text: `toSerializedError`
(main) and `errorPayload` (agent) replace `message` with a generic English
sentence and keep the actual reason in `code`. `formatError` displayed that
sentence, so a Cowork failure said "The Cowork operation could not be
completed." and nothing else.

`COWORK_ERROR_MESSAGES` now maps `error.code` (preserved through preload's
`invoke`) to actionable Korean text, with prefix fallbacks for `IMAGE_*` and
`EXPORT_*` and a Korean generic line for unknown codes. Renderer-thrown errors
carry their own Korean message and no code, so they are passed through
unchanged.

## Verification

| Check | Result |
| --- | --- |
| `npm run typecheck` (root) | pass |
| `npm run desktop:typecheck` | pass |
| desktop unit | 561 pass |
| desktop component | 71 pass (7 new) |
| desktop contract | 20 pass |
| desktop security | 5 pass |

New tests:

- `desktop/test/component/cowork-composer-lock.test.tsx` (7) — composer usable
  when the task is `running` with no run in flight; unlocks after job
  completed/failed/cancelled; stays locked on `cowork.job.progress`; failed tool
  renders as 실패; successful tool still renders as 완료.
- `desktop/test/unit/desktop-agent-runtime.test.ts` (+1) — a second instruction
  is refused with `TASK_BUSY` on both entry points, and the condition clears
  once the job reaches a terminal status.

Each fix was falsified by reverting it and confirming the matching tests fail:
F-1 → 1 failure, F-2 → 3 failures, F-5 → 1 failure, `TASK_BUSY` → 1 failure.

---

## Round 2 — tool advertising, job stages, proposal review (2026-08-04)

Source: `Report/cowork-functional-audit-2026-08-04.md` §3.3 (F-4, F-8, F-9, F-12).

## Defect 5 — three tools that could only ever fail (F-4)

`createImageTools` returned all five image tools regardless of which provider
callbacks the host supplied; the three action tools answered every call with
"no provider … configured". `DesktopAgentRuntime.createCoworkTools` supplies
`getCanvas`/`getAsset` and no action callbacks, so every Cowork document run
registered three permanently-failing tools. The system prompt then listed all
eleven names *and* described the three in its usage guide, so the model would
call one, be told to try something else, and often call it again.

The runtime is not where image generation happens at all — the real path is
`startImageJob`, a direct provider call with its own capability check, remote
transfer consent, asset validation and proposal creation. The tools were
vestigial.

### Fix

Three changes so registration and advertisement cannot diverge:

1. `createImageTools` omits an action tool when its callback is absent. Read
   tools are unconditional. Registered now means usable.
2. `launchCoworkRuntime` builds the tool list *before* the prompt and passes
   `coworkTools.map((tool) => tool.spec.name)` as `availableTools`, then hands
   the same array to `executeRuntime` so it is not rebuilt. `COWORK_TOOL_SPECS`
   is no longer imported there.
3. `buildCoworkSystemPrompt` renders its usage guide from `availableTools` via
   `TOOL_GUIDE`/`guideSection` instead of a hardcoded list, and drops the
   capability rule when no image action tool is present — that rule is advice
   about tools the run may not have, which is the same defect in prose. Rules
   are numbered from the surviving list so no gap appears.

Wiring the callbacks to `executeImageJob` instead (option b in the audit) was
rejected for now: the job path owns consent and provenance behaviour a tool
wrapper would have to reproduce.

## Defect 6 — progress and cancellation were invisible (F-12)

`flattenCoworkEvents` dropped `cowork.job.progress` and `cowork.job.cancelled`
in its `default` branch. The consequence that matters is
`awaiting-remote-consent`: an image job stops there until the user answers the
transfer approval, and with no stage shown the thread is indistinguishable from
a hang — the user waits for the app while the app waits for the user.

### Fix

`liveJobStage` keeps only the **last** progress event per `jobId` and deletes it
on any terminal job event, so an active job contributes exactly one live status
line rather than one card per event. `CoworkJobStageCard` labels the stage and
marks `awaiting-remote-consent` with weight and colour, not colour alone.
`cowork.job.cancelled` renders a neutral notice — cancelling is something the
user did, and saying nothing made the request look like it had vanished.

## Defect 7 — the live proposal offered less than the reloaded one (F-8)

`openCoworkProject` rehydrates persisted proposals *with* their `operations`,
but the live `cowork.proposal.ready` emit omitted them. `ProposalCard` falls
back to "이 제안은 요약만 제공됩니다" without operations, so per-operation
selection existed only after a restart. The live path was the weaker one.

### Fix

The document proposal tool emits `operations: proposal.operations`. The payload
is not truncated, deliberately: capping only the live path would recreate the
same asymmetry in the other direction.

## Defect 8 — candidates that cannot be seen before choosing (F-9)

`attachArtifactAssetUrls` issues `connect-asset:` URLs from
`artifact.referencedAssetIds`. An `ai-proposal` revision never advances HEAD
(`CoworkArtifactRepository.saveRevision`), so a pending image proposal's
candidates never join that list. `ProposalCard` looks candidates up in
`assetUrls` and rendered "미리보기 없음" for all of them — while asking the user
to pick one.

### Fix

`openCoworkArtifact` returns `previewAssetIds`: the artifact's own references
plus the `candidateAssetIds` of proposals still in `created`/`previewing`.
`attachArtifactAssetUrls` issues URLs from that list and strips the field before
replying, so the renderer surface is unchanged. Every id is still resolved
inside this project's asset store, so an unexpected one simply finds nothing.

A second gap had to be closed for this to work at all: `refreshProject` keeps an
already-loaded artifact detail when the active artifact has not changed, so a
proposal arriving while the artifact was open never triggered a re-open — which
is every live proposal. `CoworkContext` now re-opens the active artifact on
`cowork.proposal.ready`.

## Verification (round 2)

| Check | Result |
| --- | --- |
| `npm run typecheck` (root) | pass |
| `npm run cowork:typecheck` | pass |
| `npm run desktop:typecheck` | pass |
| root `npm test` | 1198 pass / 0 fail |
| desktop unit / component / contract / security | 561 / 77 / 20 / 5 pass |

New tests:

- `test/cowork-tool-advertising.test.ts` (6) — action tools absent without
  callbacks; present per-callback; a supplied callback is actually reached; the
  prompt describes only what it was given; the capability rule is dropped with
  no image action tool; rule numbering stays contiguous.
- `desktop/test/component/cowork-composer-lock.test.tsx` (+6) — the waiting
  stage is shown; one live line per job, not one per event; the line disappears
  when the job ends; a cancelled job says so; a live document proposal offers
  per-operation checkboxes; a proposal re-opens the artifact so candidates get
  preview URLs.

Falsified by reverting each fix: F-12 stage 3 failures, F-12 cancelled 1,
F-8 1, F-9 1.

---

## Round 3 — the task lifecycle itself (2026-08-04, Cowork 0.2.0)

Source: `Report/cowork-functional-audit-2026-08-04.md` §3.2 and §3.4.
This is the round that changes `src/cowork`, so it carries a Cowork version
bump (0.1.1 → 0.2.0) and a `src/cowork/CHANGELOG.md` entry per AGENTS.md §8.1.
The transition tests were written before the change (§12).

## Defect 9 — a chat UI on a single-shot state machine (F-3)

`completed` had no outgoing transition, and applying a proposal ended there
(`apply` → running → `all_done` → completed). The next message in the same
thread came back as `TASK_NOT_RUNNABLE: completed`. `waiting` was no better: a
task holding a proposal for review rejected new instructions, so "이 방향 말고
다르게 해줘" was literally unsayable — rejecting locked the composer (defect 1)
and applying closed the thread.

### Fix

A `new_instruction` event: `waiting` / `paused` / `completed` / `failed` →
`running`, slot-checked like every other entry into `running`.
`ensureCoworkTaskRunning` applies it to any task that is not already running,
so all four states reopen through one path.

`cancelled` deliberately stays closed. Cancelling is a deliberate end; silently
reviving it would make the action meaningless. `draft`/`planning`/`queued` also
reject it — they already have their own path into `running`, and a second
unplanned entry is exactly the kind of duplicate route that rots.

`isTerminalStatus("completed")` stays `true`: it still means "this task has
finished its work", which is what `list()` and `cancel()` use it for. Reopening
is an explicit event, not a contradiction of that.

## Defect 10 — a rejected proposal held a concurrency slot (F-1 근본)

`reject` returned the task to `running` so the user could send a new
instruction. But `occupiesSlot` counts `running` *and* `waiting` against
`maxConcurrentRuns` (default 3), so a task sitting in `running` with nothing
running consumed a slot indefinitely. Three rejections could stop the project
from starting any work at all — a resource leak hiding behind a UI bug.

### Fix

`reject` now lands on `queued`: not working, ready to start, holding nothing.
The next instruction takes the existing slot-checked `slot_free` path that
`ensureCoworkTaskRunning` already implements, so no new route was needed.

## Defect 11 — pause paused nothing (F-10)

`pauseCoworkTask` transitioned the manifest and returned. The provider call
kept going and kept spending tokens on work the user had asked to stop, and
when the run finally finished, the task was `paused`, so its completion
transition was illegal and silently dropped — leaving the task stuck.

### Fix

`abortCoworkWork(workspaceId, taskId, reason, notice)` stops every run and job
the task owns; `pause` and `cancel` now share it. `resume` starts a fresh run
via `startCoworkTask` rather than pretending to continue an aborted one, which
is what makes aborting on pause safe.

## Defect 12 — the instruction was dropped for artifact-less tasks (F-7)

`sendTaskPrompt`'s fallback branch called `startTask(taskId)`, an API with no
prompt parameter. The message was pushed into the timeline and then discarded;
the agent only ever saw `task.goal`.

### Fix

`cowork.startTask` accepts an optional `prompt` (`S.StartTaskPayload`, kept
separate from `TaskPayload` so pause/cancel/delete cannot quietly accept one).
`startCoworkTask` uses it in place of the goal for both the runtime and the
image-job branch.

## Defect 13 — one shared conversation for the whole workspace (F-6)

`launchCoworkRuntime` used `sessionStoreFor`, a single `latest.json` per
workspace shared with the Code tab. Three consequences: the user's documents
accumulated in the Code tab's history and vice versa; two Cowork tasks running
at once saved over each other (last writer wins); and the UI presented a thread
per task while the model saw one merged context — the mechanism behind
instructions bleeding between threads.

### Fix

`coworkSessionStoreFor(workspaceRoot, taskId)` →
`.connect-code/desktop-sessions/cowork/<taskId>.json`. The id becomes a path
segment, so it goes through `sanitizeCoworkId`. Code-tab session listing and
resume are untouched and no longer see Cowork conversations.

## Smaller repairs (F-11, F-14, F-15, F-16, F-17)

- **F-11**: a `waiting` task had no sidebar buttons at all, though the state
  machine accepts `pause` and `user_cancel` from it. Both are now offered.
- **F-14**: `ConfirmDialog` / `useConfirm` (`components/ConfirmDialog.tsx`),
  built on the existing `FocusTrap`. Cancel is the focused default and Escape
  resolves to "no", because every caller guards something irreversible.
  Replaces `window.confirm` in the three Cowork call sites.
- **F-15**: `ArtifactPanel` was entirely English in an otherwise Korean UI;
  `CoworkTopBar`'s project-management panel was too. Both translated.
- **F-16**: `CoworkQuestionCard.submit` had no `try`/`catch`, so a failed
  answer produced an unhandled rejection and a silent card. It now reports the
  failure and disables while sending, matching the approval card. Separately,
  `run.approval.expired` / `run.question.expired` were dropped by
  `flattenCoworkEvents`, so a card the agent had stopped waiting for still
  offered its buttons; both cards now say they expired instead.
- **F-17**: a send that failed left its optimistic bubble looking delivered, so
  a retry read as a duplicate message. The bubble is marked `전송 실패` rather
  than removed — removing it would lose what the user wrote.

## Verification (round 3)

| Check | Result |
| --- | --- |
| `npm run typecheck` (root) | pass |
| `npm run cowork:typecheck` | pass |
| `npm run desktop:typecheck` | pass |
| root `npm test` | 1207 pass / 0 fail |
| desktop unit / component / contract / security | 564 / 77 / 20 / 5 pass |

New tests: `test/cowork-task-continuation.test.ts` (9, transition table) and
`desktop/test/unit/desktop-agent-runtime.test.ts` (+3: pause aborts, per-task
session files, unsafe task id rejected).

Falsified by reverting each: state machine 5 failures, pause abort 1, session
separation 2.

## Not addressed here

All seventeen findings of the audit are addressed across the three rounds above.
What remains is not a defect list but the limits of what was verified:

- **No end-to-end run was executed against a real provider.** Every fix here is
  covered by unit and component tests plus the desktop suites; the reopened
  thread, the paused abort and the per-task session file have not been watched
  in a live session. The E2E suite does not cover Cowork.
- **`window.confirm` remains in six non-Cowork call sites** (`FileTree`,
  `Composer`, `RightPanel`, `RecentsList`). `ConfirmDialog` is written to be
  adopted there, but converting the Code tab's send path was out of scope, so
  the app is currently mixed.
- **Wiring the image action tools to a real provider (audit option b)** was not
  done. They are omitted rather than implemented; image generation still runs
  only through `startImageJob`.
- **Cowork projects written before 0.2.0** carry `coworkVersionUpdated` values
  below the new transition semantics. Nothing migrates, because nothing stored
  changed shape — only which status a rejection lands on.
