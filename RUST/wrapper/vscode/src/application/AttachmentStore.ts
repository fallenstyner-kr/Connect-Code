/**
 * 붙여넣거나 끌어다 놓은 이미지를 이 작업공간의 중앙 데이터 폴더에 준비한다 (GUI_Plan 52 A-1·A-5, 1.8.0 S5).
 *
 * ## 왜 코어에 있나
 *
 * 처음에는 `desktop/src/agent/` 에 두었다. 그런데 A-5 에서 `optional.imagePaste.enabled`
 * 기본값을 켜면 **VSIX 쪽도 같은 일을 해야 한다** — 안 그러면 거기선 칩만 생기고
 * 바이트는 "content not inlined" 로 접혀, 모델이 열 수 없는 이름만 남는다. 한쪽은
 * 동작하고 한쪽은 동작하는 첲만 하는 것이 AGENTS.md §9 가 표로 적어 둔 그 결함이다.
 *
 * 그래서 판정과 저장은 여기 한 자리에 두고, 두 호스트가 같은 함수를 부른다.
 *
 * ## 왜 파일로 두나
 *
 * 실행 페이로드에 바이트를 실을 수는 없다 — `startRun.message` 는 200,000자 상한이고
 * `contextRefs` 는 경로만 받는다. 그리고 그것이 옳다: 실행 요청이 MB 를 나르면
 * 미리보기·재시도·큐가 전부 무거워진다. 그래서 바이트는 **보내기 전에 한 번** 파일로
 * 내려놓고, 그다음부터는 기존 첨부와 똑같이 **경로**로 다닌다.
 *
 * ## 왜 중앙 데이터 폴더의 `attachments/` 인가 (1.8.0 결정 5)
 *
 * 1.7.x 까지는 작업공간의 `.connect-code/attachments/` 였다 — 작업공간 밖이면 파일 도구의 가드가
 * 막았기 때문이다. 1.8.0 부터 앱이 만드는 것은 작업공간에 두지 않는다. 바이트는
 * `<data>/workspaces/<slug>-<key>/attachments/YYYY-MM/` 에 쓰고(경로는 해석기 `workspaceStatePaths`),
 * 모델과 프롬프트에는 **가상 경로** `connect-data:attachments/YYYY-MM/…` 를 준다. 그 경로는
 * `read_file` · `read_media_file` 이 읽기 전용 예외로 연다(`workspacePathGuard.resolveReadablePath`) —
 * 절대 경로를 주면 계정명이 모델 입력에 실리고, 작업공간 가드도 막는다.
 * 이전 대화가 가리키는 `.connect-code/attachments/…` 원본은 지우지 않으므로 그대로 읽힌다(결정 3).
 *
 * ## 판정은 한 자리에서
 *
 * 형식과 크기는 `read_media_file` 이 쓰는 바로 그 함수(`detectImageMime`)와 그 상수
 * (`MEDIA_MAX_BYTES`)로 정한다. 두 벌을 두면 "붙여넣기는 됐는데 모델이 읽지는 못하는"
 * 상태가 만들어진다 — AGENTS.md §9 가 표로 적어 둔 한쪽만 고친 결함이 생기는 자리다.
 *
 * 확장자와 웹뷰가 준 `type` 문자열은 **믿지 않는다.** 둘 다 호출자가 만든 텍스트이고,
 * `.png` 라고 적힌 HTML 문서가 바로 "우리는 이미지만 받는다" 를 거짓으로 만드는 입력이다.
 *
 * Log contract: none. 순수 판정과 파일 쓰기만 하고, 실패는 타입이 있는 값으로 돌려준다 —
 * 던지지 않는다(부르는 쪽이 사용자에게 사유를 보여 줘야 하므로).
 */

import { mkdir, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { detectImageMime, MEDIA_MAX_BYTES } from "../engine/tools/impls/filesystemExtras.js";
import { virtualDataPath } from "../engine/tools/impls/workspacePathGuard.js";
import { workspaceStatePaths } from "../engine/runtime/WorkspaceDataPaths.js";
import { stripImageMetadata } from "../cowork/image/exif.js";

/** 모델 · 프롬프트에 보이는 첨부 폴더(가상 경로). 실제 위치는 {@link attachmentsDir}. */
export const ATTACHMENT_VIRTUAL_DIR = virtualDataPath("attachments");

/** 이 작업공간의 첨부 폴더(절대, 중앙 데이터 폴더 아래). 만들지 않는다. 홈 · 임시 폴더를 모두 모르면 던진다. */
export function attachmentsDir(workspaceRoot: string): string {
  return workspaceStatePaths(workspaceRoot).attachments;
}

const EXTENSION_BY_MIME: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "image/bmp": "bmp",
};

export type AttachmentRejection = "unsupported" | "too-large";

export interface PreparedAttachment {
  ok: true;
  mime: string;
  /** EXIF 를 걷어낸 바이트. 원본과 같을 수 있다(제거할 것이 없었던 경우). */
  data: Uint8Array;
  /** 어떤 종류의 메타데이터를 걷어냈는지 — 호출부가 로그 요약에 쓴다. 내용은 담지 않는다. */
  removedMetadata: string[];
}

export type PrepareResult = PreparedAttachment | { ok: false; reason: AttachmentRejection; limit: number };

/**
 * 바이트를 검사하고 위치 정보를 걷어낸다. 파일시스템을 건드리지 않는다.
 *
 * 크기는 **걷어낸 뒤**에 잰다. EXIF 가 큰 사진은 메타데이터만으로 수십 KB 를 먹는데,
 * 그것을 이유로 거절하면 정작 보낼 그림은 상한 안인데도 못 붙이게 된다.
 */
export function prepareAttachment(bytes: Uint8Array): PrepareResult {
  const mime = detectImageMime(bytes);
  if (!mime) return { ok: false, reason: "unsupported", limit: MEDIA_MAX_BYTES };
  const stripped = stripImageMetadata(bytes);
  if (stripped.data.byteLength > MEDIA_MAX_BYTES) {
    return { ok: false, reason: "too-large", limit: MEDIA_MAX_BYTES };
  }
  return { ok: true, mime, data: stripped.data, removedMetadata: stripped.removed };
}

/**
 * 이 첨부의 첨부 폴더 기준 하위 경로(`YYYY-MM/att_<ms>_<token>.<ext>`, `/` 구분).
 *
 * 사용자가 준 이름을 경로에 쓰지 않는다 — 클립보드 이미지에는 이름이 아예 없고, 있는
 * 경우에도 그것은 경로 조각을 담을 수 있는 외부 문자열이다. 화면에 보이는 이름과 디스크에
 * 놓이는 이름은 다른 문제이고, 여기서 정하는 것은 후자다.
 *
 * 월별 폴더로 나누는 것은 보존 정리를 위해서다 — 한 폴더에 수천 개가 쌓이면 지울 것을
 * 고르는 일이 목록 전체를 읽는 일이 된다.
 */
export function attachmentSubPath(mime: string, now: Date, token: string): string {
  const month = `${now.getUTCFullYear()}-${String(now.getUTCMonth() + 1).padStart(2, "0")}`;
  const extension = EXTENSION_BY_MIME[mime] ?? "bin";
  return `${month}/att_${now.getTime()}_${token}.${extension}`;
}

/** 모델 · 프롬프트에 보이는 이 첨부의 경로 — `connect-data:attachments/YYYY-MM/att_….<ext>`. */
export function attachmentRelPath(mime: string, now: Date, token: string): string {
  return `${ATTACHMENT_VIRTUAL_DIR}/${attachmentSubPath(mime, now, token)}`;
}

export interface StoredAttachment {
  /** 가상 경로 `connect-data:attachments/…` — 이것이 `ContextReference.path` 가 된다(읽기 전용 예외로 열린다). */
  path: string;
  mime: string;
  bytes: number;
  removedMetadata: string[];
}

/**
 * 준비된 첨부를 이 작업공간의 중앙 첨부 폴더에 쓴다. **작업공간에는 아무것도 만들지 않는다.**
 *
 * 쓰는 절대 경로는 해석기(`workspaceStatePaths`)에서 오고, 이름의 모든 조각은 여기서 만든다 —
 * 외부 문자열(웹뷰가 준 파일 이름)이 경로에 섞이지 않는다. 돌려주는 `path` 는 가상 경로다.
 */
export async function storeAttachment(
  workspaceRoot: string,
  prepared: PreparedAttachment,
  now: Date,
  token: string,
): Promise<StoredAttachment> {
  const sub = attachmentSubPath(prepared.mime, now, token);
  const absolute = path.join(attachmentsDir(workspaceRoot), ...sub.split("/"));
  await mkdir(path.dirname(absolute), { recursive: true });
  await writeFile(absolute, prepared.data);
  return {
    path: `${ATTACHMENT_VIRTUAL_DIR}/${sub}`,
    mime: prepared.mime,
    bytes: prepared.data.byteLength,
    removedMetadata: prepared.removedMetadata,
  };
}
