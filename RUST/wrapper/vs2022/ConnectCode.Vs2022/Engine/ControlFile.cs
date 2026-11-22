using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 조종 파일 쓰기 — 엔진으로 들어가는 유일한 통로.
    ///
    /// 엔진(`RuntimeController`)은 호스트 출력 모드에서 250ms 마다 `<조종 파일 이름>.inbox\\*.json` 과 조종 파일을 차례로 폴링하고,
    /// <b>읽기 전에 rename 으로 옮긴 뒤</b> 읽고 지운다. 이 호스트는 inbox 에 메시지 하나당 파일 하나로 쓴다(2026-11-04 QA BUG-026).
    ///
    /// 예전에는 조종 파일 하나에 `File.Move` 로 썼다. 앞의 파일이 안 읽혔으면 던졌고, 승인 응답이면 "응답을 보내지 못했습니다" 가 됐다.
    /// 덮어쓰면 앞의 승인 · 지시가 사라진다. 합치기(`File.Replace`)도 시험했는데 **독자와 경합해 깨졌다** — 교체 중인 파일을 엔진이 옮기면 읽기가 공유 위반으로 실패하고,
    /// 엔진은 그것을 빈 파일로 읽어 지운다. inbox 는 그 경합이 없다(이름이 겹치지 않고, 이름 순서가 곧 보낸 순서다).
    ///
    /// 폴링은 실행 중에만 돈다. 그래서 실행 사이에 남은 메시지는 <see cref="ClearStale"/> 로 지우지 않으면 다음 실행을 끊고(읽히지 않은 중단),
    /// 엔진이 끝나 못 읽은 지시는 <see cref="TakeUnreadPrompts"/> 로 건진다.
    ///
    /// 형식 두 가지를 한 파일에 같이 보낼 수 있다(Plan 137 D-1):
    ///   { "prompts":   [ { "text": "...", "mode": "queue|inject|abort-redirect" } ] }
    ///   { "responses": [ { "kind": "permission", "requestId": "...", "approved": true } ] }
    /// </summary>
    public static class ControlFile
    {
        private static long _sequence;

        public static void WritePrompt(string controlFilePath, string text, string mode)
        {
            WritePrompt(controlFilePath, text, mode, null);
        }

        /// <summary>
        /// 웹뷰가 이 지시(말풍선)에 붙인 id 를 함께 싣는다 (1.8.3 회귀 R183-07 독립 검토). 엔진이 이 지시를 돌리는 차례의 `streamStart.promptIds` 로 돌려주어,
        /// 웹뷰가 그 말풍선만 대기 표시를 떼고 그 아래에 답을 그린다. 모양이 틀린 id 는 싣지 않는다(<see cref="IsPromptId"/>).
        /// </summary>
        public static void WritePrompt(string controlFilePath, string text, string mode, string promptId)
        {
            if (IsPromptId(promptId)) WriteJson(controlFilePath, new { prompts = new[] { new { text = text, mode = mode, id = promptId } } });
            else WriteJson(controlFilePath, new { prompts = new[] { new { text = text, mode = mode } } });
        }

        /// <summary>
        /// 엔진의 `isPromptClientId` 와 같은 모양 — 영문자 · 숫자로 시작하고 영문자 · 숫자 · `-` · `_` 1~64자. 명령줄과 조종 파일로 가는 값이라 다른 글자를 들이지 않는다.
        /// `-` 로 시작하면 명령줄에서 플래그로 읽혀(`--prompt-id --yes`) 엔진이 죽었다(2차 검토 N4).
        /// </summary>
        public static bool IsPromptId(string value)
        {
            if (string.IsNullOrEmpty(value) || value.Length > 64) return false;
            for (var i = 0; i < value.Length; i++)
            {
                var c = value[i];
                var alnum = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9');
                if (!(alnum || (i > 0 && (c == '-' || c == '_')))) return false;
            }
            return true;
        }

        /// <summary>웹뷰 메시지의 `promptId` 를 안전하게 읽는다 — 문자열이 아니면(객체 · 배열 · 숫자) 없는 것으로 본다(2차 검토 OQ-b: `(string)` 변환은 던진다).</summary>
        public static string PromptIdOf(JToken token)
        {
            if (token == null || token.Type != JTokenType.String) return null;
            var value = (string)token;
            return IsPromptId(value) ? value : null;
        }

        /// <summary>모양이 맞는 id 만 쉼표로 잇는다(엔진의 `--prompt-id a,b`). 하나도 없으면 null.</summary>
        public static string JoinPromptIds(IEnumerable<string> ids)
        {
            if (ids == null) return null;
            var valid = ids.Where(IsPromptId).ToList();
            return valid.Count == 0 ? null : string.Join(",", valid);
        }

        /// <summary>쉼표로 이은 id 를 나눈다 — 모양이 틀린 조각은 버린다.</summary>
        public static List<string> SplitPromptIds(string joined)
        {
            if (string.IsNullOrEmpty(joined)) return new List<string>();
            return joined.Split(',').Where(IsPromptId).ToList();
        }

        /// <summary>웹뷰의 조향 값을 엔진이 아는 셋으로 — 모르는 값은 가장 약한 `queue` 다(실행을 끊지 않는다).</summary>
        public static string NormalizePromptMode(string mode)
        {
            return mode == "inject" || mode == "abort-redirect" ? mode : "queue";
        }

        /// <summary>
        /// 실행 중에 친 `/cancel` 은 일감이 아니라 중지다 — VS Code `runChatInput` 과 같은 낱말(Plan 131 F-06).
        /// 정규식을 쓰지 않는다: 낱말 비교면 충분하고, 입력 길이에 시간이 묶이지 않는다.
        /// </summary>
        public static bool IsStopCommand(string text)
        {
            if (string.IsNullOrWhiteSpace(text)) return false;
            var word = text.Trim().ToLowerInvariant();
            if (word[0] == '/') word = word.Substring(1);
            return word == "cancel" || word == "cancelomc" || word == "stopomc";
        }

        /// <summary>
        /// 멈춤. `abort-redirect` 는 실행을 끊고 이 텍스트를 다음 차례의 맨 앞에 둔다.
        /// 빈 텍스트로는 큐에 들어가지 않으므로(엔진의 `submit` 이 공백을 버린다) 한 칸을 준다.
        /// </summary>
        public static void WriteAbort(string controlFilePath)
        {
            WritePrompt(controlFilePath, " ", "abort-redirect");
        }

        /// <summary>Plan 137: 승인 응답. `approved` 는 반드시 boolean 으로 나간다.</summary>
        public static void WritePermissionResponse(string controlFilePath, string requestId, bool approved, string reason, bool rememberForRun = false)
        {
            if (rememberForRun)
            {
                // "이번 실행 동안 허용" — 엔진이 이 프로세스의 메모리에만 기억한다(2026-11-05 사용자 결정).
                WriteJson(controlFilePath, new
                {
                    responses = new[] { new { kind = "permission", requestId = requestId, approved = approved, reason = reason, rememberForRun = true } },
                });
                return;
            }
            WriteJson(controlFilePath, new
            {
                responses = new[] { new { kind = "permission", requestId = requestId, approved = approved, reason = reason } },
            });
        }

        /// <summary>
        /// 보내지 못한 글을 입력칸으로 되돌리는 웹뷰 메시지. 첨부를 조립한 글이면 조립 결과가 아니라 사용자가 친 글을 돌려주고, 첨부를 되살리지 못한다고 말한다 (독립 검토 C M4).
        /// 웹뷰는 보낼 때 첨부 목록을 이미 비웠다.
        /// </summary>
        public static string RestoreInputMessage(string prompt, string typedText)
        {
            return RestoreInputMessage(prompt, typedText, null);
        }

        /// <summary>
        /// <paramref name="promptIds"/>: 돌려주는 지시들의 id(쉼표로 이은 것). 모두 맞는 모양이면 `restoredPromptIds` 로 싣는다 — 웹뷰가 글자가 아니라 id 로
        /// 그 말풍선만 거둔다(R183-07 2차 검토 N2). 없으면 종전 메시지 그대로다(웹뷰가 글자로 고른다).
        /// </summary>
        public static string RestoreInputMessage(string prompt, string typedText, string promptIds)
        {
            var message = new JObject { ["type"] = "focusInput" };
            if (typedText == null || typedText == prompt) message["restoreText"] = prompt;
            else
            {
                message["restoreText"] = typedText;
                message["notice"] = "첨부는 되돌리지 못했습니다. 보내기 전에 다시 붙여 주세요.";
            }
            var ids = SplitPromptIds(promptIds);
            if (ids.Count > 0) message["restoredPromptIds"] = new JArray(ids);
            return message.ToString(Formatting.None);
        }

        /// <summary>Plan 137: 질문 응답.</summary>
        public static void WriteQuestionResponse(string controlFilePath, string questionId, string answer)
        {
            WriteJson(controlFilePath, new
            {
                responses = new[] { new { kind = "question", questionId = questionId, answer = answer } },
            });
        }

        /// <summary>시험이 형식을 글자 그대로 확인할 수 있도록 직렬화만 따로 뗀다(Plan 134 §6.1).</summary>
        public static string SerializePermissionResponse(string requestId, bool approved, string reason)
        {
            return JsonConvert.SerializeObject(new
            {
                responses = new[] { new { kind = "permission", requestId = requestId, approved = approved, reason = reason } },
            });
        }

        public static string SerializePrompt(string text, string mode)
        {
            return JsonConvert.SerializeObject(new { prompts = new[] { new { text = text, mode = mode } } });
        }

        /// <summary>
        /// 실행을 띄우기 <b>직전에</b> 낡은 파일을 지운다 — 2026-11-04 QA BUG-026. 지난 실행이 끝나는 순간과 겹친 중지 · 응답은 엔진이 읽지 못한 채 남고,
        /// 그대로 두면 다음 실행의 첫 폴링이 그것을 읽어 혼자 멈춘다(강제 조건 3/3). 이 시점에는 이 창의 엔진이 돌지 않으므로 지금 실행의 조종을 지울 일이 없다.
        /// </summary>
        public static void ClearStale(string controlFilePath)
        {
            if (string.IsNullOrEmpty(controlFilePath)) return;
            DeleteQuietly(controlFilePath);
            foreach (var file in InboxFiles(controlFilePath, "*")) DeleteQuietly(file);
        }

        /// <summary>
        /// 엔진이 끝나 읽지 못한 지시를 보낸 순서대로 꺼내고 지운다 — 2026-11-04 QA BUG-009. 실행이 끝나는 순간 도착한 후속 지시를 버리지 않기 위해서다.
        /// 빈 글(중지)과 응답은 끝난 실행에 대한 것이라 버린다. 읽지 못하는 파일은 건너뛴다.
        /// </summary>
        public static List<string> TakeUnreadPrompts(string controlFilePath)
        {
            return TakeUnreadPromptEntries(controlFilePath).Select(entry => entry.Key).ToList();
        }

        /// <summary>
        /// <see cref="TakeUnreadPrompts"/> 와 같고, 지시마다 웹뷰가 붙인 id 도 함께 돌려준다(없으면 null) — 끝난 엔진이 못 읽은 지시를 다시 띄우거나
        /// 입력칸으로 돌려줄 때 그 말풍선을 id 로 가리키기 위해서다(R183-07 2차 검토 N3).
        /// </summary>
        public static List<KeyValuePair<string, string>> TakeUnreadPromptEntries(string controlFilePath)
        {
            var result = new List<KeyValuePair<string, string>>();
            if (string.IsNullOrEmpty(controlFilePath)) return result;
            var files = InboxFiles(controlFilePath, "*.json");
            files.Sort(StringComparer.Ordinal);
            files.Add(controlFilePath);
            foreach (var file in files)
            {
                var unread = ReadOrNull(file);
                if (unread == null || !(unread["prompts"] is JArray prompts)) continue;
                foreach (var prompt in prompts.OfType<JObject>())
                {
                    var text = prompt["text"]?.Type == JTokenType.String ? (string)prompt["text"] : null;
                    if (!string.IsNullOrWhiteSpace(text)) result.Add(new KeyValuePair<string, string>(text, PromptIdOf(prompt["id"])));
                }
            }
            ClearStale(controlFilePath);
            return result;
        }

        /// <summary>엔진의 `controlInboxPath()` 와 같은 규칙: 조종 파일 이름에서 `.json` 을 뗀 뒤 `.inbox`.</summary>
        internal static string InboxFor(string controlFilePath)
        {
            var name = Path.GetFileName(controlFilePath);
            if (name.EndsWith(".json", StringComparison.Ordinal)) name = name.Substring(0, name.Length - ".json".Length);
            return Path.Combine(Path.GetDirectoryName(controlFilePath) ?? string.Empty, name + ".inbox");
        }

        private static List<string> InboxFiles(string controlFilePath, string pattern)
        {
            try { return new List<string>(Directory.GetFiles(InboxFor(controlFilePath), pattern)); }
            catch (IOException) { return new List<string>(); }
            catch (UnauthorizedAccessException) { return new List<string>(); }
        }

        private static void DeleteQuietly(string path)
        {
            try { File.Delete(path); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }

        private static JObject ReadOrNull(string path)
        {
            try { return JObject.Parse(File.ReadAllText(path, Encoding.UTF8)); }
            catch (IOException) { return null; }
            catch (UnauthorizedAccessException) { return null; }
            catch (JsonException) { return null; }
        }

        private static void WriteJson(string controlFilePath, object payload)
        {
            if (string.IsNullOrEmpty(controlFilePath)) return;
            var inbox = InboxFor(controlFilePath);
            Directory.CreateDirectory(inbox);
            // 시각 + 순번: 엔진이 이름 순으로 읽으므로 이것이 곧 전달 순서다.
            var name = DateTime.UtcNow.Ticks.ToString("D20") + "-" + Interlocked.Increment(ref _sequence).ToString("D10") + "-" + Guid.NewGuid().ToString("N").Substring(0, 8) + ".json";
            var target = Path.Combine(inbox, name);
            var temp = target + ".tmp";
            try
            {
                // UTF-8 without BOM: 엔진은 `JSON.parse` 로 읽는데 BOM 이 앞에 붙으면 파싱이 깨진다.
                File.WriteAllText(temp, JsonConvert.SerializeObject(payload), new UTF8Encoding(false));
                // 엔진은 `.json` 으로 끝나는 이름만 읽으므로 다 쓴 뒤에야 보인다.
                File.Move(temp, target);
            }
            catch (Exception)
            {
                DeleteQuietly(temp);
                throw;
            }
        }
    }
}
