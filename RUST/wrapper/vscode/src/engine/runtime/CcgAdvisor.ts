import { mkdir, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";
import { buildPowerShellCommandLine, resolveShellCommand, shellExecExtraOptions } from "../tools/impls/Bash/PlatformCommandRunner.js";

/**
 * Plan 56 §4 — ccg (consensus): query several advisors in parallel, then record their responses plus
 * a synthesis section as an artifact. The advisor caller is injected so the orchestration is
 * deterministic and testable; real external advisor CLIs are an opt-in caller and degrade cleanly when
 * unavailable.
 */
export type AdvisorCaller = (advisor: string, question: string) => Promise<string>;

export interface CcgResponse {
  advisor: string;
  ok: boolean;
  text: string;
}

export interface CcgResult {
  artifactPath: string;
  responses: CcgResponse[];
}

/** Default caller: no external advisor backend is wired in this build, so every advisor degrades. */
export const unavailableAdvisorCaller: AdvisorCaller = async (advisor) => {
  throw new Error(`advisor "${advisor}" not available (no external advisor CLI configured)`);
};

/**
 * Opt-in caller that invokes an external advisor CLI (e.g. `gemini`, `codex`) via execFile — no shell,
 * so the question is passed as a single argument with no injection surface. Degrades with a clear error
 * when the binary is missing (ENOENT) or the call fails/times out. Bound by the caller's opt-in gate.
 *
 * ## QA v60 — Windows 에서는 이 경로만으로는 **아무 어드바이저도 찾지 못했다**
 *
 * 어드바이저 CLI 는 거의 전부 npm 으로 깔리고, Windows 에서 npm 이 만드는 것은 `<name>.cmd`
 * 심(shim)이다. 그런데
 *
 *   - `execFile("gemini")` 는 PATHEXT 로 `.exe` 만 찾아 **ENOENT** 가 되고,
 *   - `execFile("gemini.cmd")` 는 Node 20.12+ 에서 `shell:false` 로 배치 파일을 띄우는 것이 막혀
 *     **EINVAL 을 동기 throw** 한다.
 *
 * 그래서 CLI 가 PATH 에 멀쩡히 있어도 화면에는 늘 "CLI not found on PATH" 가 떴다(실측).
 *
 * 고치는 방법은 저장소 안에 이미 있다 — `PlatformCommandRunner` 의 PowerShell 호출 연산자 경로다.
 * **토큰에서 다시 만들기** 때문에(`buildPowerShellCommandLine`) 질문에 든 메타문자가 살아나지
 * 않는다. 직접 실행을 먼저 시도하고 그 두 오류에서만 물러서므로, POSIX 와 Windows 의 `.exe` 는
 * 종전 경로 그대로다.
 *
 * ## QA v61 — 그 폴백이 **한글 질문을 깨뜨렸다**
 *
 * 설치본 실측: `한글 질문입니다` → `?��? 질문?�니??`. 원인은 **명령줄을 누가 만드느냐**다.
 * PowerShell 이 `.cmd` 를 띄울 때 인수를 콘솔 코드페이지로 변환한다. 네 가지를 실제로 쟀다.
 *
 * ```text
 * ① powershell (종전)          → 깨짐
 * ② powershell + chcp 65001    → 깨짐 (변환이 이미 끝난 뒤라 늦다)
 * ③ cmd.exe /c 직접            → 그대로   ← Node 가 CreateProcessW 로 UTF-16 전달
 * ④ cmd /c chcp && …           → 그대로
 * ```
 *
 * 그래서 Node 가 직접 `cmd.exe /c` 를 띄우는 ③ 을 쓴다. 다만 `cmd /c` 는 배치 인수 주입이
 * 알려진 자리다(CVE-2024-27980 — Node 20.12+ 가 `.cmd` 직접 실행을 아예 막은 이유). 네 가지
 * payload 로 재 보니 Node 의 인용이 버텼지만(canary 0/4), **그 판단에 기대지 않는다.**
 * 질문에 cmd 메타문자가 하나라도 있으면 ③ 을 쓰지 않고 ① 로 간다 — ① 은 깨질 수 있어도
 * 안전하고, 둘 다 실제 경로다. 한글 질문은 메타문자를 담지 않으므로 흔한 경우가 ③ 으로 간다.
 */

/**
 * cmd.exe 가 **인용 밖에서 해석하는** 문자들. 하나라도 있으면 `cmd /c` 경로를 쓰지 않는다.
 * 줄바꿈은 그 자체로 명령 구분자라 함께 막는다.
 */
const CMD_METACHARACTERS = /[&|<>^"%!\r\n]/;

/**
 * PATH + PATHEXT 에서 이 이름을 **직접 찾는다.**
 *
 * "없는 명령인가" 를 셸의 오류 문구로 판정하려 했다가 실측에서 두 번 틀렸다: cmd.exe 와
 * PowerShell 의 문구가 다르고, 한국어 Windows 의 문구는 **OEM 코드페이지로 돌아와 깨진 채**
 * 도착해서(`'x'��(��) ���� �Ǵ� �ܺ� ����…`) 어떤 정규식도 맞출 수 없다. 종료 코드도 못 쓴다 —
 * 이 머신에서 cmd.exe 는 "없는 명령" 에도 그냥 1 을 준다(9009 가 아니다). 그래서 문구·코드를
 * 읽는 대신 **우리가 찾는다.** 로케일과 인코딩에 무관하다.
 */
function resolveOnPath(command: string): string | undefined {
  if (command.includes("/") || command.includes("\\")) {
    return existsSync(command) ? command : undefined;
  }
  const extensions = (process.env.PATHEXT || ".COM;.EXE;.BAT;.CMD").split(";").filter(Boolean);
  for (const dir of (process.env.PATH || "").split(path.delimiter).filter(Boolean)) {
    for (const ext of ["", ...extensions]) {
      const candidate = path.join(dir, command + ext);
      if (existsSync(candidate)) return candidate;
    }
  }
  return undefined;
}
export function externalCliAdvisorCaller(timeoutMs = 60000): AdvisorCaller {
  return async (advisor, question) => {
    const { execFile } = await import("node:child_process");
    const run = (file: string, args: string[], extra: Record<string, unknown>): Promise<string> =>
      new Promise<string>((resolve, reject) => {
        try {
          execFile(file, args, { timeout: timeoutMs, maxBuffer: 1024 * 1024, ...extra }, (error, stdout) => {
            if (error) { reject(error); return; }
            resolve(stdout.trim() || "(empty advisor response)");
          });
        } catch (spawnError) {
          // Node throws EINVAL synchronously for a .cmd/.bat target without a shell.
          reject(spawnError);
        }
      });

    const notFound = (): Error => new Error(`advisor "${advisor}" CLI not found on PATH`);
    const failed = (error: unknown): Error =>
      new Error(`advisor "${advisor}" failed: ${error instanceof Error ? error.message : String(error)}`);

    try {
      return await run(advisor, [question], {});
    } catch (directError) {
      const code = (directError as { code?: string } | undefined)?.code;
      const unresolved = code === "ENOENT" || code === "EINVAL";
      if (!unresolved) throw failed(directError);
      if (process.platform !== "win32") throw notFound();

      // 있는지 없는지는 **우리가 먼저 판정한다** — 그 뒤의 실패는 전부 "실행 중 실패" 다.
      if (!resolveOnPath(advisor)) throw notFound();

      // ③ 안전한 경우에는 Node 가 직접 cmd.exe 를 띄운다 — 인수가 UTF-16 으로 건너가 한글이
      // 살아남는다. 메타문자가 있으면 이 경로를 포기하고 ① 로 간다(위 주석의 실측 표).
      if (!CMD_METACHARACTERS.test(question)) {
        const comspec = process.env.ComSpec || "cmd.exe";
        try {
          return await run(comspec, ["/c", advisor, question], {});
        } catch (cmdError) {
          throw failed(cmdError);
        }
      }

      const resolved = resolveShellCommand(buildPowerShellCommandLine([advisor, question]));
      try {
        return await run(resolved.file, resolved.args, shellExecExtraOptions(resolved));
      } catch (shellError) {
        throw failed(shellError);
      }
    }
  };
}

export async function runCcg(
  workspaceRoot: string,
  question: string,
  advisors: string[],
  caller: AdvisorCaller = unavailableAdvisorCaller,
): Promise<CcgResult> {
  const settled = await Promise.allSettled(advisors.map((a) => caller(a, question)));
  const responses: CcgResponse[] = advisors.map((advisor, i) => {
    const r = settled[i];
    return r.status === "fulfilled"
      ? { advisor, ok: true, text: r.value }
      : { advisor, ok: false, text: r.reason instanceof Error ? r.reason.message : String(r.reason) };
  });

  const ok = responses.filter((r) => r.ok);
  const slug = question.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40) || "ccg";
  const ts = new Date().toISOString().replace(/[:.]/g, "-");
  // 1.8.0 S3a: 산출물은 중앙 데이터 폴더의 `omc/artifacts/` 에 둔다(`prepareWorkspaceData` 전이면 기본 이름 폴더).
  const artifactPath = path.join(workspaceStatePaths(workspaceRoot).omc, "artifacts", "ask", `ccg-${slug}-${ts}.md`);
  const body = [
    `# ccg consensus: ${question}`,
    "",
    `Created: ${new Date().toISOString()}`,
    `Advisors: ${advisors.join(", ") || "(none)"} — ${ok.length}/${advisors.length} responded`,
    "",
    "## Responses",
    ...responses.map((r) => `### ${r.advisor} (${r.ok ? "ok" : "unavailable"})\n${r.text}`),
    "",
    "## Synthesis",
    ok.length === 0
      ? "No advisor responses to synthesize. Configure external advisors and retry."
      : `Synthesize the ${ok.length} response(s) above with the active provider.`,
    "",
  ].join("\n");
  await mkdir(path.dirname(artifactPath), { recursive: true });
  await writeFile(artifactPath, body, "utf8");
  return { artifactPath, responses };
}
