/**
 * 도구가 원본을 흘리는 통로 — Plan 169 §5.3 · §6.3.
 *
 * 1단계 구현(§6.3): **원시 바이트를 디스크에 먼저 쓰지 않는다.** 받은 조각을 메모리에 붙잡아 두고(참조만 — bash 는 execFile 이 받은
 * 같은 Buffer 조각을 넘기므로 복사가 아니다), 게이트가 도구 결과가 정해진 뒤 한 번에 민감 판정 → 디코딩 → `redactSecretValues` →
 * 안전한 저장본만 blob 으로 확정한다. 민감 경로의 원문은 임시 파일로도 남지 않는다.
 *
 * - 상한: 한 호출의 모든 스트림 합계 `toolOutput.maxRawArtifactMiB`(기본 100 MiB). 넘는 바이트는 붙잡지 않고 `truncatedRaw:true`
 *   ("원본도 잘렸음") 로 정직하게 표시한다. 저장소가 없는 bash는 기존 execFile 10 MB 방어선도 적용한다.
 * - `raw_sha256` 은 붙잡은 원래 바이트(디코딩 전)의 해시다. 잘렸으면 붙잡은 부분의 해시다.
 * - 게이트가 `seal()` 한 뒤의 쓰기(결과가 정해진 뒤 늦게 온 data)는 버린다. `write` 는 실패하지 않는다 — 메모리 붙잡기라 무한 큐 ·
 *   unhandled rejection 이 생기지 않는다(§5.9).
 *
 * 비민감 대형 bash는 StreamingArtifactSink를 사용한다(증분 디코딩 · 가림 · 디스크 backpressure). 이 클래스는 메모리 경로다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 메모리 붙잡기뿐이다. 보관 결과는 게이트가 지표 행으로 남긴다.
 */
import { createHash } from "node:crypto";

export type SinkStreamName = "stdout" | "stderr" | "body" | "result";

export interface SinkHint {
  mime?: string;
  locator?: string;
  /** 바이트 → 글. 없으면 UTF-8. bash 는 코드페이지 · CLIXML 판정(`decodeShellOutputDetailed`)을 넘긴다. */
  decode?: (bytes: Uint8Array) => { text: string; encoding: string };
}

export interface SinkSummary {
  stream: SinkStreamName;
  /** 도구가 흘린 전체 바이트(붙잡지 못한 것 포함). */
  rawBytes: number;
  capturedBytes: number;
  rawSha256: string;
  truncatedRaw: boolean;
}

export interface SinkWriter {
  write(chunk: Uint8Array): Promise<void>;
  /** `truncatedRaw`: 도구가 스스로 원본을 다 받지 못했다고 안다(bash 10 MB 상한 · 강제 결과). */
  close(meta?: { truncatedRaw?: boolean }): Promise<SinkSummary>;
  abort(): Promise<void>;
}

export interface ArtifactSink {
  readonly streaming?: boolean;
  readonly captureLimitBytes?: number;
  open(stream: SinkStreamName, hint?: SinkHint): SinkWriter;
}

/** 게이트가 읽는 붙잡은 스트림. */
export interface CapturedStream {
  stream: SinkStreamName;
  hint: SinkHint;
  chunks: Uint8Array[];
  rawBytes: number;
  capturedBytes: number;
  truncatedRaw: boolean;
  aborted: boolean;
}

export class MemoryArtifactSink implements ArtifactSink {
  readonly streaming: boolean = false;
  async settle(): Promise<void> { /* Memory writes complete synchronously. */ }
  private readonly captured: CapturedStream[] = [];
  private sealed = false;
  private totalCaptured = 0;

  constructor(private readonly limitBytes: number) {}

  open(stream: SinkStreamName, hint: SinkHint = {}): SinkWriter {
    const entry: CapturedStream = { stream, hint, chunks: [], rawBytes: 0, capturedBytes: 0, truncatedRaw: false, aborted: false };
    if (!this.sealed) this.captured.push(entry);
    const summary = (): SinkSummary => ({
      stream,
      rawBytes: entry.rawBytes,
      capturedBytes: entry.capturedBytes,
      rawSha256: rawSha256Of(entry),
      truncatedRaw: entry.truncatedRaw,
    });
    return {
      write: async (chunk: Uint8Array): Promise<void> => {
        if (this.sealed || entry.aborted || chunk.byteLength === 0) return;
        entry.rawBytes += chunk.byteLength;
        const room = this.limitBytes - this.totalCaptured;
        if (room <= 0) {
          entry.truncatedRaw = true;
          return;
        }
        const piece = chunk.byteLength <= room ? chunk : chunk.subarray(0, room);
        if (piece.byteLength < chunk.byteLength) entry.truncatedRaw = true;
        entry.chunks.push(piece);
        entry.capturedBytes += piece.byteLength;
        this.totalCaptured += piece.byteLength;
      },
      close: async (meta?: { truncatedRaw?: boolean }): Promise<SinkSummary> => {
        if (meta?.truncatedRaw) entry.truncatedRaw = true;
        return summary();
      },
      abort: async (): Promise<void> => {
        entry.aborted = true;
        this.totalCaptured -= entry.capturedBytes;
        entry.chunks = [];
        entry.capturedBytes = 0;
      },
    };
  }

  /** 결과가 정해졌다 — 이후 쓰기는 버린다. 붙잡은 스트림(취소된 것 제외)을 돌려준다. */
  seal(): CapturedStream[] {
    this.sealed = true;
    return this.captured.filter((entry) => !entry.aborted);
  }

  /** 붙잡은 바이트를 놓는다(게이트가 저장을 끝낸 뒤). */
  release(): void {
    this.sealed = true;
    for (const entry of this.captured) entry.chunks = [];
    this.captured.length = 0;
    this.totalCaptured = 0;
  }
}

/** 붙잡은 조각을 한 덩어리로(조각이 하나면 그대로). */
export function concatChunks(chunks: readonly Uint8Array[]): Uint8Array {
  if (chunks.length === 1) return chunks[0]!;
  const total = chunks.reduce((sum, chunk) => sum + chunk.byteLength, 0);
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

/** 붙잡은 스트림의 디코딩본과 실제 쓴 디코더 라벨. */
export function decodeCaptured(entry: CapturedStream): { text: string; encoding: string } {
  const bytes = concatChunks(entry.chunks);
  if (entry.hint.decode) return entry.hint.decode(bytes);
  return { text: new TextDecoder("utf-8").decode(bytes), encoding: "utf-8" };
}

/** 붙잡은 원래 바이트(디코딩 전)의 SHA-256 — 조각을 차례로 해시한다(합치지 않는다). */
export function rawSha256Of(entry: CapturedStream): string {
  const hash = createHash("sha256");
  for (const chunk of entry.chunks) hash.update(chunk);
  return hash.digest("hex");
}
