/**
 * 어떤 도구 호출이 **실제 작업**인가 — 계획과 목표가 같은 답을 쓴다.
 *
 * 이 목록은 `PlanOrchestrator` 안에만 있었다. 목표 루프가 "이번 회차에 아무 일도 안
 * 일어났다" 를 판정하려면(Plan 153 §4-H) 같은 답이 필요한데, 복사하면 두 곳이 갈린다 —
 * 그리고 갈린 쪽은 조용히 틀린다. 도구를 하나 추가했을 때 계획은 그것을 작업으로 세고
 * 목표는 안 세는 상태가 어느 쪽 코드를 읽어도 보이지 않는다.
 *
 * 그래서 옮겼다. 동작은 한 줄도 바뀌지 않는다.
 */

/**
 * 읽기·조회·제어 도구. 성공해도 **구현 증거가 아니다.**
 *
 * 이 구분이 왜 필요한가: 파일 몇 개를 읽고 "구현했습니다" 라고 서술한 회차가 실제 변경 0건으로
 * 완료되던 결함이 있었다(Plan 101 F-2). 읽기는 일을 준비하는 것이지 일이 아니다.
 *
 * 모르는 이름(MCP·플러그인)은 **작업으로 센다** — 그쪽으로 한 진짜 작업이 무시되면 안 된다.
 */
export const NON_IMPLEMENTATION_TOOLS: ReadonlySet<string> = new Set([
  "ask_user_question", "askUserQuestion",
  "read_file", "glob", "grep", "todo_write",
  /*
   * Plan 153 (실측): 아래 넷은 `permission: "read"` 인데 이 목록에 **없었다.** 그래서 파일을
   * 하나도 바꾸지 않고 디렉터리만 훑은 실행이 "실제 작업을 했다" 로 세어졌다 — 실제 모델
   * 실행에서 `list_dir`·`file_info` 만 호출한 회차가 그렇게 잡혔다.
   *
   * 이것은 목표 루프만의 문제가 아니었다. `PlanOrchestrator` 의 무작업 가드가 같은 목록을
   * 쓰므로, 읽기만 한 phase 가 "구현했다" 로 완료될 수 있었다 — Plan 101 F-2 가
   * `read_file`·`glob`·`grep` 에 대해 고친 바로 그 결함이 나머지 읽기 도구에 남아 있었다.
   *
   * 아래 시험(`implementation-tools.test.ts`)이 이 목록을 도구 명세와 대조하므로, 읽기 전용
   * 도구를 새로 추가하면 여기 넣기 전까지 빨갛다.
   */
  "list_dir", "file_info", "dir_tree", "read_media_file",
  "web_search", "registry_status", "worker_task_output",
  "lsp_query", "lsp_diagnostics", "lsp_goto_definition", "lsp_find_references", "lsp_symbols", "lsp_prepare_rename",
  "ast_grep_search", "ast_grep_preview",
  // Plan 124 (R-04/V-03): phase_status 는 순수 제어 신호(already_satisfied/blocked)이지 작업이
  // 아니다 — 세면 모델이 상태를 **선언하는 것만으로** phase 를 완료시킬 수 있다.
  "phase_status",
  // 같은 이유로 goal_progress 도 제외한다 (Plan 124 R-06/V-08). 보고는 일이 아니다.
  "goal_progress",
]);

/** 이 도구 호출이 "무언가를 했다" 는 증거로 셀 수 있는가. */
export function countsAsImplementationWork(toolName: string): boolean {
  return !NON_IMPLEMENTATION_TOOLS.has(toolName);
}
