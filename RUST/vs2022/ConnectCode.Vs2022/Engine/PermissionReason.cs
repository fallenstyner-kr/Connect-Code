using System;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 승인 응답에 실어 보낼 사유 — Plan 141 ②-C.
    ///
    /// ## 왜 이것이 필요했나
    ///
    /// 승인 카드에는 "Optional: add direction for the AI before this task continues" 라는 칸이
    /// 있고, 웹뷰는 거기 적힌 것을 `note` 로 보낸다. 그런데 이 확장은 그것을 **버리고** 고정
    /// 문자열을 보내고 있었다 — 사용자가 적은 지시문이 아무 데도 닿지 않았고, 화면에는 그
    /// 사실이 나타나지 않았다.
    ///
    /// VS Code 확장은 같은 값을 사유에 붙여 보낸다(`resolvePermissionDecision` 의
    /// <c>Note: …</c>). 여기서도 같은 모양으로 맞춘다 — 두 호스트가 같은 입력에 다른 것을
    /// 보내면, 그 차이는 모델의 답에서만 드러나고 원인을 짚을 수 없다.
    ///
    /// ## 왜 따로 뗐나
    ///
    /// 시험 프로젝트가 VS SDK 를 참조하지 않기 때문이다. 문자열 조립은 순수 로직이므로
    /// 실험 인스턴스 없이 잴 수 있어야 한다(Plan 136 D-1 과 같은 규율).
    /// </summary>
    public static class PermissionReason
    {
        /// <param name="decision">`allowOnce` · `allowAlways` · `deny`.</param>
        /// <param name="note">카드의 자유 입력. 비어 있을 수 있다.</param>
        public static string Describe(string decision, string note)
        {
            var head = Head(decision);
            var trimmed = note == null ? string.Empty : note.Trim();
            // 빈 메모에 `Note:` 를 붙이지 않는다. 붙이면 모델이 빈 지시를 지시로 읽는다.
            return trimmed.Length == 0 ? head : head + " Note: " + trimmed;
        }

        private static string Head(string decision)
        {
            if (decision == "deny") return "Permission denied from VS2022.";
            if (decision == "allowForRun") return "Permission approved for this tool for the rest of this run from VS2022.";
            /*
             * `allowAlways` 에도 "한 번" 이라고 적는다.
             *
             * 조종 파일 채널에는 기억 개념이 없다(VS Code 는 TrustStore 에 적는다). 여기서
             * "remembered" 라고 적으면 <b>기록이 거짓이 된다</b> — 그리고 그 거짓은 다음에 또
             * 물었을 때 사용자가 결함으로 겪는다.
             */
            if (decision == "allowAlways") return "Permission approved for this run from VS2022; remember is unavailable on this host.";
            return "Permission approved once from VS2022.";
        }
    }
}
