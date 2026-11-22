#!/usr/bin/env node
import { localizeEarly, main } from "./cli/main.js";

/*
 * 마지막 방어선도 사용자의 언어로 말한다 — QA v52.
 *
 * 여기로 떨어지는 것은 `main()` 이 다루지 못한 오류뿐이라 드물다. 그러나 드문 만큼
 * 사용자는 이 문장 하나만 들고 무엇을 할지 정해야 한다. 실측으로 걸린 예:
 * `--session` 에 폴더를 준 경우가 `Session path is not a file: …` 로만 나왔다 —
 * 인자 오류와 실행 오류는 이미 번역되는데 이 한 갈래만 원문이었다.
 */
main(process.argv.slice(2)).catch((error) => {
  const raw = error instanceof Error ? error.message : String(error);
  process.stderr.write(`${localizeEarly(raw)}\n`);
  process.exitCode = 1;
});
