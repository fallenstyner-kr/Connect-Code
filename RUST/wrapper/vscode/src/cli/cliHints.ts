// Log contract: pure text mapping; emits no logs and has no persistence failure path.
/**
 * 터미널(`ttyRenderer`)의 `[why]` · `[hint]` 문구를 CLI 에 맞게 바꾼다 — 4차 QA ("설정 › Provider" 가 CLI 에 없는 화면을 가리킴).
 *
 * `describeRunStop` 의 문장은 GUI 호스트(VS Code · 데스크톱 · VS2022)와 공유한다. 그쪽에서는 "설정 › Provider" 가 맞는 안내라 원문은 그대로 두고, CLI 가
 * 받은 결과만 바꾼다 — CLI 에서 같은 일을 하는 길은 `--server` · `--model` · `--config` 와 환경변수(`CONNECT_CODE_BASE_URL` · `CONNECT_CODE_MODEL` ·
 * `CONNECT_CODE_API_KEY`)다. 설정 화면을 말하지 않는 문장은 한 글자도 바뀌지 않는다.
 */
import { describeRunStop, type RunStopDescription } from "../engine/runtime/RunStopDescription.js";
import type { ResolvedLanguage } from "../i18n/index.js";

const KO_PROVIDER = "CLI 인자(--server · --model · --config)나 환경변수(CONNECT_CODE_BASE_URL · CONNECT_CODE_MODEL · CONNECT_CODE_API_KEY)";
const EN_PROVIDER = "the CLI options (--server, --model, --config) or environment variables (CONNECT_CODE_BASE_URL, CONNECT_CODE_MODEL, CONNECT_CODE_API_KEY)";

export function adaptSettingsGuidanceForCli(text: string): string {
  return text
    // 설정 › Provider에서 … / 설정 › Provider 의 … — 조사는 살린다.
    .replace(/설정 › Provider(에서| 의|의)?/g, (_match, particle: string | undefined) => `${KO_PROVIDER}${particle === "에서" ? "에서" : particle ? "의" : ""}`)
    .replace(/설정 › 에이전트의 /g, "--max-iterations 인자나 --config 파일의 ")
    .replace(/설정 › 모델·생성의 /g, "--config 파일의 ")
    .replace(/in Settings › Providers/g, `in ${EN_PROVIDER}`)
    .replace(/in Settings › Agent/g, "with --max-iterations or in the --config file")
    .replace(/in Settings › Model & generation/g, "in the --config file");
}

export function describeRunStopForCli(
  stopReason: string | undefined,
  context: { maxIterations?: number; cause?: string; toolRefusal?: boolean } = {},
  language: ResolvedLanguage = "ko",
): RunStopDescription | undefined {
  const described = describeRunStop(stopReason, context, language);
  if (!described) return described;
  const message = adaptSettingsGuidanceForCli(described.message);
  const hint = described.hint === undefined ? undefined : adaptSettingsGuidanceForCli(described.hint);
  if (message === described.message && hint === described.hint) return described;
  return { ...described, message, ...(hint === undefined ? {} : { hint }) };
}
