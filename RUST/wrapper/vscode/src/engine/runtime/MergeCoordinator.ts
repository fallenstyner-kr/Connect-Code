import type { ParallelAgentTask } from "./ParallelAgentCoordinator.js";

export interface MergeConflict {
  leftTaskId: string;
  rightTaskId: string;
  path: string;
}

export interface MergePlan {
  readyTaskIds: string[];
  conflicts: MergeConflict[];
  /**
   * Deterministic apply order for the conflict-free (ready) tasks: a stable topological sort that
   * respects each task's dependsOn (restricted to the ready set), with input order as the tiebreak.
   * Applying branches in this order guarantees a dependent task lands on top of its prerequisite.
   */
  mergeOrder: string[];
  /**
   * Connected components of the conflict graph (tasks linked by an overlapping write scope). Each
   * group is a set of tasks that must be resolved against one another, ordered by input order so
   * manual/sequential resolution is deterministic.
   */
  conflictGroups: string[][];
}

export class MergeCoordinator {
  plan(tasks: ParallelAgentTask[]): MergePlan {
    const completed = tasks.filter((task) => task.status === "completed");
    const conflicts: MergeConflict[] = [];
    for (let leftIndex = 0; leftIndex < completed.length; leftIndex += 1) {
      for (let rightIndex = leftIndex + 1; rightIndex < completed.length; rightIndex += 1) {
        const conflictPath = firstOverlap(mergeScope(completed[leftIndex]), mergeScope(completed[rightIndex]));
        if (conflictPath) conflicts.push({ leftTaskId: completed[leftIndex].id, rightTaskId: completed[rightIndex].id, path: conflictPath });
      }
    }
    const conflicted = new Set(conflicts.flatMap((item) => [item.leftTaskId, item.rightTaskId]));
    const ready = completed.filter((task) => !conflicted.has(task.id));
    const readyTaskIds = ready.map((task) => task.id);
    return {
      readyTaskIds,
      conflicts,
      mergeOrder: topoOrder(ready),
      conflictGroups: conflictComponents(completed.filter((task) => conflicted.has(task.id)), conflicts),
    };
  }
}

/**
 * Stable topological sort: input order is preserved for tasks with no dependency relation, and a
 * dependency always precedes its dependents. dependsOn references outside the given set are ignored
 * (the dependency is not a merge candidate, so it imposes no ordering here). A dependency cycle is
 * broken by falling back to the remaining input order so the function always terminates.
 */
function topoOrder(tasks: ParallelAgentTask[]): string[] {
  const ids = new Set(tasks.map((t) => t.id));
  const placed = new Set<string>();
  const order: string[] = [];
  const visit = (task: ParallelAgentTask, stack: Set<string>): void => {
    if (placed.has(task.id) || stack.has(task.id)) return;
    stack.add(task.id);
    for (const depId of task.dependsOn ?? []) {
      if (!ids.has(depId)) continue;
      const dep = tasks.find((t) => t.id === depId);
      if (dep) visit(dep, stack);
    }
    stack.delete(task.id);
    if (!placed.has(task.id)) {
      placed.add(task.id);
      order.push(task.id);
    }
  };
  for (const task of tasks) visit(task, new Set());
  return order;
}

/** Group conflicting tasks into connected components, each ordered by input order. */
function conflictComponents(conflictedTasks: ParallelAgentTask[], conflicts: MergeConflict[]): string[][] {
  const index = new Map(conflictedTasks.map((t, i) => [t.id, i]));
  const parent = new Map(conflictedTasks.map((t) => [t.id, t.id]));
  // The `parent.has` guard keeps find() from looping forever if it is ever handed an id outside the
  // seeded set (an id not in the map terminates as its own root rather than chasing undefined).
  const find = (id: string): string => {
    let root = id;
    while (parent.has(root) && parent.get(root) !== root) root = parent.get(root)!;
    return root;
  };
  const union = (a: string, b: string): void => {
    if (!parent.has(a) || !parent.has(b)) return;
    const ra = find(a);
    const rb = find(b);
    if (ra !== rb) parent.set(ra, rb);
  };
  for (const c of conflicts) union(c.leftTaskId, c.rightTaskId);
  const groups = new Map<string, string[]>();
  for (const t of conflictedTasks) {
    const root = find(t.id);
    let group = groups.get(root);
    if (!group) { group = []; groups.set(root, group); }
    group.push(t.id);
  }
  return [...groups.values()].map((g) => g.sort((a, b) => (index.get(a) ?? 0) - (index.get(b) ?? 0)));
}

/**
 * 충돌을 판정할 때 쓰는 경로 목록 (80회차).
 *
 * `writeScope` 는 **선언**이고 강제되지 않는다 — 워커에게는 프롬프트 한 줄로 전달될 뿐이라
 * 실제로는 그 밖을 건드린다. 실측(2026-09-05, 포장본): 두 워커가 각각 `src/featureA.ts`·
 * `src/featureB.ts` 를 선언하고 **둘 다** `src/index.ts` 의 배럴 export 를 고쳤다. 각자 자기
 * 기능을 내보내려면 그래야 하니 흔한 일이다. 그래서 이 함수가 선언만 봤을 때는 "겹치지 않음"
 * 이었고, 둘 다 `병합 준비됨` 으로 보인 뒤 병합 단계에서야 충돌했다.
 *
 * 커밋이 끝난 작업은 무엇이 바뀌었는지 알 수 있으므로(`changedPaths`), 알면 그것을 쓴다.
 * 모르면 종전대로 선언을 쓴다 — 모르는 것으로 판정을 바꾸지 않는다. 그래서 비-git 대체 경로와
 * 아직 커밋되지 않은 작업의 동작은 한 글자도 달라지지 않는다.
 */
function mergeScope(task: ParallelAgentTask): string[] {
  return task.changedPaths && task.changedPaths.length > 0 ? task.changedPaths : task.writeScope;
}

function firstOverlap(left: string[], right: string[]): string | undefined {
  for (const a of left) {
    for (const b of right) {
      if (a === b || a.startsWith(`${b}/`) || b.startsWith(`${a}/`)) return a.length <= b.length ? a : b;
    }
  }
  return undefined;
}
