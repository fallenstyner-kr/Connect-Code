/**
 * 첨부한 파일들을 프롬프트 뒤에 붙이는 규칙 (GUI_Plan 52 A-5).
 *
 * ## 왜 코어에 있나
 *
 * 이 로직은 `SidebarChatProvider.ts` 안에 있었고, 그래서 **실행해 볼 수 없었다** —
 * 모듈 밖으로 나오지 않고 `vscode` 를 끌고 다니는 파일 안에 감겨 있었으므로, 54회차에
 * 이미지 경로를 잉고도 소스를 읽는 테스트로밖에 확인할 수 없었다. 그것은 "이 문자열이
 * 소스에 있다" 를 보장할 뿐 "이 입력에 이 출력이 난다" 를 보장하지 않는다.
 *
 * 안에 VS Code 의존이 하나도 없다 — 입력은 문자열과 파일 목록, 출력은 문자열이다.
 * 그러니 UI 파일에 있을 이유가 애초에 없었고, 코어로 옮기면 진짜 입력을 넣어
 * 진짜 출력과 진짜 파일을 확인하는 테스트가 가능해진다.
 *
 * ## 예산
 *
 * 텍스트 본문은 전체 256 KiB · 파일당 64 KiB 까지만 인라인한다. 이미지는 이 예산을
 * 도에서 쓰지 않는다 — 본문이 아니라 경로 한 줄만 들어가기 때문이다.
 *
 * Log contract: none. 문자열 조립과 첨부 파일 쓰기만 하며, 실패는 던지지 않고 프롬프트에
 * 사유 한 줄로 남는다. 프롬프트 본문은 어떤 로그에도 싣지 않는다.
 */

import { createId } from "../engine/runtime/AtomicFile.js";
import { ATTACHED_FILES_MARKER, ATTACHMENTS_DEFAULT_PROMPT } from "../engine/contextStore/RuleExtractor.js";
import { prepareAttachment, storeAttachment } from "./AttachmentStore.js";
import type { ImageAttachment } from "../providers/types.js";

/** 조립된 프롬프트와, 그에 따라붙는 이미지 참조들(바이트 없음). */
export interface PromptWithAttachments {
  prompt: string;
  images: ImageAttachment[];
}

/** 웹뷰가 `FileReader.readAsDataURL` 로 만들어 보내는 모양. `data` 는 base64(또는 전체 data URL). */
export interface AttachedFile {
  name: string;
  type: string;
  data: string;
}

const ATTACHMENT_TOTAL_BUDGET_BYTES = 256 * 1024;
const ATTACHMENT_PER_FILE_BUDGET_BYTES = 64 * 1024;

/**
 * 첨부 목록을 프롬프트 뒤에 붙인다.
 *
 * ## 이미지는 이름만 남기지 않는다 (GUI_Plan 52 A-5)
 *
 * 전에는 이미지가 `- clip.png (image/png, binary or non-text — content not inlined)`
 * 한 줄로 접혔다. 그 줄은 모델에게 **열 수 없는 이름**을 준다 — 경로가 아니므로
 * `read_media_file` 도 부를 수 없다. 사용자는 붙였고, 칩도 보였고, 아무 일도 안 된다.
 *
 * 이제 데스크톱과 **같은 함수**로 내려놓고 경로를 준다(1.8.0 S5: 중앙 데이터 폴더에 쓰고 경로는
 * 읽기 전용 가상 경로 `connect-data:attachments/…` — 작업공간에는 아무것도 생기지 않는다). 바이트를
 * 프롬프트에 부지는 않는다 — 그것은 B 단계(시각 입력)의 일이고, 텍스트 전용
 * 모델에게는 수십 KB 짜리 글자 덩어리일 뿐이다.
 *
 * 쓰기가 실패하면 **그 사실을 적는다.** 조용히 빠지면 고치기 전과 같아진다.
 */
export async function withAttachedFiles(
  prompt: string,
  files: AttachedFile[],
  maxFiles: number | undefined,
  workspaceRoot: string,
): Promise<PromptWithAttachments> {
  const trimmed = prompt.trim();
  if (!files.length) return { prompt: trimmed, images: [] };
  // Honor connectCode.maxContextFiles by clipping the list before processing.
  // When the limit is exceeded, surface a short notice so the agent knows attachments were dropped.
  let droppedCount = 0;
  if (maxFiles !== undefined && maxFiles > 0 && files.length > maxFiles) {
    droppedCount = files.length - maxFiles;
    files = files.slice(0, maxFiles);
  }
  const blocks: string[] = [];
  /*
   * 시각 입력으로 보낼 참조 (GUI_Plan 52 B-4). 데스크톱과 같은 규칙이다 — 위의 텍스트
   * 블록을 **대체하지 않고 더한다.** 그림을 못 보는 모델에게도 경로는 쓸모가 있고,
   * 시각 입력이 거절돼 꺼진 뒤에도 동작이 조용히 줄지 않게 한다.
   */
  const images: ImageAttachment[] = [];
  let remainingBudget = ATTACHMENT_TOTAL_BUDGET_BYTES;
  for (const file of files) {
    const mime = (file.type || "application/octet-stream").toLowerCase();
    const isTextLike = mime.startsWith("text/") || /^application\/(json|xml|yaml|x-yaml|x-sh|javascript|typescript)/.test(mime) || /\.(md|markdown|txt|json|ya?ml|toml|csv|tsv|ini|conf|log|env)$/i.test(file.name);
    if (mime.startsWith("image/")) {
      const staged = await stageImageAttachment(workspaceRoot, file);
      blocks.push(staged.block);
      if (staged.image) images.push(staged.image);
      continue;
    }
    if (!isTextLike) {
      blocks.push(`- ${file.name} (${mime}, binary or non-text — content not inlined)`);
      continue;
    }
    if (remainingBudget <= 0) {
      blocks.push(`- ${file.name} (${mime}, omitted: attachment budget exhausted)`);
      continue;
    }
    const decoded = decodeAttachmentText(file);
    if (decoded === undefined) {
      blocks.push(`- ${file.name} (${mime}, failed to decode as text)`);
      continue;
    }
    const allowance = Math.min(ATTACHMENT_PER_FILE_BUDGET_BYTES, remainingBudget);
    const truncated = decoded.length > allowance;
    const body = truncated ? `${decoded.slice(0, allowance)}\n…[truncated ${decoded.length - allowance} more chars]` : decoded;
    remainingBudget -= body.length;
    const longestRun = Math.max(0, ...body.split("\n").map((line) => line.match(/^(`+)/)?.[1]?.length ?? 0));
    const fence = "`".repeat(Math.max(3, longestRun + 1));
    blocks.push(`### ${file.name} (${mime})\n\n${fence}\n${body}\n${fence}`);
  }
  const footer = droppedCount > 0 ? `\n\n(omitted ${droppedCount} additional attachment${droppedCount === 1 ? "" : "s"} due to maxContextFiles)` : "";
  return {
    // 머리는 저널의 규칙 추출이 사용자가 친 글과 첨부를 가르는 표식이다(Plan 171 리뷰 H-1 — 같은 상수).
    prompt: `${trimmed || ATTACHMENTS_DEFAULT_PROMPT}${ATTACHED_FILES_MARKER}${blocks.join("\n\n")}${footer}`,
    images,
  };
}

/**
 * 이미지 한 장을 이 작업공간의 중앙 첨부 폴더에 내려놓고, 프롬프트에 들어갈 한 블록을 돌려준다.
 * `workspaceRoot` 는 어느 작업공간의 데이터 폴더인지 정하는 데만 쓴다.
 *
 * 데스크톱의 `buildContextBlock()` 이 내는 블록과 **같은 모양**이어야 한다. 모델은
 * 두 호스트에서 같은 지시를 받아야 같게 행동한다.
 *
 * 던지지 않는다 — 부르는 곳은 프롬프트를 조립하는 중이고, 첨부 하나 때문에 전송
 * 자체를 놓치게 하는 것은 과잉이다.
 */
async function stageImageAttachment(
  workspaceRoot: string,
  file: AttachedFile,
): Promise<{ block: string; image?: ImageAttachment }> {
  if (!workspaceRoot) {
    return { block: `- ${file.name} (${file.type}, 작업공간이 열려 있지 않아 첨부를 저장하지 못했습니다)` };
  }
  const payload = file.data?.includes(",") ? file.data.slice(file.data.indexOf(",") + 1) : (file.data ?? "");
  let bytes: Uint8Array;
  try {
    bytes = Buffer.from(payload, "base64");
  } catch {
    return { block: `- ${file.name} (${file.type}, 첨부 데이터를 읽지 못했습니다)` };
  }
  const prepared = prepareAttachment(bytes);
  if (!prepared.ok) {
    const reason = prepared.reason === "too-large"
      ? `${Math.round(prepared.limit / 1024)} KB 를 넘어 보내지 않았습니다`
      : "지원하지 않는 형식이라 보내지 않았습니다 (png · jpeg · gif · webp · bmp)";
    return { block: `- ${file.name} (${prepared.reason === "too-large" ? file.type : "unsupported"}, ${reason})` };
  }
  try {
    const stored = await storeAttachment(workspaceRoot, prepared, new Date(), createId("att").slice(-8));
    return {
      image: { path: stored.path, mime: stored.mime, bytes: stored.bytes },
      /*
       * 블록은 **사실만** 적는다 (56회차 D). 조립 시점에는 그림이 실제로 나갈지 알 수 없고,
       * 못 받은 모델에게 `read_media_file` 을 권하면 base64 를 붙들고 PNG 를 손으로
       * 디코딩하는 데까지 간다. "보냈는가" 는 그것을 아는 런타임이 붙인다.
       */
      block: `### 이미지: ${stored.path} (${stored.mime}, ${stored.bytes} bytes)`,
    };
  } catch {
    return { block: `- ${file.name} (${prepared.mime}, 첨부를 저장하지 못했습니다)` };
  }
}

function decodeAttachmentText(file: AttachedFile): string | undefined {
  if (!file.data) return "";
  // FileReader.readAsDataURL produces `data:<mime>;base64,<payload>`; the webview may send
  // either the full data URL or just the base64 payload.
  const payload = file.data.includes(",") ? file.data.slice(file.data.indexOf(",") + 1) : file.data;
  try {
    const decoded = Buffer.from(payload, "base64").toString("utf8");
    // Reject content that looks binary (NUL bytes).
    if (decoded.includes("\0")) return undefined;
    return decoded;
  } catch {
    return undefined;
  }
}
