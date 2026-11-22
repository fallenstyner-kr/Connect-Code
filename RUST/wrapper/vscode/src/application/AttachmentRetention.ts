/**
 * 붙여넣어 쌓인 첨부를 정리한다 (GUI_Plan 52 D-7).
 *
 * ## 왜 정책이 필요한가
 *
 * 붙여넣기가 켜지면서 첨부 폴더(1.8.0 부터 중앙 데이터 폴더의 `attachments/`, 모델에게는
 * `connect-data:attachments/`)는 **사용자가 만든 줄 모르는 채 자라는 유일한 폴더**가 됐다. 한 장은 180 KB 이하지만 지우는 사람이 아무도 없다. 화면 캡처를
 * 자주 붙이는 사용자는 하루에 수 MB 를 남기고, 그것을 아무도 말해 주지 않는다.
 *
 * ## 왜 이렇게 조심스러운가
 *
 * 이 코드는 **파일을 지운다.** 그래서 실행 로그 정리(`pruneWithGrace`, AGENTS.md §8.3.6)가 세운 규율을
 * 그대로 따른다. 1.8.0 부터 보는 곳은 중앙 첨부 폴더뿐이다 — 작업공간에 남은 이전 `.connect-code/attachments/`
 * 원본은 건드리지 않는다(결정 3: 원본은 지우지 않는다. 앱은 작업공간을 바꾸지 않는다).
 *
 * · **유예 1회.** 첫 계산은 아무것도 지우지 않고 무엇이 사라질지 계획만 남긴다. 한 번도
 *   적용된 적 없는 정책을 켜는 순간 예상하지 못한 양이 사라질 수 있고, 되돌릴 수 없다.
 * · **우리가 만든 이름만 본다.** `att_<ms>_<token>.<ext>` 는 `attachmentRelPath` 가 스스로
 *   만든 이름이다. 그 형식이 아닌 파일은 우리가 놓은 것이 아니므로 건드리지 않는다 —
 *   사용자가 그 폴더에 무엇을 두었든 그것은 사용자의 것이다.
 * · **오늘 것은 지우지 않는다.** 방금 붙인 그림이 이번 대화에서 참조되고 있다.
 * · **한 번에 지우는 개수에 상한을 둔다.** 오래 방치된 트리가 부팅 경로를 막지 않게 한다.
 * · **`retentionDays <= 0` 이면 아무것도 하지 않는다.** 끄는 길이 있어야 한다.
 *
 * ## 지워진 첨부를 참조하던 대화는?
 *
 * 프롬프트에 남은 것은 경로 한 줄이고, 두 호스트 모두 파일이 없으면 **없다고 말한다**
 * (데스크톱 `buildContextBlock` 의 `omitted`, 코어 `stageImageAttachment` 의 사유 문구).
 * 조용히 빠지지 않으므로, 오래된 대화를 다시 열었을 때 사용자는 무슨 일이 있었는지 안다.
 *
 * Log contract: none. 이 모듈은 실행 로그에 쓰지 않는다 — 부팅 경로에서 fire-and-forget 으로
 * 돌고, 실패는 삼킨다. 무엇이 지워질 예정인지는 계획 파일(`.prune-plan.json`)에 남아
 * 호출부가 읽을 수 있다. 파일 **이름**만 담고 내용은 담지 않는다.
 */

import { mkdir, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { ATTACHMENT_VIRTUAL_DIR, attachmentsDir } from "./AttachmentStore.js";

/** 우리가 만든 첨부의 이름. 이 형식이 아니면 사용자의 파일이므로 건드리지 않는다. */
const MANAGED_NAME = /^att_\d+_[A-Za-z0-9_-]+\.[A-Za-z0-9]+$/;

/** 월 폴더 이름. 다른 이름의 폴더에는 들어가지 않는다. */
const MONTH_DIR = /^\d{4}-\d{2}$/;

/** 한 번에 지우는 개수 상한 — 방치된 트리가 부팅을 막지 않게. */
const MAX_PRUNE_PER_PASS = 200;

const PLAN_FILE = ".prune-plan.json";

export interface AttachmentPrunePlan {
  retentionDays: number;
  plannedAt: string;
  files: string[];
  bytes: number;
}

export interface AttachmentPruneOutcome {
  /** 실제로 지운 개수. 유예 패스에서는 0 이다. */
  deleted: number;
  /** 다음 패스로 미룬 개수. */
  deferred: number;
  /** 가상 경로(`connect-data:attachments/…`). */
  files: string[];
  bytes: number;
}

const NOTHING: AttachmentPruneOutcome = { deleted: 0, deferred: 0, files: [], bytes: 0 };

/** 중앙 첨부 폴더(해석기). 홈 · 임시 폴더를 모두 모르면 던진다 — 부르는 쪽은 "정리할 것 없음" 으로 다룬다. */
function attachmentsRoot(workspaceRoot: string): string {
  return attachmentsDir(workspaceRoot);
}

function planPath(workspaceRoot: string): string {
  return path.join(attachmentsRoot(workspaceRoot), PLAN_FILE);
}

/** 같은 날짜인가 — 오늘 만든 것을 지우지 않기 위해 로컬 시간으로 본다. */
function sameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}

interface Candidate {
  absolute: string;
  relative: string;
  bytes: number;
}

/**
 * 지울 후보를 모은다. 파일시스템만 읽고 아무것도 바꾸지 않는다.
 *
 * 나이는 `mtime` 으로 잰다. 이름에 밀리초가 박혀 있지만 그것은 **우리가 적은 값**이고,
 * 파일이 복사되거나 옮겨졌을 때 실제와 어긋난다. 지우는 판단은 파일시스템이 아는 사실로 한다.
 */
export async function attachmentPruneCandidates(
  workspaceRoot: string,
  retentionDays: number,
  now = new Date(),
): Promise<Candidate[]> {
  if (!workspaceRoot || !Number.isFinite(retentionDays) || retentionDays <= 0) return [];
  let root: string;
  try {
    root = attachmentsRoot(workspaceRoot);
  } catch {
    return []; // 데이터 폴더를 정할 수 없다 — 지울 것도 없다.
  }
  const cutoff = now.getTime() - retentionDays * 24 * 60 * 60 * 1000;

  let months: string[];
  try {
    months = (await readdir(root, { withFileTypes: true }))
      .filter((entry) => entry.isDirectory() && MONTH_DIR.test(entry.name))
      .map((entry) => entry.name);
  } catch {
    return []; // 폴더가 없다 — 붙인 적이 없거나 이미 비었다.
  }

  const found: Candidate[] = [];
  for (const month of months.sort()) {
    let names: string[];
    try {
      names = (await readdir(path.join(root, month), { withFileTypes: true }))
        .filter((entry) => entry.isFile() && MANAGED_NAME.test(entry.name))
        .map((entry) => entry.name);
    } catch {
      continue;
    }
    for (const name of names.sort()) {
      const absolute = path.join(root, month, name);
      try {
        const info = await stat(absolute);
        if (sameDay(new Date(info.mtimeMs), now)) continue; // 오늘 것은 어떤 설정으로도 지우지 않는다.
        if (info.mtimeMs >= cutoff) continue;
        found.push({
          absolute,
          relative: `${ATTACHMENT_VIRTUAL_DIR}/${month}/${name}`,
          bytes: info.size,
        });
      } catch {
        // 사이에 사라졌다 — 지우려던 것이므로 문제가 아니다.
      }
    }
  }
  return found;
}

export async function readAttachmentPrunePlan(workspaceRoot: string): Promise<AttachmentPrunePlan | undefined> {
  try {
    const parsed = JSON.parse(await readFile(planPath(workspaceRoot), "utf8")) as AttachmentPrunePlan;
    return typeof parsed?.retentionDays === "number" && Array.isArray(parsed.files) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

async function clearPlan(workspaceRoot: string): Promise<void> {
  if (!workspaceRoot) return; // 빈 루트를 cwd 로 풀어 엉뚱한 작업공간의 계획을 지우지 않는다.
  let file: string;
  try {
    file = planPath(workspaceRoot);
  } catch {
    return;
  }
  await rm(file, { force: true }).catch(() => undefined);
}

/**
 * 나이가 지난 첨부를 유예를 두고 지운다.
 *
 * 첫 호출(또는 `retentionDays` 가 바뀐 뒤 첫 호출)은 **지우지 않고** 계획만 남긴다. 다음
 * 호출에서 같은 설정이면 그때 지운다. 그 사이에 사용자가 설정을 되돌리면 계획은 버려진다.
 */
export async function pruneAttachmentsWithGrace(
  workspaceRoot: string,
  retentionDays: number,
  now = new Date(),
): Promise<AttachmentPruneOutcome> {
  if (!workspaceRoot || !Number.isFinite(retentionDays) || retentionDays <= 0) {
    // 꺼져 있으면 남아 있던 계획도 지운다 — 다시 켤 때 유예가 처음부터 다시 돈다.
    await clearPlan(workspaceRoot);
    return NOTHING;
  }

  const candidates = await attachmentPruneCandidates(workspaceRoot, retentionDays, now);
  if (candidates.length === 0) {
    await clearPlan(workspaceRoot);
    return NOTHING;
  }

  const files = candidates.map((entry) => entry.relative);
  const bytes = candidates.reduce((total, entry) => total + entry.bytes, 0);

  const plan = await readAttachmentPrunePlan(workspaceRoot);
  // 1.7.x 가 작업공간에 남긴 계획(`.connect-code/attachments/…` 이름)이 이주로 복사돼 왔으면 유예를 거친 계획으로 보지 않는다.
  const planIsCurrent = plan !== undefined && plan.files.every((file) => typeof file === "string" && file.startsWith(`${ATTACHMENT_VIRTUAL_DIR}/`));
  if (!plan || !planIsCurrent || plan.retentionDays !== retentionDays) {
    await mkdir(attachmentsRoot(workspaceRoot), { recursive: true }).catch(() => undefined);
    await writeFile(
      planPath(workspaceRoot),
      JSON.stringify({ retentionDays, plannedAt: now.toISOString(), files, bytes } satisfies AttachmentPrunePlan, null, 2),
      "utf8",
    ).catch(() => undefined);
    return { deleted: 0, deferred: files.length, files, bytes };
  }

  let deleted = 0;
  for (const entry of candidates.slice(0, MAX_PRUNE_PER_PASS)) {
    try {
      await rm(entry.absolute, { force: true });
      deleted += 1;
    } catch {
      // 지우지 못한 것은 다음 패스에서 다시 후보가 된다. 실패를 실행에 전파하지 않는다.
    }
  }
  await clearPlan(workspaceRoot);
  return { deleted, deferred: Math.max(0, files.length - deleted), files, bytes };
}
