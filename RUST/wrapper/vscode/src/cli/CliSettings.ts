// Log contract: CLI settings assembly emits no logs; no persistence or logging failure path.
import { existsSync, readFileSync } from "node:fs";
import * as path from "node:path";
import { clampNumber, createDefaultSettings, normalizeProfile, defaultToolOutputSettings, normalizeToolOutputProfile, DEFAULT_RUNTIME_ITERATION_DELAY_MS, MAX_RUNTIME_ITERATION_DELAY_MS, normalizeActiveProfileId, normalizeEngine, normalizeInlineThinkSplitMode, normalizeParallelAgentsLiveness, normalizeShellOs, PROTECT_LAST_MESSAGES_DEFAULT, PROTECT_LAST_MESSAGES_MAX, PROTECT_LAST_MESSAGES_MIN, type EngineId, type McpServerConfig, type PermissionMode, type ConnectSettings, type ServerProfile, type ShellOs, type ThinkModeStrategy } from "../config/schema.js";
import { DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF, DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF } from "../auth/OAuthStatus.js";
import { DEFAULT_TELEGRAM_TOKEN_REF } from "../integrations/TelegramBotStatus.js";
import { DEFAULT_COMFYUI_ENDPOINT } from "../engine/mcp/ComfyUiEndpoint.js";
import { migrateLegacyMcpDefaults } from "../engine/mcp/McpLegacyMigration.js";
import { Settings } from "../config/Settings.js";
import { FileSettingsSource } from "../config/FileSettingsSource.js";
import { assertHttpUrl, CliArgumentError } from "./CliArgs.js";
import { ponytailMode } from "../skills/PonytailAddon.js";
import { withBundledSkillsPath } from "../skills/BundledSkills.js";

export interface CliOptions {
  profile?: string;
  engine?: EngineId;
  baseUrl?: string;
  server?: string;
  model?: string;
  cwd?: string;
  mode?: ConnectSettings["mode"];
  permissionMode?: PermissionMode;
  outputLanguage?: ConnectSettings["outputLanguage"];
  outputFormat?: "tty" | "json" | "webview";
  timeout?: number;
  /** Plan 120: declared model context window in tokens (also CONNECT_CODE_CONTEXT_TOKENS). Sizes the
   * CLI one-off profile's contextTokens and the global contextWindow.maxTokens ceiling so proactive
   * compaction knows the real window instead of assuming the 200k default. */
  contextTokens?: number;
  maxIterations?: number;
  /** Plan 95: per-phase iteration cap for /plan-execute and /autopilot phases (plan.phaseMaxIterations).
   * Distinct from maxIterations (the global per-run cap) — see createRuntimeEnvironment.ts. */
  phaseMaxIterations?: number;
  autoContinueUntilComplete?: boolean;
  maxAutoContinues?: number;
  /**
   * 사고 단계 (105회차 · 화면의 다섯 단계와 같은 값).
   *
   * 이 호스트에는 종전까지 Think 제어가 **아예 없었다** — `hooks` 를 넘기지 않아
   * `createDefaultSettings()` 의 `enabled: true` · `strategy: "auto"`(= 최고 단계)에 못
   * 박혀 있었고, 끄거나 낮출 방법이 없었다. 예산 기본값이 262144 로 오른 뒤로는
   * Anthropic 프로필 CLI 사용자에게 그것이 그대로 나간다.
   */
  think?: ThinkModeStrategy | "off";
  temperature?: number;
  topP?: number;
  topK?: number;
  yes?: boolean;
  /**
   * 답한 모델이 요청한 모델과 달라도 **실패로 끝내지 않는다** — QA v47 BUG-003 의 탈출구.
   *
   * 기본은 실패다. 그러지 않으면 사용자는 고른 적 없는 모델의 답을 고른 이름으로 계속
   * 받는다. 다만 별칭을 받아 주면서 응답에는 정식 이름을 싣는 서버가 있으므로, 알고 쓰는
   * 사람이 빠져나갈 문을 남긴다. 출력은 어느 쪽이든 그대로다 — 바뀌는 것은 종료 코드뿐.
   */
  allowUnlistedModel?: boolean;
  answer?: string;
  /** Auto-answer ask_user_question with the question's default/first choice (autonomous workers). */
  autoAnswerDefault?: boolean;
  session?: string;
  /** Plan 163: `ui-attach` 가 읽을 `{prompt, files}` JSON 파일 경로. */
  attachInput?: string;
  format?: "markdown" | "json";
  memoryLog?: string;
  memoryLogDisabled?: boolean;
  /**
   * Plan 168 §11 · Plan 166 D-15: 이 실행은 컨텍스트 저장소를 쓰지 않는다 — 병렬 작업자(`subagentCliArgs`)가 넘긴다. 작업자는
   * `--cwd <worktree>` 로 뜨므로 작업공간 기준 저장소면 워크트리마다 DB 가 생기고 정리 때 사라진다. 설정보다 우선한다.
   */
  contextStoreDisabled?: boolean;
  /** Plan 171 §6.3: `--client-instance <kind>:<id>` — 재개 스냅샷 송신 기록의 클라이언트 식별자. 없으면 `cli:<store_id>`. */
  clientInstance?: string;
  memoryRollupAfter?: number;
  interruptMode?: "queue" | "inject" | "abort-redirect";
  /** 2026-11-04 QA BUG-010: `run` 의 프롬프트를 이 파일에서 읽는다(`PromptFile.ts` — 호스트가 쓰고, 4차 QA 부터 `run --help` 에도 적는다). */
  promptFile?: string;
  /** 4차 QA: `<명령> --help` — 그 명령의 사용법을 낸다(`CliHelp.ts`). */
  help?: boolean;
  /** 4차 QA: `doctor --strict` — 진단이 "ok" 가 아니면 종료 코드 1. 켜지 않으면 보고서만 내고 0 이다(기존 스크립트 호환). */
  strict?: boolean;
  queueControlFile?: string;
  /**
   * Plan 139: 설정 파일 경로. 주면 그 파일이 **기준선**이 되고 플래그·환경변수가 그 위를
   * 덮는다. 주지 않으면 기준선이 `createDefaultSettings()` 라 동작이 예전과 같다.
   */
  config?: string;
  /**
   * Plan 137: 조종 채널로 승인·질문의 답을 받는다. 옵트인인 이유는 기본값으로 켜면 CI 에서
   * 도는 모든 JSON 실행이 승인을 기다리며 멈추기 때문이다 — 오늘 즉시 거부로 끝나던 것이
   * 타임아웃만큼 느려지는 조용한 성능 퇴행이다.
   */
  interactiveControl?: boolean;
  /** Plan 137 D-4: 답을 기다리는 상한(ms). 기본 300000(5분). */
  interactiveControlTimeoutMs?: number;
  /** Tool execution environment (windows|mac|linux). Default windows (→ PowerShell). */
  toolOs?: ShellOs;
  /** Plan 141 ②-A: `ui-html` 의 자산 기준 주소. 실행 설정이 아니라 그 하위 명령의 인자다. */
  assetBase?: string;
  /** Plan 141 ②-A: 호스트의 표시 언어. `language: auto` 를 푸는 데만 쓴다. */
  hostLanguage?: string;
  /**
   * 호스트 화면이 첫 지시에 붙인 id (R183-07 검토 후속, `--prompt-id a[,b…]`). 엔진이 끝나 못 읽은 지시 여럿을 합쳐 다시 띄우면 여럿이다.
   * 웹뷰 출력이면 웹뷰 렌더러가 차례마다 `streamStart.promptIds` 를 싣는다 — 첫 차례는 이 id 들(없으면 빈 배열), 대기열에서 꺼낸 차례는
   * 조종 파일 `prompts[].id`, 체계가 시작한 차례는 빈 배열. 모양이 틀린 값은 버린다(실행을 막지 않는다).
   */
  promptIds?: string[];
}

/**
 * 설정 파일을 읽어 **기준선**을 만든다 — Plan 139.
 *
 * CLI 는 이 저장소의 설정 규율 밖에 있었다. 매니페스트가 275키를 선언하는데 CLI 는
 * 환경변수와 플래그 33개만 읽었고, 그래서 CLI 를 통해 엔진에 닿는 호스트(VS2022)는
 * `tools.*` 같은 설정을 넘길 방법 자체가 없었다(Plan 136 §7 위험 3).
 *
 * **파일이 말한 절만 파일이 이긴다.** `Settings.loadInstallation()` 는 언제나 완전한 설정을 돌려주므로
 * 통째로 쓰면 파일이 말하지 않은 값까지 스키마 기본값이 CLI 의 기존 기본값을 덮는다 —
 * 설정 파일을 쓰는 것만으로 권한 모드가 바뀌는 식이다. 그래서 절 단위로 가려 받는다.
 */
function resolveBaseline(options: CliOptions): { base: ConnectSettings; fileHas: (key: string) => boolean; connectionProblem?: string; reportIgnored: () => void } {
  // CLI 의 전통적 기본값. 설정 파일이 없으면 이것이 그대로 쓰여 동작이 예전과 같다.
  const cliDefaults = Settings.loadInstallation({ get: () => undefined });
  if (!options.config) return { base: cliDefaults, fileHas: () => false, reportIgnored: () => undefined };

  const source = FileSettingsSource.fromFile(options.config);
  // 이미 읽은 것을 여기서 알린다 — Plan 146. 부르는 쪽에서 다시 알리려면 파일을 한 번 더
  // 열어야 하고, 이 파일은 이미 두 자리에서 읽힌다. 진단 하나 때문에 세 번째를 더하지 않는다.
  reportUnknownConfigKeys(source);
  const loaded = Settings.loadInstallation(source);
  // 적재가 무엇을 읽었는지는 적재 뒤에야 안다 — QA1029 CLI-BUG-004. 알리는 것은 부르는 쪽이 정한다 — 멈출 때는 오류 문장이 같은 사실을
  // 말하므로 경고를 두 번 내지 않는다(T4 2차 검토 LOW).
  const configPath = options.config;
  const reportIgnored = (): void => {
    reportIgnoredConfigKeys(source, configPath);
    /*
     * 옛 연결 키(model · endpoint)는 적재가 묻기는 하지만 engine 이 함께 있을 때만 옛 설정 이전에 쓴다 — 그 밖에는 효과가 없다(최종 검토).
     * "읽혔다" 로 셈해 무시 경고에서 빠지므로 여기서 따로 알린다.
     */
    const legacy = ["model", "endpoint"].filter((key) => source.has(key));
    if (legacy.length > 0 && !source.has("engine")) {
      process.stderr.write(`설정 파일의 옛 연결 키 ${legacy.join(", ")} 는 engine 과 함께 있을 때만 읽습니다 — 이 파일에서는 효과가 없습니다. profiles · activeProfileId 를 쓰세요.\n`);
    }
  };
  const connectionProblem = configConnectionProblem(source.ignoredTopLevelKeys(), options.config)
    ?? fileConnectionProblem(source, loaded, options.config);
  const merged = { ...cliDefaults } as Record<string, unknown>;
  for (const section of Object.keys(loaded) as Array<keyof ConnectSettings>) {
    if (source.has(section)) merged[section] = loaded[section];
  }
  if (source.has("activeProfileId") || source.has("engine")) {
    merged.profiles = loaded.profiles;
    merged.activeProfileId = loaded.activeProfileId;
  }
  /*
   * `fileHas` — 파일이 **이 필드**를 말했는가 (2026-10-22 QA 후속, C-BUG-003). 플래그가 관장하는 절 안에서는 필드마다
   * "플래그 > 파일 > 환경변수 > 기본값" 을 가려야 하는데, 절이 통째로 들어온 `base` 만으로는 파일 값과 스키마 기본값을
   * 구별할 수 없다. 그래서 환경변수 · CLI 고유 기본값이 끼는 필드는 이것으로 파일의 선언 여부를 본다.
   */
  return { base: merged as unknown as ConnectSettings, fileHas: (key) => source.has(key), reportIgnored, ...(connectionProblem ? { connectionProblem } : {}) };
}

/**
 * `--config` 가 연결을 정하지 못했는가 — 1.7.4 재검증 CLI-R-001 (S3, 보안 성격, 2/2).
 *
 * 하나도 적용되지 않은 파일이거나, 연결 설정으로 보이는 키(프로필 · 주소 · 엔진 · 모델 · `ignoredTopLevelKeys().connection`)가 버려졌으면
 * CLI 는 설치 기본 프로필(127.0.0.1:8000)로 API 키를 보낸다. 재검증 중 가짜 키가 실제 서버에 닿았다. 사용자는 파일로 다른 서버를
 * 고른 셈이므로 경고 뒤 계속하는 것은 틀린 쪽이다 — 실행하지 않는다(`buildCliSettings`, 인자 오류 2).
 */
/**
 * stderr · 오류 문장에 싣는 키 이름 — 비밀처럼 보이면 가린다(T4 2차 검토 LOW). 사용자가 키 값을 이름 자리에 붙여 넣은 파일이 흔하다
 * (`{"sk-…": 1}`). 알려진 비밀 접두사, 또는 길고(24자 이상) 점 없는 영숫자 · 기호 덩어리에 숫자와 글자가 섞인 이름, 또는 64자를 넘는 이름이다.
 */
function displayKeyName(name: string): string {
  const secretLike = /^(sk-|pk-|rk-|ghp_|gho_|github_pat_|xox[abp]-|AKIA|AIza|eyJ)/.test(name)
    || (name.length >= 24 && !name.includes(".") && /^[A-Za-z0-9_+/=-]+$/.test(name) && /[0-9]/.test(name) && /[A-Za-z]/.test(name))
    || name.length > 64;
  return secretLike ? `<가린 키 이름 ${name.length}자>` : name;
}

/**
 * 파일이 연결을 정하려 했는데 최종 활성 프로필이 그 뜻대로 되지 않았는가 — 최종 검토 MEDIUM(실행 확인).
 *
 * 엔진의 `normalizeProfiles` · `normalizeActiveProfileId` 는 틀린 것을 **조용히** 버리고 설치 기본 프로필(127.0.0.1:8000)로 물러난다 —
 * profiles 가 배열이 아님 · 빈 배열 · 필드가 빠진 프로필(id · label · baseUrl · model 이 모두 있어야 한다) · 없는 activeProfileId. 그러면
 * 키가 기본 서버로 간다. 규칙 하나: 파일이 activeProfileId 를 정했는데 최종 값이 다르거나, 파일이 profiles 를 말했는데 최종 활성 프로필이
 * 파일 프로필이 아니면 멈춘다. 이유는 프로필마다 적는다(예: "p: label 없음"). 값 · 주소는 싣지 않고 이름(id)만 싣는다.
 */
function fileConnectionProblem(
  source: { has(section: string): boolean; get<T>(key: string): T | undefined },
  loaded: { activeProfileId: string },
  path: string,
): string | undefined {
  const fileActive = source.get<unknown>("activeProfileId");
  const activeSet = typeof fileActive === "string" && fileActive.trim() !== "";
  const mentionsProfiles = source.has("profiles");
  if (!activeSet && !mentionsProfiles) return undefined;
  const reasons: string[] = [];
  const fileIds = new Set<string>();
  if (mentionsProfiles) {
    const fileProfiles = source.get<unknown>("profiles");
    if (!Array.isArray(fileProfiles)) reasons.push("profiles 가 배열이 아닙니다");
    else if (fileProfiles.length === 0) reasons.push("profiles 가 비어 있습니다");
    else {
      fileProfiles.forEach((item, index) => {
        const profile = normalizeProfile(item);
        if (profile) fileIds.add(profile.id);
        else reasons.push(profileDefect(item, index));
      });
    }
  }
  const activeMismatch = activeSet && loaded.activeProfileId !== (fileActive as string).trim();
  if (activeMismatch) reasons.push(`activeProfileId '${displayKeyName((fileActive as string).trim())}' 인 프로필이 없습니다`);
  if (!activeMismatch && !(mentionsProfiles && !fileIds.has(loaded.activeProfileId))) return undefined;
  return `설정 파일 ${path} 의 연결 설정을 적용하지 못했습니다 — ${reasons.join("; ") || "활성 프로필이 파일의 프로필이 아닙니다"}. `
    + `설치 기본 서버로 API 키를 보내지 않으려고 실행하지 않습니다. 프로필을 고치거나 --base-url · --profile 로 서버를 정하세요.`;
}

/** 프로필 하나가 왜 버려졌는가 — 빠진 필드 이름만. */
function profileDefect(item: unknown, index: number): string {
  if (!item || typeof item !== "object" || Array.isArray(item)) return `#${index + 1}: 객체가 아닙니다`;
  const record = item as Record<string, unknown>;
  const filled = (value: unknown) => typeof value === "string" && value.trim() !== "";
  const name = filled(record.id) ? displayKeyName(String(record.id).trim()) : `#${index + 1}`;
  const missing = (["id", "label", "baseUrl"] as const).filter((key) => !filled(record[key])).map((key) => `${key} 없음`);
  if (typeof record.model !== "string") missing.push("model 없음");
  return `${name}: ${missing.length > 0 ? missing.join(", ") : "형식이 맞지 않습니다"}`;
}

function configConnectionProblem(result: { nothingApplied: boolean; connection: string[]; ignored: string[] }, path: string): string | undefined {
  if (result.nothingApplied) {
    return `설정 파일 ${path} 에서 적용한 Connect Code 설정이 없습니다 — 설치 기본 서버로 API 키를 보내지 않으려고 실행하지 않습니다. `
      + `${result.ignored.length > 0 ? `읽지 않은 최상위 키: ${result.ignored.map(displayKeyName).join(", ")}` : "파일이 비었거나 설정 객체가 아닙니다"}. 형식(VS Code settings.json · 점 표기 · {"connectCode":{…}})을 확인하거나 --base-url · --profile 로 서버를 정하세요.`;
  }
  if (result.connection.length > 0) {
    return `설정 파일 ${path} 의 연결 설정으로 보이는 키를 읽지 못했습니다: ${result.connection.map(displayKeyName).join(", ")} — 설치 기본 서버로 API 키를 보내지 않으려고 실행하지 않습니다. `
      + `형식을 확인하거나 --base-url · --profile 로 서버를 정하세요.`;
  }
  return undefined;
}

/**
 * CLI 플래그가 건드릴 수 있는 절.
 *
 * 이 목록 **밖**의 절은 파일이 통째로 이긴다. 안쪽 절은 플래그가 없을 때만 파일이 이기고,
 * 그 처리는 조립부의 `?? base.X` 가 필드 단위로 한다.
 *
 * 경계를 이렇게 나눈 이유: 조립부에는 환경변수가 없을 때 하드코딩 값을 쓰는 자리가 스무
 * 곳 남짓 있다(`enabled: env.X === "true"` 처럼). 그것들을 하나씩 고치면 빠뜨리기 쉽고,
 * 빠뜨린 자리는 **파일에 적었는데 안 먹는다** 가 된다 — 조용히 틀리는 종류다. 그래서
 * 플래그가 없는 절은 마지막에 통째로 되돌린다.
 */
const FLAG_OWNED_SECTIONS = new Set<keyof ConnectSettings>([
  "profiles", "activeProfileId", "mode", "outputLanguage", "permissions",
  "requestTimeoutMs", "runtime", "hooks", "generation", "contextWindow", "plan", "memory",
]);

/**
 * 절 전체를 되돌리는 것이 밟고 지나가는 **필드 단위 플래그** — Plan 140 D-4.
 *
 * `FLAG_OWNED_SECTIONS` 는 "절 하나를 플래그가 관장하는가" 로 나뉘는데, `--tool-os` 하나만
 * 그 경계를 가로지른다. `tools` 는 플래그가 거의 손대지 않는 절이라 목록 밖이고, 그래서
 * 파일이 `tools` 를 한 글자라도 말하면 절이 통째로 복구되면서 **명시한 `--tool-os` 가
 * 조용히 사라졌다.** 선언한 우선순위(플래그 &gt; 파일)가 뒤집히는 자리다.
 *
 * ①(VS2022 Options → `--config`)이 이것을 실제 결함으로 만든다: 그 화면이 쓰는 파일은
 * 언제나 `tools` 를 말하므로, 배선하는 순간 `--tool-os` 가 어느 실행에서도 듣지 않게 된다.
 *
 * 목록으로 두는 이유: 같은 종류의 플래그가 또 생기면 여기 한 줄이 늘 뿐이다. 절 목록과 달리
 * **필드 경로**를 적으므로 같은 절의 다른 값은 그대로 파일이 이긴다.
 */
function reapplyFieldFlags(settings: ConnectSettings, options: CliOptions): void {
  if (options.toolOs !== undefined) settings.tools.shell.os = normalizeShellOs(options.toolOs);
  // `sessions` 도 플래그 밖 절이라 파일이 `sessions.autoCompact` 만 말해도 `--session` 이 사라졌다 — 같은 부류 (2026-10-22 QA 후속, C-BUG-003 swept).
  if (options.session !== undefined) settings.sessions.path = options.session;
}

/** 파일이 말한 절 중 플래그가 건드리지 않는 것을 되돌린다 — Plan 139. */
function applyFileOnlySections(settings: ConnectSettings, options: CliOptions): ConnectSettings {
  if (!options.config) return settings;
  const source = FileSettingsSource.fromFile(options.config);
  const loaded = Settings.loadInstallation(source) as unknown as Record<string, unknown>;
  const target = settings as unknown as Record<string, unknown>;
  for (const section of Object.keys(loaded)) {
    if (FLAG_OWNED_SECTIONS.has(section as keyof ConnectSettings)) continue;
    if (source.has(section)) target[section] = loaded[section];
  }
  // 절을 되돌린 **뒤**에 다시 얹는다. 순서가 뒤집히면 이 수정이 아무 일도 하지 않는다.
  reapplyFieldFlags(settings, options);
  return settings;
}

/** `--timeout` 은 재시도까지 포함한 모델 요청 하나의 시간이다 (2026-11-04 QA BUG-035). 플래그가 없으면 재시도는 종전 그대로다. */
function withTimeoutRetryBudget(settings: ConnectSettings, options: CliOptions): ConnectSettings {
  return options.timeout ? { ...settings, retry: { ...settings.retry, budgetMs: options.timeout * 1000 } } : settings;
}

/**
 * 사용자가 **이름을 말한** 프로필을 찾는다 — Plan 146 (QA 보고서 v45 BUG-002).
 *
 * 없으면 던진다. 예전에는 `?? envProfile` 로 넘긴 뒤 `normalizeActiveProfileId` 가 조용히
 * 첫 프로필로 떨어뜨렸다 — 그래서 오타 난 이름으로 실행해도 **활성 프로필로 그냥 돌았다.**
 * 로컬 프로필과 원격 API 프로필을 함께 쓰는 사용자가 이름을 틀리면 프롬프트가 의도하지
 * 않은 쪽으로 간다.
 *
 * `normalizeActiveProfileId` 자체는 건드리지 않는다. 그것은 **범용 폴백**이고, 저장된
 * `activeProfileId` 가 삭제된 프로필을 가리킬 때 앱이 죽으면 안 된다. 폴백이 옳은 자리와
 * 오타인 자리는 다르다 — 사용자가 방금 이름을 말했다면 그것은 폴백할 일이 아니다.
 */
/** 엔진별 기본 주소. 물려받을 프로필이 없거나 엔진이 바뀐 경우에만 쓰인다. */
function defaultBaseUrlFor(engine: EngineId): string {
  return engine === "anthropic" ? "https://api.anthropic.com" : "http://127.0.0.1:8000/v1";
}

/**
 * `--engine`/`--base-url`/`--model` 을 **활성 프로필 위에 덮는다** — Plan 160 (QA v50 BUG-015/016).
 *
 * ## 무엇이 잘못됐나
 *
 * 예전에는 셋 중 **하나만** 줘도 프로필 목록 전체가 합성된 하나로 **교체**됐고, 주지 않은
 * 필드는 사용자 프로필이 아니라 하드코딩 기본값으로 떨어졌다. 그래서 이런 일이 벌어졌다
 * (실측, 재현 5/5):
 *
 * ```text
 * 설정:  baseUrl = http://127.0.0.1:59999/v1 , model = qwen_3.8
 * 실행:  --config <그 설정> --model qwen_3.8      ← 설정과 **똑같은 값**
 * 결과:  59999 는 요청을 하나도 받지 못했다. 실행은 성공했다 — 127.0.0.1:8000 으로 갔다.
 * ```
 *
 * 값을 바꾼 것이 아니라 **플래그를 붙인 것만으로** 대상 서버가 바뀌었고, 경고는 없었다.
 * 사용자는 자기 설정이 가리키는 서버와 이야기했다고 믿는다. 프롬프트 내용이 의도하지 않은
 * 곳으로 나가므로 조용한 오답 중에서도 무거운 쪽이다.
 *
 * VS2022·VS Code 도 같은 길을 쓴다 — `--config` 와 함께 화면에서 고른 `--model` 을 넘기므로,
 * **모델만 적고 Base URL 을 비워 둔** 사용자가 정확히 이 경우였다.
 *
 * 같은 뿌리의 다른 얼굴이 진단 오류다. `--base-url` 만 주면 모델이 지워져
 * "이 프로필에 모델이 지정되지 않았습니다" 가 나왔는데, 프로필에는 모델이 **있었다.**
 * 힌트는 이미 올바른 것을 고치라고 사용자를 보냈다.
 *
 * ## 비밀은 주소를 따라가지 않는다
 *
 * `apiKeyRef` 는 **주소가 그대로일 때만** 물려받는다. `--base-url` 로 다른 곳을 가리키면서
 * 자격증명까지 들고 가면, 한 플래그로 남의 서버에 키를 보내게 된다. 고치려던 것보다 나쁜
 * 것을 만들지 않는다.
 *
 * ## 엔진을 바꾸면 그 프로필의 주소·모델은 의미가 없다
 *
 * `--engine anthropic` 은 로컬 openai-compat 프로필의 `baseUrl`/`model` 을 물려받으면 안
 * 된다. 그때는 새 엔진의 기본값에서 시작한다.
 */
function overlayOneOffProfile(
  base: ConnectSettings,
  overrides: { engine?: EngineId; baseUrl?: string; model?: string; contextTokens?: number },
): ServerProfile {
  const active = base.profiles.find((profile) => profile.id === base.activeProfileId) ?? base.profiles[0];
  const engine = overrides.engine ?? active?.engine ?? "openai-compat";
  const engineSwitched = Boolean(overrides.engine) && active != null && overrides.engine !== active.engine;
  const inherited = active != null && !engineSwitched ? active : undefined;
  const baseUrl = overrides.baseUrl ?? inherited?.baseUrl ?? defaultBaseUrlFor(engine);
  const model = overrides.model ?? inherited?.model ?? "";
  const keepsSecret = inherited != null && baseUrl === inherited.baseUrl;
  const contextTokens = overrides.contextTokens ?? inherited?.contextTokens;
  return {
    id: "cli-one-off",
    label: "CLI one-off",
    engine,
    baseUrl,
    model,
    ...(keepsSecret && inherited?.apiKeyRef ? { apiKeyRef: inherited.apiKeyRef } : {}),
    ...(inherited?.contextTokensByModel ? { contextTokensByModel: inherited.contextTokensByModel } : {}),
    ...(inherited?.visionInput ? { visionInput: inherited.visionInput } : {}),
    ...(contextTokens ? { contextTokens } : {}),
  };
}

function resolveNamedProfileId(profiles: ServerProfile[], named: string): string {
  const match = profiles.find((profile) => profile.id === named || profile.label === named);
  if (match) return match.id;
  const available = profiles.map((profile) => (profile.label && profile.label !== profile.id ? `${profile.id} (${profile.label})` : profile.id));
  throw new Error(`'${named}' 이라는 프로필이 없습니다. 쓸 수 있는 프로필: ${available.join(", ")}`);
}

/**
 * 모르는 `connectCode.*` 키를 사용자에게 **보인다** — Plan 146.
 *
 * 이름만 모아 두고 아무도 보지 않으면 조용한 무시와 다를 바 없다. 던지지는 않는 이유는
 * `FileSettingsSource.unknownKeys` 머리말에 있다 — 옛 키가 든 파일을 막으면 업데이트가
 * 사용자의 설정을 깬다.
 *
 * stderr 로 낸다. `--output-format json` 의 표준 출력은 한 줄씩 파싱되는 통로라, 거기에
 * 사람 글을 섞으면 그것을 읽는 호스트가 깨진다.
 */
export function reportUnknownConfigKeys(
  source: { readonly unknownKeys: readonly string[] },
  write: (text: string) => void = (text) => process.stderr.write(text),
): void {
  if (source.unknownKeys.length === 0) return;
  write(`설정 파일에서 알 수 없는 키를 건너뜁니다: ${source.unknownKeys.map((key) => `connectCode.${key}`).join(", ")}\n`);
}

/**
 * 파일에 적었지만 **아무도 읽지 않은** 최상위 키를 알린다 — QA1029 CLI-BUG-004.
 *
 * 중첩 `{"connectCode":{…}}` 가 경고 없이 버려져 기본 프로필(127.0.0.1:8000)로 API 키가 간 결함의 같은 부류다. 그 모양은
 * 이제 읽지만, 다른 모양으로 감싼 파일(`{"connect":{…}}`, `{"profile":…}`)도 똑같이 조용히 기본값으로 돈다. 던지지는 않는다 —
 * VS Code `settings.json` 을 그대로 붙여넣는 것이 수용 기준이라(Plan 140) 남의 키가 든 파일을 막을 수 없다. 그래서
 * 이름을 보이고, 하나도 적용되지 않았으면 그 사실과 어느 서버로 가는지 판단할 근거(설치 기본값)를 함께 적는다.
 * `reportUnknownConfigKeys` 와 같은 이유로 stderr 다.
 */
export function reportIgnoredConfigKeys(
  source: { ignoredTopLevelKeys(): { ignored: string[]; nothingApplied: boolean } },
  path: string,
  write: (text: string) => void = (text) => process.stderr.write(text),
): void {
  const { ignored, nothingApplied } = source.ignoredTopLevelKeys();
  if (nothingApplied) {
    write(`설정 파일 ${path} 에서 적용한 Connect Code 설정이 없습니다 — 이 파일 없이 실행하는 것과 같습니다.${ignored.length > 0 ? ` 읽지 않은 최상위 키: ${ignored.map(displayKeyName).join(", ")}` : ""}\n`);
    return;
  }
  if (ignored.length === 0) return;
  write(`설정 파일에서 Connect Code 설정이 아닌 최상위 키를 건너뜁니다: ${ignored.map(displayKeyName).join(", ")}\n`);
}

export function buildCliSettings(options: CliOptions, env: Record<string, string | undefined> = process.env): ConnectSettings {
  const { base, fileHas, connectionProblem, reportIgnored } = resolveBaseline(options);
  // 플래그 · env 가 연결을 명시하면 키는 그쪽으로 간다 — 그때는 막지 않고 경고만 낸다. CLI-R-001.
  const explicitEndpoint = options.baseUrl ?? options.server ?? options.profile ?? env.CONNECT_CODE_BASE_URL ?? env.CONNECT_CODE_PROFILE;
  if (connectionProblem && !explicitEndpoint) throw new CliArgumentError(connectionProblem);
  reportIgnored();
  /*
   * 환경변수는 파일이 그 필드를 말하지 않았을 때만 듣는다 — 문서의 순서 "플래그 > 파일 > 환경변수 > 기본값"
   * (README `--config` · CLI 메뉴얼 · Plan 139). 2026-10-22 QA 후속(C-BUG-003) 전에는 플래그가 관장하는 절의 일부 필드가
   * 파일을 보지 않거나(generation · iterationDelayMs · firstTokenTimeoutMs · hooks) 환경변수가 파일을 덮었다(plan · memory · contextWindow).
   */
  const envUnlessFile = (key: string, name: string): string | undefined => (fileHas(key) ? undefined : env[name]);
  const baseHooks = base.hooks;
  const engine = options.engine ?? (env.CONNECT_CODE_ENGINE ? normalizeEngine(env.CONNECT_CODE_ENGINE) : undefined);
  const baseUrl = options.baseUrl ?? options.server ?? env.CONNECT_CODE_BASE_URL;
  // 4차 QA(독립 검토): 플래그는 `CliArgs` 가 이미 검사했다. 환경변수로 온 주소도 같은 검사를 거친다 — 형식이 틀리면 서버 탓 힌트 대신 형식 오류로 멈춘다.
  if (options.baseUrl === undefined && options.server === undefined && baseUrl) assertHttpUrl("CONNECT_CODE_BASE_URL", baseUrl);
  const model = options.model ?? env.CONNECT_CODE_MODEL;
  const envProfile = options.profile ?? env.CONNECT_CODE_PROFILE;
  const webSearchProvider = env.CONNECT_CODE_WEB_SEARCH_PROVIDER === "firecrawl" ? "firecrawl" : "duckduckgo";
  const firecrawlKeyRef = env.CONNECT_CODE_FIRECRAWL_API_KEY_REF ?? "CONNECT_CODE_FIRECRAWL_API_KEY";
  const grpcPort = Number(env.CONNECT_CODE_GRPC_PORT ?? 50051);
  const calendarEnabled = env.CONNECT_CODE_CALENDAR_ENABLED === "true";
  const oneOff = engine || baseUrl || model;
  const flagContextTokens = Number.isFinite(options.contextTokens) && options.contextTokens! > 0 ? options.contextTokens : undefined;
  const contextTokens = flagContextTokens ?? parsePositiveInt(env.CONNECT_CODE_CONTEXT_TOKENS);
  // 전역 창 상한(contextWindow.maxTokens)은 플래그 > 파일 > 환경변수다. 프로필의 contextTokens 는 종전대로 둔다 (C-BUG-003 swept).
  const windowTokens = flagContextTokens ?? (fileHas("contextWindow.maxTokens") ? undefined : contextTokens);
  // Plan 167 F-05: 창을 사용자가 말했는가 — 플래그 · 환경변수(`contextTokens` 가 둘을 담는다) · 설정 파일 중 하나라도.
  const maxTokensExplicit = contextTokens !== undefined || fileHas("contextWindow.maxTokens");
  // 서버 계측: 파일 > 환경변수 > 기본(켬). 이 저장소의 env 관례대로 "false" 만 끈다.
  const serverProbe = fileHas("contextWindow.serverProbe")
    ? base.contextWindow.serverProbe !== false
    : env.CONNECT_CODE_CONTEXT_WINDOW_SERVER_PROBE !== "false";
  // Plan 167 F-03: 송신 전 예산 게이트 — 파일 > 환경변수 > 기본(enforce). "warn" 만 물러선다(모르는 값은 기본).
  const preSendGate: "enforce" | "warn" = fileHas("contextWindow.preSendGate")
    ? (base.contextWindow.preSendGate === "warn" ? "warn" : "enforce")
    : (env.CONNECT_CODE_CONTEXT_WINDOW_PRE_SEND_GATE === "warn" ? "warn" : "enforce");
  // Plan 167 F-07 · §5: 압축 꼬리의 최근 메시지 하한 — 파일 > 환경변수 > 기본(4). 환경변수는 0~16 정수만 받는다(아니면 기본).
  const protectEnv = env.CONNECT_CODE_CONTEXT_WINDOW_PROTECT_LAST_MESSAGES?.trim();
  const protectFromEnv = protectEnv && /^\d+$/.test(protectEnv) && Number(protectEnv) >= PROTECT_LAST_MESSAGES_MIN && Number(protectEnv) <= PROTECT_LAST_MESSAGES_MAX
    ? Number(protectEnv)
    : undefined;
  const protectLastMessages = fileHas("contextWindow.compaction.protectLastMessages")
    ? base.contextWindow.compaction.protectLastMessages ?? PROTECT_LAST_MESSAGES_DEFAULT
    : protectFromEnv ?? PROTECT_LAST_MESSAGES_DEFAULT;
  // Internal launch protocol: only a parent-marked one-off worker may bind its
  // selected profile reference. Values remain in env; no key is put in argv or
  // configuration files. Ordinary CLI endpoint overrides retain their policy.
  const workerApiKeyRef = oneOff && env.CONNECT_CODE_WORKER_INSTANCE_ID ? env.CONNECT_CODE_WORKER_API_KEY_REF : undefined;
  const profiles: ServerProfile[] = oneOff
    ? [{ ...overlayOneOffProfile(base, { engine, baseUrl, model, ...(contextTokens ? { contextTokens } : {}) }), ...(workerApiKeyRef ? { apiKeyRef: workerApiKeyRef } : {}) }]
    : base.profiles;
  const activeProfileId = oneOff
    ? profiles[0].id
    : normalizeActiveProfileId(profiles, envProfile ? resolveNamedProfileId(profiles, envProfile) : base.activeProfileId);
  // 설정 파일의 활성 프로필 주소도 같다(플래그 · 환경변수가 연결을 정한 one-off 실행이 아닐 때).
  if (!oneOff) {
    const active = profiles.find((profile) => profile.id === activeProfileId);
    if (active?.baseUrl) assertHttpUrl(`the active profile's baseUrl (${active.label || active.id})`, active.baseUrl);
  }
  const settings = createDefaultSettings({
    // Plan 139: 설정 파일이 바닥이다. CLI 가 건드리지 않는 절(tools·undo·skills·mcp …)은
    // 여기서 그대로 살아남는다 — 그것이 275키를 여는 방법이다.
    ...base,
    profiles,
    activeProfileId,
    mode: options.mode ?? base.mode,
    outputLanguage: options.outputLanguage ?? base.outputLanguage,
    permissions: { ...base.permissions, defaultMode: options.permissionMode ?? base.permissions.defaultMode },
    requestTimeoutMs: options.timeout ? options.timeout * 1000 : base.requestTimeoutMs,
    // 기본값이 아니라 `base`(파일이 말했으면 파일, 아니면 CLI 기본값)에서 시작한다 — 창 크기 하나 때문에 파일의 다른 contextWindow 값이 지워졌다.
    contextWindow: {
      ...base.contextWindow,
      ...(windowTokens ? { maxTokens: windowTokens, compactAtTokens: Math.min(base.contextWindow.compactAtTokens ?? windowTokens, windowTokens) } : {}),
      compaction: { ...base.contextWindow.compaction, protectLastMessages },
      serverProbe,
      preSendGate,
      maxTokensExplicit,
    },
    runtime: {
      ...base.runtime,
      maxIterations: clampNumber(options.maxIterations, 1, 999, base.runtime.maxIterations),
      autoContinueUntilComplete: options.autoContinueUntilComplete ?? base.runtime.autoContinueUntilComplete,
      maxAutoContinues: finiteNumber(options.maxAutoContinues, base.runtime.maxAutoContinues),
      // Plan 113 (F-1): env override for the first-token abort window; absent = runtime default (300s).
      // 파일이 말했으면 파일 값이 환경변수를 이긴다 (2026-10-22 QA 후속, C-BUG-003).
      firstTokenTimeoutMs: fileHas("runtime.firstTokenTimeoutMs") ? base.runtime.firstTokenTimeoutMs : parsePositiveInt(env.CONNECT_CODE_FIRST_TOKEN_TIMEOUT_MS) ?? base.runtime.firstTokenTimeoutMs,
      // Plan 132: the CLI has no VS Code settings surface, so the iteration delay arrives by env.
      // `SubagentRunner` sets this explicitly from the parent's effective value, which is what keeps a
      // delegated worker on the same pacing as the host that spawned it. 자식은 `--config` 를 받지 않으므로
      // 파일 우선(C-BUG-003)이 그 통로를 바꾸지 않는다.
      iterationDelayMs: fileHas("runtime.iterationDelayMs") ? base.runtime.iterationDelayMs : parseIterationDelayMs(env.CONNECT_CODE_ITERATION_DELAY_MS, base.runtime.iterationDelayMs),
    },
    /*
     * Think 제어 (105회차 · 호스트 균형).
     *
     * `createDefaultSettings` 는 `hooks` 를 **병합하지 않고 통째로 바꾼다**. 그래서 기본
     * 훅 설정을 펼친 뒤 thinkMode 만 덮는다 — 여기서 객체를 새로 쓰면 컨텍스트 주입·출력
     * 축약·세션 복구 훅 설정이 전부 사라진다.
     *
     * 화면의 다섯 단계와 같은 값을 받는다(`off` 는 `enabled: false`). 값이 없으면 손대지
     * 않는다 — 기본은 다른 호스트와 같아야 한다.
     */
    hooks: (() => {
      // 기본값이 아니라 파일에서 시작한다 — 예전에는 파일의 hooks.* 가 통째로 버려졌다 (2026-10-22 QA 후속, C-BUG-003).
      // Think 는 플래그 > 파일(hooks.thinkMode.*) > 환경변수다.
      const base = baseHooks;
      const requested = options.think ?? envUnlessFile("hooks.thinkMode", "CONNECT_CODE_THINK_MODE");
      if (!requested) return base;
      if (requested === "off") {
        return { ...base, thinkMode: { ...base.thinkMode, enabled: false } };
      }
      /*
       * 모르는 값은 조용히 기본으로 두지 않고 **무시한 사실이 드러나게** 기본을 쓴다.
       * CLI 는 오타를 잡아 줄 설정 화면이 없어서, `--think` 로 온 값은 `CliArgs` 가 이미
       * 검증했고 여기 남는 위험은 환경변수뿐이다.
       */
      const known: ThinkModeStrategy[] = ["auto", "xhigh", "medium", "low", "always", "mid"];
      const strategy = known.find((value) => value === requested);
      if (!strategy) return base;
      return { ...base, thinkMode: { ...base.thinkMode, enabled: true, strategy } };
    })(),
    completionVerification: {
      ...base.completionVerification,
      enabled: env.CONNECT_CODE_COMPLETION_VERIFICATION_ENABLED === "true",
      command: env.CONNECT_CODE_COMPLETION_VERIFICATION_COMMAND,
      mode: env.CONNECT_CODE_COMPLETION_VERIFICATION_MODE === "absolute" ? "absolute" : "no-regression",
      timeoutMs: parsePositiveInt(env.CONNECT_CODE_COMPLETION_VERIFICATION_TIMEOUT_MS) ?? 180000,
    },
    ambiguityGate: {
      ...createDefaultSettings().ambiguityGate,
      enabled: env.CONNECT_CODE_AMBIGUITY_GATE_ENABLED === undefined ? base.ambiguityGate.enabled : env.CONNECT_CODE_AMBIGUITY_GATE_ENABLED === "true",
      threshold: (() => {
        const parsed = Number.parseFloat(env.CONNECT_CODE_AMBIGUITY_GATE_THRESHOLD ?? "");
        return Number.isFinite(parsed) ? Math.min(1, Math.max(0, parsed)) : base.ambiguityGate.threshold;
      })(),
      maxRounds: (() => {
        const parsed = parsePositiveInt(env.CONNECT_CODE_AMBIGUITY_GATE_MAX_ROUNDS);
        // 범위는 manifest(`package.json`)와 같다 — 1..99 (2026-10-21, 최대 상한 한도). 여기만 옛 6 이면 CLI 만 조용히 깎인다.
        return parsed !== undefined ? Math.min(99, Math.max(1, parsed)) : base.ambiguityGate.maxRounds;
      })(),
      scope: env.CONNECT_CODE_AMBIGUITY_GATE_SCOPE === "plan" || env.CONNECT_CODE_AMBIGUITY_GATE_SCOPE === "goal" ? env.CONNECT_CODE_AMBIGUITY_GATE_SCOPE : "both",
      skipOnNonInteractive: env.CONNECT_CODE_AMBIGUITY_GATE_SKIP_NONINTERACTIVE !== "false",
      autonomousInterview: env.CONNECT_CODE_AMBIGUITY_GATE_AUTONOMOUS_INTERVIEW !== "false",
      inferOnTimeout: env.CONNECT_CODE_AMBIGUITY_GATE_INFER_ON_TIMEOUT !== "false",
      autonomousMaxRounds: (() => {
        const parsed = parsePositiveInt(env.CONNECT_CODE_AMBIGUITY_GATE_AUTONOMOUS_MAX_ROUNDS);
        return parsed !== undefined ? Math.min(99, Math.max(1, parsed)) : base.ambiguityGate.autonomousMaxRounds;
      })(),
    },
    /*
     * 플래그 > 파일 > (환경변수) > CLI 기본값 (2026-10-22 QA 후속, C-BUG-003). 예전에는 파일을 보지 않아 c01 의
     * 0.9/0.5/7/1234 가 요청 본문에서 0.2/1/40/32768 이 됐다. 파일이 말하지 않은 필드의 기본은 CLI 의 종전 값 그대로다 —
     * `base.generation` 은 파일이 절의 한 키만 말해도 나머지를 스키마 기본으로 채우므로 필드마다 `fileHas` 로 가린다.
     */
    generation: {
      temperature: finiteNumber(options.temperature, base.generation.temperature),
      topP: finiteNumber(options.topP, fileHas("generation.topP") ? base.generation.topP : 1),
      topK: finiteNumber(options.topK, base.generation.topK),
      maxOutputTokens: (() => {
        if (fileHas("generation.maxOutputTokens") && base.generation.maxOutputTokens !== undefined) return base.generation.maxOutputTokens;
        // "0" explicitly disables the cap (legacy unlimited behavior); unset uses the default.
        if (env.CONNECT_CODE_GENERATION_MAX_OUTPUT_TOKENS === "0") return 0;
        return parsePositiveInt(env.CONNECT_CODE_GENERATION_MAX_OUTPUT_TOKENS) ?? base.generation.maxOutputTokens;
      })(),
      // Plan 167 F-09: 파일 > 환경변수 > 기본(auto). 플래그는 없다 — 끄는 일이 드문 호환 스위치라서다.
      splitInlineThink: normalizeInlineThinkSplitMode(
        fileHas("generation.splitInlineThink") ? base.generation.splitInlineThink : env.CONNECT_CODE_GENERATION_SPLIT_INLINE_THINK,
      ),
    },
    sessions: { path: options.session, autoCompact: true },
    /*
     * GUI_Plan 46 G4/S1 — 실행 로그 설정.
     *
     * 이 블록이 없던 동안 CLI는 `createDefaultSettings()` 기본값(on·7일·2000B)에 고정되어 있어
     * 로그를 끌 수단도, 상세도를 조절할 수단도 없었다. CLI는 VS Code 설정을 읽지 않으므로
     * env가 유일한 통로다.
     *
     * `enabled`는 기본이 켜짐이므로 이 저장소의 관례(`=== "true"`)를 그대로 쓸 수 없다 —
     * `!== "false"`로 두어 미설정이 곧 기본값(on)이 되게 한다.
     */
    logging: {
      execution: {
        enabled: env.CONNECT_CODE_EXEC_LOG_ENABLED !== "false",
        level: env.CONNECT_CODE_EXEC_LOG_LEVEL === "action" || env.CONNECT_CODE_EXEC_LOG_LEVEL === "trace"
          ? env.CONNECT_CODE_EXEC_LOG_LEVEL
          : "detail",
        /*
         * Left empty on purpose: the CLI already has `CONNECT_CODE_LOG_DIR`, which
         * `resolveLogsDir` honours ahead of this setting. Reading the same
         * intent from a second env var would give two spellings of one control
         * and a precedence question nobody asked for.
         */
        directory: "",
        retentionDays: (() => {
          const parsed = parsePositiveInt(env.CONNECT_CODE_EXEC_LOG_RETENTION_DAYS);
          return parsed !== undefined ? Math.min(999, Math.max(1, parsed)) : 30;
        })(),
        maxEntryBytes: (() => {
          const parsed = parsePositiveInt(env.CONNECT_CODE_EXEC_LOG_MAX_ENTRY_BYTES);
          return parsed !== undefined ? Math.min(20000, Math.max(200, parsed)) : 2000;
        })(),
        maxTotalMiB: (() => {
          const parsed = parsePositiveInt(env.CONNECT_CODE_EXEC_LOG_MAX_TOTAL_MIB);
          // 하한 16은 회전 크기와 같다 (GUI_Plan 46 §8.4).
          return parsed !== undefined ? Math.min(4096, Math.max(16, parsed)) : 256;
        })(),
      },
    },
    integrations: {
      /*
       * 105회차: GitHub 접근은 CLI 에서도 기본 꺼짐이다. CLI 는 `Settings.ts` 를 거치지 않으므로
       * opt-in 키는 env 로만 켤 수 있다(이 파일의 관례대로 `"true"` 만 참).
       * 호스트마다 정책이 갈리면 "껐다" 는 말이 호스트 하나에서만 참이 된다.
       */
      github: { enabled: env.CONNECT_CODE_GITHUB_ENABLED === undefined ? base.integrations.github.enabled : env.CONNECT_CODE_GITHUB_ENABLED === "true" },
      mcp: {
        ...base.integrations.mcp,
        enabled: env.CONNECT_CODE_MCP_ENABLED === undefined ? base.integrations.mcp.enabled : env.CONNECT_CODE_MCP_ENABLED === "true",
        // Plan 82: default to the built-in Playwright/Filesystem servers when the env var is unset,
        // matching the VSIX default so CLI/VSIX parity holds. An explicit (even empty) env var always
        // wins so a user who deliberately clears the list is not silently re-populated.
        /*
         * 105회차: `Settings.load` 와 **같은 마이그레이션**을 지난다.
         *
         * 종전에는 이 줄이 원본 기본 행을 그대로 썼고, 그 행에는 `managed`·`catalogId` 가 없다.
         * 붙여 주는 것은 `migrateLegacyMcpDefaults` 이고 VSIX·데스크톱은 `Settings.load` 에서
         * 그것을 지난다. 그래서 CLI 에서만 `playwright`·`filesystem` 이 **미등재 서버**로 남았고,
         * 그 결과 세 가드가 이 호스트에서만 꺼져 있었다 — 고정 도구 목록(`classifyMcpCall`),
         * 교차구역 게이트, GitHub 게이트. 실행 방식도 번들 사이드카가 아니라 `npx` 였다.
         */
        servers: migrateLegacyMcpDefaults(
          env.CONNECT_CODE_MCP_SERVERS !== undefined
            ? parseMcpServers(env.CONNECT_CODE_MCP_SERVERS)
            : base.integrations.mcp.servers,
        ).servers,
        maxResultBytes: parsePositiveInt(env.CONNECT_CODE_MCP_MAX_RESULT_BYTES) ?? 262144,
      },
      plugins: {
        enabled: env.CONNECT_CODE_PLUGINS_ENABLED === undefined ? base.integrations.plugins.enabled : env.CONNECT_CODE_PLUGINS_ENABLED === "true",
        paths: splitList(env.CONNECT_CODE_PLUGIN_PATHS),
      },
      webSearch: {
        enabled: env.CONNECT_CODE_WEB_SEARCH_ENABLED === undefined ? base.integrations.webSearch.enabled : env.CONNECT_CODE_WEB_SEARCH_ENABLED === "true",
        provider: webSearchProvider,
        maxResults: Number(env.CONNECT_CODE_WEB_SEARCH_MAX_RESULTS ?? 5),
      },
      calendar: {
        enabled: calendarEnabled,
        credentialRef: env.CONNECT_CODE_CALENDAR_CREDENTIAL_REF ?? "CONNECT_CODE_GOOGLE_CALENDAR_CREDENTIALS",
        calendarId: env.CONNECT_CODE_CALENDAR_ID ?? "primary",
      },
      // The CLI does not read VS Code settings, so this is the only way to move
      // the ComfyUI endpoint here. Passed through unchecked on purpose — the
      // sidecar's `resolveComfyUiEndpoint` is the single gate, and a second copy
      // of the loopback rule on this path could drift from it.
      comfyui: {
        endpoint: env.CONNECT_CODE_COMFYUI_ENDPOINT?.trim() || DEFAULT_COMFYUI_ENDPOINT,
      },
      // Plan 177 §9: `--config` 파일의 값(없으면 꺼짐) 위에 env 를 덮는다 — 이 파일의 관례대로 "true" 만 참.
      claudeAddons: {
        enabled: env.CONNECT_CODE_CLAUDE_ADDONS_ENABLED === undefined ? base.integrations.claudeAddons?.enabled === true : env.CONNECT_CODE_CLAUDE_ADDONS_ENABLED === "true",
        executionPolicy: base.integrations.claudeAddons?.executionPolicy ?? "instructions-only",
      },
    },
    secondBrain: {
      ...base.secondBrain,
      enabled: env.CONNECT_CODE_BRAIN_ENABLED === undefined ? base.secondBrain.enabled : env.CONNECT_CODE_BRAIN_ENABLED === "true",
      path: env.CONNECT_CODE_BRAIN_PATH ?? base.secondBrain.path,
      captureTaskData: env.CONNECT_CODE_BRAIN_CAPTURE !== "false",
      contextInjectEnabled: env.CONNECT_CODE_BRAIN_CONTEXT_INJECT === undefined ? base.secondBrain.contextInjectEnabled : env.CONNECT_CODE_BRAIN_CONTEXT_INJECT !== "false",
      retrieval: {
        ...base.secondBrain.retrieval,
        mode:
          env.CONNECT_CODE_BRAIN_RETRIEVAL_MODE === "vector" || env.CONNECT_CODE_BRAIN_RETRIEVAL_MODE === "hybrid"
            ? env.CONNECT_CODE_BRAIN_RETRIEVAL_MODE
            : base.secondBrain.retrieval.mode,
      },
      compile: {
        enabled: env.CONNECT_CODE_BRAIN_COMPILE !== "false",
        extractEntities: base.secondBrain.compile?.extractEntities ?? true,
        detectContradictions: base.secondBrain.compile?.detectContradictions ?? true,
      },
    },
    smartRouter: {
      enabled: env.CONNECT_CODE_SMART_ROUTER_ENABLED === "true",
      candidateProfileIds: splitList(env.CONNECT_CODE_SMART_ROUTER_CANDIDATES),
    },
    optional: {
      ...createDefaultSettings().optional,
      grpc: {
        enabled: env.CONNECT_CODE_GRPC_ENABLED === "true",
        host: env.CONNECT_CODE_GRPC_HOST ?? "127.0.0.1",
        port: Number.isFinite(grpcPort) ? grpcPort : 50051,
      },
      otel: {
        enabled: env.CONNECT_CODE_OTEL_ENABLED === "true",
        endpoint: env.CONNECT_CODE_OTEL_ENDPOINT,
      },
      oauth: {
        enabled: env.CONNECT_CODE_OAUTH_ENABLED === "true",
        accessTokenRef: env.CONNECT_CODE_OAUTH_ACCESS_TOKEN_REF ?? DEFAULT_ANTHROPIC_OAUTH_ACCESS_TOKEN_REF,
        refreshTokenRef: env.CONNECT_CODE_OAUTH_REFRESH_TOKEN_REF ?? DEFAULT_ANTHROPIC_OAUTH_REFRESH_TOKEN_REF,
        profileId: env.CONNECT_CODE_OAUTH_PROFILE_ID ?? env.CONNECT_CODE_OAUTH_PROFILE,
        expiresAt: env.CONNECT_CODE_OAUTH_EXPIRES_AT,
        lastRefreshError: env.CONNECT_CODE_OAUTH_LAST_REFRESH_ERROR,
      },
      firecrawl: {
        enabled: env.CONNECT_CODE_FIRECRAWL_ENABLED === "true" || !!env.CONNECT_CODE_FIRECRAWL_API_KEY,
        apiKeyRef: firecrawlKeyRef,
      },
      // Agent University bridge retired from the settings surface (user request, 2026-07-09):
      // the CONNECT_CODE_AGENT_UNIVERSITY_* env vars are no longer honored.
      agentUniversity: { enabled: false },
      voice: {
        enabled: env.CONNECT_CODE_VOICE_ENABLED === "true",
      },
      vimMode: {
        enabled: env.CONNECT_CODE_VIM_MODE_ENABLED === "true",
      },
      imagePaste: {
        // GUI_Plan 52 D-1: 기본은 켜짐이다. 꾸려면 명시적으로 "false" 를 준다.
        enabled: env.CONNECT_CODE_IMAGE_PASTE_ENABLED !== "false",
        retentionDays: Number(env.CONNECT_CODE_IMAGE_PASTE_RETENTION_DAYS ?? 30),
      },
      telegram: {
        enabled: env.CONNECT_CODE_TELEGRAM_ENABLED === "true",
        tokenRef: env.CONNECT_CODE_TELEGRAM_BOT_TOKEN_REF ?? DEFAULT_TELEGRAM_TOKEN_REF,
        allowedChatIds: splitList(env.CONNECT_CODE_TELEGRAM_ALLOWED_CHAT_IDS),
        profileId: env.CONNECT_CODE_TELEGRAM_PROFILE_ID ?? env.CONNECT_CODE_TELEGRAM_PROFILE,
      },
      termux: {
        enabled: env.CONNECT_CODE_TERMUX_ENABLED === "true" || Boolean(env.PREFIX?.includes("com.termux") || env.TERMUX_VERSION),
      },
      pythonRepl: {
        enabled: env.CONNECT_CODE_PYTHON_REPL_ENABLED === "true",
        timeoutMs: parsePositiveInt(env.CONNECT_CODE_PYTHON_REPL_TIMEOUT_MS),
        maxOutputChars: parsePositiveInt(env.CONNECT_CODE_PYTHON_REPL_MAX_OUTPUT_CHARS),
      },
      advisor: { enabled: env.CONNECT_CODE_ADVISOR_ENABLED === "true" },
      notifications: {
        discord: {
          enabled: env.CONNECT_CODE_NOTIFICATIONS_DISCORD_ENABLED === "true",
          webhookRef: env.CONNECT_CODE_NOTIFICATIONS_DISCORD_WEBHOOK_REF,
        },
        slack: {
          enabled: env.CONNECT_CODE_NOTIFICATIONS_SLACK_ENABLED === "true",
          webhookRef: env.CONNECT_CODE_NOTIFICATIONS_SLACK_WEBHOOK_REF,
        },
      },
    },
    skills: {
      paths: withBundledSkillsPath(resolveSkillPaths(env, base.skills.paths), env),
      ponytail: { mode: env.CONNECT_CODE_PONYTAIL_MODE === undefined ? base.skills.ponytail?.mode ?? "off" : ponytailMode(env.CONNECT_CODE_PONYTAIL_MODE), showBand: env.CONNECT_CODE_PONYTAIL_SHOW_BAND !== "false" },
      gstack: {
        deployEnabled: env.CONNECT_CODE_GSTACK_DEPLOY_ENABLED === "true",
        upgradeEnabled: env.CONNECT_CODE_GSTACK_UPGRADE_ENABLED === undefined ? base.skills.gstack.upgradeEnabled : env.CONNECT_CODE_GSTACK_UPGRADE_ENABLED === "true",
        managedDependency: env.CONNECT_CODE_GSTACK_MANAGED_DEPENDENCY === "true",
        browseCommand: env.CONNECT_CODE_GSTACK_BROWSE_COMMAND?.trim() || "gstack",
      },
      embeddedMcp: { enabled: true },
    },
    planFirst: {
      enabled: env.CONNECT_CODE_PLAN_FIRST_ENABLED === "true",
      requireApproval: env.CONNECT_CODE_PLAN_FIRST_REQUIRE_APPROVAL !== "false",
      planPath: env.CONNECT_CODE_PLAN_FIRST_PLAN_PATH?.trim() || base.planFirst.planPath,
      templatePath: env.CONNECT_CODE_PLAN_FIRST_TEMPLATE_PATH?.trim() || ".connect-code/plan-template.md",
      guardWriteLight: env.CONNECT_CODE_PLAN_FIRST_GUARD_WRITE_LIGHT === "true",
    },
  });
  // Env overrides applied after createDefaultSettings so they patch the resolved object
  // without forcing the caller to pass a full PlanExecuteSettings override.
  // F-8 (Plan 104): default flipped to true — the env var now only needs to force it OFF.
  // 아래 plan · memory 의 환경변수는 파일이 그 필드를 말하지 않았을 때만 듣는다 (2026-10-22 QA 후속, C-BUG-003 swept — `envUnlessFile`).
  const planLlmDecomposition = envUnlessFile("plan.llmDecomposition", "CONNECT_CODE_PLAN_LLM_DECOMPOSITION");
  if (planLlmDecomposition === "false") settings.plan.llmDecomposition = false;
  else if (planLlmDecomposition === "true") settings.plan.llmDecomposition = true;
  const planPhaseModel = envUnlessFile("plan.phaseModel", "CONNECT_CODE_PLAN_PHASE_MODEL");
  if (planPhaseModel) settings.plan.phaseModel = planPhaseModel.trim();
  // Plan 95: /autopilot and /plan-execute phases were stuck at the schema default (12) for CLI users —
  // there was no flag or env var to override plan.phaseMaxIterations, unlike the global
  // runtime.maxIterations (--max-iterations). --phase-max-iterations takes precedence over the env var.
  const envPhaseMaxIterations = envUnlessFile("plan.phaseMaxIterations", "CONNECT_CODE_PLAN_PHASE_MAX_ITERATIONS");
  if (options.phaseMaxIterations !== undefined || envPhaseMaxIterations) {
    const raw = options.phaseMaxIterations ?? Number(envPhaseMaxIterations);
    settings.plan.phaseMaxIterations = clampNumber(raw, 1, 999, settings.plan.phaseMaxIterations);
  }
  // Plan 114 (R-2): same override pattern for the decompose-turn iteration cap.
  const envDecomposeMaxIterations = envUnlessFile("plan.decomposeMaxIterations", "CONNECT_CODE_PLAN_DECOMPOSE_MAX_ITERATIONS");
  if (envDecomposeMaxIterations) {
    settings.plan.decomposeMaxIterations = clampNumber(Number(envDecomposeMaxIterations), 1, 99, settings.plan.decomposeMaxIterations);
  }
  if (env.CONNECT_CODE_PARALLEL_AGENTS_ALLOW_NON_GIT === "true") settings.parallelAgents.allowNonGit = true;
  // Plan 116: sub-agent liveness deadlines. CONNECT_CODE_AGENT_WORKER_TIMEOUT_MS predates this settings
  // surface and is read directly by SubagentRunner.ts as the highest-priority override for
  // workerTimeoutMs specifically; the CONNECT_CODE_PARALLEL_AGENTS_* vars below cover the rest and are
  // re-normalized (cross-clamped) together at the end of this block.
  if (env.CONNECT_CODE_PARALLEL_AGENTS_WORKER_START_TIMEOUT_MS) settings.parallelAgents.workerStartTimeoutMs = Number(env.CONNECT_CODE_PARALLEL_AGENTS_WORKER_START_TIMEOUT_MS);
  if (env.CONNECT_CODE_PARALLEL_AGENTS_HEARTBEAT_INTERVAL_MS) settings.parallelAgents.heartbeatIntervalMs = Number(env.CONNECT_CODE_PARALLEL_AGENTS_HEARTBEAT_INTERVAL_MS);
  if (env.CONNECT_CODE_PARALLEL_AGENTS_HEARTBEAT_TIMEOUT_MS) settings.parallelAgents.heartbeatTimeoutMs = Number(env.CONNECT_CODE_PARALLEL_AGENTS_HEARTBEAT_TIMEOUT_MS);
  if (env.CONNECT_CODE_PARALLEL_AGENTS_WORKER_IDLE_TIMEOUT_MS) settings.parallelAgents.workerIdleTimeoutMs = Number(env.CONNECT_CODE_PARALLEL_AGENTS_WORKER_IDLE_TIMEOUT_MS);
  if (env.CONNECT_CODE_PARALLEL_AGENTS_WORKER_TIMEOUT_MS) settings.parallelAgents.workerTimeoutMs = Number(env.CONNECT_CODE_PARALLEL_AGENTS_WORKER_TIMEOUT_MS);
  else if (env.CONNECT_CODE_AGENT_WORKER_TIMEOUT_MS) settings.parallelAgents.workerTimeoutMs = Number(env.CONNECT_CODE_AGENT_WORKER_TIMEOUT_MS);
  if (env.CONNECT_CODE_PARALLEL_AGENTS_SUPERVISED_TOTAL_TIMEOUT_MS) settings.parallelAgents.supervisedTotalTimeoutMs = Number(env.CONNECT_CODE_PARALLEL_AGENTS_SUPERVISED_TOTAL_TIMEOUT_MS);
  if (env.CONNECT_CODE_PARALLEL_AGENTS_KILL_GRACE_MS) settings.parallelAgents.killGraceMs = Number(env.CONNECT_CODE_PARALLEL_AGENTS_KILL_GRACE_MS);
  settings.parallelAgents = normalizeParallelAgentsLiveness(settings.parallelAgents);
  if (envUnlessFile("memory.enabled", "CONNECT_CODE_MEMORY_ENABLED") === "false") settings.memory.enabled = false;
  if (envUnlessFile("memory.longTerm.enabled", "CONNECT_CODE_MEMORY_LONG_TERM_ENABLED") === "false") settings.memory.longTerm.enabled = false;
  const memoryLongTermPath = envUnlessFile("memory.longTerm.path", "CONNECT_CODE_MEMORY_LONG_TERM_PATH");
  if (memoryLongTermPath) settings.memory.longTerm.path = memoryLongTermPath.trim();
  if (envUnlessFile("memory.recall.autoInjectEnabled", "CONNECT_CODE_MEMORY_RECALL_AUTO_INJECT_ENABLED") === "false") settings.memory.recall.autoInjectEnabled = false;
  if (envUnlessFile("memory.recall.toolEnabled", "CONNECT_CODE_MEMORY_RECALL_TOOL_ENABLED") === "false") settings.memory.recall.toolEnabled = false;
  const memoryRecallMaxInjectBytes = envUnlessFile("memory.recall.maxInjectBytes", "CONNECT_CODE_MEMORY_RECALL_MAX_INJECT_BYTES");
  if (memoryRecallMaxInjectBytes) {
    const parsed = Number.parseInt(memoryRecallMaxInjectBytes, 10);
    if (Number.isFinite(parsed) && parsed > 0) settings.memory.recall.maxInjectBytes = clampNumber(parsed, 500, 20000, settings.memory.recall.maxInjectBytes);
  }
  if (env.CONNECT_CODE_MULTI_EDIT_ENABLED === "false") settings.multiEdit.enabled = false;
  if (env.CONNECT_CODE_MULTI_EDIT_MAX_AGENTS) {
    const parsed = Number.parseInt(env.CONNECT_CODE_MULTI_EDIT_MAX_AGENTS, 10);
    if (Number.isFinite(parsed) && parsed > 0) settings.multiEdit.maxAgents = Math.min(99, parsed);
  }
  if (env.CONNECT_CODE_MULTI_EDIT_VERIFIER_COMMAND) settings.multiEdit.verifierCommand = env.CONNECT_CODE_MULTI_EDIT_VERIFIER_COMMAND.trim();
  if (env.CONNECT_CODE_UNDO_ENABLED === "false") settings.undo.enabled = false;
  if (env.CONNECT_CODE_UNDO_MAX_CHECKPOINTS) {
    const parsed = Number.parseInt(env.CONNECT_CODE_UNDO_MAX_CHECKPOINTS, 10);
    if (Number.isFinite(parsed) && parsed > 0) settings.undo.maxCheckpoints = Math.min(999, parsed);
  }
  if (env.CONNECT_CODE_UNDO_MAX_FILE_BYTES) {
    const parsed = Number.parseInt(env.CONNECT_CODE_UNDO_MAX_FILE_BYTES, 10);
    if (Number.isFinite(parsed) && parsed > 0) settings.undo.maxFileBytes = parsed;
  }
  if (env.CONNECT_CODE_UNDO_INCLUDE_BASH_WORKSPACE_WRITES === "false") settings.undo.includeBashWorkspaceWrites = false;
  // Plan 109/111 (L-B): bash before/after workspace scan budget guards.
  if (env.CONNECT_CODE_UNDO_BASH_SCAN_MAX_FILES) {
    const parsed = Number.parseInt(env.CONNECT_CODE_UNDO_BASH_SCAN_MAX_FILES, 10);
    if (Number.isFinite(parsed) && parsed > 0) settings.undo.bashScanMaxFiles = Math.min(200000, parsed);
  }
  if (env.CONNECT_CODE_UNDO_BASH_SCAN_MAX_MS) {
    const parsed = Number.parseInt(env.CONNECT_CODE_UNDO_BASH_SCAN_MAX_MS, 10);
    if (Number.isFinite(parsed) && parsed > 0) settings.undo.bashScanMaxMs = Math.min(60000, parsed);
  }
  // glob page size: CONNECT_CODE_GLOB_MAX_RESULTS overrides the default for CLI hosts.
  if (env.CONNECT_CODE_GLOB_MAX_RESULTS) {
    const parsed = Number.parseInt(env.CONNECT_CODE_GLOB_MAX_RESULTS, 10);
    if (Number.isFinite(parsed) && parsed > 0) settings.tools.glob.maxResults = Math.min(100000, parsed);
  }
  // Tool execution environment: --tool-os flag takes precedence over CONNECT_CODE_TOOL_OS env var.
  if (options.toolOs !== undefined || env.CONNECT_CODE_TOOL_OS) {
    settings.tools.shell.os = normalizeShellOs(options.toolOs ?? env.CONNECT_CODE_TOOL_OS);
  }
  // Plan 108 (T-4): bash tool default timeout (a per-call `timeout` input still overrides this).
  if (env.CONNECT_CODE_BASH_TIMEOUT_MS) {
    const parsed = Number.parseInt(env.CONNECT_CODE_BASH_TIMEOUT_MS, 10);
    if (Number.isFinite(parsed)) settings.tools.bash.timeoutMs = Math.min(600000, Math.max(10000, parsed));
  }
  // Plan 108 (T-3): external tool-execute watchdog. 0 disables.
  if (env.CONNECT_CODE_TOOL_WATCHDOG_MS) {
    const parsed = Number.parseInt(env.CONNECT_CODE_TOOL_WATCHDOG_MS, 10);
    if (Number.isFinite(parsed) && parsed >= 0) settings.tools.watchdogTimeoutMs = Math.min(21600000, parsed);
  }
  // GUI_Plan 43 (F-1): the CLI's baseline is Settings.loadInstallation() (no VS Code/desktop layer), so it
  // inherits the six new tool keys from the defaults — which is right for the four that default ON, and wrong for the
  // two opt-ins: without an env override there would be NO way to turn them on from a CLI host.
  // `preferNative` gets one too, because the CLI is exactly where someone runs a managed MCP server
  // deliberately and wants it to win. Booleans follow this file's existing `=== "true"` convention;
  // the outer presence check is what lets an env var turn a default-ON key off.
  if (env.CONNECT_CODE_PREFER_NATIVE) settings.tools.preferNative = env.CONNECT_CODE_PREFER_NATIVE === "true";
  if (env.CONNECT_CODE_OFFICE_TOOLS) settings.tools.office.enabled = env.CONNECT_CODE_OFFICE_TOOLS === "true";
  if (env.CONNECT_CODE_BROWSER_ENABLED) settings.tools.browser.enabled = env.CONNECT_CODE_BROWSER_ENABLED === "true";
  if (env.CONNECT_CODE_BROWSER_PATH) settings.tools.browser.executablePath = env.CONNECT_CODE_BROWSER_PATH;
  if (env.CONNECT_CODE_BROWSER_ALLOW_LOOPBACK) settings.tools.browser.allowLoopback = env.CONNECT_CODE_BROWSER_ALLOW_LOOPBACK === "true";
  if (env.CONNECT_CODE_BROWSER_HEADLESS) settings.tools.browser.headless = env.CONNECT_CODE_BROWSER_HEADLESS === "true";
  /*
   * Plan 169 §8: 도구 출력 게이트 — CLI 의 기본값은 `Settings.loadInstallation` 의 설치 기본값(1.7.3 은 켬)이고, 바꾸는 길은
   * `--config` 의 `toolOutput` 절과 이 환경변수다(`"true"` 만 참, 그 밖의 값은 끔 — 그래서 `"false"` 로 끌 수 있다). 하위 작업자는
   * 부모 설정을 켬 · 끔 모두 이 값으로 받는다(`subagentPacingEnv`, Plan 166 D-15 · 2026-10-28 갭 보고서 #7). 파일이
   * `toolOutput` 절을 말하면 아래 `applyFileOnlySections` 가 절째로 이긴다. 원문 보관을 넓히는 두 키(`maxRawArtifactMiB` ·
   * `storeSmallSuccess`)는 환경변수로 열지 않는다.
   */
  if (env.CONNECT_CODE_TOOL_OUTPUT_GATE || env.CONNECT_CODE_TOOL_OUTPUT_PROFILE) {
    const current = settings.toolOutput ?? defaultToolOutputSettings();
    settings.toolOutput = {
      ...current,
      gate: { enabled: env.CONNECT_CODE_TOOL_OUTPUT_GATE ? env.CONNECT_CODE_TOOL_OUTPUT_GATE === "true" : current.gate.enabled },
      profile: env.CONNECT_CODE_TOOL_OUTPUT_PROFILE ? normalizeToolOutputProfile(env.CONNECT_CODE_TOOL_OUTPUT_PROFILE) : current.profile,
    };
  }
  // Plan 139: 플래그가 건드리지 않는 절은 파일이 통째로 이긴다. 조립부의 환경변수
  // 기본값이 파일을 덮은 것을 여기서 되돌린다.
  const resolved = withTimeoutRetryBudget(applyFileOnlySections(settings, options), options);
  // Parent worker values are explicit run snapshots and override an inherited config file.
  const ponytailEnv = env.CONNECT_CODE_PONYTAIL_PARENT_MODE ?? envUnlessFile("skills.ponytail.mode", "CONNECT_CODE_PONYTAIL_MODE");
  if (ponytailEnv !== undefined) resolved.skills.ponytail = {
    mode: ponytailMode(ponytailEnv), showBand: resolved.skills.ponytail?.showBand ?? true,
  };
  const bandEnv = envUnlessFile("skills.ponytail.showBand", "CONNECT_CODE_PONYTAIL_SHOW_BAND");
  if (bandEnv !== undefined) resolved.skills.ponytail = {
    mode: resolved.skills.ponytail?.mode ?? "off", showBand: bandEnv !== "false",
  };
  return resolved;
}

function resolveSkillPaths(env: Record<string, string | undefined>, fallback: string[]): string[] {
  const fromEnv = env.CONNECT_CODE_SKILL_PATHS;
  // `PATH` 와 같은 규칙으로 나눈다 — Windows `;`, 그 밖 `:`. `:` 고정이면 Windows 드라이브 문자에서
  // `D:/skills` 가 `["D", "/skills"]` 로 깨졌다(2026-10-18 확인).
  if (fromEnv !== undefined) return fromEnv.split(path.delimiter).map((item) => item.trim()).filter(Boolean);
  const home = env.HOME || env.USERPROFILE;
  if (!home) return [...fallback];
  try {
    const file = path.join(home, ".connect-code", "skills.json");
    if (!existsSync(file)) return [...fallback];
    const data = JSON.parse(readFileSync(file, "utf8")) as unknown;
    if (!Array.isArray(data)) return [...fallback];
    return data.filter((entry): entry is string => typeof entry === "string" && entry.length > 0);
  } catch {
    return [...fallback];
  }
}

function finiteNumber(value: number | undefined, fallback: number): number {
  return value !== undefined && Number.isFinite(value) ? value : fallback;
}

function splitList(value: string | undefined): string[] {
  return value ? value.split(",").map((item) => item.trim()).filter(Boolean) : [];
}

function parseMcpServers(value: string | undefined): McpServerConfig[] {
  if (!value) return [];
  try {
    const parsed = JSON.parse(value) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed.map((item) => normalizeMcpServer(item)).filter((server): server is McpServerConfig => !!server);
  } catch {
    return [];
  }
}

function parsePositiveInt(value: string | undefined): number | undefined {
  if (!value) return undefined;
  const parsed = Number.parseInt(value, 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : undefined;
}

/**
 * Plan 132: `CONNECT_CODE_ITERATION_DELAY_MS`, clamped to the shared bounds.
 *
 * Deliberately NOT `parsePositiveInt`: that helper rejects `0` (its guard is `parsed > 0`) and
 * truncates through `parseInt`, so it would silently turn the documented "0 disables" value into
 * "unset" and drop fractional milliseconds. Here `0` is a meaningful setting, an unparseable or
 * absent value falls back to the shared default, and out-of-range values clamp rather than reset —
 * so the CLI and the VS Code `clampNumber` path resolve identical inputs identically.
 */
function parseIterationDelayMs(value: string | undefined, fallback = DEFAULT_RUNTIME_ITERATION_DELAY_MS): number {
  if (value === undefined || value.trim() === "") return fallback;
  const parsed = Number(value);
  if (!Number.isFinite(parsed)) return fallback;
  return Math.min(Math.max(parsed, 0), MAX_RUNTIME_ITERATION_DELAY_MS);
}

function normalizeMcpServer(value: unknown): McpServerConfig | undefined {
  if (!value || typeof value !== "object") return undefined;
  const record = value as Record<string, unknown>;
  if (typeof record.id !== "string" || typeof record.label !== "string") return undefined;
  const transport = record.transport === "http" ? "http" : record.transport === "stdio" ? "stdio" : undefined;
  if (!transport) return undefined;
  return {
    id: record.id,
    label: record.label,
    transport,
    command: typeof record.command === "string" ? record.command : undefined,
    args: Array.isArray(record.args) ? record.args.filter((arg): arg is string => typeof arg === "string") : undefined,
    url: typeof record.url === "string" ? record.url : undefined,
    enabled: record.enabled !== false,
  };
}
