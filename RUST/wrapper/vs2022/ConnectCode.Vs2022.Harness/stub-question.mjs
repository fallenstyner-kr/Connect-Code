/**
 * 질문 카드를 띄우는 스텁 — Plan 141 ②-E 후속.
 *
 * 첫 요청에는 `ask_user_question` 을 부르고, 답이 돌아온 다음 차례에는 그 답을 되읊고
 * 끝낸다. 되읊는 것이 중요하다 — 화면이 보낸 답이 **엔진을 통해 모델에 닿았는지**를
 * 그 문장으로 확인할 수 있다.
 *
 * 상태를 갖지 않는다. 요청 본문에 도구 결과가 들어 있는지로 갈래를 정한다 — 상태를 두면
 * 두 번째 실행이 첫 번째의 잔재를 물려받아 조용히 다른 길을 간다.
 */
import { createServer } from "node:http";

const PORT = Number(process.argv[2] ?? 8097);

function chunk(payload) {
  return `data: ${JSON.stringify(payload)}\n\n`;
}

/** 요청의 마지막 메시지가 도구 결과인가. 파싱에 실패하면 "아니다" — 그러면 질문을 던진다. */
function lastMessageIsToolResult(text) {
  try {
    const messages = JSON.parse(text).messages;
    if (!Array.isArray(messages) || messages.length === 0) return false;
    return messages[messages.length - 1].role === "tool";
  } catch {
    return false;
  }
}

const server = createServer((req, res) => {
  if (req.url.includes("/models")) {
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ data: [{ id: "stub-model" }] }));
    return;
  }
  const body = [];
  req.on("data", (d) => body.push(d));
  req.on("end", () => {
    const text = Buffer.concat(body).toString("utf8");
    /*
     * **마지막 메시지**가 도구 결과인지를 본다 — 아무 데나 있는지가 아니다.
     *
     * 같은 세션에서 두 번째 실행을 걸면 대화 이력에 앞 실행의 도구 결과가 들어 있다. 본문
     * 전체를 훑으면 스텁이 "이미 답했다" 로 착각해 질문을 아예 하지 않고, 그러면 카드가
     * 뜨지 않는다 — 그런데 화면에는 앞 카드가 남아 있어 **검증이 통과해 버린다.**
     * 짝인 `stub-permission.mjs` 가 실제로 그렇게 조용히 망가져 있었다.
     */
    const answered = lastMessageIsToolResult(text);
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(chunk({ choices: [{ delta: { role: "assistant" }, index: 0 }] }));

    if (!answered) {
      res.write(chunk({
        choices: [{
          index: 0,
          delta: {
            tool_calls: [{
              index: 0,
              id: "call_q1",
              type: "function",
              function: {
                name: "ask_user_question",
                arguments: JSON.stringify({
                  question: "어느 폴더를 정리할까요?",
                  choices: ["임시 폴더", "빌드 산출물"],
                }),
              },
            }],
          },
        }],
      }));
      res.write(chunk({ choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }] }));
    } else {
      /*
       * 사용자가 고른 값을 그대로 되읊는다 — 화면 → 엔진 → 모델 경로의 증거가 된다.
       *
       * 도구 결과는 JSON **문자열**로 실려 오므로 본문에서는 따옴표가 이스케이프돼 있다
       * (`\"answer\":\"…\"`). 백슬래시를 먼저 걷어내지 않으면 여기서 못 찾고, 그러면
       * 제품이 답을 잃은 것처럼 보인다 — 실제로 한 번 그렇게 착각했다.
       */
      const flat = text.split("\\").join("");
      const picked = /"answer"\s*:\s*"([^"]*)"/.exec(flat);
      // Rust 엔진은 답을 도구 결과의 본문 그대로 싣는다(`{"answer": …}` 가 아니다).
      let plain = "";
      try {
        const last = JSON.parse(text).messages.at(-1);
        if (last.role === "tool" && typeof last.content === "string" && !last.content.startsWith("{")) plain = last.content.trim();
      } catch {}
      const chosen = picked ? picked[1] : plain || "(받지 못함)";
      process.stdout.write(`[stub] answered=${answered} chosen=${chosen}\n`);
      for (const piece of ["고르신 것은 ", chosen, " 입니다."]) {
        res.write(chunk({ choices: [{ index: 0, delta: { content: piece } }] }));
      }
      res.write(chunk({ choices: [{ index: 0, delta: {}, finish_reason: "stop" }] }));
    }
    res.write("data: [DONE]\n\n");
    res.end();
  });
});

server.listen(PORT, "127.0.0.1", () => {
  process.stdout.write(`stub-question on ${PORT}\n`);
});
