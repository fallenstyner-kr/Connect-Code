/**
 * 애드온 소스 해석 — **명시적으로 준 로컬 폴더**의 읽기 전용 스냅숏 (Plan 177 §8, P0).
 *
 * - URL(GitHub 등)은 이번 범위 밖이다. 네트워크를 쓰지 않고 `ADDON_SOURCE_URL_UNSUPPORTED` 를 돌려준다.
 * - 파일은 한 번만 읽어 메모리 스냅숏에 담는다. digest 계산 · 파싱 · 설치 복사가 모두 같은 바이트를 쓴다 — 읽은 뒤 원본이 바뀌어도
 *   분석한 것과 다른 것이 설치되지 않는다(TOCTOU).
 * - 링크(symlink · junction) · 하드링크 · Windows 장치명 · 금지 문자 · 대소문자 충돌 · 파일 수/크기/깊이 상한을 검사하고, 하나라도
 *   걸리면 스냅숏 전체를 거절한다. `.git` · `node_modules` 는 읽지 않는다(진단으로 남긴다).
 * - 어떤 프로세스도 띄우지 않는다. `.git` 의 커밋은 `HEAD` · refs 파일을 **읽어서만** 얻는다(git 실행 없음).
 *
 * 로그 계약: 기록하지 않는다. 오류는 `AddonError` 코드만 — 경로 · 계정명을 싣지 않는다. 실패는 호출자에게 그대로 간다(설치를 시작하지 않는다).
 */
import { createHash } from "node:crypto";
import { lstat, open, readdir, readFile } from "node:fs/promises";
import * as path from "node:path";
import { normalizeWorkspaceRoot } from "../runtime/WorkspaceDataPaths.js";
import { AddonError, type AddonDiagnostic, type AddonErrorCode } from "./AddonTypes.js";

export interface SourceLimits {
  maxFiles: number;
  maxFileBytes: number;
  maxTotalBytes: number;
  maxDepth: number;
}

/** 지침형 애드온에 넉넉한 상한. 넘으면 플러그인 폴더를 직접 지정하게 안내한다. */
export const DEFAULT_SOURCE_LIMITS: Readonly<SourceLimits> = Object.freeze({
  maxFiles: 2000,
  maxFileBytes: 2 * 1024 * 1024,
  maxTotalBytes: 32 * 1024 * 1024,
  maxDepth: 16,
});

/** 읽지 않는 폴더 — 저장소 메타데이터와 설치된 의존성. 플러그인 구성요소가 아니다. */
const SKIPPED_DIRS = new Set([".git", "node_modules"]);

/** Windows 가 장치로 여는 이름(확장자를 붙여도, 상위첨자 숫자여도). */
const DEVICE_STEM = /^(con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³]|conin\$|conout\$)$/i;
/** Windows 에서 만들 수 없거나 다른 뜻이 되는 문자(`:` 은 대체 데이터 스트림), 제어 문자, 백슬래시. */
// eslint-disable-next-line no-control-regex
const BAD_NAME_CHARS = /[<>:"|?*\\\u0000-\u001f]/;

export interface SourceSnapshot {
  /** 플러그인 루트 기준 상대 경로(`/`) → 내용. 키는 정렬돼 있다. */
  files: ReadonlyMap<string, Buffer>;
  /** sha256 hex — 상대 경로 · 크기 · 내용 해시의 정렬 목록 위에서. */
  digest: string;
  totalBytes: number;
  /** 건너뛴 폴더 · 특수 파일. */
  diagnostics: AddonDiagnostic[];
}

/** URL 꼴인가 — `https://` · `git@host:` · `github:owner/repo`. Windows 드라이브(`C:\`)는 아니다. */
export function isRemoteSourceSpec(spec: string): boolean {
  const value = spec.trim();
  return /^[a-z][a-z0-9+.-]+:\/\//i.test(value) || /^git@[^:\s]+:/i.test(value) || /^(github|gh|gitlab|bitbucket):/i.test(value);
}

/**
 * 사용자가 준 소스 지정을 절대 폴더로 푼다. URL 이면 `ADDON_SOURCE_URL_UNSUPPORTED`(네트워크 호출 없음).
 * 상대 경로는 `baseDir`(작업공간 루트) 기준이다 — 읽기만 하므로 작업공간 안 폴더도 받는다.
 */
export async function resolveLocalSourceRoot(spec: string, baseDir: string): Promise<string> {
  const value = spec.trim();
  if (!value) throw new AddonError("ADDON_SOURCE_MISSING");
  if (isRemoteSourceSpec(value)) throw new AddonError("ADDON_SOURCE_URL_UNSUPPORTED");
  if (value.includes("\0")) throw new AddonError("ADDON_SOURCE_BAD_NAME");
  const root = path.resolve(baseDir, value);
  const info = await lstat(root).catch(() => undefined);
  if (!info) throw new AddonError("ADDON_SOURCE_MISSING");
  if (info.isSymbolicLink()) throw new AddonError("ADDON_SOURCE_LINK");
  if (!info.isDirectory()) throw new AddonError("ADDON_SOURCE_NOT_DIRECTORY");
  return root;
}

/** 경로 조각 하나의 이름 검사. 문제가 없으면 `undefined`. */
export function checkEntryName(name: string): AddonErrorCode | undefined {
  if (name.length === 0 || name === "." || name === "..") return "ADDON_SOURCE_BAD_NAME";
  if (BAD_NAME_CHARS.test(name) || /[. ]$/.test(name)) return "ADDON_SOURCE_BAD_NAME";
  const stem = name.split(".")[0] ?? name;
  if (DEVICE_STEM.test(stem.trim())) return "ADDON_SOURCE_DEVICE_NAME";
  return undefined;
}

/** 대소문자만 다른 상대 경로 묶음(대소문자를 가리지 않는 파일시스템에서 서로를 덮는다). 각 묶음의 첫 경로를 돌려준다. */
export function findCaseCollisions(relPaths: readonly string[]): string[] {
  const seen = new Map<string, string>();
  const collisions: string[] = [];
  for (const rel of relPaths) {
    const folded = rel.toLowerCase();
    const first = seen.get(folded);
    if (first === undefined) seen.set(folded, rel);
    else if (first !== rel) collisions.push(first);
  }
  return [...new Set(collisions)];
}

/**
 * manifest · marketplace 가 적은 상대 경로를 플러그인 루트 기준 정규 상대 경로(`/`)로. 절대 경로 · 드라이브 · UNC ·
 * 루트 밖(`..`)이면 `undefined` — 호출자가 `ADDON_PATH_ESCAPE` 로 다룬다. 루트 자신은 `""`.
 */
export function normalizeDeclaredRelPath(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const raw = value.trim().replace(/\\/g, "/");
  if (raw.length === 0 || raw.includes("\0")) return undefined;
  if (raw.startsWith("/") || /^[A-Za-z]:/.test(raw) || raw.startsWith("//") || raw.startsWith("~")) return undefined;
  const parts: string[] = [];
  for (const segment of raw.split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") {
      if (parts.length === 0) return undefined;
      parts.pop();
      continue;
    }
    if (checkEntryName(segment) !== undefined) return undefined;
    parts.push(segment);
  }
  return parts.join("/");
}

/** 정렬된 (상대 경로 · 크기 · 내용 해시) 목록의 sha256. 같은 내용이면 어느 기계에서든 같다. */
export function computeDigest(files: ReadonlyMap<string, Buffer>): string {
  const hash = createHash("sha256");
  for (const rel of [...files.keys()].sort(compareRel)) {
    const content = files.get(rel)!;
    hash.update(`${rel}\0${content.length}\0${createHash("sha256").update(content as unknown as Uint8Array).digest("hex")}\n`);
  }
  return hash.digest("hex");
}

function compareRel(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

/**
 * 폴더 하나를 상한 안에서 읽어 스냅숏을 만든다. 링크 · 장치명 · 금지 문자 · 대소문자 충돌 · 상한 초과는 `AddonError` 로 거절한다.
 * 읽는 순간 바뀐 파일(lstat 과 연 핸들의 inode 가 다름)도 링크로 보고 거절한다.
 */
export async function snapshotDirectory(root: string, limits: SourceLimits = DEFAULT_SOURCE_LIMITS): Promise<SourceSnapshot> {
  const files = new Map<string, Buffer>();
  const diagnostics: AddonDiagnostic[] = [];
  let totalBytes = 0;
  const pending: Array<{ abs: string; rel: string; depth: number }> = [{ abs: root, rel: "", depth: 0 }];
  while (pending.length > 0) {
    const current = pending.pop()!;
    const entries = await readdir(current.abs, { withFileTypes: true }).catch(() => {
      throw new AddonError("ADDON_SOURCE_UNREADABLE");
    });
    for (const entry of entries) {
      const nameProblem = checkEntryName(entry.name);
      if (nameProblem) throw new AddonError(nameProblem);
      const rel = current.rel ? `${current.rel}/${entry.name}` : entry.name;
      const abs = path.join(current.abs, entry.name);
      if (entry.isSymbolicLink()) throw new AddonError("ADDON_SOURCE_LINK");
      if (entry.isDirectory()) {
        if (SKIPPED_DIRS.has(entry.name.toLowerCase())) {
          diagnostics.push({ code: "skipped-directory", relPath: rel });
          continue;
        }
        if (current.depth + 1 > limits.maxDepth) throw new AddonError("ADDON_SOURCE_TOO_DEEP");
        pending.push({ abs, rel, depth: current.depth + 1 });
        continue;
      }
      if (!entry.isFile()) {
        diagnostics.push({ code: "special-file-skipped", relPath: rel });
        continue;
      }
      if (files.size + 1 > limits.maxFiles) throw new AddonError("ADDON_SOURCE_TOO_MANY_FILES");
      const content = await readRegularFile(abs, limits.maxFileBytes);
      totalBytes += content.length;
      if (totalBytes > limits.maxTotalBytes) throw new AddonError("ADDON_SOURCE_TOO_LARGE");
      files.set(rel, content);
    }
  }
  if (findCaseCollisions([...files.keys()]).length > 0) throw new AddonError("ADDON_SOURCE_CASE_COLLISION");
  const sorted = new Map([...files.entries()].sort(([a], [b]) => compareRel(a, b)));
  return { files: sorted, digest: computeDigest(sorted), totalBytes, diagnostics };
}

/** 스냅숏의 하위 폴더 하나만 떼어 낸 새 스냅숏(marketplace 안의 플러그인). `prefix` 는 정규 상대 경로. */
export function subSnapshot(snapshot: SourceSnapshot, prefix: string): SourceSnapshot {
  if (prefix === "") return snapshot;
  const lead = `${prefix}/`;
  const files = new Map<string, Buffer>();
  let totalBytes = 0;
  for (const [rel, content] of snapshot.files) {
    if (!rel.startsWith(lead)) continue;
    files.set(rel.slice(lead.length), content);
    totalBytes += content.length;
  }
  const diagnostics = snapshot.diagnostics
    .filter((item) => item.relPath?.startsWith(lead))
    .map((item) => ({ ...item, relPath: item.relPath!.slice(lead.length) }));
  return { files, digest: computeDigest(files), totalBytes, diagnostics };
}

/** 정규 파일 하나를 상한 안에서 읽는다. 링크 · 하드링크 · 읽는 사이 바뀐 파일은 거절한다. */
async function readRegularFile(abs: string, maxBytes: number): Promise<Buffer> {
  const before = await lstat(abs).catch(() => {
    throw new AddonError("ADDON_SOURCE_UNREADABLE");
  });
  if (before.isSymbolicLink()) throw new AddonError("ADDON_SOURCE_LINK");
  if (!before.isFile()) throw new AddonError("ADDON_SOURCE_UNREADABLE");
  // 하드링크는 작업공간 밖 파일(예: 비밀 키)의 내용을 플러그인 파일 이름으로 끌어올 수 있다(`workspacePathGuard` 와 같은 규칙).
  if (before.nlink > 1) throw new AddonError("ADDON_SOURCE_LINK");
  if (before.size > maxBytes) throw new AddonError("ADDON_SOURCE_FILE_TOO_LARGE");
  const handle = await open(abs, "r").catch(() => {
    throw new AddonError("ADDON_SOURCE_UNREADABLE");
  });
  try {
    const opened = await handle.stat();
    if (!opened.isFile() || opened.ino !== before.ino || opened.dev !== before.dev) throw new AddonError("ADDON_SOURCE_LINK");
    if (opened.size > maxBytes) throw new AddonError("ADDON_SOURCE_FILE_TOO_LARGE");
    // 연 핸들에서 읽는다 — 경로로 다시 열면 그 사이 바뀐 대상(링크)을 따라갈 수 있다.
    const bytes = new Uint8Array(opened.size);
    let offset = 0;
    while (offset < bytes.length) {
      const { bytesRead } = await handle.read(bytes, offset, bytes.length - offset, offset);
      if (bytesRead === 0) break;
      offset += bytesRead;
    }
    return Buffer.from(bytes.subarray(0, offset)) as unknown as Buffer;
  } catch (error) {
    if (error instanceof AddonError) throw error;
    throw new AddonError("ADDON_SOURCE_UNREADABLE");
  } finally {
    await handle.close().catch(() => undefined);
  }
}

/** 출처 키 — 정규화한 절대 경로(+ marketplace 안 플러그인 경로)의 sha256. 경로 원문을 저장 기록에 싣지 않는다. */
export function sourceKeyFor(root: string, pluginRel: string): string {
  return createHash("sha256").update(`local-folder\0${normalizeWorkspaceRoot(root)}\0${pluginRel}`).digest("hex");
}

const SHA1_HEX = /^[0-9a-f]{40}$/;

/**
 * `.git` 의 현재 커밋을 **파일을 읽어서만** 얻는다(git 을 실행하지 않는다). `.git` 이 폴더가 아니거나(워크트리 포인터 파일) 링크이거나
 * 형식이 다르면 `undefined` — 모르는 것을 지어내지 않는다.
 */
export async function readGitCommit(root: string): Promise<string | undefined> {
  const gitDir = path.join(root, ".git");
  const info = await lstat(gitDir).catch(() => undefined);
  if (!info || info.isSymbolicLink() || !info.isDirectory()) return undefined;
  const readSmall = async (rel: string, max: number): Promise<string | undefined> => {
    const file = path.join(gitDir, ...rel.split("/"));
    const st = await lstat(file).catch(() => undefined);
    if (!st || !st.isFile() || st.size > max) return undefined;
    return (await readFile(file, "utf8").catch(() => undefined))?.trim();
  };
  const head = await readSmall("HEAD", 512);
  if (!head) return undefined;
  if (SHA1_HEX.test(head)) return head;
  const ref = /^ref:\s*(refs\/[A-Za-z0-9._/-]+)$/.exec(head)?.[1];
  if (!ref || ref.split("/").some((segment) => segment === ".." || segment === "")) return undefined;
  const loose = await readSmall(ref, 512);
  if (loose && SHA1_HEX.test(loose)) return loose;
  const packed = await readSmall("packed-refs", 1024 * 1024);
  for (const line of packed?.split(/\r?\n/) ?? []) {
    const match = /^([0-9a-f]{40}) (.+)$/.exec(line.trim());
    if (match && match[2] === ref) return match[1];
  }
  return undefined;
}
