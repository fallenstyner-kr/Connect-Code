/**
 * 답한 모델이 요청한 모델과 다른가 (73회차 R73-A).
 *
 * ## 왜 필요한가
 *
 * 실측(2026-09-04, 패키지 데스크톱 · llama.cpp): 프로필의 모델을 `llama3` 로 둔 채 — 앱
 * 스스로 상태 표시줄에 `⚠ 서버에 없는 모델: llama3` 이라고 띄운 상태로 — 보냈더니 실행이
 * **정상 완료**됐다. 도구 두 개가 돌고 정답이 왔다. 서버에 직접 물어보니 이유가 분명했다:
 *
 *     요청  {"model":"llama3", ...}
 *     응답  {"model":".\\Qwen3.8-27B-GSQ-RCO-IQ3_S-mtp.gguf", ...}
 *
 * llama.cpp·LM Studio 계열은 `model` 필드를 흔히 **무시하고** 적재된 모델로 답한다. 그런데
 * 두 provider 모두 요청의 모델만 읽고 **응답의 `model` 은 읽지 않았다.** 답한 모델이
 * 응답 본문에 적혀 있는데 버리고 있었던 셈이다. 세션 파일에도 모델은 남지 않아 사후 확인
 * 경로도 없다 — 사용자는 고른 적 없는 모델의 답을 고른 이름으로 계속 받는다.
 *
 * ## 왜 단순 불일치로 판정하지 않는가
 *
 * 정상적인 서버가 **버전이 붙은 이름**으로 답하는 것은 흔하다:
 *
 *     요청 gpt-4o             → 응답 gpt-4o-2024-08-06
 *     요청 claude-sonnet-4-6  → 응답 claude-sonnet-4-6-20250219
 *
 * 단순 불일치로 경고하면 멀쩡한 설정에서 실행마다 뜨고, 그러면 정말 알려야 할 때의 경고까지
 * 힘을 잃는다 (이 저장소가 확인 대화상자에 대해 이미 내린 판단과 같다). 그래서 **한쪽이
 * 다른 쪽의 접두사이면 같은 모델로 본다.** 위 두 예는 조용하고, `llama3` → `Qwen3.8` 은
 * 어느 쪽도 접두사가 아니라 걸린다.
 *
 * 대소문자는 무시한다 — 같은 모델을 다른 표기로 돌려주는 서버까지 잡을 이유는 없다.
 */

/**
 * 이 알림의 머리말 — QA v47 BUG-003.
 *
 * 알림을 만드는 쪽과 **알아보는 쪽**이 같은 문자열을 써야 한다. CLI 는 실행이 끝날 때
 * "요청한 모델이 답했는가" 를 종료 코드에 반영해야 하는데, 그 판정을 위해 문구를 다시
 * 적으면 문장이 조금만 바뀌어도 판정이 조용히 꺼진다.
 */
const MISMATCH_PREFIX = "Model mismatch: requested ";

/** 이 status 문구가 "답한 모델이 다르다" 알림인가. */
export function isServedModelMismatchNotice(detail: string | undefined): boolean {
  return typeof detail === "string" && detail.startsWith(MISMATCH_PREFIX);
}

/** 두 provider 가 **같은 문장**을 쓰도록 여기서만 만든다. 같은 규칙이 두 문장으로 갈리면 사용자는 두 가지 일이 일어났다고 읽는다. */
export function servedModelMismatch(requested: string | undefined, served: unknown): string | undefined {
  if (typeof served !== "string" || typeof requested !== "string") return undefined;
  const want = requested.trim();
  const got = served.trim();
  if (!want || !got) return undefined;
  const a = want.toLowerCase();
  const b = got.toLowerCase();
  if (a === b || a.startsWith(b) || b.startsWith(a)) return undefined;
  return `${MISMATCH_PREFIX}"${want}" but the server answered as "${got}".`;
}
