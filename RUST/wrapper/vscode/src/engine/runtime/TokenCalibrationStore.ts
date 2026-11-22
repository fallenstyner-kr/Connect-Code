/*
 * 토큰 보정 계수의 영속 저장 (Plan 167 F-04).
 *
 * 파일 `.connect-code/token-calibration.json` — `{version:1, records:[{keyDigest, ratio, samples, updatedAt, expiresAt}]}`.
 * `ContextWindowRegistry` 와 같은 방식(잠금 안 read-merge, `withFileLock` + `writeJsonAtomic`, TTL 30일, LRU 64)이지만
 * **그 파일을 확장하지 않는다**: 학습 창 레코드는 `maxTokens` 가 필수라 보정만 있는 항목은 읽을 때 버려지거나 가짜 창이
 * 되고, `observe()` 는 레코드를 새 객체로 다시 써 다른 필드를 버린다(Plan 167 F-04, 166-168 점검 H-07).
 *
 * 키(`calibrationKeyDigest`)는 `windowKeyDigest`(프로필·엔진·모델·provider 설정 지문)에 실제로 보낸 도구 스키마 직렬화의
 * 해시를 덧붙인 해시다 — 모델이나 도구 목록이 바뀐 표본은 다른 키로 간다. 원문(주소·스키마·본문)은 저장하지 않는다.
 * 본문의 문자 계열(`ScriptFamily`)도 키에 든다(리뷰 H-2) — `other`(기본)는 종전 키 그대로라 이미 저장된 기록이 쓰이고,
 * `cjk` 만 다른 키다. 한글 우세 요청의 r(약 0.3)을 ASCII 요청에, 코드 대화의 r(약 1)을 한글 요청에 쓰지 않는다.
 *
 * CLI 는 턴마다, VS2022 는 프롬프트마다 새 프로세스라 run 시작에 파일에서 읽는다(`load`). 표본 기록은 메모리에 먼저
 * 반영해 같은 run 의 다음 판정이 바로 쓰고, 파일 쓰기는 잠금 안에서 디스크의 최신 값에 같은 표본을 다시 적용한다 —
 * 다른 프로세스가 그 사이에 쓴 표본을 지우지 않는다.
 *
 * 파일은 작업공간 안이라 저장소가 추적 파일로 실어 올 수 있다(보안 리뷰 M-1). 그래서 읽을 때 일반 파일 · 256 KiB 이하만 열고,
 * 형식 · 범위가 맞고 시각이 그럴듯한 기록(만료가 지금+TTL 이내, 갱신이 미래가 아님, 표본 수 상한 이하)만 최근 64개까지 받는다.
 * 값 자체(계수 6 등)의 영향은 오학습 상한(하한식×1.4)과 계열 분리가 막는다 — 심은 계수로 송신 전 차단이 나지 않는다.
 * 키 위조 방지(설치별 HMAC)는 후속이다.
 *
 * 로그 계약: 계측 없음 — 로거를 받지 않는다. 손상된 · 너무 큰 · 일반 파일이 아닌 파일은 빈 것으로 읽고 다음 기록이 새로 쓴다.
 * 읽기·쓰기 실패는 보정 없음(하한식)으로 끝나고 run 에 무해하다 — 호출자는 `recordSample` 의 거절을 삼킨다.
 */
import { createHash } from "node:crypto";
import { mkdir } from "node:fs/promises";
import * as path from "node:path";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { readBoundedRegularFile, windowKeyDigest, type WindowKey } from "./ContextWindowRegistry.js";
import { MAX_CALIBRATION_SAMPLES, nextCalibration, type CalibrationState, type ScriptFamily } from "./TokenCalibration.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

const MAX_ENTRIES = 64;
const DEFAULT_TTL_MS = 30 * 24 * 60 * 60 * 1000;
const MIN_RATIO = 0.15;
const MAX_RATIO = 6;
/** 읽는 파일의 크기 상한 — 64개 기록은 10 KiB 안팎이다. */
const MAX_FILE_BYTES = 256 * 1024;
/** 다른 프로세스 · 시계 차이를 위한 여유 — 이보다 미래인 갱신 시각, 지금+TTL+이것보다 먼 만료는 정상 기록이 아니다. */
const CLOCK_SKEW_MS = 5 * 60 * 1000;

interface CalibrationRecord {
  keyDigest: string;
  ratio: number;
  samples: number;
  updatedAt: string;
  expiresAt: string;
}

interface CalibrationFile {
  version: 1;
  records: CalibrationRecord[];
}

function sha256Short(value: string): string {
  return createHash("sha256").update(value, "utf8").digest("hex").slice(0, 16);
}

/**
 * 보정 키 — 창 키 지문 + 실제 송신 도구 스키마(`providerVisibleSpecs` 직렬화)의 지문 + 문자 계열. `other`(기본)는 계열을 넣기 전의
 * 키와 같다(기존 기록 호환) — `cjk` 만 계열 표식을 덧붙인다.
 */
export function calibrationKeyDigest(key: WindowKey, toolSpecsJson: string, family: ScriptFamily = "other"): string {
  const base = `${windowKeyDigest(key)}\u0000${sha256Short(toolSpecsJson)}`;
  return sha256Short(family === "other" ? base : `${base}\u0000${family}`);
}

/** 파일도 외부 입력이다(손으로 고칠 수 있고, 저장소가 실어 올 수 있다) — 형식·범위가 맞는 레코드만 받는다. */
function isValidRecord(value: unknown): value is CalibrationRecord {
  if (!value || typeof value !== "object") return false;
  const record = value as Record<string, unknown>;
  return (
    typeof record.keyDigest === "string" && record.keyDigest.length <= 64 &&
    typeof record.ratio === "number" && Number.isFinite(record.ratio) && record.ratio >= MIN_RATIO && record.ratio <= MAX_RATIO &&
    typeof record.samples === "number" && Number.isInteger(record.samples) && record.samples > 0 && record.samples <= MAX_CALIBRATION_SAMPLES &&
    typeof record.updatedAt === "string" &&
    typeof record.expiresAt === "string"
  );
}

function parseRecords(raw: string | undefined): CalibrationRecord[] {
  if (raw === undefined) return [];
  try {
    const parsed = JSON.parse(raw) as Partial<CalibrationFile>;
    return Array.isArray(parsed.records) ? parsed.records.filter(isValidRecord) : [];
  } catch {
    return [];
  }
}

function isLive(record: CalibrationRecord, nowMs: number): boolean {
  const at = Date.parse(record.expiresAt);
  return Number.isFinite(at) && at > nowMs;
}

/**
 * 읽은 기록 중 믿을 만한 것 — 살아 있고(만료 전), 만료가 지금+TTL(+시계 여유)을 넘지 않고(심은 "영원한" 기록), 갱신 시각이 미래가
 * 아니다. 그 가운데 가장 최근 64개만(쓰기의 LRU 와 같은 상한).
 */
function trustedRecords(records: CalibrationRecord[], nowMs: number, ttlMs: number): CalibrationRecord[] {
  return records
    .filter((record) => {
      const expires = Date.parse(record.expiresAt);
      const updated = Date.parse(record.updatedAt);
      return isLive(record, nowMs) && expires <= nowMs + ttlMs + CLOCK_SKEW_MS && Number.isFinite(updated) && updated <= nowMs + CLOCK_SKEW_MS;
    })
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt))
    .slice(0, MAX_ENTRIES);
}

export class TokenCalibrationStore {
  private records = new Map<string, CalibrationRecord>();
  /** 파일 쓰기를 기록 순서대로 잇는 사슬 — 실패는 다음 쓰기를 막지 않는다. */
  private writeChain: Promise<unknown> = Promise.resolve();

  constructor(private readonly workspaceRoot: string, private readonly ttlMs: number = DEFAULT_TTL_MS) {}

  filePath(): string {
    // 1.8.0 S3a: 중앙 데이터 폴더(`prepareWorkspaceData` 전이면 기본 이름 폴더). 작업공간에는 쓰지 않는다.
    return workspaceStatePaths(this.workspaceRoot).tokenCalibration;
  }

  /** 파일을 메모리로 읽는다. 없거나 손상됐거나 믿을 수 없으면 비어 있다(던지지 않는다). */
  async load(now: Date = new Date()): Promise<void> {
    this.records.clear();
    const raw = await readBoundedRegularFile(this.filePath(), MAX_FILE_BYTES);
    for (const record of trustedRecords(parseRecords(raw), now.getTime(), this.ttlMs)) this.records.set(record.keyDigest, record);
  }

  /**
   * 살아 있는 기록 중 가장 많은 표본 수 (Plan 167 F-03 — `doctor` 의 "송신 전 차단 보장" 줄). 키가 모델 · 도구 목록별이라 지금 run 의
   * 키와 같다는 보장은 없다 — doctor 는 "최대" 로만 말한다. 파일을 읽은 뒤(`load`) 부른다.
   */
  maxSamples(now: Date = new Date()): number {
    let best = 0;
    for (const record of this.records.values()) {
      if (isLive(record, now.getTime()) && record.samples > best) best = record.samples;
    }
    return best;
  }

  /**
   * 표본이 가장 많은 살아 있는 기록의 보정 계수 r 과 표본 수 (Plan 167 리뷰 — doctor 가 r 을 보인다). 같은 표본 수면 최근 기록. 없으면
   * `undefined`. `maxSamples` 와 같은 기록을 고른다 — 키(모델 · 도구 목록 · 문자 계열)는 줄에 싣지 않는다(digest 라 읽을 수 없다).
   */
  strongest(now: Date = new Date()): CalibrationState | undefined {
    let best: CalibrationRecord | undefined;
    for (const record of this.records.values()) {
      if (!isLive(record, now.getTime())) continue;
      if (!best || record.samples > best.samples || (record.samples === best.samples && Date.parse(record.updatedAt) > Date.parse(best.updatedAt))) best = record;
    }
    return best ? { ratio: best.ratio, samples: best.samples } : undefined;
  }

  lookup(keyDigest: string, now: Date = new Date()): CalibrationState | undefined {
    const record = this.records.get(keyDigest);
    if (!record || !isLive(record, now.getTime())) return undefined;
    return { ratio: record.ratio, samples: record.samples };
  }

  /**
   * 표본 하나(`actual` = 서버가 센 입력 토큰, `est` = 그 요청의 최종 송신 본문 추정치)를 반영한다. 표본이 아니면(양수가 아님)
   * 아무것도 쓰지 않는다. `exact` 는 초과 오류 본문의 정확 표본이다(EMA 없이 그 비율).
   */
  async recordSample(keyDigest: string, actual: number, est: number, exact: boolean, now: Date = new Date()): Promise<CalibrationState | undefined> {
    const previous = this.lookup(keyDigest, now);
    const inMemory = nextCalibration(previous, actual, est, exact);
    if (!inMemory || inMemory === previous) return undefined;
    const nowIso = now.toISOString();
    const expiresAt = new Date(now.getTime() + this.ttlMs).toISOString();
    // 같은 run 의 다음 판정이 파일 쓰기를 기다리지 않게 메모리에 먼저 둔다.
    this.records.set(keyDigest, { keyDigest, ratio: inMemory.ratio, samples: inMemory.samples, updatedAt: nowIso, expiresAt });
    /*
     * 파일 쓰기는 이 저장소 안에서 기록한 순서대로 한다. EMA 는 순서에 따라 값이 달라지는데, 두 표본의 쓰기가 각자 `mkdir` · 잠금을
     * 기다리다 순서가 뒤집히면 디스크(와 그것으로 덮는 메모리)의 계수가 기록 순서와 달라졌다(부하에서 V-10b 가 간헐 실패).
     */
    const write = this.writeChain.then(() => this.persistSample(keyDigest, actual, est, exact, inMemory, nowIso, expiresAt, now.getTime()));
    this.writeChain = write.catch(() => undefined);
    return write;
  }

  /** 앞선 쓰기가 끝난 뒤에만 부른다(`writeChain`). */
  private async persistSample(keyDigest: string, actual: number, est: number, exact: boolean, inMemory: CalibrationState, nowIso: string, expiresAt: string, nowMs: number): Promise<CalibrationState> {
    const file = this.filePath();
    await mkdir(path.dirname(file), { recursive: true });
    return withFileLock(`${file}.lock`, async () => {
      const onDisk = new Map<string, CalibrationRecord>();
      for (const record of trustedRecords(parseRecords(await readBoundedRegularFile(file, MAX_FILE_BYTES)), nowMs, this.ttlMs)) onDisk.set(record.keyDigest, record);
      // 디스크의 최신 값(다른 프로세스가 쓴 표본 포함)에 이 표본을 다시 적용한다 — 한 표본이 두 번 들어가지 않는다.
      const prior = onDisk.get(keyDigest);
      const merged = nextCalibration(prior ? { ratio: prior.ratio, samples: prior.samples } : undefined, actual, est, exact) ?? inMemory;
      onDisk.set(keyDigest, { keyDigest, ratio: merged.ratio, samples: merged.samples, updatedAt: nowIso, expiresAt });
      const kept = [...onDisk.values()].sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt)).slice(0, MAX_ENTRIES);
      await writeJsonAtomic(file, { version: 1, records: kept } satisfies CalibrationFile);
      this.records = new Map(kept.map((record) => [record.keyDigest, record]));
      return merged;
    });
  }
}
