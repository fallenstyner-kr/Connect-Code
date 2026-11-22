// Log contract: pure argument parsing emits no logs and has no persistence failure path.
import type { CliOptions } from "./CliSettings.js";
import { OPERATION_MODES } from "../config/schema.js";
import { isPromptClientId } from "../engine/runtime/PromptQueue.js";

export class CliArgumentError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "CliArgumentError";
  }
}

const ENGINES = new Set(["openai-compat", "anthropic"]);
/*
 * 실행 모드 목록은 **손으로 적지 않는다** — 41회차 QA BUG-Q.
 *
 * 실측(1.6.9): 도움말은 `--mode <plan|edit|multi-edit|run>` 이라 적었는데 여기 있던 손수
 * 적은 사본은 `auto` 를 받았다. CLI 하나 안에 목록 사본이 둘이었고 둘이 어긋나, 전권을
 * 여는 값이 **받아지면서 문서에는 없는** 상태가 됐다.
 *
 * 35회차 BUG-001 이 같은 목록의 일곱 번째 사본에서 난 뒤 `OPERATION_MODES` 를 공유
 * **값**으로 만들었다. 데스크톱은 그것을 쓰고 있었고 CLI 만 안 쓰고 있었다.
 */
const MODES = new Set<string>(OPERATION_MODES);
const PERMISSIONS = new Set(["readOnly", "workspaceWrite", "dangerFullAccess"]);
const OUTPUT_LANGUAGES = new Set(["auto", "ko", "en"]);
/*
 * Plan 141 ②-B: `webview` 가 세 번째다.
 *
 * `json` 은 엔진 이벤트를 **날것으로** 내고, `webview` 는 그것을 웹뷰 메시지로 번역해 낸다.
 * 번역을 여기 두는 이유: 그러지 않으면 호스트마다 번역이 한 벌씩 생기고, 두 벌이 갈라진
 * 대가는 이미 `DesktopAgentRuntime.ts` 주석에 기록되어 있다.
 */
const OUTPUT_FORMATS = new Set(["tty", "json", "webview"]);
const FORMATS = new Set(["markdown", "json"]);
const INTERRUPT_MODES = new Set(["queue", "inject", "abort-redirect"]);
const TOOL_OS = new Set(["windows", "mac", "linux"]);
/** 화면의 다섯 단계와 같은 값. `always` 는 구버전이 남긴 값이라 받기만 한다. */
const THINK_LEVELS = new Set(["off", "auto", "xhigh", "medium", "low", "always", "mid"]);
/** 오류 문구가 권하는 값 — 구버전 별칭(`always`/`mid`)은 받기만 하고 권하지 않는다. */
const THINK_LEVELS_SHOWN = ["off", "auto", "low", "medium", "xhigh"] as const;

/**
 * 목록형 플래그의 값 검사.
 *
 * 무엇이 틀렸는지만 말하고 **무엇이 맞는지는 말하지 않았다** (QA v51 BUG-051-05). 숫자형은
 * `[1, 1000]` 처럼 범위를 알려주는데, 목록형은 `--permission-mode 값이 올바르지 않습니다:
 * 아무거나` 로 끝났다 — 오타를 고치려면 `help` 를 다시 읽어야 했다. 아홉 개 플래그가
 * 이 함수 하나를 지나므로 여기서 한 번 고치면 전부 고쳐진다.
 *
 * `shown` 은 **받아는 주지만 권하지는 않는** 값이 있을 때만 쓴다(`--think` 의 구버전
 * 별칭). 받는 값과 권하는 값이 다른 것은 사실이고, 사실이 아닌 목록을 보여 주느니
 * 권할 것만 보여 준다.
 */
function enumValue<T extends string>(name: string, value: string, allowed: Set<string>, shown?: readonly string[]): T {
  if (!allowed.has(value)) {
    const options = (shown ?? [...allowed]).join(", ");
    throw new CliArgumentError(`Invalid value for --${name}: ${value} (expected one of: ${options})`);
  }
  return value as T;
}

function numberValue(name: string, raw: string, min: number, max = Number.POSITIVE_INFINITY): number {
  const value = Number(raw);
  if (!Number.isFinite(value) || value < min || value > max) {
    throw new CliArgumentError(`Invalid value for --${name}: expected a finite number in [${min}, ${max}].`);
  }
  return value;
}

/**
 * `--server` · `--base-url` 의 값 검사 (4차 QA Q4-26).
 *
 * 형식이 틀린 주소는 예전에 모델 서버로 가는 길에서 "응답이 OpenAI 호환 형식이 아니어서" 같은 엉뚱한 힌트로 끝났다 — 서버가 답하지도 않았는데 서버 탓을 했다.
 * 먼저 주소 모양을 보고 http(s) 주소가 아니면 그 사실만 말한다. 연결이 되는지는 여기서 보지 않는다(그것은 실행 · doctor 의 일이다).
 *
 * 주소 값이 http(s) 주소인가 — `label` 은 오류 문구가 가리킬 출처(`--server` · `CONNECT_CODE_BASE_URL` · 설정 파일 프로필)다.
 * `new URL` 만으로는 `http:/x` 같은 값을 거르지 못해(`http://x/` 로 읽는다) 스킴 뒤 `//` 와 호스트가 있는지 따로 본다.
 */
export function assertHttpUrl(label: string, raw: string): string {
  // 빈 값은 "주소를 주지 않음" 으로 읽히던 것을 그대로 둔다 — 하위 에이전트 작업자가 프로필 주소를 항상 `--server` 로 넘긴다(`subagentCliArgs`).
  if (raw.trim() === "") return raw;
  let parsed: URL | undefined;
  try {
    parsed = new URL(raw.trim());
  } catch {
    parsed = undefined;
  }
  if (!parsed || !/^https?:\/\/[^\s/?#]/i.test(raw.trim()) || !parsed.hostname) {
    throw new CliArgumentError(`Invalid URL for ${label}: ${raw} (expected an http:// or https:// address such as http://127.0.0.1:8000/v1 — add the http:// prefix if it is missing)`);
  }
  return raw;
}

function urlValue(name: string, raw: string): string {
  return assertHttpUrl(`--${name}`, raw);
}

/**
 * `--session` 경로에 Windows 가 파일 이름에 허용하지 않는 문자가 있는지 본다 (4차 QA Q4-25).
 *
 * 검사하지 않으면 저장 단계에서 `EINVAL: rename …` 원문이 나온다. 드라이브 문자(`C:`)와 `\?\` · UNC 머리는 정상이라 뺀 나머지만 본다.
 * 다른 OS 에서는 `:` 등이 유효한 파일 이름 문자라 검사하지 않는다.
 */
function sessionPathValue(raw: string): string {
  if (process.platform !== "win32") return raw;
  const rest = raw.replace(/^\\\\[?.]\\/, "").replace(/^\\\\[^\\/]+[\\/][^\\/]+/, "").replace(/^[A-Za-z]:/, "");
  const bad = /[<>:"|?*\u0000-\u001f]/.exec(rest);
  if (bad) {
    const shown = bad[0] <= "\u001f" ? "control character" : bad[0];
    throw new CliArgumentError(`--session path contains a character Windows does not allow in file names (${shown}): ${raw}`);
  }
  return raw;
}

/** Strict, side-effect-free CLI option parser. Unknown options and malformed values fail loudly. */
export function parseCliArgs(argv: string[]): { command?: string; positional: string[]; options: CliOptions } {
  const [command, ...rest] = argv;
  const positional: string[] = [];
  const options: CliOptions = {};
  let optionsEnabled = true;
  const value = (index: number, key: string): string => {
    const next = rest[index + 1];
    if (next === undefined || next.startsWith("--")) throw new CliArgumentError(`Missing value for --${key}.`);
    return next;
  };
  for (let index = 0; index < rest.length; index += 1) {
    const arg = rest[index];
    if (!optionsEnabled || !arg.startsWith("--")) {
      positional.push(arg);
      continue;
    }
    if (arg === "--") {
      optionsEnabled = false;
      continue;
    }
    const key = arg.slice(2);
    const consume = () => value(index++, key);
    switch (key) {
      case "profile": options.profile = consume(); break;
      case "engine": options.engine = enumValue("engine", consume(), ENGINES) as CliOptions["engine"]; break;
      case "base-url": options.baseUrl = urlValue("base-url", consume()); break;
      case "server": options.server = urlValue("server", consume()); break;
      case "model": options.model = consume(); break;
      case "cwd": options.cwd = consume(); break;
      case "mode": options.mode = enumValue("mode", consume(), MODES) as CliOptions["mode"]; break;
      case "permission-mode": options.permissionMode = enumValue("permission-mode", consume(), PERMISSIONS) as CliOptions["permissionMode"]; break;
      case "output-language": options.outputLanguage = enumValue("output-language", consume(), OUTPUT_LANGUAGES) as CliOptions["outputLanguage"]; break;
      case "output-format": options.outputFormat = enumValue("output-format", consume(), OUTPUT_FORMATS) as CliOptions["outputFormat"]; break;
      case "timeout": options.timeout = numberValue("timeout", consume(), 0.001); break;
      case "context-tokens": options.contextTokens = numberValue("context-tokens", consume(), 1); break;
      case "max-iterations": options.maxIterations = numberValue("max-iterations", consume(), 1, 999); break;
      case "phase-max-iterations": options.phaseMaxIterations = numberValue("phase-max-iterations", consume(), 1, 999); break;
      case "auto-continue-until-complete": {
        const raw = consume();
        if (raw !== "true" && raw !== "false") throw new CliArgumentError(`Invalid value for --auto-continue-until-complete: ${raw}`);
        options.autoContinueUntilComplete = raw === "true";
        break;
      }
      case "max-auto-continues": options.maxAutoContinues = numberValue("max-auto-continues", consume(), 0, 1000); break;
      case "think": options.think = enumValue("think", consume(), THINK_LEVELS, THINK_LEVELS_SHOWN) as CliOptions["think"]; break;
      case "temperature": options.temperature = numberValue("temperature", consume(), 0, 2); break;
      case "top-p": options.topP = numberValue("top-p", consume(), 0, 1); break;
      case "top-k": options.topK = numberValue("top-k", consume(), 0, 100000); break;
      case "session": options.session = sessionPathValue(consume()); break;
      // Plan 163: 첨부 조립 입력. base64 가 커서 인자가 아니라 파일로 받는다.
      case "attach-input": options.attachInput = consume(); break;
      // 2026-11-04 QA BUG-010: 호스트 전용(도움말에 없다). 명령줄은 약 32K자가 끝이라 VS2022 가 프롬프트를 파일로 넘긴다.
      case "prompt-file": options.promptFile = consume(); break;
      case "format": options.format = enumValue("format", consume(), FORMATS) as CliOptions["format"]; break;
      case "answer": options.answer = consume(); break;
      case "memory-log": options.memoryLog = consume(); break;
      case "memory-log-disabled": options.memoryLogDisabled = true; break;
      // Plan 168 §11 · Plan 166 D-15: 병렬 작업자 run 은 컨텍스트 저장소를 끈다(워크트리마다 DB 가 생기지 않게).
      case "context-store-disabled": options.contextStoreDisabled = true; break;
      // Plan 171 §6.3: 재개 스냅샷의 송신 기록 단위(`vs2022:<해시>` 등). 형식이 어긋나면 무시하고 기본값(`cli:<store_id>`)을 쓴다(외부 입력 —
      // 계획의 규칙. 실행을 막지 않는다). 검증은 저널 쪽 `validClientInstanceId` 가 한 번 더 한다.
      case "client-instance": {
        const raw = consume();
        if (/^[a-z0-9]+:[A-Za-z0-9_-]{1,64}$/.test(raw)) options.clientInstance = raw;
        break;
      }
      case "memory-rollup-after": options.memoryRollupAfter = numberValue("memory-rollup-after", consume(), 0); break;
      case "interrupt-mode": options.interruptMode = enumValue("interrupt-mode", consume(), INTERRUPT_MODES) as CliOptions["interruptMode"]; break;
      case "queue-control-file": options.queueControlFile = consume(); break;
      // Plan 139: 설정 파일. 이것이 있으면 CLI 가 VSIX·데스크톱과 같은 적재 경로를 탄다.
      case "config": options.config = consume(); break;
      // Plan 141 ②-A: `ui-html` 이 쓰는 자산 기준 주소. 호스트마다 자산을 서빙하는 방식이
      // 달라서(WebView2 는 가상 호스트, VS Code 는 asWebviewUri) 주소를 호스트가 정한다.
      case "asset-base": options.assetBase = consume(); break;
      // Plan 141 ②-A: `auto` 언어를 푸는 호스트 값. VS Code 는 vscode.env.language 를
      // 읽지만 CLI 는 그것을 볼 수 없으므로 호스트가 넘긴다 (VS2022 는 UI 문화권).
      case "host-language": options.hostLanguage = consume(); break;
      /*
       * R183-07 검토 후속: 호스트 화면이 첫 지시에 붙인 id(쉼표로 여럿). 웹뷰 렌더러가 `streamStart.promptIds` 로 돌려준다.
       * 표시를 위한 값이라 실행을 막지 않는다(2차 검토 N4) — 값이 없거나 `--` 로 시작하면(다음 플래그) 먹지 않고, 그 밖의 값은 먹은 뒤 모양이 틀린 id 는 버린다.
       * `-` · `-abc` 를 먹지 않으면 그 토큰이 프롬프트 글로 샜다(3차 검토 L3).
       */
      case "prompt-id": {
        const next = rest[index + 1];
        if (next === undefined || next.startsWith("--")) break;
        index += 1;
        const ids = next.split(",").filter(isPromptClientId);
        if (ids.length) options.promptIds = ids;
        break;
      }
      // Plan 137 D-3: 옵트인이다. 켜지 않으면 승인·질문 경로가 한 글자도 바뀌지 않는다.
      case "interactive-control": options.interactiveControl = true; break;
      // Plan 137 D-4: 안전장치이지 정책이 아니다. 하한 1000ms — 0(무한 대기)은 호스트가
      // 죽으면 엔진이 영원히 사는 길이라 허용하지 않는다. 상한은 Node 타이머의 최대값이다 — 넘으면 1 ms 로 바뀌어 카드가 곧바로 풀리고 연속 시간 초과도 세지 못한다 (묶음 D 재검토 L-1).
      case "interactive-control-timeout": options.interactiveControlTimeoutMs = numberValue("interactive-control-timeout", consume(), 1000, 2147483647); break;
      case "tool-os": options.toolOs = enumValue("tool-os", consume(), TOOL_OS) as CliOptions["toolOs"]; break;
      case "yes": options.yes = true; break;
      // 4차 QA: 서브커맨드 도움말 · doctor 의 엄격 종료 코드. 둘 다 옵트인이다.
      case "help": options.help = true; break;
      case "strict": options.strict = true; break;
      // QA v47 BUG-003: 목록에 없는 모델을 알고 쓰는 사람의 탈출구.
      case "allow-unlisted-model": options.allowUnlistedModel = true; break;
      case "auto-answer-default": options.autoAnswerDefault = true; break;
      default: throw new CliArgumentError(`Unknown option: --${key}`);
    }
  }
  return { command, positional, options };
}
