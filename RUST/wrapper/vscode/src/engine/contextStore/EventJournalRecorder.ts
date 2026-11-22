/**
 * run 한 번의 사건 → 세션 이벤트 — Plan 171 §4 · §7 구독 (a)·(b).
 *
 * 원천은 `RuntimeEvent` 흐름 하나(+ 슬래시의 plan/goal 사건 + 호스트가 아는 사용자 동작)다. 실행 로그를 다시 파싱하지 않는다(D-13).
 * `observe` 는 동기 · 던지지 않는다 — run 을 늦추거나 멈추지 않고 저널 버퍼에만 넣는다.
 *
 * | RuntimeEvent | 이벤트 |
 * |---|---|
 * | run 시작 / 끝 | `run_started` / `run_ended`, 실패 종료(stopReason)는 `blocker_opened`(`run:<사유>`), 다음 성공 run 이 해소 |
 * | 실제 사용자 턴(원장 sync 뒤 ID) | `user_prompt`, 규칙 문장마다 `rule_set`(§4.3) — `isRealUserTurn` 이고 원장 `origin` 이 `client` 일 때만 |
 * | `tool-call` | `tool_started`(P3) |
 * | `permission-request` / `-result` | `approval_requested` / `approval_resolved`(+ 출처가 `user` 면 `user_decision`) |
 * | `tool-result` | 도구별: bash → `test_run` · blocker 해소 · `git_changed` · `env_changed`, read_file → `file_read`, todo_write → task, 질문 카드(`source` user · host) → `user_decision`, 위임 도구 → `subagent_result`, `context_restore` → `restore_requested`, 그 밖 `tool_completed` |
 * | `tool-error` | `tool_failed` + 서명(§4.7)의 `blocker_opened`(bash: test · compile · `cmd:`, 그 밖: 같은 `tool:` 키 두 번째 실패) |
 * | 슬래시 `plan` / `goal` | 상태 전이마다 `task_created` / `task_updated` / `task_completed`(§4.4 완료 증거) |
 *
 * 사용자 결정은 실제 사용자 턴의 메시지 ID 또는 사용자 UI 동작(승인 버튼 요청 ID · 질문 카드)이 있을 때만 만든다. 출처가 없는 승인은
 * `auto-policy` 로 읽는다(거짓 사용자 결정 금지 — §4.6). 민감 경로를 다루는 bash 결과는 `restricted` 로 기록하고 명령 글을 싣지 않는다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 저널 기록 실패는 `EventJournal.diagnostics()` 로만 드러나고, 런타임이 run 당 1회 상태 사건으로 알린다.
 */
import type { ChatMessage } from "../../providers/types.js";
import { isRealUserTurn } from "../runtime/SyntheticTurn.js";
import type { RuntimeEvent } from "../runtime/MessageTypes.js";
import { originOf } from "./MessageLedger.js";
import type { EventJournal, EventCandidate, SnapshotRenderMeta } from "./EventJournal.js";
import type { CompactionJournalPort } from "../runtime/ContextPreflight.js";
import { bashSignal, commandKey, compileSignature, gitStateChange, isEnvInstallCommand, sha256Hex, testSignature, toolKey } from "./EventSignals.js";
import { GOAL_COMPLETED_BY_COMPLETION_VERIFICATION, GOAL_COMPLETED_BY_VERIFIER } from "../runtime/GoalPrompt.js";
import { LONG_TEXT_MAX } from "./eventSchemas.js";
import { commandPathTokens, isSensitiveTarget, workspaceRelativeTarget } from "./LedgerRedaction.js";
import { extractUserRules, userTypedSpan } from "./RuleExtractor.js";

/** 실패로 보는 run 종료 사유 — 사용자가 멈춘 것 · 승인 · 입력을 기다리는 것은 문제가 아니다. */
const FAILED_STOP_REASONS = new Set(["provider_error", "context_budget_exceeded", "max_iterations", "tool_error", "empty_response", "incomplete", "context_overflow", "error", "timeout"]);
/** 검색 · 읽기 계열(§4.1 `tool_completed` P3). */
const DELEGATE_TOOLS = new Set(["delegate_task", "multi_agent"]);

export interface RunJournalOptions {
  journal: EventJournal;
  sessionId: string;
  runId: string;
  workspaceRoot: string;
  /** `contextStore.journal.extractRules`. */
  extractRules: boolean;
  runPurpose?: string;
  platform?: NodeJS.Platform;
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : undefined;
}

function text(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function short(value: string, max = 300): string {
  return value.length > max ? `${value.slice(0, max)}…` : value;
}

/** 실패 테스트 식별자의 상한(리뷰 M-1). */
export const TEST_IDENTIFIER_MAX = 120;

/**
 * 도구 출력에서 뽑은 실패 테스트 식별자 — 식별자에 쓰이는 문자(글자 · 숫자 · 공백 · `_.:/\-#@[]()<>=,'"`)만 남기고 공백을 접어 120자까지. 도구 출력은
 * 비신뢰 데이터라 이 글이 지시처럼 읽히지 않게 스냅샷이 따로 인용 · 표시한다(리뷰 M-1).
 */
export function testIdentifierOf(raw: string): string {
  const kept = raw.replace(/[^\p{L}\p{N}\s_.:/\\\-#@[\]()<>=,'"]/gu, "").replace(/\s+/g, " ").trim();
  return kept.length > TEST_IDENTIFIER_MAX ? kept.slice(0, TEST_IDENTIFIER_MAX) : kept;
}

export class RunJournal {
  private readonly toolCalls = new Map<string, { name: string; input: unknown }>();
  /** 같은 `tool:` 키의 이번 run 실패 수 — 두 번째부터 blocker(§4.1 "같은 도구 연속 실패"). */
  private readonly toolFailures = new Map<string, number>();
  /** 이번 run 에 파일 변경 · 테스트 통과가 있었나(§4.4 완료 증거). */
  private changedFiles = false;
  private testsPassed = false;
  /** `run_ended` 를 남겼다 — 그 뒤 사건은 받지 않는다(리뷰 L-4). */
  private closed = false;
  private ended = false;
  private readonly platform: NodeJS.Platform;

  constructor(private readonly options: RunJournalOptions) {
    this.platform = options.platform ?? process.platform;
  }

  get sessionId(): string {
    return this.options.sessionId;
  }

  get runId(): string {
    return this.options.runId;
  }

  private add(candidate: Omit<EventCandidate, "sessionId" | "runId"> & { runId?: string }): void {
    // 리뷰 L-4: `run_ended` 를 남긴 뒤의 사건은 이 run 의 기록이 아니다(늦게 도착한 도구 결과 · 다른 run 의 사건이 끝난 run 에 붙지 않게).
    if (this.closed) return;
    this.options.journal.enqueue({ sessionId: this.options.sessionId, runId: this.options.runId, ...candidate });
  }

  started(): void {
    this.add({ eventType: "run_started", actor: "system", data: this.options.runPurpose ? { runPurpose: this.options.runPurpose.slice(0, 64) } : {}, occurrenceId: `run:${this.options.runId}:start` });
  }

  /**
   * run 시작 sync 뒤의 새 사용자 턴(§4.1 `user_prompt` · `rule_set`). 실제 사용자 턴(`isRealUserTurn`)이고 원장 `origin` 이 `client` 이며
   * 원장 ID 가 있을 때만 — 계획 단계 프롬프트 · 합성 턴 · 압축 앵커는 원천이 아니다(V-27).
   */
  userPrompt(message: ChatMessage, typedSpan?: { start: number; end: number }): void {
    try {
      if (!isRealUserTurn(message) || originOf(message) !== "client") return;
      const messageId = typeof message.id === "string" && message.id.length > 0 ? message.id : undefined;
      if (!messageId) return;
      const content = typeof message.content === "string" ? message.content : "";
      const bytes = Buffer.byteLength(content, "utf8");
      // 리뷰 H-1: 사용자가 친 글만 "user said" 다 — 첨부 본문(VSIX · CLI 의 `Attached files:` 뒤, 데스크톱의 앞 블록)은 요청 · 규칙이 아니다.
      const span = userTypedSpan(content, typedSpan);
      const typed = content.slice(span.start, span.end);
      if (!typed.trim()) return;
      const stored = typed.length > LONG_TEXT_MAX ? typed.slice(0, LONG_TEXT_MAX) : typed;
      this.add({
        eventType: "user_prompt", actor: "user",
        data: { text: stored, bytes, ...(stored.length < typed.length ? { truncated: true } : {}) },
        sourceMessageIds: [messageId], occurrenceId: `msg:${messageId}`,
      });
      if (!this.options.extractRules) return;
      for (const rule of extractUserRules(content, span)) {
        this.add({
          eventType: "rule_set", actor: "user",
          data: { text: rule.text, spanStart: rule.spanStart, spanEnd: rule.spanEnd, normalizedHash: rule.normalizedHash },
          sourceMessageIds: [messageId], occurrenceId: `msg:${messageId}:rule:${rule.normalizedHash}`,
        });
      }
    } catch {
      // 기록은 run 을 멈추지 않는다.
    }
  }

  /** 구독 (a) — run 의 emit 클로저에서 `onEvent` 옆에 부른다. 동기 · 던지지 않는다. */
  observe(event: RuntimeEvent): void {
    try {
      this.observeNow(event);
    } catch {
      // 관찰자는 예외를 삼킨다(§7).
    }
  }

  private observeNow(event: RuntimeEvent): void {
    switch (event.type) {
      case "tool-call": {
        this.toolCalls.set(event.toolCallId, { name: event.name, input: event.input });
        this.add({ eventType: "tool_started", actor: "tool", data: { tool: event.name.slice(0, 128) }, toolCallId: event.toolCallId, occurrenceId: `tool:${this.options.runId}:${event.toolCallId}:start` });
        return;
      }
      case "permission-request": {
        this.add({
          eventType: "approval_requested", actor: "system",
          data: { requestId: event.requestId.slice(0, 500), tool: event.tool.slice(0, 128), ...(event.critical ? { critical: true } : {}) },
          ...(this.toolCallIdOf(event.requestId) ? { toolCallId: this.toolCallIdOf(event.requestId)! } : {}),
          occurrenceId: `perm:${event.requestId}:request`,
        });
        return;
      }
      case "permission-result": {
        const source = event.decisionSource ?? (event.requestId.endsWith(":trusted") ? "stored-rule" : "auto-policy");
        const toolCallId = event.toolCallId ?? this.toolCallIdOf(event.requestId);
        this.add({
          eventType: "approval_resolved", actor: source === "user" ? "user" : "system",
          data: { requestId: event.requestId.slice(0, 500), tool: event.tool.slice(0, 128), approved: event.approved, decisionSource: source },
          ...(toolCallId ? { toolCallId } : {}),
          occurrenceId: `perm:${event.requestId}:result`,
        });
        if (source === "user") {
          const target = toolCallId ? this.targetOf(toolCallId) : "";
          this.add({
            eventType: "user_decision", actor: "user",
            data: { kind: "approval", text: `user ${event.approved ? "approved" : "denied"} ${event.tool}${target ? ` ${target}` : ""}`.slice(0, 500), requestId: event.requestId.slice(0, 500), approved: event.approved },
            occurrenceId: `ui:${event.requestId}`,
          });
        }
        return;
      }
      case "tool-result": {
        this.onToolResult(event.toolCallId, event.name, event.result, true);
        return;
      }
      case "tool-error": {
        this.onToolResult(event.toolCallId, event.name, event.result, false, event.message, event.policyDenied);
        return;
      }
      case "plan":
      case "goal": {
        this.slashEvent(event);
        return;
      }
      default:
        return;
    }
  }

  /** `<runId>:<toolCallId>:trusted|permission:<n>` → toolCallId. */
  private toolCallIdOf(requestId: string): string | undefined {
    const match = /^[^:]+:(.+?):(?:trusted|permission:\d+)$/.exec(requestId);
    return match?.[1];
  }

  /** 승인 대상(경로 · 명령 정규형)의 짧은 표시. 민감 경로면 빈 글. */
  private targetOf(toolCallId: string): string {
    const call = this.toolCalls.get(toolCallId);
    const input = record(call?.input);
    if (!input) return "";
    const target = text(input.path) ?? text(input.file_path) ?? text(input.filePath);
    if (target) return this.sensitive(target) ? "" : workspaceRelativeTarget(target, { workspaceRoot: this.options.workspaceRoot, platform: this.platform }).slice(0, 200);
    const command = text(input.command);
    if (command) return this.commandSensitive(command) ? "" : commandKey(command).slice(4, 204);
    return "";
  }

  private sensitive(target: string): boolean {
    try {
      return isSensitiveTarget(target, { workspaceRoot: this.options.workspaceRoot, platform: this.platform });
    } catch {
      return true;
    }
  }

  private commandSensitive(command: string): boolean {
    return commandPathTokens(command).some((token) => this.sensitive(token));
  }

  /** 도구 입력이 민감 경로를 가리키는가(경로 별칭 · 명령 — `targetOf` 와 같은 대상). 판정 실패는 민감. */
  private inputSensitive(input: unknown): boolean {
    const record_ = record(input);
    if (!record_) return false;
    for (const key of ["path", "file_path", "filePath", "target", "source", "destination", "from", "to"]) {
      const value = text(record_[key]);
      if (value && this.sensitive(value)) return true;
    }
    const command = text(record_.command) ?? text(record_.cmd);
    return command ? this.commandSensitive(command) : false;
  }

  private onToolResult(toolCallId: string, name: string, result: unknown, ok: boolean, message?: string, policyDenied?: string): void {
    const call = this.toolCalls.get(toolCallId);
    const input = call?.input;
    const base = { toolCallId, runId: this.options.runId };
    const artifactIds = artifactIdsOf(result);
    if (name === "bash" || name === "shell") {
      this.onBash(toolCallId, record(input), record(result), ok, artifactIds);
      return;
    }
    if (!ok) {
      // 리뷰 M-2: 민감 경로를 다루던 도구의 실패 글(예: edit_file 의 "가장 가까운 줄" 본문)은 그 파일의 내용이다 — restricted, 글 없이.
      const restricted = this.inputSensitive(input);
      const safeMessage = message && !restricted ? short(message, 500) : undefined;
      this.add({
        ...base, eventType: "tool_failed", actor: "tool",
        data: { tool: name.slice(0, 128), ...(policyDenied ? { classification: "denied" } : {}), ...(safeMessage ? { message: safeMessage } : {}) },
        sourceArtifactIds: artifactIds, occurrenceId: `tool:${this.options.runId}:${toolCallId}:failed`, ...(restricted ? { restricted: true } : {}),
      });
      if (policyDenied) return;
      const key = toolKey(name, input);
      const count = (this.toolFailures.get(key) ?? 0) + 1;
      this.toolFailures.set(key, count);
      if (count >= 2) {
        this.add({
          ...base, eventType: "blocker_opened", actor: "tool",
          data: { signature: key, text: `${name} keeps failing${safeMessage ? `: ${short(safeMessage, 200)}` : ""}`, kind: "tool" },
          sourceArtifactIds: artifactIds, occurrenceId: `blocker:${this.options.runId}:${toolCallId}:${key}`, ...(restricted ? { restricted: true } : {}),
        });
      }
      return;
    }
    // 성공 — 같은 `tool:` 키 blocker 해소.
    const key = toolKey(name, input);
    this.toolFailures.delete(key);
    this.resolveIfOpen(key, `tool:${this.options.runId}:${toolCallId}`, toolCallId);
    const content = record(result);
    if (name === "read_file") {
      const target = text(record(input)?.path) ?? "";
      if (target) {
        const restricted = this.sensitive(target);
        this.add({
          ...base, eventType: "file_read", actor: "tool",
          data: { path: workspaceRelativeTarget(target, { workspaceRoot: this.options.workspaceRoot, platform: this.platform }).slice(0, 1024) },
          sourceArtifactIds: artifactIds, occurrenceId: `tool:${this.options.runId}:${toolCallId}:read`, ...(restricted ? { restricted: true } : {}),
        });
        return;
      }
    }
    if (name === "ask_user_question" && content) {
      const source = text(content.source);
      const answer = text(content.answer);
      // §4.6: `user` · `host`(VS2022 웹뷰의 조종 채널 답)만 사용자 결정 — `cli-answer` · `auto-default` · `inferred` 는 아니다.
      if (answer !== undefined && (source === "user" || source === "host")) {
        this.add({
          ...base, eventType: "user_decision", actor: "user",
          data: { kind: "question", text: `user answered: ${short(answer, 400)}`, requestId: (text(content.questionId) ?? `${this.options.runId}:${toolCallId}:question`).slice(0, 500) },
          occurrenceId: `ui:${text(content.questionId) ?? `${this.options.runId}:${toolCallId}:question`}`,
        });
      }
      this.completed(name, toolCallId);
      return;
    }
    if (name === "todo_write" && content && Array.isArray(content.items)) {
      this.onTodos(content.items, toolCallId);
      this.completed(name, toolCallId);
      return;
    }
    if (DELEGATE_TOOLS.has(name)) {
      this.onSubagent(result, toolCallId);
      this.completed(name, toolCallId);
      return;
    }
    if (name === "context_restore") {
      const restoreInput = record(input);
      const artifactId = text(restoreInput?.artifactId);
      const messageId = text(restoreInput?.messageId);
      if (artifactId || messageId) {
        this.add({
          ...base, eventType: "restore_requested", actor: "agent",
          data: { ...(artifactId ? { artifactId: artifactId.slice(0, 64) } : {}), ...(messageId ? { messageId: messageId.slice(0, 128) } : {}) },
          occurrenceId: `tool:${this.options.runId}:${toolCallId}:restore`,
        });
        return;
      }
    }
    this.completed(name, toolCallId);
  }

  private completed(name: string, toolCallId: string): void {
    this.add({ eventType: "tool_completed", actor: "tool", data: { tool: name.slice(0, 128) }, toolCallId, occurrenceId: `tool:${this.options.runId}:${toolCallId}:done` });
  }

  /** bash 결과(§4.1 test_run · git_changed · env_changed · §4.7 서명). 민감 경로를 다루면 명령 글 없이 restricted. */
  private onBash(toolCallId: string, input: Record<string, unknown> | undefined, result: Record<string, unknown> | undefined, ok: boolean, artifactIds: string[]): void {
    // 종료 코드를 모르는 결과(`Select-Object -First` 가 앞 명령을 멈춘 PowerShell 파이프, 2026-10-29)는 성공도 실패도 아니다.
    // 아래는 `ok` 를 종료 코드 0 으로 읽으므로, 그대로 두면 열린 blocker 를 닫고 시험 통과로 적는다.
    if (result?.exitCodeUnknown === true) {
      this.add({ eventType: "tool_completed", actor: "tool", data: { tool: "bash" }, toolCallId, sourceArtifactIds: artifactIds, occurrenceId: `tool:${this.options.runId}:${toolCallId}:done` });
      return;
    }
    const command = text(input?.command) ?? text(result?.command) ?? "";
    const restricted = this.commandSensitive(command);
    const exitCode = typeof result?.exitCode === "number" ? result.exitCode : ok ? 0 : undefined;
    const gate = record(result?.gate);
    const signal = bashSignal({
      command,
      stdout: text(result?.stdout) ?? "",
      stderr: text(result?.stderr) ?? "",
      ...(exitCode !== undefined ? { exitCode } : {}),
      ...(text(gate?.classification) ? { gateClassification: text(gate?.classification)! } : {}),
      workspaceRoot: this.options.workspaceRoot,
    });
    const key = restricted ? `cmd:${sha256Hex(command).slice(0, 16)}` : signal.commandKey;
    const base = { toolCallId, sourceArtifactIds: artifactIds, ...(restricted ? { restricted: true } : {}) };
    const occurrence = `tool:${this.options.runId}:${toolCallId}`;
    const succeeded = ok && (exitCode === undefined || exitCode === 0);
    if (signal.test) {
      this.add({
        ...base, eventType: "test_run", actor: "tool",
        data: {
          ...(signal.test.passed !== undefined ? { passed: signal.test.passed } : {}),
          ...(signal.test.failed !== undefined ? { failed: signal.test.failed } : {}),
          failedTests: restricted ? [] : signal.test.failedTests.slice(0, 50).map(testIdentifierOf).filter((name) => name.length > 0),
          commandKey: key, ...(exitCode !== undefined ? { exitCode } : {}), runner: signal.test.runner,
        },
        occurrenceId: `${occurrence}:test`,
      });
    }
    if (succeeded) {
      if (signal.test && (signal.test.failed ?? 0) === 0) this.testsPassed = true;
      // 같은 명령 키의 성공(종료 코드 0, 실패 0)이 그 명령이 연 blocker 를 모두 닫는다 — 부분 실행(다른 키)은 닫지 않는다(§4.7).
      if (!signal.test || (signal.test.failed ?? 0) === 0) this.resolveCommand(key, occurrence, toolCallId);
      if (!restricted) {
        const git = gitStateChange(command);
        if (git) {
          this.add({ ...base, eventType: "git_changed", actor: "tool", data: { subcommand: git.subcommand, ...(git.ref ? { ref: git.ref } : {}), commandHash: sha256Hex(commandKey(command)).slice(0, 32) }, occurrenceId: `${occurrence}:git` });
        }
        if (isEnvInstallCommand(command)) {
          this.add({ ...base, eventType: "env_changed", actor: "tool", data: { kind: "install", command: commandKey(command).slice(4, 504) }, occurrenceId: `${occurrence}:env` });
        }
      }
      this.completed("bash", toolCallId);
      return;
    }
    // 실패 — tool_failed + 서명(§4.7 우선순위: test > compile > cmd).
    this.add({
      ...base, eventType: "tool_failed", actor: "tool",
      data: { tool: "bash", classification: signal.classification, ...(exitCode !== undefined ? { exitCode } : {}) },
      occurrenceId: `${occurrence}:failed`,
    });
    if (exitCode === undefined && !ok && result === undefined) return;
    const failedTests = signal.test?.failedTests ?? [];
    if (signal.test && failedTests.length > 0) {
      for (const raw of failedTests.slice(0, 20)) {
        // 리뷰 M-1: 실패 테스트 "식별자" 는 도구 출력에서 온 비신뢰 글이다 — 식별자 문자만 · 120자까지(스냅샷은 따로 인용 · 표시한다).
        const identifier = testIdentifierOf(raw);
        if (!identifier) continue;
        const signature = testSignature(signal.test.runner, identifier);
        this.add({ ...base, eventType: "blocker_opened", actor: "tool", data: { signature: restricted ? `test:${sha256Hex(signature).slice(0, 16)}` : signature, text: restricted ? "test failed" : `test failed: ${identifier}`, kind: "test", commandKey: key }, occurrenceId: `${occurrence}:blocker:${signature}` });
      }
      return;
    }
    if (signal.compile && signal.compile.length > 0) {
      for (const entry of signal.compile.slice(0, 20)) {
        const signature = compileSignature(entry);
        this.add({ ...base, eventType: "blocker_opened", actor: "tool", data: { signature: restricted ? `compile:${sha256Hex(signature).slice(0, 16)}` : signature, text: restricted ? "compile error" : `compile error ${entry.code} in ${entry.target}`, kind: "compile", commandKey: key }, occurrenceId: `${occurrence}:blocker:${signature}` });
      }
      return;
    }
    this.add({ ...base, eventType: "blocker_opened", actor: "tool", data: { signature: key, text: restricted ? "command failed" : `command failed (exit ${exitCode ?? "?"}): ${key.slice(4, 204)}`, kind: "cmd", commandKey: key }, occurrenceId: `${occurrence}:blocker:${key}` });
  }

  /** 같은 명령 키가 연 열린 blocker 들을 닫는다. */
  private resolveCommand(key: string, occurrence: string, toolCallId: string): void {
    const state = this.options.journal.liveState(this.options.sessionId);
    for (const blocker of state.openBlockers) {
      if (blocker.signature === key || blocker.commandKey === key) {
        this.add({ eventType: "blocker_resolved", actor: "tool", data: { signature: blocker.signature, resolution: "fixed", evidence: `exit 0: ${key}`.slice(0, 500) }, toolCallId, occurrenceId: `${occurrence}:resolve:${blocker.signature}` });
      }
    }
  }

  private resolveIfOpen(signature: string, occurrence: string, toolCallId: string): void {
    const state = this.options.journal.liveState(this.options.sessionId);
    if (!state.openBlockers.some((blocker) => blocker.signature === signature)) return;
    this.add({ eventType: "blocker_resolved", actor: "tool", data: { signature, resolution: "fixed" }, toolCallId, occurrenceId: `${occurrence}:resolve:${signature}` });
  }

  /** todo_write(§4.4) — 완료 주장은 같은 run 의 파일 변경 · 테스트 통과가 있을 때만 `task_completed`, 아니면 `task_updated(claimed-complete)`. */
  private onTodos(items: unknown[], toolCallId: string): void {
    const live = this.options.journal.liveState(this.options.sessionId);
    items.slice(0, 50).forEach((item, index) => {
      const entry = record(item);
      if (!entry) return;
      const content = text(entry.content) ?? text(entry.title) ?? text(entry.text) ?? "";
      const status = (text(entry.status) ?? "pending").toLowerCase().slice(0, 32);
      const id = `todo:${(text(entry.id) ?? (content ? sha256Hex(content).slice(0, 12) : String(index))).slice(0, 100)}`;
      const known = live.activeTasks.find((task) => task.id === id);
      const evidence = [...(this.changedFiles ? ["file-change"] : []), ...(this.testsPassed ? ["tests-passed"] : [])];
      const data = { taskId: id, text: short(content, 500), status, source: "todo", ...(evidence.length > 0 ? { evidence } : {}) };
      const occurrence = `tool:${this.options.runId}:${toolCallId}:todo:${id}:${status}`;
      if (status === "completed" || status === "done") {
        if (evidence.length > 0) this.add({ eventType: "task_completed", actor: "agent", data, toolCallId, occurrenceId: occurrence });
        else this.add({ eventType: "task_updated", actor: "agent", data: { ...data, status: "claimed-complete" }, toolCallId, occurrenceId: occurrence });
        return;
      }
      if (known && known.status === status) return;
      this.add({ eventType: known ? "task_updated" : "task_created", actor: "agent", data, toolCallId, occurrenceId: occurrence });
    });
  }

  /** 위임 도구의 결과 → 부모 저널의 `subagent_result`(§4.1 — 작업자 run 자체는 저장소 꺼짐). */
  private onSubagent(result: unknown, toolCallId: string): void {
    const entries: Record<string, unknown>[] = [];
    const top = record(result);
    if (top && typeof top.taskId === "string") entries.push(top);
    for (const key of ["results", "tasks"]) {
      const list = top?.[key];
      if (Array.isArray(list)) for (const item of list) if (record(item) && typeof record(item)!.taskId === "string") entries.push(record(item)!);
    }
    for (const entry of entries.slice(0, 20)) {
      const taskId = String(entry.taskId).slice(0, 200);
      const report = record(entry.report);
      const changed = Array.isArray(report?.changedFiles) ? (report!.changedFiles as unknown[]).filter((file): file is string => typeof file === "string").slice(0, 50) : undefined;
      this.add({
        eventType: "subagent_result", actor: "system",
        data: {
          taskId,
          output: (text(entry.output) ?? text(entry.message) ?? "").slice(0, 500),
          ...(changed ? { changedFiles: changed } : {}),
          ...(text(report?.tests) ? { tests: text(report?.tests)!.slice(0, 500) } : {}),
          success: entry.status === "completed",
        },
        toolCallId, occurrenceId: `tool:${this.options.runId}:${toolCallId}:subagent:${taskId}`,
      });
    }
  }

  /**
   * 구독 (b) — 슬래시 `plan` · `goal` 사건(§7). 상태가 바뀔 때마다 task 이벤트. 완료는 증거(§4.4 · 리뷰 M-4): plan 단계는 그 단계 실행의 실제
   * 변경(`workEvidence`) 또는 검증 단계일 때, goal 은 verifier · 완료 검증을 통과한 완료일 때. 증거가 없으면 `task_updated(claimed-complete)`.
   */
  slashEvent(event: RuntimeEvent): void {
    try {
      if (event.type === "plan") {
        const live = this.options.journal.liveState(this.options.sessionId);
        const phases = Array.isArray(event.phases) ? event.phases : [];
        for (const phase of phases.slice(0, 50)) {
          const id = `plan:${event.planId ?? "plan"}:${phase.id ?? phase.index}`;
          const status = (phase.status ?? "pending").toLowerCase().slice(0, 32);
          const known = live.activeTasks.find((task) => task.id === id);
          if (known && known.status === status) continue;
          const title = phase.title ?? event.objective ?? `phase ${phase.index + 1}`;
          const data = { taskId: id.slice(0, 500), text: short(title, 500), status, source: "plan" };
          const occurrence = `plan:${event.planId ?? ""}:${phase.id ?? phase.index}:${status}`;
          if (status === "completed") {
            // 리뷰 M-4: 증거는 그 단계의 것만 — 단계 실행의 실제 변경(`workEvidence`) 또는 검증 단계의 통과. 세션 전체의 파일 · 테스트 · 결정이 아니다.
            const evidence = phase.workEvidence === true ? ["phase-work"] : phase.kind === "verification" ? ["phase-verification"] : [];
            this.add({ eventType: evidence.length > 0 ? "task_completed" : "task_updated", actor: "system", data: evidence.length > 0 ? { ...data, evidence } : { ...data, status: "claimed-complete" }, occurrenceId: occurrence });
          } else {
            this.add({ eventType: known ? "task_updated" : "task_created", actor: "system", data, occurrenceId: occurrence });
          }
        }
        return;
      }
      if (event.type === "goal") {
        const id = `goal:${event.goalId ?? "goal"}`;
        const status = event.status.toLowerCase().slice(0, 32);
        const live = this.options.journal.liveState(this.options.sessionId);
        const known = live.activeTasks.find((task) => task.id === id);
        if (known && known.status === status) return;
        // 리뷰 M-4: goal 의 완료 증거는 verifier · 완료 검증 통과뿐이다(그 경로의 고정 결과 문구로 안다 — 검증기 없는 자동 완료 · 검토 승인은 주장 완료).
        const verified = status === "completed" && (event.message.endsWith(GOAL_COMPLETED_BY_VERIFIER) || event.message.endsWith(GOAL_COMPLETED_BY_COMPLETION_VERIFICATION));
        // 재검토 N-1: 검증된 완료(task_completed) 뒤 같은 goal 의 완료 사건이 상수가 아닌 문구로 다시 오면(상태 메아리) 작업을 되살리지 않는다.
        if (status === "completed" && !verified && this.options.journal.taskCompleted(this.options.sessionId, id)) return;
        const data = { taskId: id.slice(0, 500), text: short(event.objective ?? event.message, 500), status: status === "completed" && !verified ? "claimed-complete" : status, source: "goal", ...(verified ? { evidence: ["goal-verified"] } : {}) };
        const occurrence = `goal:${event.goalId ?? ""}:${status}:${event.iteration ?? 0}`;
        this.add({ eventType: verified ? "task_completed" : known ? "task_updated" : "task_created", actor: "system", data, occurrenceId: occurrence });
      }
    } catch {
      // 기록은 실행을 멈추지 않는다.
    }
  }

  /** 되돌리기 체크포인트의 파일 항목(§4.1 file_written · file_deleted — `RunUndoManager.commit` 결과). */
  undoFiles(files: ReadonlyArray<{ path: string; before?: { exists?: boolean; sha256?: string }; after?: { exists?: boolean; sha256?: string } }>): void {
    for (const file of files.slice(0, 200)) {
      if (typeof file.path !== "string" || file.path.length === 0) continue;
      const deleted = file.after?.exists === false;
      const restricted = this.sensitive(file.path);
      this.changedFiles = true;
      this.add({
        eventType: deleted ? "file_deleted" : "file_written", actor: "tool",
        data: {
          path: workspaceRelativeTarget(file.path, { workspaceRoot: this.options.workspaceRoot, platform: this.platform }).slice(0, 1024),
          ...(typeof file.before?.sha256 === "string" ? { beforeSha256: file.before.sha256.slice(0, 64) } : {}),
          ...(typeof file.after?.sha256 === "string" ? { afterSha256: file.after.sha256.slice(0, 64) } : {}),
        },
        occurrenceId: `undo:${this.options.runId}:${file.path}:${file.after?.sha256 ?? "x"}`,
        ...(restricted ? { restricted: true } : {}),
      });
    }
  }

  /** 파일 변경이 있었다는 사실만(되돌리기 추적 밖의 쓰기 도구 성공) — 완료 증거용. 이벤트는 만들지 않는다. */
  noteMutation(): void {
    this.changedFiles = true;
  }

  /** run 종료(§4.1 run_ended · 실패 종료 blocker) — 버퍼를 기록한다. 두 번 불려도 한 번만. */
  async end(stopReason: string): Promise<void> {
    if (this.ended) return;
    this.ended = true;
    try {
      const reason = stopReason.slice(0, 64) || "unknown";
      const signature = `run:${reason}`;
      const live = this.options.journal.liveState(this.options.sessionId);
      if (FAILED_STOP_REASONS.has(reason)) {
        this.add({ eventType: "blocker_opened", actor: "system", data: { signature, text: `the run stopped: ${reason}`, kind: "run" }, occurrenceId: `run:${this.options.runId}:blocker` });
      } else if (reason === "final_answer") {
        for (const blocker of live.openBlockers) {
          if (blocker.signature.startsWith("run:")) this.add({ eventType: "blocker_resolved", actor: "system", data: { signature: blocker.signature, resolution: "fixed", evidence: "a later run finished" }, occurrenceId: `run:${this.options.runId}:resolve:${blocker.signature}` });
        }
      }
      this.add({ eventType: "run_ended", actor: "system", data: { stopReason: reason }, occurrenceId: `run:${this.options.runId}:end` });
      this.closed = true;
      await this.options.journal.flush();
    } catch {
      // 기록 실패는 진단으로만.
    }
  }

  get hasEnded(): boolean {
    return this.ended;
  }
}

/**
 * 압축 진입점(§6.3 — 일곱 곳)에 넘길 저널 옵션. 저장소 · 저널이 켜져 있지 않거나 세션이 없으면 빈 객체(압축 호출이 수정 전과 같다 — D-14).
 * 저널이 켜져 있는데 열 수 없으면 `journalRequired` 만(체크포인트 강등을 상태 문구로 남긴다).
 */
export function compactionJournalOptions(
  handle: { active: boolean; journalEnabled: boolean; settings?: { resume?: { inject?: boolean } }; journal(): EventJournal | undefined; resolvedClientInstanceId(): string | undefined } | undefined,
  sessionId: string | undefined,
  render: () => SnapshotRenderMeta,
  runId?: string,
): { journal?: CompactionJournalPort; journalRequired?: boolean } {
  if (!handle?.active || !sessionId) return {};
  const journal = handle.journalEnabled ? handle.journal() : undefined;
  if (!journal) return handle.journalEnabled ? { journalRequired: true } : {};
  const client = handle.resolvedClientInstanceId();
  const pendingInjection = client !== undefined && handle.settings?.resume?.inject !== false;
  return {
    journal: {
      checkpointBeforeCompaction: async () => {
        await journal.checkpoint(sessionId, "pre-compact", { render: render(), ...(client ? { clientInstanceId: client } : {}), pendingInjection });
      },
      compressionCommitted: (summaryId: string) => {
        journal.enqueue({ sessionId, ...(runId ? { runId } : {}), eventType: "compression_committed", actor: "system", data: { method: "capsule", summaryId: summaryId.slice(0, 128) }, occurrenceId: `summary:${summaryId}` });
      },
    },
  };
}

/**
 * 되돌리기 체크포인트 커밋 결과를 저널에 싣는다(§4.1 `file_written` · `file_deleted` — 원천은 `RunUndoManager.commit`). 호스트(CLI · VSIX ·
 * 데스크톱)가 커밋 직후 부른다. 저널이 꺼져 있거나(손잡이 없음 · `journal()` 없음) 바뀐 파일이 없으면 아무것도 하지 않는다. 던지지 않는다.
 */
export async function journalUndoCheckpoint(
  handle: { journal(): EventJournal | undefined } | undefined,
  checkpoint: { sessionId: string; runId?: string; id: string; workspaceRoot: string; files: ReadonlyArray<{ path: string; before?: { exists?: boolean; sha256?: string }; after?: { exists?: boolean; sha256?: string } }> } | undefined,
): Promise<void> {
  try {
    if (!handle || !checkpoint || checkpoint.files.length === 0) return;
    const journal = handle.journal();
    if (!journal) return;
    const recorder = new RunJournal({ journal, sessionId: checkpoint.sessionId, runId: checkpoint.runId ?? `undo:${checkpoint.id}`, workspaceRoot: checkpoint.workspaceRoot, extractRules: false });
    recorder.undoFiles(checkpoint.files);
    await journal.flush();
  } catch {
    // 기록 실패는 진단으로만.
  }
}

/** 결과의 게이트 아티팩트 ID(구조화 필드 `gate.original` · `gate.others` 만 — 글 속 `art_…` 는 믿지 않는다, 166 §7 규칙 14). */
function artifactIdsOf(result: unknown): string[] {
  const gate = record(record(result)?.gate);
  if (!gate) return [];
  const out: string[] = [];
  for (const candidate of [gate.original, ...(Array.isArray(gate.others) ? gate.others : [])]) {
    const id = text(record(candidate)?.artifactId);
    if (id && /^art_[A-Za-z0-9_]{1,80}$/.test(id)) out.push(id);
  }
  return out.slice(0, 10);
}
