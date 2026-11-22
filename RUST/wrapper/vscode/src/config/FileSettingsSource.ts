import { readFileSync } from "node:fs";
import type { SettingsSource } from "./Settings.js";
import { coerceIntegerRead, findSetting, settingValueProblem } from "./settingsRegistry.js";

/**
 * 설정 파일을 `SettingsSource` 로 읽는다 — Plan 139.
 *
 * ## 왜 이것이 필요한가
 *
 * CLI 는 이 저장소의 설정 규율 **밖**에 있었다. 매니페스트가 275키를 선언하고 생성
 * 레지스트리가 그것을 퍼뜨리는데, CLI 는 환경변수와 플래그 33개만 읽었다. 그래서 CLI 를
 * 통해 엔진에 닿는 호스트(VS2022)는 `tools.*` 같은 설정을 **넘길 방법 자체가 없었다.**
 *
 * `SettingsSource` 가 `get(key)` 하나뿐이라, 파일을 그 모양으로 감싸면 CLI 가 VSIX·
 * 데스크톱과 **같은 적재 경로**를 탄다. 설정 키 목록을 CLI 쪽에 옮겨 적을 필요가 없다 —
 * 옮겨 적으면 사본이 되고, 사본은 매니페스트가 바뀌어도 조용히 낡는다.
 *
 * ## 받아들이는 모양
 *
 * `Settings.load()` 는 `connectCode.` 접두사 **없는** 점 표기 키를 요청한다
 * (`settingsRegistry.generated.ts` 머리말이 그렇게 적고 있다). 그런데 사용자가 가진 파일은
 * 보통 VS Code 의 `settings.json` 이고 거기에는 접두사가 붙어 있다. 그것을 그대로
 * 붙여넣어도 읽히게 하는 것이 "하나의 설정" 이다.
 *
 * ```jsonc
 * { "connectCode.tools.glob.maxResults": 200 }   // VS Code settings.json 그대로
 * { "tools.glob.maxResults": 200 }              // 접두사 없는 점 표기
 * { "tools": { "glob": { "maxResults": 200 } } } // 중첩 객체
 * { "connectCode": { "tools": { "glob": { "maxResults": 200 } } } } // 접두사째 중첩 (QA1029 CLI-BUG-004 전에는 조용히 무시)
 * ```
 *
 * 넷 다 같은 키로 읽힌다. 중첩은 **끝까지 펴지 않는다** — `profiles` 처럼 값 자체가
 * 객체/배열인 키가 있어서, 펴 버리면 그 값을 잃는다. 그래서 각 단계의 객체를 키로도
 * 남기고 자식도 함께 등록한다.
 */
export class FileSettingsSource implements SettingsSource {
  private readonly values: Map<string, unknown>;

  /**
   * `connectCode.` 를 달고 있는데 레지스트리가 모르는 키 — Plan 146.
   *
   * 던지지 **않는다.** 옛 판에서 쓰던 키가 남아 있는 파일을 막아 버리면 업데이트가
   * 사용자의 설정을 깨는 셈이고, 그것은 원래 결함보다 나쁘다. 대신 이름을 남겨 부르는
   * 쪽이 보여줄 수 있게 한다 — 조용한 무시와 강제 실패 사이의 자리다.
   */
  readonly unknownKeys: readonly string[];

  /** 파일 최상위 키(접두사를 벗긴 이름 → 파일에 적힌 이름, `connectCode.` 가지 여부). QA1029 CLI-BUG-004 의 "무시된 최상위 키" 판정용. */
  private readonly topLevel: ReadonlyMap<string, { raw: string; prefixed: boolean }>;

  /** `get()` 으로 실제로 물어본 키 — 어느 최상위 키가 한 번도 읽히지 않았는지 가린다. */
  private readonly asked = new Set<string>();

  private constructor(
    values: Map<string, unknown>,
    unknownKeys: readonly string[],
    topLevel: ReadonlyMap<string, { raw: string; prefixed: boolean }> = new Map(),
  ) {
    this.values = values;
    this.unknownKeys = unknownKeys;
    this.topLevel = topLevel;
  }

  get<T>(key: string): T | undefined {
    this.asked.add(key);
    return this.values.get(key) as T | undefined;
  }

  /**
   * 적재(`Settings.loadInstallation(this)`)가 끝난 뒤, **아무도 읽지 않은** 최상위 키 — QA1029 CLI-BUG-004.
   *
   * 실측: `{"connectCode":{"profiles":[…],"activeProfileId":"nest"}}` 를 경고 없이 버리고 기본 프로필(127.0.0.1:8000)로
   * API 키를 보냈다(2/2). 그 모양은 이제 읽지만(`collect`), 같은 부류 — 파일은 줬는데 한 줄도 적용되지 않음 — 를 이름으로 알린다.
   *
   * - `ignored`: 읽히지 않은 최상위 키 중 **우리 것으로 보이는 것**만 — 점이 없는 이름(`profile`, `connect`)이다. VS Code
   *   `settings.json` 의 남의 키(`editor.fontSize`, `[python]`)는 점·괄호가 있어 빠진다. `connectCode.` 가지의 오타는
   *   `unknownKeys` 가 이미 알린다.
   * - `nothingApplied`: 최상위 키가 있는데 하나도 읽히지 않았다. 이때는 남의 키까지 포함해 전부 `ignored` 로 준다 —
   *   "설정했는데 기본값으로 돈다" 가 가장 비싼 경우이기 때문이다.
   */
  ignoredTopLevelKeys(): { ignored: string[]; nothingApplied: boolean; connection: string[] } {
    const unread: Array<{ key: string; raw: string; prefixed: boolean }> = [];
    for (const [key, entry] of this.topLevel) {
      const prefix = `${key}.`;
      let read = false;
      for (const asked of this.asked) {
        if (asked === key || asked.startsWith(prefix)) {
          read = true;
          break;
        }
      }
      if (!read) unread.push({ key, ...entry });
    }
    // 키가 하나도 없는 파일(`{}` · `null` · 배열 · 스칼라)도 적용된 것이 없다 (2026-11-04 QA BUG-034, 5/5 기본 서버로 키를 보냈다).
    const nothingApplied = unread.length === this.topLevel.size;
    const ignored = unread
      .filter((entry) => nothingApplied || (!entry.prefixed && !entry.raw.includes(".") && !entry.raw.startsWith("[")))
      .map((entry) => entry.raw);
    /*
     * 읽히지 않은 최상위 키 중 **연결 설정으로 보이는 것** — 그 이름이나 그 아래 키 이름이 프로필 · 주소 · 엔진 · 모델이다(1.7.4 재검증
     * CLI-R-001). 이것이 버려지면 CLI 는 설치 기본 프로필(127.0.0.1:8000)로 API 키를 보낸다 — 부르는 쪽이 실행을 멈출 근거다.
     */
    /*
     * T4 2차 검토 HIGH: 우리 것으로 보이는 키만 본다 — `ignored` 와 같은 기준(점 · 괄호 없는 이름, 또는 `connectCode` 가지). VS Code
     * settings.json 의 남의 키(`cody.autocomplete.advanced.model` · `remote.SSH.server`)는 마지막 마디가 같아도 연결 설정이 아니다.
     * 그리고 파일이 연결(profiles · activeProfileId · engine)을 이미 적용했으면 남은 연결 키는 경고 거리일 뿐 멈출 근거가 아니다 —
     * 키는 파일이 정한 서버로 간다(`appliedConnection`).
     */
    const appliedConnection = ["profiles", "activeProfileId", "engine"].some((key) => this.values.has(key) && this.asked.has(key));
    const connection = appliedConnection ? [] : unread
      .filter((entry) => entry.prefixed || (!entry.raw.includes(".") && !entry.raw.startsWith("[")))
      .filter((entry) => {
        if (CONNECTION_KEY_NAMES.has(lastSegment(entry.key))) return true;
        const prefix = `${entry.key}.`;
        for (const full of this.values.keys()) {
          if (full.startsWith(prefix) && CONNECTION_KEY_NAMES.has(lastSegment(full))) return true;
        }
        return false;
      })
      .map((entry) => entry.raw);
    return { ignored, nothingApplied, connection };
  }

  /** 읽은 키 수. 진단과 시험용. */
  get size(): number {
    return this.values.size;
  }

  /** 키 목록. 시험용. */
  keys(): string[] {
    return [...this.values.keys()].sort();
  }

  /**
   * 파일이 이 절을 **말했는가**.
   *
   * 이것이 왜 필요한가: `Settings.load()` 는 언제나 완전한 설정을 돌려주므로, 파일이
   * 말하지 않은 값도 스키마 기본값으로 채워져 나온다. 그것을 그대로 기준선으로 쓰면
   * **설정 파일을 쓰는 순간 CLI 의 기존 기본값이 조용히 바뀐다**(예: CLI 는 권한 모드를
   * `workspaceWrite` 로 쓰는데 스키마 기본은 그것이 아니다).
   *
   * 그래서 "파일이 말한 절만 파일이 이긴다" 로 한다. 그 판정을 이 함수가 한다.
   */
  has(section: string): boolean {
    if (this.values.has(section)) return true;
    const prefix = `${section}.`;
    for (const key of this.values.keys()) {
      if (key.startsWith(prefix)) return true;
    }
    return false;
  }

  /**
   * 파일에서 읽는다. 파일이 없거나 JSON 이 깨졌으면 **던진다** — `--config` 는 사용자가
   * 명시한 것이므로, 조용히 무시하면 "설정했는데 안 먹는다" 가 된다. 이 저장소가 반복해서
   * 고쳐 온 부류의 결함이다.
   */
  static fromFile(path: string): FileSettingsSource {
    let raw: string;
    try {
      raw = readFileSync(path, "utf8");
    } catch (error) {
      throw new Error(`설정 파일을 읽지 못했습니다: ${path} (${error instanceof Error ? error.message : String(error)})`);
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(stripJsonComments(stripBom(raw)));
    } catch (error) {
      throw new Error(`설정 파일이 올바른 JSON 이 아닙니다: ${path} (${error instanceof Error ? error.message : String(error)})`);
    }
    return FileSettingsSource.fromObject(parsed);
  }

  static fromObject(value: unknown): FileSettingsSource {
    const values = new Map<string, unknown>();
    const prefixed = new Set<string>();
    const topLevel = new Map<string, { raw: string; prefixed: boolean }>();
    if (value && typeof value === "object" && !Array.isArray(value)) {
      collect(value as Record<string, unknown>, "", values, prefixed, false, topLevel);
    }
    return new FileSettingsSource(values, validate(values, prefixed), topLevel);
  }
}

/**
 * 값이 그 키에 맞는지 본다 — Plan 146 (QA 보고서 v45 BUG-001·003).
 *
 * ## 왜 여기까지 왔는가
 *
 * 위의 `fromFile` 머리말이 이미 규율을 적고 있다 — *"조용히 무시하면 '설정했는데 안
 * 먹는다' 가 된다."* 그런데 그 규율이 **파일 수준에서 멈춰 있었다.** 파일이 없으면 던지고
 * JSON 이 깨졌으면 던지는데, 내용은 보지 않았다.
 *
 * 그 틈으로 이것이 나왔다. `permissions.defaultMode` 를 `"readonly"` 로 적으면 — 대문자 O
 * 하나가 틀렸을 뿐인데 — 값이 조용히 버려지고 **더 느슨한 기본값**으로 떨어진다. 경고는
 * 한 줄도 없고 `doctor` 도 말하지 않는다. 읽기 전용으로 잠갔다고 믿는 사용자의 폴더가
 * 수정된다.
 *
 * ## 세 갈래로 나눈다
 *
 * | 키 | 반응 | 왜 |
 * | --- | --- | --- |
 * | 레지스트리가 아는 키 + 잘못된 값 | **던진다** | 안전장치가 조용히 열리는 것보다 낫다. 실패는 눈에 보인다 |
 * | `connectCode.` 인데 모르는 키 | 이름만 남긴다 | 옛 키가 든 파일을 막으면 업데이트가 설정을 깬다 |
 * | 그 밖의 키 | 건드리지 않는다 | `editor.fontSize` 같은 남의 설정이다. 이것을 막으면 "settings.json 을 그대로 붙여넣는다" 는 수용 기준이 깨진다 |
 *
 * 중간 노드(`permissions` 객체 자체)는 레지스트리에 없으므로 자연히 검사에서 빠진다.
 * 그런데 그것을 "모르는 키" 로 신고하면 정상 파일이 매번 경고를 뱉는다 — 그래서 자식을
 * 가진 노드는 신고하지 않는다.
 */
function validate(values: Map<string, unknown>, prefixed: ReadonlySet<string>): string[] {
  const unknown: string[] = [];
  for (const [key, value] of values) {
    const descriptor = findSetting(key);
    if (descriptor) {
      // 정수로 선언된 키의 소수는 던지지 않고 가장 가까운 정수로 읽는다 (2026-10-01, 종합 QA BUG-008). 정수 규칙은
      // 나중에 생겼고, 그 전에 쓴 파일을 업데이트가 막으면 위 표의 두 번째 줄과 같은 사고다. 읽은 값이 범위를 벗어나거나
      // 소수 말고 다른 문제가 있으면 예전처럼 던진다.
      const read = coerceIntegerRead(key, value);
      const problem = settingValueProblem(descriptor, read);
      if (problem) {
        throw new Error(`설정 '${PREFIX}${key}' 의 값이 올바르지 않습니다: ${problem.reason}`);
      }
      if (read !== value) values.set(key, read);
      continue;
    }
    // 사용자가 `connectCode.` 를 달아 준 키만 오타 후보로 본다. 그리고 자식을 가진
    // 중간 노드는 값이 아니라 그릇이므로 제외한다.
    if (!prefixed.has(key)) continue;
    if (hasChild(values, key)) continue;
    unknown.push(key);
  }
  return unknown;
}

function hasChild(values: Map<string, unknown>, key: string): boolean {
  const prefix = `${key}.`;
  for (const candidate of values.keys()) {
    if (candidate.startsWith(prefix)) return true;
  }
  return false;
}

const PREFIX = "connectCode.";

/** 연결(어느 서버로 키를 보내나)을 정하는 키 이름 — 대소문자 무시로 마지막 마디를 본다(`ignoredTopLevelKeys().connection`). */
const CONNECTION_KEY_NAMES = new Set(["profiles", "profile", "activeprofileid", "baseurl", "endpoint", "server", "engine", "model", "apikey"]);

function lastSegment(key: string): string {
  return key.slice(key.lastIndexOf(".") + 1).toLowerCase();
}

/**
 * @param prefixed 사용자가 이 가지에 `connectCode.` 를 명시했는가 — Plan 146.
 *
 * 오타 신고를 **그 가지에만** 한정하기 위해 따라다닌다. 접두사 없는 점 표기는
 * `editor.fontSize` 같은 남의 설정과 구분할 방법이 없어서, 그쪽까지 신고하면 남의 키를
 * 오타라고 부르게 된다.
 */
function collect(
  node: Record<string, unknown>,
  prefix: string,
  out: Map<string, unknown>,
  prefixedKeys: Set<string>,
  prefixed = false,
  topLevel?: Map<string, { raw: string; prefixed: boolean }>,
): void {
  for (const [rawKey, value] of Object.entries(node)) {
    /*
     * QA1029 CLI-BUG-004: 최상위 `"connectCode": { … }` 는 `connectCode.` 접두사의 중첩 표기다. `--help` 가 "nested JSON" 을
     * 받는다고 적는데, 예전에는 이 키를 `connectCode` 라는 이름의 남의 키로 두어 안의 `profiles` 를 한 줄도 읽지 않았다 —
     * 그래서 기본 프로필(127.0.0.1:8000)로 API 키를 보냈다(실측 2/2). 이제 자식을 최상위의 `connectCode.` 가지로 편다.
     */
    if (prefix === "" && rawKey === PREFIX.slice(0, -1) && value && typeof value === "object" && !Array.isArray(value)) {
      /*
       * 같은 키를 평면(`"connectCode.x"` · `"x"`)과 이 중첩이 함께 말하면 **평면이 이긴다** — 키 순서와 무관하다(T4 독립 검토). 평면이
       * 뒤에 오면 그 쓰기가 덮고, 앞에 왔으면 여기서 이미 있는 키를 건너뛴다. 평면을 고르는 이유: VS Code settings.json 이 쓰는 모양이고,
       * 중첩은 같은 파일에 덧붙인 묶음으로 읽는 것이 자연스럽다.
       */
      const nested = new Map<string, unknown>();
      collect(value as Record<string, unknown>, "", nested, prefixedKeys, true, topLevel);
      for (const [key, nestedValue] of nested) {
        if (!out.has(key)) out.set(key, nestedValue);
      }
      continue;
    }
    // VS Code settings.json 을 그대로 받기 위해 접두사를 벗긴다. 최상위에서만 벗긴다 —
    // 중첩 안쪽에 같은 글자가 나오는 것은 접두사가 아니다.
    const stripped = prefix === "" && rawKey.startsWith(PREFIX);
    const key = stripped ? rawKey.slice(PREFIX.length) : rawKey;
    const full = prefix === "" ? key : `${prefix}.${key}`;
    const fromConnectCode = prefixed || stripped;
    if (prefix === "" && topLevel) topLevel.set(full, { raw: prefixed ? `${PREFIX}${rawKey}` : rawKey, prefixed: fromConnectCode });
    // 값을 **먼저** 등록한다. `profiles` 처럼 객체·배열 자체가 값인 키를 잃지 않기 위해서다.
    out.set(full, value);
    if (fromConnectCode) prefixedKeys.add(full);
    if (value && typeof value === "object" && !Array.isArray(value)) {
      collect(value as Record<string, unknown>, full, out, prefixedKeys, fromConnectCode);
    }
  }
}

function stripBom(text: string): string {
  return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
}

/**
 * 주석과 뒤따르는 쉼표를 지운다 — Plan 140.
 *
 * 수용 기준 2 는 "VS Code 의 `settings.json` 을 **그대로** 붙여넣어도 읽힌다" 인데,
 * `JSON.parse` 로는 그것이 거짓이다. VS Code 의 설정 파일은 JSONC 이고 실제로 주석이
 * 흔하다 — 사용자가 자기 파일을 가리켰을 때 가장 먼저 만나는 것이 파싱 오류라면 이 통로는
 * 열려 있다고 말할 수 없다.
 *
 * <b>문자열 안은 건드리지 않는다.</b> 경로 설정에 `//` 가 들어가는 것은 드물지 않고
 * (`http://`, UNC 경로), 그것을 주석으로 지우면 값이 조용히 잘린다 — 오류 없이.
 *
 * 지운 자리는 길이를 보존하지 않고 그냥 비운다. 오류 메시지의 행 번호는 유지되는데
 * (개행을 남기므로) 열 번호는 어긋날 수 있다. 그 대가로 구현이 이 정도로 짧다.
 */
function stripJsonComments(text: string): string {
  let out = "";
  let inString = false;
  let escaped = false;
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (inString) {
      out += char;
      if (escaped) escaped = false;
      else if (char === "\\") escaped = true;
      else if (char === '"') inString = false;
      continue;
    }
    if (char === '"') {
      inString = true;
      out += char;
      continue;
    }
    if (char === "/" && text[index + 1] === "/") {
      while (index < text.length && text[index] !== "\n") index += 1;
      // 개행은 남긴다 — 파싱 오류의 행 번호가 사용자가 보는 파일과 맞아야 한다.
      out += "\n";
      continue;
    }
    if (char === "/" && text[index + 1] === "*") {
      index += 2;
      while (index < text.length && !(text[index] === "*" && text[index + 1] === "/")) {
        if (text[index] === "\n") out += "\n";
        index += 1;
      }
      index += 1;
      continue;
    }
    out += char;
  }
  // 뒤따르는 쉼표. 주석을 지운 **뒤**에 해야 `[1, /* 둘 */]` 같은 모양도 걸린다.
  return out.replace(/,(\s*[}\]])/g, "$1");
}
