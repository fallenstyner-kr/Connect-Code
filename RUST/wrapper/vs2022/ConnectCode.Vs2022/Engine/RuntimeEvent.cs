using System;
using System.Collections.Generic;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 엔진이 stdout 으로 내보내는 JSON Lines 한 줄.
    ///
    /// Plan 134 §5.1: 어휘 30종을 전부 강타입으로 만들지 않는다. 다섯만 강타입이고
    /// 나머지는 원문을 보존한다. 어휘를 미리 다 모델링하면 엔진이 이벤트를 하나 바꿀
    /// 때마다 C# 이 깨지고, 그러면 "하나의 엔진" 이 아니라 두 개를 맞춰 가며 사는 일이 된다.
    ///
    /// 모르는 타입을 <b>버리지 않는 것</b>이 핵심이다. 버리면 새 이벤트가 생겼을 때
    /// 화면에서 조용히 사라지고, 그것이 결함인지 설계인지 사용자가 구분할 수 없다.
    /// </summary>
    public sealed class RuntimeEvent
    {
        public string Type { get; private set; }
        public string Raw { get; private set; }

        /// <summary>text-delta 의 누적 대상 문자열.</summary>
        public string Text { get; private set; }
        /// <summary>tool-call 의 도구 이름.</summary>
        public string ToolName { get; private set; }
        /// <summary>status·error 의 사람이 읽는 문구. 엔진이 번역해 실어 보낸 것이 있으면 그쪽.</summary>
        public string Message { get; private set; }
        /// <summary>summary 의 종료 사유.</summary>
        public string StopReason { get; private set; }
        /// <summary>permission-request 의 상관 식별자 (Plan 137).</summary>
        public string RequestId { get; private set; }
        /// <summary>user-question 의 상관 식별자 (Plan 137).</summary>
        public string QuestionId { get; private set; }
        /// <summary>permission-request 가 critical 인가.</summary>
        public bool Critical { get; private set; }

        /// <summary>
        /// 한 줄을 읽는다. 어떤 입력에도 예외를 던지지 않는다 — 깨진 한 줄이 실행 전체를
        /// 끊으면, 엔진이 진단 목적으로 stderr 에 섞어 보낸 한 줄에도 창이 죽는다.
        /// </summary>
        public static RuntimeEvent Parse(string line)
        {
            if (string.IsNullOrWhiteSpace(line)) return null;
            var evt = new RuntimeEvent { Raw = line };
            JObject o;
            try
            {
                o = JObject.Parse(line);
            }
            catch (JsonException)
            {
                // JSON 이 아닌 줄(진단 출력 등)도 삼키지 않고 그대로 보여 준다.
                evt.Type = "raw-line";
                evt.Message = line;
                return evt;
            }
            evt.Type = (string)o["type"] ?? "unknown";
            switch (evt.Type)
            {
                case "text-delta":
                    evt.Text = (string)o["text"] ?? (string)o["delta"] ?? string.Empty;
                    break;
                case "tool-call":
                    evt.ToolName = (string)(o["toolCall"] != null ? o["toolCall"]["name"] : o["name"]);
                    break;
                case "status":
                case "error":
                    // Plan 135 D-3: 엔진이 `localized` 를 실어 보내면 그것을 쓴다. 번역 규칙표를
                    // C# 으로 옮겨 적으면 사본이 되고, 사본은 제품 문구가 바뀌어도 조용히 통과한다.
                    evt.Message = (string)o["localized"] ?? (string)o["message"] ?? string.Empty;
                    break;
                case "summary":
                    evt.StopReason = (string)o["stopReason"] ?? string.Empty;
                    break;
                case "permission-request":
                    evt.RequestId = (string)o["requestId"];
                    evt.ToolName = (string)o["tool"];
                    evt.Message = (string)o["localized"] ?? (string)o["reason"] ?? string.Empty;
                    evt.Critical = (bool?)o["critical"] ?? false;
                    break;
                case "user-question":
                    evt.QuestionId = (string)o["questionId"];
                    evt.Message = (string)o["localized"] ?? (string)o["question"] ?? string.Empty;
                    break;
            }
            return evt;
        }

        /// <summary>여러 줄을 한 번에. 빈 줄은 건너뛴다.</summary>
        public static IEnumerable<RuntimeEvent> ParseLines(IEnumerable<string> lines)
        {
            foreach (var line in lines)
            {
                var parsed = Parse(line);
                if (parsed != null) yield return parsed;
            }
        }
    }
}
