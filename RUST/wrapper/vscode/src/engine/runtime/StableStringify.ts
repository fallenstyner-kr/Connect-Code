/**
 * 키 사전순 재귀 직렬화 — Plan 168 §8.1.
 *
 * `ConversationRuntime` 의 비공개 함수였던 것을 그대로 옮겼다. 반복 감지 지문(`ConversationRuntime`)과 원장 정규화 해시
 * (`contextStore/CanonicalMessage`)가 **같은 함수**를 쓴다 — `JSON.stringify(input)` 은 키 삽입 순서에 기대므로 같은 인자가 경로에
 * 따라 다른 해시를 가질 수 있다.
 *
 * 동작은 옮기기 전과 바이트 단위로 같다: 원시값 · `null` 은 `JSON.stringify`, 배열은 순서 그대로, 객체는 키를 정렬한다.
 * `undefined` 값은 `JSON.stringify(undefined)` 그대로 둔다(옮기기 전과 같게 — 호출자가 미리 빼야 한다).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 순수 직렬화다.
 */
export function stableStringify(value: unknown): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map((item) => stableStringify(item)).join(",")}]`;
  const record = value as Record<string, unknown>;
  return `{${Object.keys(record)
    .sort()
    .map((key) => `${JSON.stringify(key)}:${stableStringify(record[key])}`)
    .join(",")}}`;
}
