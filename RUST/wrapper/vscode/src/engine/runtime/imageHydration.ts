/**
 * 보낼 때만 이미지 바이트를 채우고, **보냈는지 여부를 모델에게 말한다** (GUI_Plan 52 B-2, 56회차 D).
 *
 * ## 왜 채우고 비우는 두 단계인가
 *
 * 대화 배열은 여러 곳에 **그대로 영속화된다** — 세션 파일, 되돌리기 체크포인트(세션 전체를
 * 복사한다), 지원 번들. 거기에 base64 가 섞이면 실행마다 수백 KB 가 곱해지고, 그 파일들은
 * 사용자가 열어 보는 것이기도 하다.
 *
 * 그래서 `images` 는 **경로만** 들고 다니고, provider 호출 직전에 이 함수가 바이트를 채운
 * **새 배열**을 만든다. 원본을 건드리지 않으므로 "세션에 base64 가 새지 않는다"를
 * 타입이 아니라 **구조**가 보장한다 — 실수로 원본에 쓸 코드가 아예 없다.
 *
 * ## 안내는 여기서 붙인다 — 진실을 아는 유일한 자리이기 때문이다
 *
 * 호스트는 프롬프트를 **조립할 때** `### 이미지: <경로>` 블록을 쓰는데, 그 시점에는 그림이
 * 실제로 나갈지 알 수 없다. 설정이 껐을 수도, 원격이라 보류될 수도, 보냈다가 거절당해
 * 다시 보내는 중일 수도 있다.
 *
 * 56회차에 실제 vision 모델(llama.cpp / Qwen_3.8)로 그 대가를 봤다. 그림을 못 받은 모델이
 * `read_media_file` 안내를 곧이곧대로 따라 base64 를 받아 들고, 그것으로 아무것도 못 하자
 * **PNG 디코더를 직접 짜서** zlib inflate 와 Paeth 언필터를 거쳐 휘도 히스토그램까지 구했다.
 * 도구를 일곱 번 넘게 부르고 몇 분을 태우고도 글자는 못 읽었다.
 *
 * 조용한 실패보다 나을 것이 없다 — **시끄럽게 헤매다** 실패하고, 그 사이 사용자의 GPU 를
 * 태운다. 그래서 안내를 진실이 정해진 뒤에 붙인다.
 *
 * Log contract: none. 이 모듈은 로그를 쓰지 않는다 — 읽기 실패는 메시지 본문의 한 줄로
 * 드러나고, 그것이 사용자와 모델 양쪽에 닿는 유일하게 쓸모 있는 자리다. base64 는 어떤
 * 반환값에도 요약으로 남지 않는다.
 */

import type { ChatMessage, ImageAttachment } from "../../providers/types.js";

/** 작업공간 상대 경로를 받아 base64 를 돌려준다. 못 읽으면 `undefined`. */
export type ReadImage = (image: ImageAttachment) => Promise<string | undefined>;

/** 그림이 이 요청에 실제로 실렸을 때. 다시 볼 길을 알려 준다. */
export const IMAGE_SENT_NOTE =
  "위 그림은 이 요청에 함께 보냈습니다. 같은 파일을 다시 확인해야 하면 read_media_file 로 읽을 수 있습니다.";

/**
 * 그림이 실리지 **않았을** 때.
 *
 * `read_media_file` 을 쓰지 말라고 분명히 적는다. 그것은 base64 문자열을 돌려줄 뿐이고,
 * 그림의 내용을 알아내는 데에는 쓸 수 없다 — 56회차에 실제 모델이 그 길로 들어가 PNG 를
 * 손으로 디코딩하는 데까지 갔다.
 */
export const IMAGE_WITHHELD_NOTE =
  "위 그림은 이 요청에 함께 보내지 않았습니다. read_media_file 은 base64 문자열만 돌려주므로 "
  + "그림의 내용을 알아내는 데에는 쓸 수 없습니다 — 그림을 보고 판단해야 하는 질문이라면 "
  + "추측하지 마세요. 사용자가 설정 → Provider 의 [이미지 입력] 을 [보낸다] 로 바꾸면 다음 "
  + "요청부터 그림이 함께 전달됩니다. 그 방법을 알려 주고, 지금 필요하면 무엇이 담겨 있는지 "
  + "물어보세요.";

function missingNote(image: ImageAttachment): string {
  return `[이미지를 찾을 수 없음: ${image.path}]`;
}

function append(content: string, ...lines: string[]): string {
  return [content, ...lines].filter((part) => part.length > 0).join("\n");
}

/** `images` 를 뺀 사본. 참조를 남기면 어댑터가 빈 블록을 만들 수 있다. */
function stripped(message: ChatMessage): ChatMessage {
  const { images: _dropped, ...rest } = message;
  return rest;
}

/**
 * 이번 요청에만 쓸 사본을 만든다. 원본 배열과 그 안의 메시지 객체는 **바뀌지 않는다.**
 *
 * 이미지가 하나도 없는 대화에서는 입력 배열을 그대로 돌려준다 — 새 객체를 만들지 않으므로
 * 이 기능을 쓰지 않는 모든 실행의 동작이 한 글자도 달라지지 않는다.
 */
export async function hydrateImages(messages: ChatMessage[], read: ReadImage): Promise<ChatMessage[]> {
  if (!messages.some((message) => message.images?.length)) return messages;

  /*
   * **이번 턴의 그림만 싣는다** (GUI_Plan 52 D-5).
   *
   * 지난 턴의 참조는 세션에 그대로 남아 있으므로, 그것까지 매번 수화하면 대화가
   * 길어질수록 같은 그림을 반복해 보내게 된다 — 비용이 턴 수에 비례해 늘고, 사용자는
   * 그 이유를 알 길이 없다.
   *
   * 지난 턴의 그림에도 **안내는 붙인다.** 그 메시지의 본문에는 `### 이미지: <경로>` 가
   * 남아 있고, 안내가 없으면 모델은 그것을 지금 볼 수 있는 그림으로 읽는다.
   */
  let lastWithImages = -1;
  for (let index = 0; index < messages.length; index += 1) {
    if (messages[index].images?.length) lastWithImages = index;
  }

  const out: ChatMessage[] = [];
  for (const [index, message] of messages.entries()) {
    if (!message.images?.length) {
      out.push(message);
      continue;
    }
    if (index !== lastWithImages) {
      out.push({ ...stripped(message), content: append(message.content, IMAGE_WITHHELD_NOTE) });
      continue;
    }
    const filled: ImageAttachment[] = [];
    const missing: string[] = [];
    for (const image of message.images) {
      let data: string | undefined;
      try {
        data = await read(image);
      } catch {
        data = undefined;
      }
      if (data) filled.push({ ...image, data });
      else missing.push(missingNote(image));
    }
    // 일부만 읽혔으면 읽힌 것은 보낸다 — 그때는 "보냈다" 가 맞다.
    const note = filled.length > 0 ? IMAGE_SENT_NOTE : IMAGE_WITHHELD_NOTE;
    const content = append(message.content, ...missing, note);
    out.push(filled.length > 0 ? { ...message, content, images: filled } : { ...stripped(message), content });
  }
  return out;
}

/**
 * 그림을 **보내지 않기로 한** 요청의 사본 (56회차 D).
 *
 * 설정이 껐거나(`visionInput: off`), 원격이라 보류했거나(D-6), 보냈다가 거절당해 다시
 * 보내는 중일 때 쓴다. 참조를 떨구고 그 사실을 본문에 적는다 — 떨구기만 하면 모델은
 * `### 이미지:` 블록을 보고 지금 볼 수 있는 그림이라고 읽는다.
 *
 * 파일을 읽지 않으므로 비동기가 아니다.
 */
export function withheldImages(messages: ChatMessage[]): ChatMessage[] {
  if (!messages.some((message) => message.images?.length)) return messages;
  return messages.map((message) => (
    message.images?.length
      ? { ...stripped(message), content: append(message.content, IMAGE_WITHHELD_NOTE) }
      : message
  ));
}

/**
 * 영속화 직전에 바이트를 털어낸다.
 *
 * `hydrateImages` 가 새 배열을 만드는 한 원본에는 애초에 `data` 가 없다. 이 함수는 **두 번째
 * 방어선**이다 — 다른 경로로 수화된 배열이 저장 쪽으로 흘러가는 날, 조용히 수백 KB 가 세션에
 * 박히는 대신 여기서 걸린다.
 */
export function stripImageData(messages: ChatMessage[]): ChatMessage[] {
  if (!messages.some((message) => message.images?.some((image) => image.data))) return messages;
  return messages.map((message) => {
    if (!message.images?.some((image) => image.data)) return message;
    return {
      ...message,
      images: message.images.map(({ data: _data, ...rest }) => rest),
    };
  });
}
