// Log contract: pure text tables; emits no logs and has no persistence failure path.
/**
 * 서브커맨드별 사용법 — `connect-code-cli <명령> --help` · `help <명령>` (4차 QA, 서브커맨드 도움말 없음).
 *
 * 전체 도움말(`printHelp`)의 "Global options" 는 모든 명령이 공유하므로 여기서는 되풀이하지 않고 가리킨다. 이 표는 그 명령에서만 의미 있는 것
 * (입력 경로 · 종료 코드 · 조종 파일 형식)을 적는다. 조종 파일 형식은 `ControlDirectives.ts` · `RuntimeController.ts` 의 파서가 실제로 받는 모양이다.
 */

const GLOBAL_POINTER = "Global options (--config, --base-url/--server, --model, --cwd, --mode, …) are listed by `connect-code-cli help`.";

const RUN_HELP = `Usage: connect-code-cli run <prompt> [options]
       connect-code-cli run - [options]                         (read the prompt from standard input)
       connect-code-cli run --prompt-file <absolute path> [options]

Sends one prompt (or a slash command such as "/status") to the configured model, prints the answer, and exits.

Where the prompt can come from (use exactly one):
  <prompt>                   an argument. The operating system limits it (about 32,000 characters on Windows).
  -                          standard input, until it ends: type prompt.txt | connect-code-cli run -
                             UTF-8 (a BOM is removed) or UTF-16 with a BOM; at most 64 MB; not a terminal.
  --prompt-file <path>       a regular file (not a link) given as an ABSOLUTE path; same encoding and size rules.
Empty input is refused (exit 2) before anything is sent.

Exit codes: 0 done · 1 the run or the slash command failed · 2 bad argument or the server answered as another model ·
            130 interrupted (Ctrl+C).

Output: --output-format tty (default; answer on stdout, progress on stderr) | json (one JSON event per line, always
ending with a "summary" line) | webview (messages for editor hosts).

Answering permission and question cards without a terminal (--output-format json|webview, with --interactive-control):
  Write a JSON file to the path given by --queue-control-file. It is read once and then removed. A host that writes
  many messages should put one file per message in "<that path without .json>.inbox/".
    { "prompts":   [ "text", { "text": "…", "mode": "queue|inject|abort-redirect", "model": "id" } ],
      "responses": [
        { "kind": "permission", "requestId": "<requestId of the permission-request event>",
          "approved": true, "reason": "optional", "rememberForRun": true },
        { "kind": "question", "questionId": "<questionId of the user-question event>", "answer": "text" }
      ] }
  "approved" must be a real boolean (a string is ignored); "rememberForRun" counts only when it is exactly true;
  "answer" must not be empty. Entries that do not match this shape are ignored; an id that is unknown or already
  answered is reported on stderr as "[control] response for unknown or already-settled id …".
  "prompts" alone also works without --interactive-control. Without an answer within
  --interactive-control-timeout (default 300000 ms) the usual non-interactive behavior applies.

${GLOBAL_POINTER}
`;

const DOCTOR_HELP = `Usage: connect-code-cli doctor [--strict] [options]

Prints a diagnostic report: the active profile and server (reachable or not, whether the configured model is served),
the context window probe, the data folder, the memory log, optional integrations and skills. Nothing is written
into the workspace.

Exit codes: 0 after printing the report, even when the server is off (the first line, "doctor: ok" or "doctor: attention - …",
carries the verdict). With --strict the exit code is 1 when that first line is not "ok" — for scripts and CI that must stop
on a failed diagnosis. 2 for a bad argument.

${GLOBAL_POINTER}
`;

const MODELS_HELP = `Usage: connect-code-cli models [options]

Asks the active server which models it serves and prints one id per line.

Exit codes: 0 listed · 1 the server did not answer (the message names the address) · 2 bad argument.

${GLOBAL_POINTER}
`;

const SESSIONS_HELP = `Usage: connect-code-cli sessions list [--session <path>] [--cwd <path>]
       connect-code-cli sessions export --session <path> --format markdown|json

  list     one chat per line, tab separated: id, updated, file, workspace. Without --session it lists the chats stored
           beside the default chat file (chats of every workspace share that folder); with --session <path> it lists the
           chats stored beside that file. --cwd <path> keeps only the chats whose workspace is that folder (chats whose
           workspace is unknown are left out; a note on stderr says how many).
  export   prints the chat in --session <path> (default: the active chat) as Markdown or JSON.

Exit codes: 0 done · 1 the chat file is missing or unreadable · 2 bad argument.

${GLOBAL_POINTER}
`;

const MODELS = new Map<string, string>([
  ["run", RUN_HELP],
  ["doctor", DOCTOR_HELP],
  ["models", MODELS_HELP],
  ["sessions", SESSIONS_HELP],
]);

/** 이 명령의 사용법. 모르는 명령이면 undefined — 호출자가 전체 도움말로 물러난다. */
export function subcommandHelp(command: string | undefined): string | undefined {
  return command === undefined ? undefined : MODELS.get(command);
}
