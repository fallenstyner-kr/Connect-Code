/**
 * 승인 카드를 띄우는 스텁 — Plan 141 ②-E.
 *
 * 첫 요청에는 **작업공간 밖 경로**를 지우는 bash 를 부른다. 그러면 엔진이 그것을
 * `outside_workspace` critical 로 판정하고, `--yes` 로도 자동 통과되지 않아 승인 카드가 뜬다.
 * 도구 결과가 돌아온 다음 차례에는 한 문장을 흘리고 끝낸다.
 *
 * ## 왜 인자로 받지 않나
 *
 * 앞선 판은 경로를 환경변수(`STUB_PROBE_DIR`)로 받았는데, 그것을 빼먹고 띄우니 도구 호출
 * 자체가 사라져 **승인 카드가 뜨지 않았다** — 그리고 그 실패는 "제품이 카드를 안 띄운다"
 * 처럼 보였다. 검증 픽스처가 조용히 다른 일을 하면 그 검증은 믿을 수 없다.
 *
 * 그래서 경로를 **스스로 정한다.** 실제로 지우지 않는다 — 승인 카드에서 멈추거나 거부되므로
 * 그 명령은 실행되지 않고, 설령 실행돼도 없는 폴더다.
 *
 * 상태를 갖지 않는다. 요청 본문에 도구 결과가 있는지로 갈래를 정한다 — 상태를 두면 두 번째
 * 실행이 첫 번째의 잔재를 물려받아 조용히 다른 길을 간다.
 */
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";

const PORT = Number(process.argv[2] ?? 8099);
/** 어떤 작업공간에도 속하지 않는 경로. 이것이 `outside_workspace` 판정을 만든다. */
const PROBE = path.join(tmpdir(), "connect-harness-probe-never-created");

function chunk(payload) {
  return `data: ${JSON.stringify(payload)}\n\n`;
}

/** 요청의 마지막 메시지가 도구 결과인가. 파싱에 실패하면 "아니다" — 그러면 도구를 부른다. */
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
     * 처음에는 본문 어디든 `"role":"tool"` 이 있으면 "이미 답했다" 로 읽었다. 그런데 같은
     * 세션에서 두 번째 실행을 걸면 **대화 이력에 앞 실행의 도구 결과가 들어 있다.** 그래서
     * 스텁이 도구를 아예 부르지 않았고, 승인 카드가 뜨지 않았다.
     *
     * 그 실패는 조용했다 — 검증 쪽은 화면에 남아 있던 앞 카드를 읽고 통과했다. 픽스처가
     * 조용히 다른 일을 하면 그 위의 검증은 아무것도 지키지 않는다.
     */
    const sawToolResult = lastMessageIsToolResult(text);
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(chunk({ choices: [{ delta: { role: "assistant" }, index: 0 }] }));

    if (!sawToolResult) {
      // 스트리밍이 눈에 보이도록 문장을 몇 조각 흘린 뒤 도구를 부른다.
      for (const piece of ["확인했습니다. ", "임시 폴더를 ", "정리하겠습니다. "]) {
        res.write(chunk({ choices: [{ index: 0, delta: { content: piece } }] }));
      }
      res.write(chunk({
        choices: [{
          index: 0,
          delta: {
            tool_calls: [{
              index: 0,
              id: "call_probe_1",
              type: "function",
              function: {
                name: "bash",
                arguments: JSON.stringify({ command: `Remove-Item -Recurse -Force '${PROBE}'` }),
              },
            }],
          },
        }],
      }));
      res.write(chunk({ choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }] }));
    } else {
      for (const piece of ["정리를 마쳤습니다.", " 더 필요한 것이 있으면 말씀해 주세요."]) {
        res.write(chunk({ choices: [{ index: 0, delta: { content: piece } }] }));
      }
      res.write(chunk({ choices: [{ index: 0, delta: {}, finish_reason: "stop" }] }));
    }
    res.write("data: [DONE]\n\n");
    res.end();
  });
});

server.listen(PORT, "127.0.0.1", () => {
  process.stdout.write(`stub-permission on ${PORT} (probe=${PROBE})\n`);
});
