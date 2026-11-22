/**
 * 두 호스트의 VSIX 를 한자리로 보낸다 — Plan 150.
 *
 * ## 왜 모듈인가
 *
 * 폴더 이름(`vsix`)과 전달 동작을 **한곳**에 둔다. 빌드 스크립트와 시험이 같은 함수를
 * 부르므로, 이름을 옮겨 적어 생기는 사본이 없다 — 사본은 조용히 낡고, 이 폴더가 존재하는
 * 이유 자체가 "낡은 사본" 문제였다.
 *
 * ## 옮기기와 복사가 갈리는 이유는 소유권이다
 *
 * | 호스트 | 산출 위치 | 여기서 하는 일 |
 * | --- | --- | --- |
 * | VS Code | `vsce` 가 저장소 루트에 쓴다 | **옮긴다** — 루트에 사본을 남기지 않는다 |
 * | VS2022 | MSBuild 가 `bin/Release` 에 쓴다 | **복사한다**(csproj 쪽) — 그 폴더는 MSBuild 가 소유하고 매 빌드 다시 만든다 |
 *
 * 우연이 아니라 소유권 차이다. MSBuild 산출 폴더를 비우면 증분 빌드가 어긋난다.
 */

import { promises as fs } from "node:fs";
import path from "node:path";

/** 전달 폴더 이름. `.gitignore` 의 `vsix/` 와 같은 값이어야 한다. */
export const VSIX_DELIVERY_DIR = "vsix";

/** 저장소 루트 기준 전달 폴더의 절대 경로. */
export function deliveryDir(repoRoot) {
  return path.join(repoRoot, VSIX_DELIVERY_DIR);
}

/**
 * 산출물을 전달 폴더로 **옮긴다**. 옮긴 뒤의 경로를 돌려준다.
 *
 * 같은 이름이 이미 있으면 덮어쓴다 — 이 폴더의 계약이 "언제나 마지막 빌드" 이므로,
 * 옛 파일을 남겨 두면 그것이 곧 낡은 사본이다.
 *
 * `rename` 이 실패하면(다른 볼륨 등) 복사 후 원본을 지운다. Windows 에서 `%TEMP%` 와
 * 저장소가 다른 드라이브에 있는 경우가 실제로 있다 — 이 저장소가 D: 에 있고 임시 폴더는
 * C: 다.
 */
export async function deliverVsix(sourcePath, repoRoot) {
  const destinationDir = deliveryDir(repoRoot);
  await fs.mkdir(destinationDir, { recursive: true });
  const destination = path.join(destinationDir, path.basename(sourcePath));
  await fs.rm(destination, { force: true });
  try {
    await fs.rename(sourcePath, destination);
  } catch {
    await fs.copyFile(sourcePath, destination);
    await fs.rm(sourcePath, { force: true });
  }
  return destination;
}

/**
 * 전달 폴더의 `.vsix` 를 비운다 — `--clean` 이 부른다.
 *
 * `.vsix` 만 지운다. 사용자가 체크섬이나 메모를 함께 두었을 수 있고, 청소가 그것까지
 * 가져가면 "빌드했더니 내 파일이 사라졌다" 가 된다.
 */
export async function cleanDelivered(repoRoot, ownedPrefix) {
  const destinationDir = deliveryDir(repoRoot);
  const names = await fs.readdir(destinationDir).catch(() => []);
  const removed = [];
  for (const name of names) {
    if (!name.endsWith(".vsix")) continue;
    /*
     * 자기 산출물만 치운다 — Plan 153 (실측 중 발견).
     *
     * 예전에는 폴더의 `.vsix` 를 전부 지웠다. 그래서 `npm run build:clean` 한 번에 **VS2022
     * 산출물이 함께 사라졌다.** 이 폴더의 약속은 "각 호스트의 마지막 빌드" 인데, 한 호스트를
     * 다시 빌드했다는 이유로 다른 호스트의 결과물이 없어지면 그 약속이 깨진다.
     *
     * Plan 150 이 폴더를 비우기로 한 이유(옛 사본이 남는 것)는 그대로 지킨다 — 지우는 범위가
     * "내 것의 옛 판" 으로 좁아졌을 뿐이다. 접두사를 주지 않으면 예전처럼 전부 지운다.
     */
    if (ownedPrefix && !name.startsWith(ownedPrefix)) continue;
    await fs.rm(path.join(destinationDir, name), { force: true });
    removed.push(name);
  }
  return removed;
}
