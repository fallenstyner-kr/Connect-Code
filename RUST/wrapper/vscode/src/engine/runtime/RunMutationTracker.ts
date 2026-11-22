import { createHash } from "node:crypto";
import { existsSync, realpathSync } from "node:fs";
import { readFile, readdir, realpath, stat } from "node:fs/promises";
import * as path from "node:path";
import { LOGS_DIR_NAME, resolveLogsDir } from "./ExecutionLogStore.js";
import type { RunUndoStore, UndoFileEntry, UndoFileState, UndoNonReversibleEffect } from "./RunUndoStore.js";

export interface MutationTrackerOptions {
  maxFileBytes: number;
  maxTotalBytes: number;
  excludeGlobs: string[];
  /** Plan 109/111 (L-B): scan is abandoned (and the command degrades to non-reversible) once either
   * budget is exceeded, trading undo completeness for tool responsiveness on large workspaces. */
  bashScanMaxFiles: number;
  bashScanMaxMs: number;
  /**
   * 담은 내용의 바이트 수를 여러 추적기가 함께 센다 (종합 QA 2026-10-17, M-7). 계획 실행은 단계마다 추적기를 여는데, 저마다
   * `maxTotalBytes` 를 통째로 가지면 체크포인트 하나가 N 단계 × 상한을 담았다. 없으면 이 추적기 혼자 센다 — 종전과 같다.
   */
  sharedBudget?: { capturedBytes: number };
  /**
   * 기록이 바뀔 때마다(전 상태를 담은 직후 · 후 상태를 잰 직후 · 셸 스캔의 비교 직후) 부른다 (2026-10-22 QA 후속, C-BUG-005).
   * `RunUndoManager` 가 이것으로 열린 체크포인트를 디스크에 증분으로 남긴다 — 도구가 쓰기 **전에** 원본이 기록돼 있어야 그 사이에
   * 프로세스가 죽어도 되돌릴 수 있다. 실패는 삼킨다(기록하지 못해도 도구는 그대로 돈다). 없으면 종전과 같다.
   */
  onChange?: () => Promise<void>;
}

/** 셸 스캔이 한 번에 겹쳐 읽는 파일 수 — `scanManifest` 의 읽기 단계 주석 참고 (종합 QA 2026-10-17, A1). */
const SCAN_READ_CONCURRENCY = 16;

/**
 * Captures before/after file states for a single AI run so RunUndoManager can restore them.
 * Paths are normalized workspace-relative; targets that escape the workspace (lexically or via
 * symlink) are skipped with a warning. Content is captured as raw bytes (2026-10-22 QA 후속, C-BUG-001 — 이진 · CP949 파일도
 * 바이트 그대로 담아 되돌린다; Plan/49 "size limit 안의 binary 는 Buffer blob 으로 저장한다"). Files over the size/budget
 * limits are recorded as "uncaptured" with their hash — their change is tracked but content is not restorable.
 */
export class RunMutationTracker {
  private readonly entries = new Map<string, UndoFileEntry>();
  private readonly warnings: string[] = [];
  private readonly nonReversible: UndoNonReversibleEffect[] = [];
  // Pre-bash change-detection hashes and the captured pre-image states (with restore blobs).
  private bashBeforeHashes: Map<string, string> | undefined;
  private bashBeforeStates: Map<string, UndoFileState> | undefined;
  // Plan 109/111 (L-D): pre-image file content held in memory between beginBashScan and endBashScan —
  // the blob write (disk I/O) is deferred to endBashScan so only files bash actually changed pay it,
  // instead of every scanned file eagerly.
  private bashBeforeContents: Map<string, Uint8Array> | undefined;
  // Plan 109/111 (L-C): optional workspace-relative directories beginBashScan/endBashScan are scoped
  // to, set once at beginBashScan and reused by endBashScan so both scans agree on scope. undefined
  // means a full-workspace scan (unchanged behavior).
  private bashScanRoots: string[] | undefined;
  /** `beginBashScan` 뒤 `endBashScan` 전 — 셸 명령이 도는 중이다 (review18-data 3). */
  private bashScanPending = false;
  /** 담은 바이트 수 — `sharedBudget` 이 있으면 그것이다 (M-7). */
  private readonly budget: { capturedBytes: number };
  /**
   * 후 상태를 실제로 잰 경로 (종합 QA 2026-10-17, M-6). `recordBefore` 는 후 상태 자리에 `exists:false` 를 놓고, 도구가 중단되거나
   * 실행이 마감되면 `recordAfter` 가 오지 않는다. 그 자리표시는 "지웠다" 가 아니라 "모른다" 다 — 합치기가 그것으로 앞 단계의
   * 진짜 후 상태를 덮지 않도록 구분한다.
   */
  private readonly afterRecorded = new Set<string>();
  /**
   * 이 실행에서 추적기가 **확인하지 못한** 효과의 수 (2026-10-02, 종합 QA 2회차 BUG-101).
   *
   * 빈 기록은 결과 카드가 "작업공간 파일 변경 없이 완료" 라고 말하는 유일한 근거다. 그런데 추적기가 볼 수 없는 효과가
   * 있다 — 셸 스캔은 제외 폴더를 걷지 않고(`out/`·`node_modules/`…), 종류를 모르는 셸 명령은 스캔 자체가 없고, 경로
   * 없는 쓰기 도구·위임 작업은 무엇을 바꿨는지 모른다. 그것들이 있었다면 빈 기록은 "안 바뀌었다" 가 아니라 "모른다" 다.
   * 세기만 하고 판단은 `deriveChangeSummary` 가 한다(기록이 비었을 때만 의미가 있다).
   */
  private unverified = 0;
  /**
   * 파일을 바꿨을 수 있는데 그 변경을 **잡지 못한** 동작의 수 (종합 QA 2026-10-17, A1).
   *
   * `unverified` 와 다르다. 그것은 "빈 기록이 안심의 근거가 되는가" 만 묻고, 끝까지 돈 셸 스캔도 센다(제외 폴더는 보지
   * 않으므로). 이것은 "추적된 목록 밖에 되돌리지 못할 변경이 있을 수 있는가" 를 묻는다 — 스캔하지 않은 셸 명령, 상한을
   * 넘어 버려진 스캔, 경로 없는 쓰기 도구, 위임한 하위 작업. 종전에는 추적된 변경이 하나라도 있으면 이 사실이 결과
   * 카드에서 사라졌고, 되돌리기는 그것을 남긴 채 "되돌렸습니다" 라고 했다(실측: `node -e` 로 덮은 notes.md).
   * 이 값이 0 보다 크면 결과 요약과 되돌리기 결과가 그 사실을 말한다.
   */
  private untrackedEffects = 0;
  /**
   * 추적 제외 경로(`excludeGlobs` — `out/**`·`node_modules/**` …)의 전·후 지문 (2026-10-02, 종합 QA 2회차 BUG-101).
   *
   * 제외 경로는 내용을 잡지 않는다(되돌리기 대상이 아니다). 그래도 **바뀌었다는 사실**은 카드가 말해야 한다 — 종전에는
   * `normalizeRel` 이 조용히 버려 `out/gen.txt` 를 쓴 실행이 "변경 없이 완료" 가 됐다. 지문은 `stat` 한 번(종류·크기·
   * 수정 시각)이라 읽기가 없다. 실패한 도구가 아무것도 쓰지 않았으면 전·후가 같아 나열되지 않는다.
   */
  private readonly excludedBefore = new Map<string, string>();
  private readonly excludedChanged = new Set<string>();
  // Realpath of the workspace root, so the symlink-escape guard does not false-positive when the
  // workspace itself sits under a symlinked prefix (e.g. macOS /tmp -> /private/tmp).
  private readonly realRoot: string;

  constructor(
    private readonly workspaceRoot: string,
    private readonly store: RunUndoStore,
    private readonly options: MutationTrackerOptions,
  ) {
    let resolved = workspaceRoot;
    try { resolved = realpathSync(workspaceRoot); } catch { resolved = workspaceRoot; }
    this.realRoot = resolved;
    this.budget = options.sharedBudget ?? { capturedBytes: 0 };
  }

  async recordBefore(targetPath: string, source: UndoFileEntry["source"]): Promise<void> {
    const rel = this.normalizeRel(targetPath);
    if (rel === undefined) {
      const excluded = this.excludedRel(targetPath);
      if (excluded !== undefined && !this.excludedBefore.has(excluded)) this.excludedBefore.set(excluded, await this.fingerprint(excluded));
      return;
    }
    if (this.entries.has(rel)) return; // first-seen before-state wins for this run
    const before = await this.captureState(rel);
    this.entries.set(rel, { path: rel, before, after: { exists: false }, source });
    await this.notifyChange();
  }

  /** 기록이 바뀌었다고 알린다 (C-BUG-005). 알림의 실패가 도구를 실패시키지 않는다. */
  private async notifyChange(): Promise<void> {
    if (!this.options.onChange) return;
    try {
      await this.options.onChange();
    } catch {
      // 증분 기록은 보조 장치다 — 실행이 끝나면 `commit` 이 같은 기록을 다시 쓴다.
    }
  }

  async recordAfter(targetPath: string): Promise<void> {
    const rel = this.normalizeRel(targetPath);
    if (rel === undefined) {
      const excluded = this.excludedRel(targetPath);
      if (excluded === undefined) return;
      // 처음 본 전 상태와 비교한다 — 추적 경로의 엔트리와 같은 "실행 전체의 순변화" 다. 전 기록이 없으면(전 단계가
      // 시간 초과) 지금 있는 것만 바뀐 것으로 본다.
      const before = this.excludedBefore.get(excluded);
      const after = await this.fingerprint(excluded);
      if (before === undefined ? after !== "absent" : before !== after) this.excludedChanged.add(excluded);
      else this.excludedChanged.delete(excluded);
      return;
    }
    const entry = this.entries.get(rel);
    if (!entry) {
      const after = await this.captureState(rel);
      this.entries.set(rel, { path: rel, before: { exists: false }, after, source: "write_file" });
    } else {
      entry.after = await this.captureState(rel);
    }
    // 잰 뒤에 표시한다 — 증분 기록이 재는 도중의 자리표시를 "잰 후 상태" 로 싣지 않게 (C-BUG-005).
    this.afterRecorded.add(rel);
    await this.notifyChange();
  }

  /** 이 경로의 후 상태를 실제로 쟀는가 (M-6). 거짓이면 엔트리의 `after` 는 자리표시다. */
  hasRecordedAfter(relPosix: string): boolean {
    return this.afterRecorded.has(relPosix);
  }

  /**
   * 후 상태를 재지 못한 엔트리를 채운다 (종합 QA 2026-10-17, r5 HIGH).
   *
   * 쓰기 전에 멈춘 도구는 `recordAfter` 를 부르지 않아 후 상태가 자리표시(`exists:false`)로 남는다. 그것이 체크포인트에 실리면
   * 다시 적용이 "실행 뒤에는 없었다" 로 읽고 실행이 지우지 않은 파일을 지웠다. 그래서 마감 때 이 구간이 끝났을 때의 모양을 본다 —
   * `laterBefore` 가 준 상태(같은 경로를 뒤에 건드린 단계의 전 상태)가 있으면 그것, 없으면 지금 디스크.
   *
   * 그 모양이 **전 상태와 같을 때만** 후로 쓴다 (종합 QA 2026-10-17, r6 H3). 다르면 그 차이가 이 도구의 것인지(쓰고 나서 멈췄다)
   * 다른 무엇의 것인지(마감 전 사용자 편집 · 뒤 단계의 스캔하지 않는 명령) 가를 수 없다. 종전에는 그 차이를 실행 후로 담아, 되돌리기가
   * 충돌 없이 사용자 편집을 덮었고 1 단계 되돌리기가 2 단계의 변경을 덮었다. 그래서 "모름"(`uncaptured`, 해시 없음)으로 둔다 —
   * 되돌리기 · 다시 적용이 그 경로를 덮지도 지우지도 않고 이유와 함께 막는다. 같으면 바뀐 것이 없다는 증명이라 전 상태를 그대로 쓴다.
   */
  async settlePendingAfters(laterBefore?: (relPosix: string) => UndoFileState | undefined): Promise<void> {
    for (const entry of this.entries.values()) {
      if (this.afterRecorded.has(entry.path)) continue;
      let now: UndoFileState | undefined = laterBefore?.(entry.path);
      if (!now) {
        try {
          now = await this.measureState(entry.path);
        } catch {
          now = undefined;
        }
      }
      if (now && sameFileState(now, entry.before)) {
        entry.after = { ...entry.before };
      } else {
        this.recordWarning(`Not restorable (the file changed after its tool stopped, and the run's final state was never recorded): ${entry.path}`);
        entry.after = { exists: now?.exists ?? true, uncaptured: true, uncapturedReason: "unknown-after" };
      }
      this.afterRecorded.add(entry.path);
    }
  }

  /** 지금 디스크의 존재 · 해시만 잰다 — `captureState` 와 같은 판정이되 블롭을 쓰지 않고 예산도 쓰지 않는다 (r6 H3). */
  private async measureState(relPosix: string): Promise<UndoFileState> {
    const abs = path.join(this.workspaceRoot, relPosix);
    if (!existsSync(abs)) return { exists: false };
    const real = await realpath(abs).catch(() => undefined);
    if (real && !this.insideWorkspace(real)) return { exists: false };
    const info = await stat(abs).catch(() => undefined);
    if (!info || !info.isFile()) return { exists: false };
    // 바이트로 잰다 (C-BUG-001) — 유효한 UTF-8 이면 종전 문자열 해시와 같은 값이다.
    const content = await readFile(abs);
    return { exists: true, bytes: content.length, sha256: createHash("sha256").update(content).digest("hex") };
  }

  /** Snapshot the workspace before a bash command (workspace-write/destructive). Captures both a
   * change-detection hash manifest AND the pre-image content of every file (held in memory — see
   * bashBeforeContents — the disk blob write is deferred to endBashScan for files that actually
   * changed, Plan 109/111 L-D). Files over the size/budget limits are recorded as uncaptured — then
   * non-restorable, never falsely restored. `scanRoots` (Plan 109/111 L-C) scopes the scan to specific
   * workspace-relative directories instead of the whole workspace when the caller could safely extract
   * the command's target path(s); omit for a full-workspace scan. If the scan exceeds the configured
   * file/time budget (Plan 109/111 L-B), the pre-scan is abandoned and the command degrades to
   * non-reversible via endBashScan's unconditional recordNonReversible. */
  async beginBashScan(scanRoots?: string[]): Promise<void> {
    this.bashScanRoots = scanRoots;
    const states = new Map<string, UndoFileState>();
    const contents = new Map<string, Uint8Array>();
    // Bound in-memory content holding by the same maxTotalBytes quota used for the eventual disk
    // write — otherwise a large workspace of many small-but-under-maxFileBytes text files could hold
    // an unbounded amount of content in the JS heap for the duration of the bash command.
    let heldBytes = 0;

    /*
     * The pre-image is taken from the bytes the walk already read (C-1).
     *
     * This used to be a second pass that re-opened every manifest entry —
     * `existsSync` + `realpath` + `stat` + `readFile` + a second sha256 of the
     * same bytes. Measured on a 1900-file workspace that doubled the cost of a
     * single bash command to 3.3s, over a 3000ms budget that only ever bounded
     * the walk. Reading once also removes a real (if narrow) inconsistency:
     * two reads could straddle a concurrent write, leaving a manifest hash and
     * a captured content that came from different moments — and `endBashScan`
     * compares exactly that pair.
     *
     * Everything the second pass re-checked is already true of a manifest
     * entry: the walk admits only `Dirent.isFile()` (never a symlink, and it
     * never recurses through one either), only files it read successfully, and
     * only files within `maxFileBytes`. The binary test that used to live here is gone: content is
     * held as bytes now, so a binary file is captured like any other (2026-10-22 QA 후속, C-BUG-001).
     */
    const onFile = (rel: string, content: Uint8Array, sha256: string, bytes: number): void => {
      if (heldBytes + bytes > this.options.maxTotalBytes) {
        states.set(rel, { exists: true, bytes, sha256, uncaptured: true, uncapturedReason: "budget" });
        return;
      }
      contents.set(rel, content);
      heldBytes += bytes;
      states.set(rel, { exists: true, bytes, sha256 });
    };

    const { manifest, truncated } = await this.scanManifest(scanRoots, onFile);
    if (truncated) {
      this.recordWarning("Skipped bash pre-scan snapshot: workspace scan exceeded the file/time budget (undo.bashScanMaxFiles/bashScanMaxMs) — this command's file changes will not be auto-restorable.");
      this.bashBeforeHashes = undefined;
      this.bashBeforeStates = undefined;
      this.bashBeforeContents = undefined;
    } else {
      this.bashBeforeHashes = manifest;
      this.bashBeforeStates = states;
      this.bashBeforeContents = contents;
    }
    /*
     * 명령이 돌기 **전에** "셸 명령 중" 을 기록에 남긴다 (독립 검토 review18-data 3). 그 명령의 변경은 `endBashScan` 의 비교로만 잡히므로,
     * 도중에 프로세스가 죽으면 기록에 없다 — 기록이 그 사실을 말하게 한다(`RunUndoManager` 의 열린 기록 경고).
     */
    this.bashScanPending = true;
    await this.notifyChange();
  }

  /** 셸 명령이 `beginBashScan` 과 `endBashScan` 사이에 있는가 (review18-data 3). */
  hasPendingBashScan(): boolean {
    return this.bashScanPending;
  }

  /** Diff the workspace against the pre-bash snapshot and record changed/created/deleted files,
   * using the pre-captured before-image (not the now-mutated on-disk content). */
  async endBashScan(command: string): Promise<void> {
    const wasPending = this.bashScanPending;
    this.bashScanPending = false;
    let changed = false;
    try {
      changed = await this.diffBashScan(command);
    } finally {
      // "셸 명령 중" 표시를 거두거나 바뀐 파일을 싣는다 (review18-data 3 · C-BUG-005).
      if (changed || wasPending) await this.notifyChange();
    }
  }

  private async diffBashScan(command: string): Promise<boolean> {
    this.nonReversible.push({ kind: "bash", detail: command.slice(0, 200) });
    // 스캔이 끝까지 돌아도 제외 폴더는 보지 않았고, 예산 초과로 버려졌다면 아무것도 보지 못했다 — 어느 쪽이든
    // 이 명령에 대해 "아무것도 안 바뀌었다" 는 증명되지 않는다 (BUG-101).
    this.unverified += 1;
    const scanRoots = this.bashScanRoots;
    this.bashScanRoots = undefined;
    // 사전 스캔이 상한을 넘어 버려졌다 — 이 명령의 변경은 하나도 잡지 못한다 (A1).
    if (!this.bashBeforeHashes) {
      this.untrackedEffects += 1;
      return false;
    }
    const beforeHashes = this.bashBeforeHashes;
    const beforeStates = this.bashBeforeStates ?? new Map<string, UndoFileState>();
    const beforeContents = this.bashBeforeContents ?? new Map<string, Uint8Array>();
    this.bashBeforeHashes = undefined;
    this.bashBeforeStates = undefined;
    this.bashBeforeContents = undefined;
    const { manifest: after, truncated } = await this.scanManifest(scanRoots);
    if (truncated) {
      this.recordWarning("Skipped bash post-scan diff: workspace scan exceeded the file/time budget (undo.bashScanMaxFiles/bashScanMaxMs) — this command's file changes will not be auto-restorable.");
      this.untrackedEffects += 1;
      return false;
    }
    const touched = new Set<string>([...beforeHashes.keys(), ...after.keys()]);
    let changed = false;
    for (const rel of touched) {
      if (beforeHashes.get(rel) === after.get(rel)) continue; // unchanged
      /*
       * 이미 추적 중인 경로(앞 도구 · 앞 bash)는 처음 본 전 상태를 그대로 두고 **후 상태만** 지금 것으로 갱신한다 (2026-11-08 N-1).
       * 종전에는 건너뛰어 후 상태가 앞 기록의 것으로 남았다. 그러면 실행 직후의 `/undo` 가 AI 자신이 다시 쓴 파일을 "실행 뒤에
       * 바뀐 파일" 로 읽고 막았다 — 1.7.7 실측: `python -c "import m"` → m.py 편집 → 다시 `python -c` 로 pyc 가 바뀐 계획 실행.
       */
      const tracked = this.entries.get(rel);
      if (tracked) {
        /*
         * 단, 이 명령이 시작될 때의 디스크가 추적기가 마지막으로 잰 후 상태와 같을 때만이다 (독립 검토 2026-11-08 HIGH). 다르면 그 사이를
         * 누가 바꿨는지 모른다 — 도구와 bash 사이의 사용자 편집(S1), 후 상태를 재지 못하고 멈춘 도구의 부분 쓰기(S3, r6 H3). 그때는 종전대로
         * 두어 되돌리기의 충돌 검사 · `settlePendingAfters` 의 "모름" 판정에 맡긴다. bash 가 도는 **도중**의 사용자 편집은 스캔으로 구분할 수 없다.
         */
        const prev = tracked.after;
        const continuesRecordedAfter = this.afterRecorded.has(rel) && !prev.uncaptured
          && (prev.exists ? prev.sha256 === beforeHashes.get(rel) : !beforeHashes.has(rel));
        if (!continuesRecordedAfter) continue;
        // 대체되는 후 상태 블롭의 몫을 예산에서 돌려준다 — 같은 파일을 bash 마다 다시 쓸 때 N × 크기가 쌓여 다른 파일의 원본을 못 담지 않게 (검토 MEDIUM).
        if (prev.blob && prev.bytes !== undefined) this.budget.capturedBytes = Math.max(0, this.budget.capturedBytes - prev.bytes);
        tracked.after = await this.captureState(rel);
        this.afterRecorded.add(rel);
        changed = true;
        continue;
      }
      let beforeState: UndoFileState = beforeStates.get(rel) ?? { exists: false };
      // Plan 109/111 (L-D): the pre-image blob is written HERE, lazily — only files bash actually
      // changed pay the disk-write + budget cost, instead of every scanned file at beginBashScan.
      const preContent = beforeContents.get(rel);
      if (preContent !== undefined) {
        const bytes = beforeState.bytes ?? preContent.length;
        if (this.budget.capturedBytes + bytes > this.options.maxTotalBytes) {
          this.recordWarning(`Not restorable (checkpoint exceeds maxTotalBytes): ${rel}`);
          beforeState = { ...beforeState, uncaptured: true, uncapturedReason: "budget" };
        } else {
          const blob = await this.store.writeBlob(preContent);
          this.budget.capturedBytes += bytes;
          beforeState = { ...beforeState, blob };
        }
      }
      const afterState = await this.captureState(rel);
      this.entries.set(rel, { path: rel, before: beforeState, after: afterState, source: "bash-scan" });
      this.afterRecorded.add(rel);
      changed = true;
    }
    return changed;
  }

  recordNonReversible(effect: UndoNonReversibleEffect): void {
    this.nonReversible.push(effect);
  }

  /** 추적기가 확인할 수 없는 효과가 있었다 (BUG-101). `unverified` 머리말 참고. */
  markUnverified(): void {
    this.unverified += 1;
  }

  getUnverifiedCount(): number {
    return this.unverified;
  }

  /**
   * 파일을 바꿨을 수 있는데 잡지 못한 동작이 있었다 (A1). `untrackedEffects` 머리말 참고. 빈 기록의 안심도 함께
   * 거둬야 하므로 `unverified` 도 센다.
   */
  markUntrackedEffect(): void {
    this.untrackedEffects += 1;
    this.unverified += 1;
  }

  /**
   * 일어나지 않은 것으로 밝혀진 효과의 기록을 거둔다 — 사람이 병합 카드를 거절해 도구가 아무것도 하지 않은 경우 (G 검토 LOW-2). `effect` 와 같은 기록이
   * 없으면 아무것도 하지 않는다. 다른 도구의 기록은 건드리지 않는다.
   */
  retractUntrackedEffect(effect: UndoNonReversibleEffect): void {
    for (let index = this.nonReversible.length - 1; index >= 0; index -= 1) {
      if (this.nonReversible[index]!.kind !== effect.kind || this.nonReversible[index]!.detail !== effect.detail) continue;
      this.nonReversible.splice(index, 1);
      if (this.untrackedEffects > 0) this.untrackedEffects -= 1;
      if (this.unverified > 0) this.unverified -= 1;
      return;
    }
  }

  getUntrackedEffectCount(): number {
    return this.untrackedEffects;
  }

  /** 추적 제외 경로 중 이 실행에서 실제로 바뀐 것, 작업공간 상대 · `/` 구분자 (BUG-101). */
  getUntrackedPaths(): string[] {
    return [...this.excludedChanged];
  }

  recordWarning(message: string): void {
    if (!this.warnings.includes(message)) this.warnings.push(message);
  }

  hasChanges(): boolean {
    return this.entries.size > 0;
  }

  getEntries(): UndoFileEntry[] {
    return [...this.entries.values()];
  }

  getWarnings(): string[] {
    return [...this.warnings];
  }

  getNonReversibleEffects(): UndoNonReversibleEffect[] {
    return [...this.nonReversible];
  }

  /** Normalize to a workspace-relative POSIX path, or undefined if it escapes/excluded. */
  private normalizeRel(target: string): string | undefined {
    const abs = isAbsolutePath(target) ? target : path.resolve(this.workspaceRoot, target);
    const rel = path.relative(this.workspaceRoot, abs);
    if (rel === "" || rel === ".." || rel.startsWith(`..${path.sep}`) || isAbsolutePath(rel)) {
      this.recordWarning(`Skipped path outside workspace: ${target}`);
      return undefined;
    }
    const posix = rel.split(path.sep).join("/");
    if (this.isExcluded(posix)) return undefined;
    return posix;
  }

  private isExcluded(relPosix: string): boolean {
    return isProductRuntimePath(relPosix, this.workspaceRoot) || isGeneratedCachePath(relPosix) || this.options.excludeGlobs.some((glob) => matchGlob(relPosix, glob));
  }

  /** 작업공간 안이면서 추적 제외인 경로의 상대형. `normalizeRel` 과 같은 규칙이고, 밖이면 undefined (BUG-101). */
  private excludedRel(target: string): string | undefined {
    const abs = isAbsolutePath(target) ? target : path.resolve(this.workspaceRoot, target);
    const rel = path.relative(this.workspaceRoot, abs);
    if (rel === "" || rel === ".." || rel.startsWith(`..${path.sep}`) || isAbsolutePath(rel)) return undefined;
    const posix = rel.split(path.sep).join("/");
    return this.isExcluded(posix) ? posix : undefined;
  }

  private async fingerprint(relPosix: string): Promise<string> {
    const info = await stat(path.join(this.workspaceRoot, relPosix)).catch(() => undefined);
    return info ? `${info.isDirectory() ? "d" : "f"}:${info.size}:${info.mtimeMs}` : "absent";
  }

  private async captureState(relPosix: string): Promise<UndoFileState> {
    const abs = path.join(this.workspaceRoot, relPosix);
    if (!existsSync(abs)) return { exists: false };
    const real = await realpath(abs).catch(() => undefined);
    if (real && !this.insideWorkspace(real)) {
      this.recordWarning(`Skipped symlink escaping workspace: ${relPosix}`);
      return { exists: false };
    }
    const info = await stat(abs).catch(() => undefined);
    if (!info || !info.isFile()) return { exists: false };
    /*
     * 바이트 그대로 담는다 (2026-10-22 QA 후속, C-BUG-001). 종전에는 `"utf8"` 문자열로 읽어 CP949 파일의 원본이 U+FFFD 로 깨진
     * 채 담겼고, 되돌리기가 그 손상본을 "복원" 했다. 이진 파일(NUL)도 이제 상한 안이면 담는다 — 문자열이 아니라서 거절하던 것이다.
     * 담지 못하는 경우(상한 · 예산)에도 해시는 남긴다 (C-BUG-002): 실패한 편집처럼 전 · 후가 같은 파일을 "바뀌지 않았다" 로
     * 증명해 되돌리기 대상에서 뺄 수 있고, 되돌리기의 충돌 검사도 추측 없이 한다.
     */
    const content = await readFile(abs).catch(() => undefined);
    if (content === undefined) return { exists: true, uncaptured: true, uncapturedReason: "unreadable" };
    const bytes = content.length;
    const sha256 = createHash("sha256").update(content).digest("hex");
    if (bytes > this.options.maxFileBytes) {
      this.recordWarning(`Not restorable (exceeds maxFileBytes): ${relPosix}`);
      return { exists: true, bytes, sha256, uncaptured: true, uncapturedReason: "too-large" };
    }
    if (this.budget.capturedBytes + bytes > this.options.maxTotalBytes) {
      this.recordWarning(`Not restorable (checkpoint exceeds maxTotalBytes): ${relPosix}`);
      return { exists: true, bytes, sha256, uncaptured: true, uncapturedReason: "budget" };
    }
    const blob = await this.store.writeBlob(content);
    this.budget.capturedBytes += bytes;
    return { exists: true, bytes, sha256, blob };
  }

  private insideWorkspace(absReal: string): boolean {
    const rel = path.relative(this.realRoot, absReal);
    return rel === "" || (!rel.startsWith("..") && !isAbsolutePath(rel));
  }

  /*
   * `captureContentForBashPrescan` lived here (Plan 109/111 L-D) and re-opened every manifest entry
   * to produce the same bytes and the same hash the walk had just computed. `beginBashScan` now takes
   * them from the walk directly, so the method is gone rather than left unused.
   *
   * Its symlink-escape and maxFileBytes branches were already unreachable from this path — the walk
   * admits neither symlinks nor oversized files into the manifest — so only the binary test carried
   * behaviour, and that moved to `beginBashScan`'s `onFile` (and was later dropped altogether when content became
   * bytes — 2026-10-22 QA 후속, C-BUG-001). `captureState` still performs the full
   * read/validate for the precise tools, which do not go through a manifest.
   */

  /** Plan 109/111 (L-B/L-C): walk the workspace (or, when `scanRoots` is given, only those
   * workspace-relative subdirectories) building a change-detection hash manifest. Aborts early once
   * either the file-count or elapsed-time budget is exceeded, returning `truncated:true` so the caller
   * degrades the command to non-reversible instead of paying an unbounded scan cost.
   *
   * The budget is decided **before** any file is read (제안 A). The walk used to read and hash as it
   * went and could only discover it was over budget after paying for it: a workspace past the cap
   * burnt a full read pass (~1s at the 2000-file default) to learn that its result would be thrown
   * away, and — once the pre-image moved into the walk — held up to `maxTotalBytes` of that doomed
   * result in the heap first (measured 41.5MB, against 2.3MB before the pre-image moved).
   *
   * What makes deciding cheap is that a manifest entry is always a **subset** of what `readdir`
   * reports: size and read failures only ever remove files, never add them. So a candidate count
   * within the cap *proves* the manifest will be too, and the common case never calls `stat` at all.
   * Only when the count goes past the cap do sizes matter, and `stat` answers that for 6-7% of what
   * reading answers it for.
   */
  private async scanManifest(
    scanRoots?: string[],
    /* Receives the bytes of each hashed file so a caller needing the pre-image does not re-read it
     * (C-1). `endBashScan` only needs hashes and passes nothing, so the post-scan stays read-once. */
    onFile?: (rel: string, content: Uint8Array, sha256: string, bytes: number) => void,
  ): Promise<{ manifest: Map<string, string>; truncated: boolean }> {
    const manifest = new Map<string, string>();
    const maxFiles = this.options.bashScanMaxFiles;
    const maxMs = this.options.bashScanMaxMs;
    const startedAt = Date.now();
    const outOfTime = (): boolean => Date.now() - startedAt > maxMs;

    /* Files the walk found, in traversal order — `onFile`'s maxTotalBytes quota is order-dependent,
     * so the read pass below must visit them in exactly the order the walk did. */
    let candidates: Array<{ rel: string; abs: string }> = [];
    /* `scanRoots` may overlap (`["src", "src/api"]`), and the same file must not be handed to
     * `onFile` twice — that would count its bytes against the quota twice and silently halve it.
     * The old shape got this free because `manifest.set` collapsed duplicates by key. */
    const seen = new Set<string>();
    /* Whether `candidates` has already been filtered by on-disk size. Stays false — and `stat` stays
     * uncalled — for every workspace that never reaches the cap. */
    let sizeFiltered = false;
    let truncated = false;

    /** Can this file enter the manifest, judged without reading it? */
    const admissible = async (abs: string): Promise<boolean> => {
      const info = await stat(abs).catch(() => undefined);
      return info !== undefined && info.isFile() && info.size <= this.options.maxFileBytes;
    };

    const walk = async (dir: string): Promise<void> => {
      if (truncated) return;
      const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
      for (const entry of entries) {
        if (truncated) return;
        if (outOfTime()) {
          truncated = true;
          return;
        }
        const abs = path.join(dir, entry.name);
        const rel = path.relative(this.workspaceRoot, abs).split(path.sep).join("/");
        if (this.isExcluded(rel)) continue;
        if (entry.isDirectory()) {
          await walk(abs);
          continue;
        }
        if (!entry.isFile() || seen.has(rel)) continue;
        seen.add(rel);
        candidates.push({ rel, abs });
        if (candidates.length <= maxFiles) continue;

        /*
         * Past the cap. The excess may be files that could never enter the manifest anyway, so ask
         * the filesystem for sizes before giving up — but only from here on, and only once for the
         * backlog. Filtering here rather than after the walk is also what bounds memory: candidates
         * can never hold more than the cap plus one, where collecting the whole tree first would let
         * a huge workspace grow the list without limit.
         */
        if (!sizeFiltered) {
          const kept: Array<{ rel: string; abs: string }> = [];
          for (const candidate of candidates) {
            if (outOfTime()) {
              truncated = true;
              return;
            }
            if (await admissible(candidate.abs)) kept.push(candidate);
          }
          candidates = kept;
          sizeFiltered = true;
        } else if (!(await admissible(abs))) {
          candidates.pop();
        }
        if (candidates.length > maxFiles) {
          truncated = true;
          return;
        }
      }
    };

    const roots = scanRoots && scanRoots.length > 0
      ? scanRoots.map((rel) => path.join(this.workspaceRoot, rel)).filter((abs) => existsSync(abs))
      : [this.workspaceRoot];
    for (const root of roots) {
      if (truncated) break;
      await walk(root);
    }
    if (truncated) return { manifest, truncated: true };

    /*
     * 읽기는 몇 개씩 겹쳐서 한다 (종합 QA 2026-10-17, A1). 이제 읽기 전용이 아닌 셸 명령마다 이 스캔이 돌기 때문에
     * 비용이 곧 명령 하나의 지연이다. 한 파일씩 `await` 하면 380개(4.4MB)에 스캔 한 번이 0.8–2초였고(실측, Windows)
     * 같은 파일을 동기로 읽고 해시하는 데는 0.15초였다 — 시간은 읽기 대기의 직렬화에 있었다. 처리 순서는 그대로다
     * (`onFile` 의 maxTotalBytes 할당은 순서에 따라 갈린다). 한 번에 붙잡는 내용은 많아야 묶음 크기 × maxFileBytes 다.
     */
    for (let start = 0; start < candidates.length; start += SCAN_READ_CONCURRENCY) {
      if (outOfTime()) return { manifest, truncated: true };
      const batch = candidates.slice(start, start + SCAN_READ_CONCURRENCY);
      const contents = await Promise.all(batch.map((candidate) => readFile(candidate.abs).catch(() => undefined)));
      batch.forEach((candidate, index) => {
        const content = contents[index];
        if (content === undefined) return;
        /* Re-checked against the bytes actually read, not the size the walk saw: the file may have
         * grown in between. (It used to guard decode growth too — invalid UTF-8 expanded to U+FFFD —
         * but content is bytes now, so what is measured is what is held; C-BUG-001.) */
        const bytes = content.length;
        if (bytes > this.options.maxFileBytes) return;
        const sha256 = createHash("sha256").update(content).digest("hex");
        manifest.set(candidate.rel, sha256);
        onFile?.(candidate.rel, content, sha256, bytes);
      });
    }
    return { manifest, truncated: false };
  }
}

/** 두 상태가 같은 파일 모양인가 — 둘 다 없거나, 둘 다 있고 해시가 같다. 해시가 없으면 증명할 수 없어 거짓이다 (r6 H3). */
function sameFileState(a: UndoFileState, b: UndoFileState): boolean {
  if (a.exists !== b.exists) return false;
  if (!a.exists) return true;
  return a.sha256 !== undefined && a.sha256 === b.sha256;
}

/**
 * 제품이 실행 중에 스스로 쓰는 파일인가 (2026-11-04 QA BUG-003). `.connect-code/` 는 폴더 전체, 로그 폴더(`LOG/`, 사용자가 작업공간 안으로 옮긴 폴더 포함)는 제품이 쓰는 **이름만**이다.
 *
 * `undo.excludeGlobs` 만 믿으면 안 된다. `LOG/**` 는 `package.json` · `schema.ts` 기본값에 없어 실제로는 빠져 있었고, 사용자가 목록을 직접 정해도 빠진다. 그러면 파일을 쓰는 bash 뒤의
 * 스캔이 실행 로그를 "바뀐 파일" 로 담고, 로그는 그 뒤에도 계속 자라므로 `/undo` 가 언제나 충돌로 막혔다. 그래서 설정과 무관한 바닥으로 둔다.
 *
 * 폴더 전체로 두지 않는 이유 (독립 검토 B MEDIUM-1 · LOW-1): 프로젝트에 원래 있던 `log/` · `LOG/` 의 사용자 파일까지 되돌림에서 빠지고, 빠졌다는 말도 없었다. Windows · macOS 는
 * 대소문자를 무시한다 — 제품의 `LOG/` 쓰기가 기존 `log/` 로 들어가므로 정확 비교로는 BUG-003 이 그대로 재발한다.
 */
export function isProductRuntimePath(relPosix: string, workspaceRoot: string): boolean {
  const fold = (text: string) => (CASELESS_PATHS ? text.toLowerCase() : text);
  const slash = relPosix.indexOf("/");
  if (slash < 0) return false;
  const first = fold(relPosix.slice(0, slash));
  if (first === ".connect-code") return true;
  if (first === fold(LOGS_DIR_NAME) && isProductLogName(relPosix.slice(slash + 1))) return true;
  const logs = path.relative(workspaceRoot, resolveLogsDir(workspaceRoot));
  if (logs === "" || logs === ".." || logs.startsWith(`..${path.sep}`) || path.isAbsolute(logs)) return false;
  const prefix = `${fold(logs.split(path.sep).join("/"))}/`;
  return fold(relPosix).startsWith(prefix) && isProductLogName(relPosix.slice(prefix.length));
}

const CASELESS_PATHS = process.platform === "win32" || process.platform === "darwin";
/**
 * 로그 폴더 안에서 제품이 쓰는 이름(`ExecutionLogStore` · `NotificationStore` · `WorkflowStore` · `SubagentRunner`). 그 `.lock` 과 원자 쓰기의 `.tmp` 를 함께 본다.
 * 세그먼트마다 길이가 묶여 있고 앞머리가 고정이라 되돌아가며 찾을 일이 없다. 길이는 `isProductLogName` 이 먼저 자른다.
 */
const PRODUCT_LOG_NAME = new RegExp(
  "^(?:agents/[^/]{1,128}/){0,8}(?:exec-[^/]{1,64}\\.(?:jsonl|lock)|last-run\\.json|\\.prune-plan\\.json|notifications\\.log|\\.gitignore|evidence/[^/]{1,128}\\.jsonl)(?:\\.lock|\\.[^/]{1,128}\\.tmp)?$",
  CASELESS_PATHS ? "i" : "",
);
/** export: 1.8.0 이주 모듈(`WorkspaceDataMigration`)이 `<ws>/LOG` 에서 제품 파일만 고를 때 같은 규칙을 쓴다(한쪽만 고치는 결함 방지). */
export function isProductLogName(rest: string): boolean {
  return rest.length <= 512 && PRODUCT_LOG_NAME.test(rest);
}

/**
 * 도구가 스스로 만드는 잘 알려진 생성 캐시인가 (2026-11-08 N-1). 변경 추적 · 되돌리기 충돌 판정에서 뺀다 — `isProductRuntimePath` 와 같은
 * 설정 무관 바닥이다(`undo.excludeGlobs` 를 사용자가 정해도 빠지지 않는다).
 *
 * 이유: 시험 · 가져오기 한 번이 `__pycache__/*.pyc` 를 만들고, 원본이 바뀐 뒤의 다음 실행(AI 의 것이든 사용자의 것이든)이 그것을 다시 쓴다.
 * 그 파일을 "AI 가 바꾼 파일" 로 담으면 사용자가 시험을 돌린 것만으로 `/undo` 가 충돌로 막히고, 막히지 않아도 캐시 삭제 확인 카드를 띄운다.
 * 캐시는 사람이 고치는 파일이 아니라 원본에서 다시 만들어지고, 파이썬은 원본의 시각 · 크기로 낡은 pyc 를 스스로 버린다.
 * 부작용: 되돌리기가 AI 실행이 만든 캐시를 지우지 않는다(보고 대상, 무해).
 *
 * 폴더 이름은 경로 마디가 **정확히** 같을 때만이다(`my__pycache__/` · `pytest_cache/` 는 사용자 폴더). `*.pyc` 는 마지막 마디의 확장자다.
 * `node_modules` · `dist` · `target` 같은 빌드 산출물은 사용자가 고치거나 저장소에 넣기도 해서 여기 두지 않는다. 정규식 없이 마디를 한 번 훑는다.
 */
export function isGeneratedCachePath(relPosix: string): boolean {
  if (!relPosix) return false;
  const segments = (CASELESS_PATHS ? relPosix.toLowerCase() : relPosix).split("/");
  for (const segment of segments) {
    if (GENERATED_CACHE_DIRS.has(segment)) return true;
  }
  const last = segments[segments.length - 1]!;
  return last.length > ".pyc".length && last.endsWith(".pyc");
}
const GENERATED_CACHE_DIRS = new Set(["__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache"]);

/** Minimal glob matcher supporting `*` (within a segment) and `**` (across segments). */
export function matchGlob(relPosix: string, glob: string): boolean {
  const normalizedGlob = glob.replace(/\/+$/, "");
  const escapeSeg = (segment: string) =>
    segment.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, "[^/]*");
  // Split on ** (cross-segment wildcard) and rejoin with .* — avoids a sentinel placeholder.
  const escaped = normalizedGlob.split("**").map(escapeSeg).join(".*");
  const re = new RegExp(`^${escaped}(?:/.*)?$`);
  return re.test(relPosix);
}

export function isAbsolutePath(value: string): boolean {
  return value.startsWith("/") || /^[a-zA-Z]:[\\/]/.test(value);
}
