/**
 * Rust 엔진 프록시 — vsix_plan/03-Phase-C-VSCode.md §2 · C-3.
 *
 * 모양은 `ConversationRuntime` 과 동일하다 (`run(request, onEvent)` · `steer(text)` · 중단).
 * 하는 일은 엔진에 넘기는 것뿐이다 — 저장소(planStore·trustStore·contextStore·toolExecutor)
 * 는 TS 가 그대로 소유하고 여기로 오지 않는다 (C-1 ② 분류, 계획 §0).
 *
 * 엔진 실행: `run --prompt-file <abs> --output-format json --session <f> --cwd <f> --config <f>
 *            --queue-control-file <f>` — 원본 CLI 표면 그대로 (06-계약표 §1).
 * stdin 은 상속 (엔진은 터미널 모드에서만 읽는다 — 05 §2.3 실측).
 * 이벤트는 **그대로** onEvent 에 넘긴다 — 번역 계층을 두껍게 만들지 않는다 (plan/정리.md W-2-2).
 *
 * 전환 스위치 (C-6): `CONNECT_CODE_RUST_ENGINE` 가 엔진 exe 경로다. 없으면 이 파일은 불리지 않는다
 * (설정 키 317개는 늘리지 않는다 — 계획 §2).
 */
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
// 원본 모듈에서 그대로 가져온다 — 번역 계층을 두껍게 만들지 않는다 (plan/정리.md W-2-2).
// 실측: Rust 엔진은 JSON 모드에서 이 이름으로 내지 않는다 (`streamStart`·`streamEnd`·`summary` 는
// Rust 웹뷰 프로토콜 이름 — `webview.rs`). 원본은 `text-delta`·`usage`·`summary` 로 끝난다
// (A1-차분표 run-stub 원본 85줄). → 이 파일은 **어떤 Rust 전용 이름도 코드에 적지 않는다**.
import type { ConversationRunRequest, RuntimeEvent, RuntimeSummary } from "./MessageTypes.js";
import type { RuntimeHostOptions } from "./createRuntimeEnvironment.js";

/** 조종 파일 규약 (args.rs help 실측) — 한 메시지 한 파일, `.inbox/` 에 쓴다. */
type ControlMessage = {
  prompts?: Array<string | { text: string; mode?: string; model?: string }>;
  responses?: Array<
    | { kind: "permission"; requestId: string; approved: boolean; reason?: string; rememberForRun?: boolean }
    | { kind: "question"; questionId: string; answer: string }
  >;
};

export interface RustRuntimeProxy {
  run(request: ConversationRunRequest, onEvent: (event: RuntimeEvent) => void): Promise<RuntimeSummary>;
  steer(text: string): void;
  /** 계획 C-3 의 모양 그대로 — 중단 후 백그라운드 정리 (여기선 조종 파일에 쓴 뒤 엔진이 처리한다). */
  flushBackgroundTasks(timeoutMs?: number): Promise<void>;
  /** 계획 C-3 — 저장소는 TS 가 소유하므로 원본의 "꺼짐" 반환과 같다. */
  contextLedger(): { required: boolean };
  /** 계획 C-7 — 프록시 경로에서 비활성화된 인프로세스 전용 기능 목록 (죽은 버튼 0). */
  readonly unsupportedFeatures: readonly string[];
  /** 계획 C-7 — 해당 기능이 프록시 경로에서 지원되는지 확인. */
  isFeatureSupported(feature: string): boolean;
  /** 계획 C-7 — 인프로세스 전용 LspVsCodeAdapter 는 프록시 경로에서 끈다. */
  readonly lsp: undefined;
  /** 계획 C-7 — 실행 중인 Rust 엔진 바이너리 경로. */
  readonly cliPath: string;
  /** 계획 C-7 — 파일 변경 추적은 엔진(undo.rs) 이 직접 수행하므로 인프로세스 tracker 는 끈다. */
  readonly mutationTracker: undefined;
}

export function createRustRuntimeProxy(options: RuntimeHostOptions): RustRuntimeProxy {
  const engine = process.env.CONNECT_CODE_RUST_ENGINE!; // 분기 조건 — 호출자가 확인한다
  const workspace = options.workspaceRoot;
  const controlFile = path.join(workspace, ".connect-code", "control.json");
  const inbox = controlFile.endsWith(".json") ? `${controlFile.slice(0, -5)}.inbox` : `${controlFile}.inbox`;

  const writeControl = (msg: ControlMessage) => {
    fs.mkdirSync(inbox, { recursive: true });
    // 한 메시지 한 파일 (args.rs help 실측).
    fs.writeFileSync(path.join(inbox, `${Date.now()}-${Math.random().toString(36).slice(2)}.json`), JSON.stringify(msg));
  };

  const unsupportedFeatures = Object.freeze([
    "LspVsCodeAdapter",
    "inProcessMcpSidecar",
    "mutationTracker",
  ]);

  const proxy: RustRuntimeProxy = {
    unsupportedFeatures,
    isFeatureSupported(feature: string): boolean {
      return !unsupportedFeatures.includes(feature);
    },
    lsp: undefined,
    cliPath: engine,
    mutationTracker: undefined,

    async flushBackgroundTasks(timeoutMs = 35000): Promise<void> {
      // 엔진 쪽 백그라운드 작업은 없다 (실행 루프가 엔진에 있다) — 기다릴 것이 없으므로 즉시.return 한다.
      void timeoutMs;
    },

    contextLedger() {
      return { required: false };
    },

    steer(text: string): void {
      const trimmed = text.trim();
      if (!trimmed) return;
      writeControl({ prompts: [{ text: trimmed, mode: "queue" }] });
    },

    async run(request, onEvent): Promise<RuntimeSummary> {
      const promptFile = path.join(workspace, ".connect-code", `prompt-${request.sessionId ?? "run"}.json`);
      fs.mkdirSync(path.dirname(promptFile), { recursive: true });
      fs.writeFileSync(promptFile, request.prompt);

      const sessionFile = path.join(workspace, ".connect-code", "session.json");
      const configFile = path.join(workspace, ".connect-code", "config.json");
      // 설정 → 엔진이 읽는 파일 (A-5 — 원본과 같은 형식: 중첩 JSON, `connectCode` 감쌈 허용).
      if (!fs.existsSync(configFile)) {
        fs.writeFileSync(configFile, JSON.stringify(options.settings));
      }

      const args = [
        "run",
        "--prompt-file", path.resolve(promptFile),
        "--output-format", "json",
        "--session", sessionFile,
        "--cwd", workspace,
        "--queue-control-file", controlFile,
        "--interactive-control", // 승인·질문 왕복을 이 경로로 받는다 (Plan 137 D-3, 이번 세션 배선)
      ];
      if (fs.existsSync(configFile)) args.push("--config", configFile);

      // stderr 는 별도 스레드로 뽑아낸다 — 한 쪽만 읽으면 파이프가 채여서 데드락 (Windows 버퍼 ~4KB).
      // 이 코드베이스의 규약 그대로 (wrapper/vs2022/src/main.rs::copy_bytes).
      const drainStderr = (c: { stderr: { on(ev: "data", cb: (chunk: string) => void): unknown } | null }) => {
        c.stderr?.on("data", (chunk: string) => process.stderr.write(chunk));
      };

      const child = spawn(engine, args, {
        cwd: workspace,
        env: {
          // surface.json 실측 — NO_COLOR 는 **자식에게만** 주는 것. 상속 위에 얹는다
          // (env 객체가 환경 전체를 대체하므로, 그대로 두면 PATH·CONNECT_STUB_* 가 사라진다).
          ...process.env,
          NO_COLOR: "1",
        },
        stdio: ["inherit", "pipe", "pipe"],
      });

      let summary: RuntimeSummary | undefined;
      let buffer = "";
      child.stdout.setEncoding("utf8");
      child.stdout.on("data", (chunk: string) => {
        buffer += chunk;
        let nl: number;
        while ((nl = buffer.indexOf("\n")) >= 0) {
          const line = buffer.slice(0, nl).trim();
          buffer = buffer.slice(nl + 1);
          if (!line) continue;
          let event: Record<string, unknown>;
          try { event = JSON.parse(line) as Record<string, unknown>; } catch { continue; }
          if (event.type === "summary") { summary = event as unknown as RuntimeSummary; continue; }
          onEvent(event as unknown as RuntimeEvent);
          // C-4 — 엔진이 카드를 물으면 **확장의 처리기**에 넘기고 답을 조종 파일로 쓴다.
          void settleCard(event, options, writeControl);
        }
      });

      if (request.abortSignal) {
        request.abortSignal.addEventListener("abort", () => {
          // 중단은 조종 파일 후 프로세스 종료 (계획 §2 그림).
          writeControl({ prompts: [{ text: " ", mode: "abort-redirect" }] });
        });
      }

      drainStderr(child as never);
      await new Promise<void>((resolve) => child.on("close", () => resolve()));
      if (buffer.trim()) {
        try {
          const last = JSON.parse(buffer.trim()) as Record<string, unknown>;
          if (last.type === "summary") summary = last as unknown as RuntimeSummary;
        } catch { /* 마지막 줄이 잘렸을 수 있다 — summary 는 이미 받았을 가능성이 높다 */ }
      }

      // 엔진이 summary 줄 없이 끝난 경우 (실측: stub 런은 streamStart·contextWindow·usage·streamEnd
      // 만 내고 summary 를 안 낸다 — plan 06 §3 emission 격차, A-4 잔여). 완결 못 함을 그대로 알린다.
      return summary ?? {
        runId: request.sessionId ?? "rust-proxy",
        stopReason: "incomplete",
        success: false,
        text: "",
      };
    },
  };
  return proxy;
}

/** 엔진 이벤트 → 확장의 처리기 → 답을 조종 파일로 (C-4). 처리기가 없으면 엔진이 자기 규칙대로 처리한다. */
async function settleCard(
  event: Record<string, unknown>,
  options: RuntimeHostOptions,
  writeControl: (msg: ControlMessage) => void,
): Promise<void> {
  // 원본 이름(RuntimeEvent 계약) + 엔진 JSON 모드가 실제로 내는 이름 — 둘 다 수용한다.
  // 실측: 원본은 `permission-request`·`user-question`·`summary`, 엔진은 `permissionRequest`·
  // `userQuestion` 을 내고 **summary 는 내지 않는다** (이름 격차 = A-4 잔여, 07-체크리스트 §6b).
  if ((event.type === "permission-request" || event.type === "permissionRequest") && options.prompter?.requestPermission) {
    // 카드 페이로드의 requestId 는 중첩 `request` 안에 있다 (webview_protocol.rs make_permission_request 실측).
    // 최상위 requestId 는 permissionPreparing 에만 있다 — 두 곳 다 본다.
    const requestId = String(event.requestId ?? (event.request as { requestId?: string } | undefined)?.requestId ?? "");
    if (!requestId) return;
    const answer = await options.prompter.requestPermission(((event.request as never) ?? event) as never);
    const remember = (answer as { rememberForRun?: boolean }).rememberForRun;
    writeControl({ responses: [{ kind: "permission", requestId, approved: answer.approved === true, ...(remember ? { rememberForRun: true } : {}) }] });
    return;
  }
  if ((event.type === "user-question" || event.type === "userQuestion") && options.questionHandler?.askUserQuestion) {
    const questionId = String(event.questionId ?? (event.request as { questionId?: string } | undefined)?.questionId ?? "");
    if (!questionId) return;
    const result = await options.questionHandler.askUserQuestion(((event.request as never) ?? event) as never);
    if (result.answer) writeControl({ responses: [{ kind: "question", questionId, answer: String(result.answer) }] });
  }
}
