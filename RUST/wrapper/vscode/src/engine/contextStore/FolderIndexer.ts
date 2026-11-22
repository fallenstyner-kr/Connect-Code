/**
 * 작업공간 폴더 색인 — Plan 170 §6.1(`/context-store index <경로>`, 명시 명령으로만).
 *
 * - 경로 검사: 인자를 `resolveWorkspaceRealPath`(`workspacePathGuard` — realpath 가 작업공간 안)로 푼다. 밖이면 거절. 그 아래의 파일 ·
 *   폴더도 realpath 가 작업공간 밖이면(symlink · junction) 건너뛴다.
 * - 제외: `DEFAULT_WALK_IGNORED_DIRS`(glob · grep 과 같은 목록), 민감 경로(`isSensitiveForStorage`), 바이너리(앞 8 KiB 에 NUL), 파일당 2 MiB.
 * - .gitignore: 새 매처를 만들지 않고 `git ls-files -co --exclude-standard -z` 를 셸 없이 스트림으로 읽는다(파일 100,000개 · 30초 ·
 *   AbortSignal 상한). 상한 초과 · git 없음 · 저장소 아님 · git 실패면 제외 디렉터리 규칙만으로 물러나고 그 이유를 결과에 싣는다.
 *   계획은 이 함수를 `WorktreeManager.ts` 에 두라고 했으나 그 파일은 NUL 바이트를 담고 있어 이 모듈에 둔다(구현 기록 §16.2).
 * - 파일마다 세션 없는(`session_id NULL`) 파일 기반 아티팩트 행 하나 — 같은 경로를 다시 색인하면 해시가 같으면 건너뛰고, 다르면 같은 행을
 *   새 세대로 재색인한다. 128 KiB 배치 트랜잭션 규칙은 색인기와 같다. 진행률 콜백 · 취소.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 결과 요약(수 · 사유 코드)을 호출자(슬래시 명령)가 화면에 낸다. 경로는 작업공간 상대만.
 */
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { open, readdir, readFile, realpath, stat } from "node:fs/promises";
import * as path from "node:path";
import { isSensitiveForStorage } from "../permissions/SensitivePath.js";
import { DEFAULT_WALK_IGNORED_DIRS } from "../tools/impls/baseTools.js";
import { isUnder, resolveWorkspaceRealPath } from "../tools/impls/workspacePathGuard.js";
import { FOLDER_FILE_MAX_BYTES, SYNC_INDEX_MAX_BYTES } from "./ContextIndexer.js";
import type { ContextStoreHandle } from "./ContextStoreHost.js";
import { lineTable } from "./Chunker.js";

export const LIST_FILES_MAX = 100_000;
export const LIST_FILES_TIMEOUT_MS = 30_000;
/** 한 번의 폴더 색인이 읽어 넣는 총 바이트 상한(Plan 170 리뷰 L-10) — 넘으면 멈추고 `total-limit` 로 알린다. */
export const FOLDER_INDEX_TOTAL_MAX_BYTES = 256 * 1024 * 1024;

export type ListingFallback = "git-missing" | "not-a-repo" | "git-failed" | "too-many-files" | "timeout" | "aborted";

export interface IndexableListing {
  /** 작업공간 상대 경로(`/` 구분). */
  files: string[];
  source: "git" | "walk";
  fallback?: ListingFallback;
  truncated?: boolean;
}

/**
 * `git ls-files -co --exclude-standard -z` — 추적 + 추적 안 됨(무시 제외). stdout 을 스트림으로 읽어 NUL 로 나눈다. 셸 없음.
 * 실패 · 상한이면 `{ fallback }`.
 */
export function listIndexableFiles(root: string, signal?: AbortSignal): Promise<{ files: string[] } | { fallback: ListingFallback }> {
  return new Promise((resolve) => {
    if (signal?.aborted) {
      resolve({ fallback: "aborted" });
      return;
    }
    let settled = false;
    const files: string[] = [];
    let pending = "";
    let child: ReturnType<typeof spawn>;
    try {
      child = spawn("git", ["-C", root, "ls-files", "-co", "--exclude-standard", "-z"], {
        shell: false,
        windowsHide: true,
        stdio: ["ignore", "pipe", "ignore"],
        env: { ...process.env, GIT_OPTIONAL_LOCKS: "0" },
      });
    } catch {
      resolve({ fallback: "git-missing" });
      return;
    }
    const finish = (result: { files: string[] } | { fallback: ListingFallback }): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      try { child.kill(); } catch { /* 이미 끝났다 */ }
      resolve(result);
    };
    const onAbort = (): void => finish({ fallback: "aborted" });
    const timer = setTimeout(() => finish({ fallback: "timeout" }), LIST_FILES_TIMEOUT_MS);
    signal?.addEventListener("abort", onAbort, { once: true });
    child.on("error", (error) => finish({ fallback: (error as Error & { code?: string }).code === "ENOENT" ? "git-missing" : "git-failed" }));
    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (data: string) => {
      pending += data;
      const parts = pending.split("\0");
      pending = parts.pop() ?? "";
      for (const part of parts) {
        if (part.length === 0) continue;
        files.push(part);
        if (files.length > LIST_FILES_MAX) {
          finish({ fallback: "too-many-files" });
          return;
        }
      }
    });
    child.on("close", (code) => {
      if (code === 0) finish({ files });
      else finish({ fallback: code === 128 ? "not-a-repo" : "git-failed" });
    });
  });
}

/** git 이 없을 때 — 제외 디렉터리 규칙만으로 걷는다. 링크는 따라가지 않는다. */
async function walkFiles(rootReal: string, startReal: string, signal?: AbortSignal): Promise<{ files: string[]; truncated: boolean }> {
  const out: string[] = [];
  const stack = [startReal];
  while (stack.length > 0) {
    if (signal?.aborted) break;
    const dir = stack.pop()!;
    const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      if (entry.isSymbolicLink()) continue;
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (!DEFAULT_WALK_IGNORED_DIRS.has(entry.name)) stack.push(full);
        continue;
      }
      if (!entry.isFile()) continue;
      out.push(path.relative(rootReal, full).split(path.sep).join("/"));
      if (out.length >= LIST_FILES_MAX) return { files: out, truncated: true };
    }
  }
  return { files: out, truncated: false };
}

export type FolderSkipReason = "ignored-dir" | "sensitive" | "outside-workspace" | "too-large" | "binary" | "unreadable" | "total-limit";

export interface FolderIndexResult {
  ok: true;
  /** 색인한 범위(작업공간 상대). */
  target: string;
  listing: "git" | "walk";
  fallback?: ListingFallback;
  total: number;
  indexed: number;
  unchanged: number;
  skipped: Partial<Record<FolderSkipReason, number>>;
  cancelled: boolean;
}

export type FolderIndexError = { ok: false; code: "outside-workspace" | "not-a-directory" | "store-unavailable" };

export interface FolderIndexOptions {
  signal?: AbortSignal;
  onProgress?: (progress: { done: number; total: number }) => void;
}

/** 앞 8 KiB 에 NUL 이 있으면 바이너리. */
async function looksBinary(file: string): Promise<boolean> {
  const handle = await open(file, "r");
  try {
    const buffer = new Uint8Array(8 * 1024);
    const { bytesRead } = await handle.read(buffer, 0, buffer.byteLength, 0);
    for (let i = 0; i < bytesRead; i += 1) if (buffer[i] === 0) return true;
    return false;
  } finally {
    await handle.close().catch(() => undefined);
  }
}

/**
 * `/context-store index <경로>` — §6.1. 작업공간 밖이면 `outside-workspace`. 결과는 수 · 사유 코드만(경로 · 본문 없음).
 */
export async function indexWorkspaceFolder(handle: ContextStoreHandle, workspaceRoot: string, target: string, options: FolderIndexOptions = {}): Promise<FolderIndexResult | FolderIndexError> {
  let startReal: string;
  let rootReal: string;
  try {
    const resolved = await resolveWorkspaceRealPath(workspaceRoot, target && target.trim() ? target.trim() : ".", "read");
    startReal = await realpath(resolved);
    rootReal = await realpath(workspaceRoot);
    if (!isUnder(rootReal, startReal)) return { ok: false, code: "outside-workspace" };
  } catch {
    return { ok: false, code: "outside-workspace" };
  }
  if (!(await stat(startReal).then((info) => info.isDirectory(), () => false))) return { ok: false, code: "not-a-directory" };
  const opened = handle.store();
  const indexer = handle.indexer();
  const repository = handle.artifacts();
  if (!opened || !indexer || !repository) return { ok: false, code: "store-unavailable" };
  const startRel = path.relative(rootReal, startReal).split(path.sep).join("/");

  let listing: IndexableListing;
  const git = await listIndexableFiles(rootReal, options.signal);
  if ("files" in git) {
    const prefix = startRel ? `${startRel}/` : "";
    listing = { files: git.files.filter((file) => !prefix || file.startsWith(prefix)), source: "git" };
  } else {
    const walked = await walkFiles(rootReal, startReal, options.signal);
    listing = { files: walked.files, source: "walk", fallback: git.fallback, ...(walked.truncated ? { truncated: true } : {}) };
  }

  const skipped: Partial<Record<FolderSkipReason, number>> = {};
  const skip = (reason: FolderSkipReason): void => {
    skipped[reason] = (skipped[reason] ?? 0) + 1;
  };
  const db = opened.store.handle();
  const projectId = opened.scope.projectId;
  let indexed = 0;
  let unchanged = 0;
  let done = 0;
  let cancelled = false;
  let totalBytes = 0;
  for (const rel of listing.files) {
    if (options.signal?.aborted) {
      cancelled = true;
      break;
    }
    if (totalBytes >= FOLDER_INDEX_TOTAL_MAX_BYTES) {
      // 리뷰 L-10: 총량 상한 — 남은 파일은 이번에 넣지 않는다(다음 명령이 이어서 — 바뀌지 않은 파일은 건너뛴다).
      skipped["total-limit"] = listing.files.length - done;
      break;
    }
    done += 1;
    options.onProgress?.({ done, total: listing.files.length });
    const parts = rel.split("/");
    if (parts.slice(0, -1).some((part) => DEFAULT_WALK_IGNORED_DIRS.has(part))) {
      skip("ignored-dir");
      continue;
    }
    if (isSensitiveForStorage(rel)) {
      skip("sensitive");
      continue;
    }
    const absolute = path.join(rootReal, ...parts);
    let real: string;
    try {
      // 링크(symlink · junction)는 실제 위치로 풀어 아래에서 작업공간 안인지 본다 — 밖을 가리키면 건너뛴다.
      real = await realpath(absolute);
    } catch {
      skip("unreadable");
      continue;
    }
    if (!isUnder(rootReal, real)) {
      skip("outside-workspace");
      continue;
    }
    let info;
    try {
      info = await stat(real);
    } catch {
      skip("unreadable");
      continue;
    }
    if (!info.isFile()) continue;
    if (info.size > FOLDER_FILE_MAX_BYTES) {
      skip("too-large");
      continue;
    }
    try {
      if (await looksBinary(real)) {
        skip("binary");
        continue;
      }
      const data = await readFile(real);
      totalBytes += data.byteLength;
      const fileSha256 = createHash("sha256").update(data).digest("hex");
      const text = new TextDecoder("utf-8").decode(data);
      const fileMtime = new Date(info.mtimeMs).toISOString();
      const existing = db.prepare(
        "SELECT artifact_id, file_sha256, index_state FROM artifacts WHERE project_id = ? AND session_id IS NULL AND source_kind = 'file' AND source_locator = ? ORDER BY created_at DESC LIMIT 1",
      ).get(projectId, rel);
      if (existing && existing.file_sha256 === fileSha256 && existing.index_state === "indexed") {
        unchanged += 1;
        continue;
      }
      const lines = lineTable(text).length;
      if (existing) {
        if (await indexer.reindexFileArtifact(String(existing.artifact_id), { text, fileSha256, fileMtime })) indexed += 1;
        else skip("unreadable");
        continue;
      }
      const stored = await repository.recordFile({
        attempt: 1,
        toolName: "context-store-index",
        sourceKind: "file",
        sourceLocator: rel,
        byteLength: data.byteLength,
        mimeType: "text/plain",
        classification: "file",
        fileSha256,
        fileMtime,
        readLineStart: 1,
        readLineEnd: Math.max(1, lines),
      });
      const outcome = await indexer.indexNow(
        { sourceType: "artifact", sourceId: stored.artifactId, text, firstLine: 1 },
        { singleTransaction: data.byteLength <= SYNC_INDEX_MAX_BYTES, expired: () => options.signal?.aborted === true },
      );
      if (outcome.state === "indexed") indexed += 1;
      else if (outcome.state === "deferred") {
        cancelled = true;
        break;
      } else skip("unreadable");
    } catch {
      skip("unreadable");
    }
  }
  return {
    ok: true,
    target: startRel || ".",
    listing: listing.source,
    ...(listing.fallback ? { fallback: listing.fallback } : {}),
    total: listing.files.length,
    indexed,
    unchanged,
    skipped,
    cancelled,
  };
}
