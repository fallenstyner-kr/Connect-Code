// Log contract: the notice is a stderr line written by the caller; this module has no logs of its own and no persistence failure path.
/**
 * 첫 작업공간 데이터 준비(옛 데이터 이주)가 오래 걸릴 때 한 줄을 낸다 — 4차 QA Q4-23.
 *
 * 파일 5천 개(9.6 MB)의 첫 이주가 12.9초 걸리는 동안 CLI 는 아무 말이 없어 멈춘 것처럼 보였다. VS Code 는 같은 자리에서 1.5초가 넘으면 상태 표시줄에
 * 같은 문구를 보인다(`SidebarChatProvider.workspaceStatePaths`) — 문구와 기준 시간을 맞춘다. 끝난 준비(메모된 Promise)는 즉시 풀려 알림이 나가지 않는다.
 */

/** `SidebarChatProvider.workspaceStatePaths` 의 상태 표시줄 시간 — 같은 기준이다. */
export const PREPARING_NOTICE_DELAY_MS = 1500;

export function workspaceDataPreparingMessage(language: "ko" | "en"): string {
  return language === "ko" ? "작업공간 데이터를 준비하는 중…" : "preparing workspace data…";
}

/** `work` 가 `delayMs` 안에 끝나지 않으면 `notice` 를 한 번 부른다. 알림 실패는 일을 막지 않는다. */
export async function withSlowNotice<T>(work: Promise<T>, notice: () => void, delayMs: number = PREPARING_NOTICE_DELAY_MS): Promise<T> {
  const timer = setTimeout(() => {
    try {
      notice();
    } catch {
      // 알림일 뿐이다.
    }
  }, delayMs);
  try {
    return await work;
  } finally {
    clearTimeout(timer);
  }
}
