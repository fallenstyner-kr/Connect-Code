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
import type { PermissionPromptRequest } from "../permissions/PermissionPrompter.js";
import type { PermissionScope } from "../permissions/PermissionPolicy.js";

/** 조종 파일 규약 (args.rs help 실측) — 한 메시지 한 파일, `.inbox/` 에 쓴다. */
type ControlMessage = {
  prompts?: Array<string | { text: string; mode?: string; model?: string }>;
  responses?: Array<
    // W-2(코드감사 2026-12-03 3차): `remember` = "항상 허용". 엔진은 이 값이 true 일 때만
    // 자기 `trust.json`(`<작업공간>/.connect-code/trust.json`)에 규칙을 남긴다 (`control.rs` · `p16_admission.rs`).
    | { kind: "permission"; requestId: string; approved: boolean; reason?: string; rememberForRun?: boolean; remember?: boolean }
    | { kind: "question"; questionId: string; answer: string }
  >;
};

/**
 * W-4(코드감사 2026-12-03 3차): 대화마다 엔진 세션 파일을 따로 둔다.
 *
 * 예전에는 모든 대화가 `<작업공간>/.connect-code/session.json` 하나를 썼다. 그래서 New Chat 이나
 * 대화 전환을 해도 엔진은 이전 대화 기록을 계속 모델에 보냈다. 확장의 `FileSessionStore` 는 대화를
 * `<id>.json` 으로 구분한다 — 같은 id 로 이름을 지어 둘이 같은 대화를 가리키게 한다.
 * TS 저장소 폴더(`~/.connect-code/sessions`)에는 쓰지 않는다 — 엔진 파일은 형식이 달라 그 목록을 깨뜨린다.
 * id 가 없으면 예전 파일 그대로다.
 */
export function engineSessionFileFor(workspace: string, sessionId: string | undefined): string {
  const safe = (sessionId ?? "").replace(/[^A-Za-z0-9._-]/g, "_").replace(/^\.+/, "");
  if (!safe) return path.join(workspace, ".connect-code", "session.json");
  return path.join(workspace, ".connect-code", "sessions", `${safe}.json`);
}

/** 엔진 `provider.rs::image_mime_for_path` 가 그림으로 읽는 확장자. */
const ENGINE_IMAGE_EXTENSIONS = new Set([".png", ".jpg", ".jpeg", ".webp", ".gif"]);

/**
 * W-6(코드감사 2026-12-03 3차): 첨부 그림을 엔진이 아는 표식으로 프롬프트에 붙인다.
 *
 * 엔진은 사용자 메시지 안의 `[Attachment: <경로>]` 를 찾아 그 파일을 읽고 그림 블록으로 바꾼다
 * (`provider.rs::expand_vision_messages`, `ui-attach` 가 내는 것과 같은 표식). 그림은 호출자
 * (`PromptAttachments.stageImageAttachment`)가 이미 디스크에 저장해 두었으므로 경로만 붙이면 된다.
 * 엔진이 그림으로 읽지 못하는 확장자(bmp 등)는 돌려주어 호출자가 안내하게 한다.
 */
export function promptWithImageMarkers(
  prompt: string,
  images: ReadonlyArray<{ path: string }> | undefined,
): { prompt: string; skipped: string[] } {
  const markers: string[] = [];
  const skipped: string[] = [];
  for (const image of images ?? []) {
    const file = image?.path;
    if (!file) continue;
    if (ENGINE_IMAGE_EXTENSIONS.has(path.extname(file).toLowerCase())) markers.push(`[Attachment: ${path.resolve(file)}]`);
    else skipped.push(file);
  }
  return { prompt: markers.length ? `${prompt}\n\n${markers.join("\n")}` : prompt, skipped };
}

/**
 * W-8(코드감사 2026-12-03 3차): 답이 없을 때 엔진에 보낼 글.
 *
 * 엔진은 빈 답을 유효한 답으로 받지 않는다 (`p16_admission.rs::parse_one_response`, trim 후 빈 문자열 거절).
 * 그래서 예전처럼 아무것도 안 쓰거나 빈 답을 쓰면 엔진은 `CARD_WAIT_MS`(5분) 동안 기다렸다.
 * 인프로세스 런타임은 같은 경우 도구를 "답 없음" 으로 끝낸다 — 그 뜻을 글로 전한다.
 */
export function questionControlAnswer(result: { answered?: boolean; answer?: unknown; reason?: string }): string {
  const answer = typeof result.answer === "string" ? result.answer : result.answer === undefined || result.answer === null ? "" : String(result.answer);
  if (answer.trim()) return answer;
  const reason = (result.reason ?? "").trim() || "The user canceled the question.";
  return `(No answer: ${reason})`;
}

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
      // W-7(코드감사 2026-12-03 3차): 엔진 `summary` 줄에는 `runId` 가 없고, 매 실행마다 오는 다른
      // 식별자도 없다 (`incompleteRun.runId` 는 실패한 일부 실행에서만, 그것도 summary 뒤에 온다).
      // 그래서 이 실행의 id 를 여기서 한 번 만들고 번역한 이벤트와 summary 에 같이 싣는다 —
      // 인프로세스 런타임처럼 `event.runId === summary.runId` 가 되고, 실행마다 다르다.
      const runId = `${request.sessionId ?? "rust-proxy"}:${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
      const safeSession = (request.sessionId ?? "run").replace(/[^a-zA-Z0-9_-]/g, "_");
      const promptFile = path.join(workspace, ".connect-code", `prompt-${safeSession}.json`);
      fs.mkdirSync(path.dirname(promptFile), { recursive: true });
      const attached = promptWithImageMarkers(request.prompt, request.promptImages);
      fs.writeFileSync(promptFile, attached.prompt);
      if (attached.skipped.length > 0) {
        // 조용히 버리지 않는다 — 엔진이 그림으로 못 읽는 형식임을 화면에 알린다.
        onEvent({
          type: "status",
          timestamp: new Date().toISOString(),
          runId,
          updateKey: "vision",
          message: `Rust engine mode cannot send these images to the model (supported: png, jpeg, webp, gif): ${attached.skipped.map((f) => path.basename(f)).join(", ")}`,
        });
      }

      const sessionFile = engineSessionFileFor(workspace, request.sessionId);
      fs.mkdirSync(path.dirname(sessionFile), { recursive: true });
      const configFile = path.join(workspace, ".connect-code", "config.json");
      // 설정 → 엔진이 읽는 파일 (A-5 — 원본과 같은 형식: 중첩 JSON, `connectCode` 감쌈 허용).
      // SH-05(코드감사 2026-12-01): `existsSync` 로 "없을 때만" 썼다 — 최초 1회 생성 이후
      // VS Code 에서 바꾼 설정이 이 파일에 전혀 반영되지 않았다. 매 실행마다 최신
      // `options.settings` 로 덮어쓴다.
      fs.writeFileSync(configFile, JSON.stringify(options.settings));

      const args = [
        "run",
        "--prompt-file", path.resolve(promptFile),
        "--output-format", "json",
        "--session", sessionFile,
        "--cwd", workspace,
        "--config", configFile,
        "--queue-control-file", controlFile,
        "--interactive-control", // 승인·질문 왕복을 이 경로로 받는다 (Plan 137 D-3, 이번 세션 배선)
      ];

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
      let childExited = false;
      let spawnError: Error | undefined;
      // SX-2(코드감사 2026-12-02): spawn 자체가 실패하면(바이너리 경로 오류 등) Node 는
      // 'error' 이벤트를 낸다 — 리스너가 없으면 uncaught exception 으로 확장 호스트가 죽는다.
      child.on("error", (err: Error) => {
        spawnError = err;
        childExited = true;
      });
      child.on("close", () => { childExited = true; });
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
          if (event.type === "summary") { summary = withRunId(event, runId); continue; }
          // LB-4(코드감사 2026-12-02 2차): 엔진 웹뷰 프로토콜 → RuntimeEvent 번역. 대응이 없는
          // 제어성 메시지(streamStart 등)는 `undefined` 로 건너뛴다.
          const translated = translateEngineEventToRuntimeEvent(event, runId);
          if (translated) onEvent(translated);
          // C-4 — 엔진이 카드를 물으면 **확장의 처리기**에 넘기고 답을 조종 파일로 쓴다.
          // SX-4(코드감사 2026-12-02): settleCard 가 던지는 예외를 그냥 흘리면(unhandled
          // rejection) 이 호스트 프로세스엔 전역 핸들러가 없어 조용히 사라지거나 프로세스가 죽는다.
          settleCard(event, options, writeControl).catch((err) => {
            process.stderr.write(`[rust-proxy] settleCard failed: ${err instanceof Error ? err.message : String(err)}\n`);
          });
        }
      });

      let abortCleanup: (() => void) | undefined;
      if (request.abortSignal) {
        // SH-05(코드감사 2026-12-01): `addEventListener`만 걸면 (1) 이 코드에 닿기 전에
        // 이미 중단된 신호는 다시는 "abort" 이벤트를 내지 않아 영원히 못 보고, (2) 조종
        // 파일에 쓴 뒤에도 유예 시간 뒤 강제 종료가 없어 엔진이 행(hang)이면
        // `child.on("close")`가 영원히 안 온다.
        let killTimer: ReturnType<typeof setTimeout> | undefined;
        const onAbort = () => {
          writeControl({ prompts: [{ text: " ", mode: "abort-redirect" }] });
          if (!killTimer) {
            killTimer = setTimeout(() => {
              if (!childExited) child.kill();
            }, 2000);
            killTimer.unref?.();
          }
        };
        if (request.abortSignal.aborted) {
          onAbort();
        } else {
          request.abortSignal.addEventListener("abort", onAbort, { once: true });
          abortCleanup = () => {
            request.abortSignal?.removeEventListener("abort", onAbort);
            if (killTimer) clearTimeout(killTimer);
          };
        }
      }

      drainStderr(child as never);
      // SX-2: 'error'(spawn 실패)만 나고 'close' 가 전혀 오지 않는 경우도 있으므로 둘 다에서 풀어준다.
      try {
        await new Promise<void>((resolve) => {
          child.on("close", () => resolve());
          child.on("error", () => resolve());
        });
      } finally {
        abortCleanup?.();
      }
      if (buffer.trim()) {
        try {
          const last = JSON.parse(buffer.trim()) as Record<string, unknown>;
          if (last.type === "summary") summary = withRunId(last, runId);
        } catch { /* 마지막 줄이 잘렸을 수 있다 — summary 는 이미 받았을 가능성이 높다 */ }
      }

      if (spawnError) {
        return {
          runId,
          stopReason: "provider_error",
          success: false,
          text: `Failed to start engine (${engine}): ${spawnError.message}`,
        };
      }

      // 엔진이 summary 줄 없이 끝난 경우 (실측: stub 런은 streamStart·contextWindow·usage·streamEnd
      // 만 내고 summary 를 안 낸다 — plan 06 §3 emission 격차, A-4 잔여). 완결 못 함을 그대로 알린다.
      return summary ?? {
        runId,
        stopReason: "incomplete",
        success: false,
        text: "",
      };
    },
  };
  return proxy;
}

/**
 * LB-4(코드감사 2026-12-02 2차): 엔진이 stdout 에 내는 줄은 **웹뷰 프로토콜**(HostToWebview,
 * `webview_protocol.rs`)이지 `RuntimeEvent`(`MessageTypes.ts`, in-process 런타임이 쓰는 kebab-case
 * 계약)가 아니다. `run()`은 이걸 "그대로 onEvent 에 넘긴다"고 되어 있었지만 실은 이름과 모양이
 * 전혀 다르다 — `forwardRuntimeEvent`(유일한 소비자)의 `switch(event.type)`는 kebab-case만 알아서
 * 엔진 이벤트가 전부 조용히 버려졌다(스트리밍·도구카드·권한/질문카드 전부 무응답).
 *
 * 여기서 `RuntimeEvent` 모양으로 번역해 둔다 — 그래야 `forwardRuntimeEvent`뿐 아니라
 * `SidebarChatProvider.run()` 콜백의 인라인 검사(`event.type === "text-delta"` 등, chunks·lastTool·
 * lastError·execLog 집계)도 같이 동작한다. 엔진 쪽 JSON 은 `runId`/`timestamp` 를 싣지 않으므로
 * 이 실행의 세션 id 와 수신 시각으로 채운다 — 정렬·표시에는 충분하다.
 */
/**
 * W-7(코드감사 2026-12-03 3차): 엔진 `summary` 줄에 이 실행의 id 를 채운다. 엔진이 언젠가 `runId` 를
 * 실어 보내면 그것을 그대로 쓴다.
 */
export function withRunId(raw: Record<string, unknown>, runId: string): RuntimeSummary {
  const engineRunId = typeof raw.runId === "string" && raw.runId.trim() ? raw.runId : undefined;
  return { ...raw, runId: engineRunId ?? runId } as unknown as RuntimeSummary;
}

export function translateEngineEventToRuntimeEvent(raw: Record<string, unknown>, runId: string): RuntimeEvent | undefined {
  const timestamp = new Date().toISOString();
  const base = { runId, timestamp };
  const type = String(raw.type ?? "");

  switch (type) {
    case "streamChunk":
      return { ...base, type: "text-delta", text: String(raw.value ?? "") };
    case "reasoningChunk":
      return { ...base, type: "reasoning-delta", text: String(raw.value ?? "") };
    case "usage":
      return {
        ...base,
        type: "usage",
        usage: { inputTokens: raw.inputTokens as number | undefined, outputTokens: raw.outputTokens as number | undefined },
      };
    case "toolStart": {
      const toolUse = (raw.toolUse as { id?: string; name?: string; input?: unknown } | undefined) ?? {};
      return { ...base, type: "tool-call", toolCallId: String(toolUse.id ?? ""), name: String(toolUse.name ?? ""), input: toolUse.input };
    }
    case "toolEnd": {
      const toolUse = (raw.toolUse as { id?: string; name?: string } | undefined) ?? {};
      const toolCallId = String(raw.toolUseId ?? toolUse.id ?? "");
      const result = (raw.result as { ok?: boolean; content?: unknown; data?: unknown; error?: unknown; refused?: unknown; policyDenied?: unknown } | undefined) ?? {};
      const ok = raw.ok !== false && result.ok !== false;
      const name = String(toolUse.name ?? raw.name ?? "");
      if (ok) {
        return { ...base, type: "tool-result", toolCallId, name, result: result.data ?? result.content };
      }
      const message = String(result.error ?? result.content ?? "");
      // W-5(코드감사 2026-12-03 3차, QA1029 VSCODE-R2-001 재발): 엔진은 실행 전에 막힌 도구에
      // `refused: true` 를 단다 (`webview.rs::tool_error_was_not_run`). 그런데 그 때 `data` 는 구조화
      // 결과가 아니라 `{message}` 뿐이다. 그것을 `result` 로 넘기면 `toolErrorWasNotRun` 이 "실행됨" 으로
      // 읽어 "Exit: unknown / 실행 실패" 셸 카드를 그렸다. 거절이면 `result` 를 비우고 `policyDenied` 를 단다 —
      // `toolErrorWasNotRun` 이 보는 두 칸이다.
      const policyDenied = typeof result.policyDenied === "string" && result.policyDenied ? result.policyDenied : undefined;
      if (result.refused === true || policyDenied) {
        return { ...base, type: "tool-error", toolCallId, name, message, policyDenied: policyDenied ?? "refused" };
      }
      return {
        ...base,
        type: "tool-error",
        toolCallId,
        name,
        message,
        result: result.data,
      };
    }
    case "permissionRequest": {
      const request = (raw.request as Record<string, unknown> | undefined) ?? raw;
      const toolUse = (request.toolUse as { name?: string; input?: unknown } | undefined) ?? {};
      return {
        ...base,
        type: "permission-request",
        requestId: String(request.requestId ?? ""),
        tool: String(toolUse.name ?? ""),
        reason: String(request.reason ?? ""),
        critical: request.critical === true,
        // W-2: 엔진이 "기억할 수 없음" 이라고 하면 카드가 "항상 허용" 을 숨기게 넘긴다 (예전엔 여기서 버려졌다).
        ...(request.cannotRemember === true ? { cannotRemember: true } : {}),
        input: toolUse.input,
        runScope: typeof request.allowAlwaysScope === "string" ? (request.allowAlwaysScope as string) : undefined,
      };
    }
    case "permissionResolved":
      return {
        ...base,
        type: "permission-result",
        requestId: String(raw.requestId ?? ""),
        tool: "",
        approved: raw.decision !== "deny",
        reason: "",
      };
    case "userQuestion": {
      const q = (raw.event as Record<string, unknown> | undefined) ?? raw;
      const requestId = String(q.requestId ?? "");
      return {
        ...base,
        type: "user-question",
        questionId: requestId,
        toolCallId: requestId,
        question: String(q.question ?? ""),
        choices: q.options as string[] | undefined,
        defaultAnswer: q.defaultAnswer as string | undefined,
        input: undefined,
      };
    }
    case "userQuestionCanceled":
      return {
        ...base,
        type: "user-answer",
        questionId: String(raw.requestId ?? ""),
        toolCallId: String(raw.requestId ?? ""),
        answered: false,
        reason: "canceled",
      };
    case "error":
      return { ...base, type: "error", message: String(raw.message ?? ""), fatal: true };
    case "retry": {
      const e = (raw.event as Record<string, unknown> | undefined) ?? raw;
      return { ...base, type: "retry", attempt: Number(e.attempt ?? 0), message: String(e.errorSummary ?? ""), maxAttempts: e.total as number | undefined };
    }
    // 아래는 엔진도 RuntimeEvent 와 같은 type 이름을 쓰지만 `{type, event:{...}}` 로 한 겹
    // 더 감싼다(웹뷰가 바로 펼쳐 쓰는 모양) — 평평하게 펴기만 하면 된다.
    case "progress":
    case "recovery":
    case "contextWindow":
    case "promptDelivery":
    case "failure":
    case "taskState":
    case "agentStatus":
    case "laneEvent":
    case "userMessage":
    case "goal":
    case "plan":
    case "status": {
      const e = (raw.event as Record<string, unknown> | undefined) ?? {};
      return { ...base, type, ...e } as unknown as RuntimeEvent;
    }
    default:
      // streamStart·permissionPreparing·permissionDenied·permissionCanceled·slashResult·
      // finalAnswer·streamEnd·queue·focusInput·incompleteRun·attachment·modelsList·init 등은
      // `RuntimeEvent` 에 대응이 없다 — 웹뷰 카드가 아니라 프로토콜 제어용이므로 건너뛴다.
      return undefined;
  }
}

/**
 * LB-1(코드감사 2026-12-02): 엔진의 `tool:<name>[:cmd:<prefix>|:exact:<cmd>|:<path>]` 형태
 * 문자열 scope(`trust.rs::tool_scope_for_input` 실측)를 TS `PermissionScope` 객체로 되살린다.
 * 완벽한 역변환은 아니지만(예: workspaceOnly 는 엔진이 안 보내 추정), "Allow Always" 클릭 시
 * `permissionScopeFrom` 이 `undefined.tool` 로 죽지 않게 하는 것이 목적이다.
 */
function parseEngineScope(raw: unknown, toolName: string): PermissionScope {
  const scopeStr = typeof raw === "string" ? raw : "";
  const m = scopeStr.match(/^tool:([^:]+)(?::(.*))?$/);
  if (!m) return { tool: toolName, workspaceOnly: true };
  const [, tool, rest] = m;
  if (rest === undefined) return { tool, workspaceOnly: true };
  if (tool === "bash") {
    if (rest.startsWith("cmd:")) return { tool, commandPrefix: rest.slice(4) };
    if (rest.startsWith("exact:")) return { tool, commandPrefix: rest.slice(6) };
    return { tool, workspaceOnly: true };
  }
  return { tool, pathPrefix: rest, workspaceOnly: true };
}

/**
 * LB-1: 엔진 `permissionRequest` 이벤트(`event.request`)를 실제 프롬프터가 기대하는
 * `PermissionPromptRequest` 모양으로 바꾼다. userQuestion 쪽의 기존 변환(SH-05)과 같은 이유다.
 */
function permissionRequestFromEngineEvent(event: Record<string, unknown>, requestId: string): PermissionPromptRequest {
  const raw = (event.request as Record<string, unknown> | undefined) ?? event;
  const toolUse = (raw.toolUse as { id?: string; name?: string; input?: unknown } | undefined) ?? {};
  const tool = String(toolUse.name ?? "");
  const critical = raw.critical === true;
  return {
    requestId,
    tool,
    input: toolUse.input,
    decision: {
      state: "ask",
      reason: String(raw.reason ?? raw.detail ?? ""),
      critical,
      suggestedScope: parseEngineScope(raw.allowAlwaysScope, tool),
    },
  };
}

/** 엔진 이벤트 → 확장의 처리기 → 답을 조종 파일로 (C-4). 처리기가 없으면 엔진이 자기 규칙대로 처리한다. */
export async function settleCard(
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
    // LB-1(코드감사 2026-12-02): `webview_protocol.rs::make_permission_request` 가 내는 모양은
    // `{requestId, reason, detail, critical, cannotRemember, allowAlwaysScope, toolUse:{id,name,input}}`
    // 인데, 실제 프롬프터(`PermissionPromptRequest`)가 기대하는 모양은
    // `{requestId, tool, input, decision:{state,reason,critical,suggestedScope}}` 다. `tool`·`decision`
    // 필드가 아예 없어 그대로 넘기면 프롬프터가 `request.decision.critical` 등을 읽는 순간 TypeError —
    // userQuestion 쪽(바로 아래)은 이미 같은 방식으로 변환하는데 permission 쪽만 빠져 있었다.
    const permRequest = permissionRequestFromEngineEvent(event, requestId);
    const answer = await options.prompter.requestPermission(permRequest);
    const rememberForRun = answer.rememberForRun === true;
    // W-2(코드감사 2026-12-03 3차): "항상 허용" 은 `remember: true` 로 엔진에 넘겨야 엔진이 자기 trust.json 에
    // 남긴다. 예전에는 이 값이 빠져 "항상 허용" 이 다음 실행에서 또 물었다(죽은 버튼). 엔진이 "기억할 수 없음"
    // (`cannotRemember`)이라고 한 요청은 넘기지 않는다 — 숨겨진 사이드바의 QuickPick 은 그 표식을 모른다.
    const rawRequest = (event.request as Record<string, unknown> | undefined) ?? event;
    const remember = answer.approved === true && answer.remember === true && rawRequest.cannotRemember !== true && rawRequest.critical !== true;
    writeControl({
      responses: [{
        kind: "permission",
        requestId,
        approved: answer.approved === true,
        ...(rememberForRun ? { rememberForRun: true } : {}),
        ...(remember ? { remember: true } : {}),
      }],
    });
    return;
  }
  if ((event.type === "user-question" || event.type === "userQuestion") && options.questionHandler?.askUserQuestion) {
    // SH-05(코드감사 2026-12-01): 엔진이 실제로 내는 모양은 `permissionRequest`와 다르다 —
    // `webview_protocol.rs::make_user_question`는 `requestId`/`question`/`options`/
    // `defaultAnswer` 를 `event.request` 가 아니라 **`event.event`** 아래 둔다. 이 코드가
    // `event.request`·`questionId`만 찾아 항상 빈 문자열로 조기 return 했던 탓에
    // 질문마다 아무도 답하지 않아 엔진이 `CARD_WAIT_MS`(5분) 내내 멈췄다.
    const nested = (event.event as Record<string, unknown> | undefined) ?? (event.request as Record<string, unknown> | undefined) ?? event;
    const questionId = String(nested.requestId ?? nested.questionId ?? event.questionId ?? "");
    if (!questionId) return;
    const choices = (nested.options as string[] | undefined) ?? (nested.choices as string[] | undefined) ?? [];
    const defaultAnswer = (nested.defaultAnswer as string | undefined) ?? undefined;
    const result = await options.questionHandler.askUserQuestion({
      questionId,
      toolCallId: questionId,
      question: String(nested.question ?? ""),
      choices,
      defaultAnswer,
      input: undefined,
    } as never);
    // W-8(코드감사 2026-12-03 3차): 취소 · 빈 답에도 반드시 응답을 쓴다 (`questionControlAnswer` 머리말).
    writeControl({ responses: [{ kind: "question", questionId, answer: questionControlAnswer(result) }] });
  }
}
