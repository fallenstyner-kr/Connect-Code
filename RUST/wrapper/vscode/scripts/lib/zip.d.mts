/**
 * `zip.mjs` 의 타입 선언.
 *
 * 구현은 빌드 전에 도는 순수 Node 스크립트라 `.mjs` 로 남는다(타입스크립트 빌드 산출물에
 * 기대지 않아야 `verify-plan` 이 빌드 없이도 돈다). 그런데 `test/manual-version-gate.test.ts`
 * 는 타입스크립트라 선언이 필요하다 — 그래서 옆에 이 파일을 둔다.
 */

/** 중앙 디렉터리에 적힌 항목 하나. */
export interface ZipEntry {
  name: string;
  method: number;
  crc: number;
  compressedSize: number;
  uncompressedSize: number;
  localOffset: number;
}

/** zip 의 중앙 디렉터리를 읽는다. zip64 는 잘못 읽는 대신 예외를 던진다. */
export function readZipEntries(buf: Buffer): ZipEntry[];

/** {@link readZipEntries} 가 돌려준 항목 하나를 펼친다. */
// 반환은 `Uint8Array` 로 적는다. `Buffer` 는 @types/node 판마다 제네릭 모양이 달라
// 선언 파일에서 얽히기 쉽고, 읽는 쪽은 어차피 `TextDecoder` 로 문자열을 만든다.
export function readZipEntry(buf: Buffer, entry: ZipEntry): Uint8Array;
