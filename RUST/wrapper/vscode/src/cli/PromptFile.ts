// Log contract: reads one host-provided file; emits no logs. Failures surface as CliArgumentError (exit 2, stderr).
import { lstat, readFile } from "node:fs/promises";
import * as path from "node:path";
import { CliArgumentError } from "./CliArgs.js";

/**
 * `run --prompt-file <path>` — 호스트가 프롬프트를 명령줄 밖으로 넘기는 통로 (2026-11-04 QA BUG-010).
 *
 * Windows 명령줄은 약 32K자가 끝이라 VS2022 에서 33000자 프롬프트 · 40KB 첨부가 "파일 이름이나 확장명이 너무 깁니다" 로 실행되지 않았다(실제 DLL 4/4).
 * 환경변수도 같은 길이 제한이 있다. 큰 입력을 파일로 받는 `--attach-input` 과 같은 자리다.
 *
 * 호스트 전용이다 — 도움말에 없고, 지우는 것도 호스트의 일이다(`PromptFile.cs`). 여기서 지우지 않는 이유: 사람이 손으로 준 경로의 파일을 지우면 안 되고, 이름으로 가르는 규칙을 하나 더 두고 싶지 않다.
 */

/** C# `PromptFile.MaxChars`(16,000,000 자)의 UTF-8 최악 크기보다 넉넉하다. 호스트가 먼저 말로 거절하므로 여기는 잘못 준 파일을 막는 바닥이다. */
export const MAX_PROMPT_FILE_BYTES = 64 * 1024 * 1024;

/**
 * `run -` — 프롬프트를 표준 입력에서 읽는다(4차 QA, 명령줄 32K자 한계의 사람용 우회).
 *
 * 끝(EOF)까지 읽고, 상한을 넘으면 그 즉시 읽기를 멈추고 거절한다(무한 입력이 메모리를 채우지 않게). 터미널이면 EOF 가 오지 않아 영원히 기다리므로 읽지 않고 안내한다.
 * UTF-8 BOM 은 벗기고, UTF-16LE BOM(PowerShell 5 의 `>` 로 만든 파일)은 UTF-16 으로 읽는다. 그 밖에 UTF-8 이 아닌 입력은 글자를 깨뜨려 보내지 않고 거절한다.
 */
export async function readPromptStream(
  stream: {
    isTTY?: boolean;
    on(event: string, listener: (value?: unknown) => void): unknown;
    off(event: string, listener: (value?: unknown) => void): unknown;
  },
  maxBytes: number = MAX_PROMPT_FILE_BYTES,
): Promise<string> {
  if (stream.isTTY) {
    throw new CliArgumentError("`run -` reads the prompt from standard input, but standard input is a terminal. Pipe or redirect text into it (for example: type prompt.txt | connect-code-cli run -), or use --prompt-file <absolute path>.");
  }
  const chunks: Uint8Array[] = [];
  let size = 0;
  await new Promise<void>((resolve, reject) => {
    const cleanup = (): void => {
      stream.off("data", onData);
      stream.off("end", onEnd);
      stream.off("error", onError);
    };
    const onData = (chunk?: unknown): void => {
      const bytes = typeof chunk === "string" ? new TextEncoder().encode(chunk) : chunk as Uint8Array;
      size += bytes.length;
      if (size > maxBytes) {
        cleanup();
        reject(new CliArgumentError(`standard input is too large (over ${maxBytes} bytes).`));
        return;
      }
      chunks.push(bytes);
    };
    const onEnd = (): void => { cleanup(); resolve(); };
    const onError = (): void => { cleanup(); reject(new CliArgumentError("standard input could not be read.")); };
    stream.on("data", onData);
    stream.on("end", onEnd);
    stream.on("error", onError);
  });
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.length;
  }
  const utf16 = bytes.length >= 2 && bytes[0] === 0xff && bytes[1] === 0xfe;
  let text: string;
  try {
    text = new TextDecoder(utf16 ? "utf-16le" : "utf-8", { fatal: true }).decode(bytes);
  } catch {
    throw new CliArgumentError("standard input is not valid UTF-8 text. Save the text as UTF-8 (or UTF-16 with a BOM) and try again.");
  }
  return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
}

export async function readPromptFile(file: string): Promise<string> {
  if (!path.isAbsolute(file)) throw new CliArgumentError("--prompt-file must be an absolute path.");
  // 링크를 따라가지 않는다: 호스트는 자기가 만든 일반 파일만 넘긴다. 다른 것이면 잘못 준 값이다.
  const stats = await lstat(file).catch(() => undefined);
  if (!stats) throw new CliArgumentError("--prompt-file does not exist.");
  if (!stats.isFile()) throw new CliArgumentError("--prompt-file must be a regular file.");
  if (stats.size > MAX_PROMPT_FILE_BYTES) throw new CliArgumentError(`--prompt-file is too large (over ${MAX_PROMPT_FILE_BYTES} bytes).`);
  const text = await readFile(file, "utf8").catch(() => {
    throw new CliArgumentError("--prompt-file could not be read.");
  });
  return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
}
