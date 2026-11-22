import { randomUUID } from "node:crypto";
import { mkdir, readFile, realpath, rename, stat, unlink, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { isEditableUtf8Text, nonUtf8EditRefusal } from "../runtime/Utf8Text.js";
import { assertPlainWorkspacePath } from "./impls/workspacePathGuard.js";

export interface PatchApplyResult {
  files: string[];
  hunks: number;
}

interface FilePatch {
  oldPath?: string;
  newPath?: string;
  hunks: Hunk[];
}

interface Hunk {
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  lines: Array<{ kind: "context" | "add" | "remove"; text: string }>;
}

export async function applyUnifiedPatch(workspaceRoot: string, patch: string): Promise<PatchApplyResult> {
  const filePatches = parseUnifiedPatch(patch);
  const changed: string[] = [];
  let hunkCount = 0;
  const rootReal = await realpath(workspaceRoot).catch(() => path.resolve(workspaceRoot));
  /*
   * 쓰기 전에 대상 전부를 검사한다 (2026-10-22 QA 후속, C-BUG-001). UTF-8 이 아닌 기존 파일을 문자열로 패치하면 원본이 U+FFFD 로
   * 깨진다 — 그런 대상이 하나라도 있으면 아무 파일도 쓰지 않고 거절한다(앞 파일만 쓰인 반쪽 패치를 남기지 않는다). 경계 검사도 여기서
   * 먼저 해, 밖을 가리키는 대상의 내용을 읽지 않는다. 지우는 대상은 바이트를 다루지 않으므로 보지 않는다.
   */
  for (const filePatch of filePatches) {
    const isDeletion = filePatch.newPath !== undefined && normalizePatchPath(filePatch.newPath) === undefined;
    if (isDeletion) continue;
    const relative = normalizePatchPath(filePatch.newPath ?? filePatch.oldPath);
    if (!relative) throw new Error("patch file path missing");
    const target = workspacePath(workspaceRoot, relative);
    await verifyNoEscapingSymlinksPatch(rootReal, path.dirname(target), workspaceRoot);
    const existing = await realpath(target).catch(() => undefined);
    if (existing && !isUnderRoot(rootReal, existing)) throw new Error("patch target escapes workspace via symlink");
    const bytes = await readFile(target).catch(() => undefined);
    if (bytes !== undefined && !isEditableUtf8Text(bytes)) throw new Error(nonUtf8EditRefusal("patch_file", relative));
  }
  for (const filePatch of filePatches) {
    const isDeletion = filePatch.newPath !== undefined && normalizePatchPath(filePatch.newPath) === undefined;
    const relative = isDeletion
      ? normalizePatchPath(filePatch.oldPath)
      : normalizePatchPath(filePatch.newPath ?? filePatch.oldPath);
    if (!relative) throw new Error("patch file path missing");
    const target = workspacePath(workspaceRoot, relative);
    const parent = path.dirname(target);
    await verifyNoEscapingSymlinksPatch(rootReal, parent, workspaceRoot);
    const existing = await realpath(target).catch(() => undefined);
    if (existing && !isUnderRoot(rootReal, existing)) throw new Error("patch target escapes workspace via symlink");
    if (isDeletion) {
      const exists = await stat(target).then(() => true).catch(() => false);
      if (exists) await unlink(target);
      changed.push(relative);
      hunkCount += filePatch.hunks.length;
      continue;
    }
    const before = await readFile(target, "utf8").catch(() => "");
    const after = applyFilePatch(before, filePatch);
    await mkdir(parent, { recursive: true });
    await writeFileAtomicPatch(target, after);
    changed.push(relative);
    hunkCount += filePatch.hunks.length;
  }
  return { files: changed, hunks: hunkCount };
}

async function verifyNoEscapingSymlinksPatch(rootReal: string, start: string, workspaceRoot: string): Promise<void> {
  const rel = path.relative(workspaceRoot, start);
  if (!rel || rel.startsWith("..")) return;
  let current = workspaceRoot;
  for (const part of rel.split(path.sep).filter(Boolean)) {
    current = path.join(current, part);
    const currentReal = await realpath(current).catch(() => null);
    if (currentReal === null) break;
    if (!isUnderRoot(rootReal, currentReal)) throw new Error("patch target escapes workspace via symlink");
  }
}

function isUnderRoot(root: string, candidate: string): boolean {
  const normalizedRoot = root.replace(/[\\/]$/, "");
  if (candidate === normalizedRoot) return true;
  return candidate.startsWith(normalizedRoot + path.sep);
}

async function writeFileAtomicPatch(target: string, content: string): Promise<void> {
  const tmp = `${target}.${process.pid}.${Date.now()}.${randomUUID()}.tmp`;
  await writeFile(tmp, content, "utf8");
  try {
    await rename(tmp, target);
  } catch (error) {
    await unlink(tmp).catch(() => undefined);
    throw error;
  }
}

export function parseUnifiedPatch(patch: string): FilePatch[] {
  const lines = patch.replace(/\r\n/g, "\n").split("\n");
  const files: FilePatch[] = [];
  let current: FilePatch | undefined;
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    if (line.startsWith("--- ")) {
      const oldPath = line.slice(4).trim();
      index += 1;
      if (!lines[index]?.startsWith("+++ ")) throw new Error("unified patch missing +++ header");
      current = { oldPath, newPath: lines[index].slice(4).trim(), hunks: [] };
      files.push(current);
      index += 1;
      continue;
    }
    if (line.startsWith("@@ ")) {
      if (!current) throw new Error("hunk without file header");
      const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
      if (!match) throw new Error(`invalid hunk header: ${line}`);
      const hunk: Hunk = {
        oldStart: Number(match[1]),
        oldCount: Number(match[2] ?? 1),
        newStart: Number(match[3]),
        newCount: Number(match[4] ?? 1),
        lines: [],
      };
      current.hunks.push(hunk);
      index += 1;
      while (index < lines.length && !lines[index].startsWith("@@ ") && !lines[index].startsWith("--- ")) {
        const body = lines[index];
        if (body.startsWith("+")) hunk.lines.push({ kind: "add", text: body.slice(1) });
        else if (body.startsWith("-")) hunk.lines.push({ kind: "remove", text: body.slice(1) });
        else if (body.startsWith(" ")) hunk.lines.push({ kind: "context", text: body.slice(1) });
        else if (body.startsWith("\\ No newline")) {
          // Marker is informational for this small patcher.
        } else if (body.length === 0 && index === lines.length - 1) {
          break;
        } else if (body.length === 0) {
          throw new Error("empty hunk lines must be prefixed with a space");
        } else {
          throw new Error(`invalid hunk line: ${body}`);
        }
        index += 1;
      }
      continue;
    }
    index += 1;
  }
  if (files.length === 0) throw new Error("patch contains no file changes");
  return files;
}

function applyFilePatch(content: string, filePatch: FilePatch): string {
  const hadTrailingNewline = content.endsWith("\n");
  const source = content.length === 0 ? [] : content.replace(/\n$/, "").split("\n");
  const output: string[] = [];
  let cursor = 0;
  for (const hunk of filePatch.hunks) {
    const hunkStart = Math.max(0, hunk.oldStart - 1);
    while (cursor < hunkStart) {
      output.push(source[cursor] ?? "");
      cursor += 1;
    }
    for (const line of hunk.lines) {
      if (line.kind === "context") {
        if ((source[cursor] ?? "") !== line.text) throw new Error(`patch context mismatch near line ${cursor + 1}`);
        output.push(source[cursor] ?? "");
        cursor += 1;
      } else if (line.kind === "remove") {
        if ((source[cursor] ?? "") !== line.text) throw new Error(`patch removal mismatch near line ${cursor + 1}`);
        cursor += 1;
      } else {
        output.push(line.text);
      }
    }
  }
  while (cursor < source.length) {
    output.push(source[cursor] ?? "");
    cursor += 1;
  }
  return `${output.join("\n")}${hadTrailingNewline || output.length > 0 ? "\n" : ""}`;
}

function normalizePatchPath(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const cleaned = value.replace(/^([ab])\//, "").trim();
  if (cleaned === "/dev/null") return undefined;
  return cleaned;
}

function workspacePath(root: string, value: string): string {
  // 1.8.0 S5: the same `connect-data:` / NTFS-stream refusal as the shared guard — patch_file is a write path too.
  assertPlainWorkspacePath(value);
  const resolved = path.resolve(root, value);
  const relative = path.relative(root, resolved);
  if (relative.startsWith("..") || path.resolve(relative) === relative) throw new Error("patch target must stay inside the workspace");
  return resolved;
}
