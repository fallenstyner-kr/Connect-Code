using System;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 고른 코드를 프롬프트로 — Plan 141 ②-B.
    ///
    /// <see cref="ConnectCode.Vs2022.AskAboutSelectionCommand"/> 에서 뗀 이유는 그 클래스가
    /// VS SDK 를 참조하기 때문이다. 시험 프로젝트는 SDK 를 참조하지 않으므로(그래야 실험
    /// 인스턴스 없이 돌릴 수 있다) 순수 로직은 이쪽에 둔다 — Plan 136 D-1 이 `EngineSettings`
    /// 를 같은 이유로 뗀 것과 같은 규율이다.
    /// </summary>
    public static class SelectionPrompt
    {
        /// <summary>
        /// 고른 텍스트가 비어 있으면 <c>null</c>.
        ///
        /// 빈 프롬프트를 보내면 실행이 시작됐다가 곧 끝나고, 사용자는 그것을 "눌렀는데
        /// 이상하게 동작한다" 로 겪는다. 아무 일도 하지 않는 편이 낫다.
        /// </summary>
        public static string Build(string selection, string fileName)
        {
            if (string.IsNullOrWhiteSpace(selection)) return null;
            var where = string.IsNullOrWhiteSpace(fileName) ? string.Empty : " (" + fileName.Trim() + ")";
            // 코드를 울타리로 감싼다. 감싸지 않으면 모델이 지시문과 코드의 경계를 잃는다.
            return "다음 코드를 설명해 주세요" + where + ":" + Environment.NewLine + Environment.NewLine
                   + "```" + Environment.NewLine + selection.Trim() + Environment.NewLine + "```";
        }
    }
}
