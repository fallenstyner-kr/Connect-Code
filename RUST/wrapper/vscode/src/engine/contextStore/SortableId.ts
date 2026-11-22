/**
 * 시간순으로 정렬되는 ID — Plan 168 §8.2.
 *
 * 형식: `<prefix>_<epochMs 36진 9자리 0패딩>_<random 8hex>`. `m_`(메시지) · `art_`(169) · `evt_`(171) · `blk_`(172) · `ckp_`(171)가
 * 함께 쓴다. 기존 `AtomicFile.createId` 는 순번을 0 패딩하지 않고 프로세스마다 따로 세서 사전순 ≠ 시간순이라 쓰지 않는다.
 * 같은 밀리초 안의 순서는 보장하지 않는다 — 메시지 순서는 원장의 `seq` 가 정한다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 ID 생성이다(시각과 난수만 읽는다).
 */
import { randomUUID } from "node:crypto";

export type SortableIdPrefix = "m" | "art" | "evt" | "blk" | "ckp";

const TIME_WIDTH = 9;

export function createSortableId(prefix: SortableIdPrefix, nowMs: number = Date.now()): string {
  const time = Math.max(0, Math.floor(nowMs)).toString(36).padStart(TIME_WIDTH, "0");
  // UUID v4 의 앞 8 hex 는 모두 난수다(판 표시 니블은 13번째).
  return `${prefix}_${time}_${randomUUID().replace(/-/g, "").slice(0, 8)}`;
}

/** 이 형식의 ID 인가(접두사 무관). 원장이 외부에서 온 ID 를 받아들이기 전에 모양을 본다. */
export function isSortableId(value: unknown): value is string {
  return typeof value === "string" && /^(?:m|art|evt|blk|ckp)_[0-9a-z]{9}_[0-9a-f]{8}$/.test(value);
}
