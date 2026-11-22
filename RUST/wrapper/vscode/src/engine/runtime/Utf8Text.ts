/**
 * 바이트가 유효한 UTF-8 인가 (2026-10-22 QA 후속, C-BUG-001).
 *
 * 파일 도구와 되돌리기 저장소는 내용을 `"utf8"` 문자열로 읽고 썼다. 유효하지 않은 바이트(CP949 한글 · 이진)는 읽는 순간
 * U+FFFD 로 바뀌고, 그 문자열을 다시 쓰면 원본이 영구히 사라진다 — 도구는 성공을 보고했다(실측: 60B CP949 → 102B).
 * 이 판정이 "문자열로 다뤄도 바이트가 그대로 돌아오는가" 의 유일한 근거다. 유효한 UTF-8 은 Node 의 utf8 디코드 · 인코드를
 * 왕복해도 바이트가 같다(BOM 포함). 그래서 유효할 때만 문자열 경로를 쓰고, 아니면 바이트로 다루거나 거절한다.
 *
 * 로그 계약: 계측 없음 — 순수 판정이다.
 */
export function isValidUtf8(bytes: Uint8Array): boolean {
  try {
    new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    return true;
  } catch {
    return false;
  }
}

/**
 * 유효한 UTF-8 바이트를 문자열로 (C-BUG-001). BOM 을 지우지 않는다(`ignoreBOM`) — 종전 `readFile(…, "utf8")` 과 같은 문자열이라
 * 고쳐 쓴 파일의 BOM 이 그대로 남는다. 다시 쓸 문자열이면 호출자가 `isValidUtf8` 로 먼저 확인한다 — 유효하지 않은 바이트는
 * U+FFFD 가 되므로 그때의 결과는 보여 주기 전용이다.
 */
export function decodeUtf8(bytes: Uint8Array): string {
  return new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes);
}

/**
 * 편집 도구가 비UTF-8 파일을 거절할 때의 문구 (C-BUG-001). edit_file · patch_file 이 같은 말을 한다(write_file 의 통째 교체는 허용 — review20-final 2) — 모델이 다음에 할
 * 일(변환은 사용자 승인 뒤에, 아니면 사용자에게 맡기기)과 사용자가 읽을 한국어를 함께 싣는다.
 */
export function nonUtf8EditRefusal(tool: string, filePath: string): string {
  /*
   * 할 수 있는 길만 말한다 (독립 검토 review18-data 5). 종전 문구 "Convert the file to UTF-8 first" 는 변환 도구가 없는 에이전트에게
   * 할 수 없는 일을 시켰다. 실제 길은 둘이다: 사용자에게 묻고 승인을 받아 셸 명령으로 변환하거나, 사용자가 직접 고치게 하는 것.
   * 도구에 "그래도 쓰기" 옵션을 두는 것은 보안 판단이 필요해 하지 않았다.
   */
  return `${tool} refused: ${filePath} is not UTF-8 text (for example EUC-KR/CP949, UTF-16 or a binary file). `
    + "Changing it through a UTF-8 string would replace every non-UTF-8 byte with U+FFFD, so no changes were applied. "
    + "To change it, ask the user first: with their approval, convert it to UTF-8 with a shell command (for example iconv, or a PowerShell/Python one-liner that reads it in its encoding and writes UTF-8), read it again and then edit it; or ask the user to edit it themselves. "
    // 통째 교체는 write_file 로 된다 (review20-final 2) — 원본 바이트는 되돌리기로 돌아온다.
    + "If the whole file should be replaced with new UTF-8 content, write_file can do that (the original bytes stay restorable with /undo). "
    + `/ ${filePath} 은(는) UTF-8 이 아닌 파일이라 바꾸지 않았습니다 — 사용자 승인을 받아 셸 명령으로 UTF-8 로 변환한 뒤 편집하거나, 사용자에게 직접 고쳐 달라고 하세요.`;
}

/**
 * BOM 이 있거나, 없어도 모양이 분명한 UTF-16 인가 (독립 검토 review18-data 6). BOM 없는 UTF-16LE 의 ASCII 글자는 유효한 UTF-8 이기도
 * 해서(`T\0O\0…`) `isValidUtf8` 를 지나가고, 그 위에 UTF-8 을 끼워 넣으면 파일이 깨진다.
 *
 * 오탐을 피하려고 보수적으로 잡는다: 앞 4 KiB 에서 짝수(또는 홀수) 자리의 90% 이상이 NUL 이고 다른 자리의 NUL 은 10% 이하이며,
 * 적어도 16 바이트일 때만이다. NUL 이 몇 개 섞인 UTF-8 텍스트는 이 모양이 아니다(시험).
 */
export function detectUtf16(bytes: Uint8Array): "utf-16le" | "utf-16be" | undefined {
  if (bytes.length >= 2 && bytes[0] === 0xff && bytes[1] === 0xfe) return "utf-16le";
  if (bytes.length >= 2 && bytes[0] === 0xfe && bytes[1] === 0xff) return "utf-16be";
  const sample = bytes.subarray(0, Math.min(bytes.length, 4096) & ~1);
  if (sample.length < 16) return undefined;
  let evenNul = 0;
  let oddNul = 0;
  for (let i = 0; i < sample.length; i += 2) {
    if (sample[i] === 0) evenNul += 1;
    if (sample[i + 1] === 0) oddNul += 1;
  }
  const pairs = sample.length / 2;
  if (oddNul >= pairs * 0.9 && evenNul <= pairs * 0.1) return "utf-16le";
  if (evenNul >= pairs * 0.9 && oddNul <= pairs * 0.1) return "utf-16be";
  return undefined;
}

/** UTF-16 을 보여 주기 전용으로 푼다 (review18-data 6). BOM 은 지운다. 다시 인코드하지 않는다 — 편집 허용의 근거가 아니다. */
export function decodeUtf16ForDisplay(bytes: Uint8Array, encoding: "utf-16le" | "utf-16be"): string {
  return new TextDecoder(encoding).decode(bytes);
}

/** 편집 도구가 문자열로 고쳐 써도 바이트가 지켜지는 파일인가 — 유효한 UTF-8 이고 UTF-16 모양이 아니다 (C-BUG-001 · review18-data 6). */
export function isEditableUtf8Text(bytes: Uint8Array): boolean {
  return isValidUtf8(bytes) && detectUtf16(bytes) === undefined;
}

/**
 * 비UTF-8 파일을 사람이 읽을 수 있게 보여 줄 때만 쓰는 디코드 (C-BUG-001). EUC-KR(WHATWG 정의로 CP949 를 포함한다)로 오류 없이
 * 풀리면 그 글자를, 아니면 `undefined` 를 준다. **다시 인코드하지 않는다** — 편집 허용의 근거가 아니다.
 */
export function decodeLegacyKoreanForDisplay(bytes: Uint8Array): string | undefined {
  try {
    return new TextDecoder("euc-kr", { fatal: true }).decode(bytes);
  } catch {
    return undefined;
  }
}
