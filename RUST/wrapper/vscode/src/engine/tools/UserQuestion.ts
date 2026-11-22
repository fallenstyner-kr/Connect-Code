export interface UserQuestionPrompt {
  questionId: string;
  toolCallId: string;
  question: string;
  choices?: string[];
  defaultAnswer?: string;
  input: unknown;
  /**
   * 호출한 쪽이 `user-question` 사건을 이미 냈다(도구 경로의 `ToolExecutor`). 사건을 대신 내 주는 핸들러(`CliQuestionHandler`)는
   * 이 값이 참이면 다시 내지 않는다. 게이트 · 계획 · 슬래시처럼 핸들러를 직접 부르는 쪽은 사건을 내지 않으므로 비어 있다
   * (2026-11-09 3차 QA R3-001: 조종 채널 호스트가 보지 못하는 질문에 상한까지 기다렸다).
   */
  announced?: boolean;
}

export interface UserQuestionResult {
  answered: boolean;
  answer?: string;
  reason: string;
  source?: "user" | "cli-answer" | "host" | "auto-default" | "inferred";
}

export interface UserQuestionHandler {
  askUserQuestion(prompt: UserQuestionPrompt): Promise<UserQuestionResult>;
}

/** 호스트가 질문 만료를 예외로 알렸는가(데스크톱 `QUESTION_EXPIRED` · 무인 실행 `QUESTION_UNATTENDED`, 2026-11-04 QA BUG-020). */
export function isQuestionExpiry(error: unknown): boolean {
  const code = error && typeof error === "object" ? (error as { code?: unknown }).code : undefined;
  const text = typeof code === "string" ? code : error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return /\bQUESTION_(?:EXPIRED|UNATTENDED)\b/.test(text);
}

/** 만료를 "답 없음" 으로 읽는다 — 부르는 쪽의 `!answered` 갈래가 그대로 처리한다. 다른 예외는 그대로 던진다. */
export function unansweredIfExpired(error: unknown): UserQuestionResult {
  if (isQuestionExpiry(error)) return { answered: false, reason: "The question expired without an answer." };
  throw error;
}

export function parseUserQuestionInput(input: unknown): Pick<UserQuestionPrompt, "question" | "choices" | "defaultAnswer" | "input"> {
  const record = input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
  const question = typeof record.question === "string" && record.question.trim() ? record.question.trim() : "Input required.";
  const choices = Array.isArray(record.choices) ? record.choices.filter((choice): choice is string => typeof choice === "string" && choice.length > 0) : undefined;
  const defaultAnswer = typeof record.defaultAnswer === "string" ? record.defaultAnswer : typeof record.default === "string" ? record.default : undefined;
  return { question, choices: choices && choices.length > 0 ? choices : undefined, defaultAnswer, input };
}
