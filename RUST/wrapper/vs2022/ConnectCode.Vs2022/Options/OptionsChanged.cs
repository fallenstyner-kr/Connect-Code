using System;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 설정이 <b>실제로 저장됐다</b>는 신호 — Plan 157 ③.
    ///
    /// ## 왜 필요한가
    ///
    /// 사용자 보고: "프로젝트 변경(설정 변경)하면 변경도 오프 후 재실행시 반영된다."
    ///
    /// 실행 인자는 매 실행 <c>GetEngineSettings()</c>·<c>ResolveConfigFile()</c> 로 새로 읽으므로
    /// 값 자체는 이미 살아 있었다. 살아 있지 않던 것은 <b>화면</b>이다 — 모델·모드·Think 헤더는
    /// 웹뷰의 <c>ready</c> 때 <c>SendInitState()</c> 한 번으로 끝이라, 도구 &gt; 옵션에서 바꾼 값이
    /// 창에 도달하지 않았다. 그래서 사용자에게는 "껐다 켜야 반영된다" 로 보인다.
    ///
    /// VS Code 는 같은 자리에서 <c>onDidChangeConfiguration</c> 을 듣고 상태를 다시 보낸다.
    /// VS2022 의 <c>DialogPage</c> 에는 그런 통지가 없으므로 여기서 만든다.
    ///
    /// ## 왜 한 곳인가
    ///
    /// 설정 화면은 둘(연결·도구)이고 둘 다 저장한다. 각 페이지가 자기 이벤트를 들고 있으면
    /// 구독하는 쪽이 둘을 따로 알아야 하고, 나중에 화면이 하나 늘 때 그 사실을 잊는다 —
    /// 이 저장소가 반복해 겪은 모양이다. 신호는 하나로 둔다.
    ///
    /// ## 정적 이벤트의 대가
    ///
    /// 정적이라 구독을 떼지 않으면 닫힌 창이 살아남는다. <c>VSColorTheme.ThemeChanged</c> 가
    /// 같은 성질이고, 그래서 <c>ChatToolWindowControl.Dispose</c> 가 그것을 뗀다. 이것도 같은
    /// 자리에서 뗀다.
    /// </summary>
    internal static class OptionsChanged
    {
        /// <summary>저장이 성공했을 때만 발생한다. 검증에 걸려 취소된 적용은 신호를 내지 않는다.</summary>
        public static event Action Applied;

        public static void Raise()
        {
            // 구독자 하나가 던져도 나머지가 통지를 못 받는 일이 없게 한다. 여기서 던지면
            // 설정 대화상자를 닫는 사용자에게 예외가 뜬다 — 저장은 이미 끝난 뒤인데도.
            var handlers = Applied;
            if (handlers == null) return;
            foreach (Action handler in handlers.GetInvocationList())
            {
                try { handler(); }
                catch (Exception) { /* 구독자의 사정이 저장을 망치지 않는다 */ }
            }
        }
    }
}
