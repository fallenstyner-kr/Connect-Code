using System;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 옵션 화면의 API 키 칸이 <b>무엇을 뜻하는지</b> 정한다 — Plan 161 (사용자 보고).
    ///
    /// ## 무엇이 잘못됐나
    ///
    /// <c>DialogPage</c> 는 공개 속성을 레지스트리에 쓰고, <b>화면을 열 때 그 값을 setter 로
    /// 되돌려 놓는다.</b> 그런데 이 칸은 평문을 남기지 않으려고 getter 가 항상 빈 문자열을
    /// 돌려줬다(Plan 136 D-2). 그래서 레지스트리에 <c>""</c> 이 저장되고, 다음에 화면이
    /// 열릴 때 이렇게 됐다.
    ///
    /// <code>
    /// ApiKey = ""  →  setter  →  CredentialStore.Save("")  →  Clear()  →  키 파일 삭제
    /// </code>
    ///
    /// 사용자 머신에서 실제로 그 상태를 확인했다 — 레지스트리의 <c>ApiKey</c> 는 빈
    /// 문자열이고, <c>ApiKeyStatus</c> 는 "없음" 이고, <c>credential.dat</c> 은 없었다.
    /// 키를 넣고 확인을 눌러도 <b>다음에 옵션 화면을 여는 순간</b> 지워졌다.
    ///
    /// ## 두 가지를 함께 고친다
    ///
    /// <list type="number">
    /// <item><b>자리표시자.</b> 키가 있으면 빈 문자열이 아니라 <see cref="Placeholder"/> 를
    /// 보여 준다. 되돌려 놓는 값도 그것이므로 setter 가 "바뀌지 않음" 으로 읽을 수 있다.
    /// 자리표시자는 비밀이 아니다 — 키가 <i>있다</i>는 사실만 말하고, 그 사실은
    /// <c>ApiKeyStatus</c> 가 이미 화면에 내고 있다.</item>
    /// <item><b>저장은 확인을 눌렀을 때만.</b> setter 는 기억만 하고 <c>OnApply</c> 가
    /// 적용한다. 화면을 열기만 해도 키가 바뀌던 길이 사라지고, 덤으로 <b>검증 실패로
    /// 저장을 취소했는데 키만 저장되던</b> 어긋남도 없어진다.</item>
    /// </list>
    ///
    /// 지우는 길은 그대로다 — 칸을 비우고 확인하면 지워진다. 그 길이 없으면 한번 넣은 키를
    /// 화면에서 뺄 방법이 없다.
    ///
    /// ## 왜 VS SDK 를 참조하지 않나
    ///
    /// 이 판정이 <c>DialogPage</c> 안에 있으면 실험 인스턴스를 띄워야만 시험할 수 있다.
    /// 그 제약이 Plan 136 에서 <c>CredentialStore</c>·<c>EngineSettings</c>·
    /// <c>ConnectionTest</c> 를 분리하게 만들었고, 같은 이유로 여기도 분리한다.
    /// </summary>
    public static class ApiKeyField
    {
        /// <summary>키가 저장돼 있을 때 화면이 보여 주는 값. 비밀이 아니다.</summary>
        public const string Placeholder = "●●●●●●●● (저장됨)";

        /// <summary>화면에 내보낼 값. 키가 없으면 빈 칸이라 새로 넣을 수 있다.</summary>
        public static string Display(bool hasKey)
        {
            return hasKey ? Placeholder : string.Empty;
        }

        /// <summary>확인을 눌렀을 때 이 값으로 무엇을 할지.</summary>
        public enum Action
        {
            /// <summary>손대지 않는다.</summary>
            Keep,
            /// <summary>새 키로 저장한다.</summary>
            Save,
            /// <summary>저장된 키를 지운다.</summary>
            Clear,
        }

        /// <summary>
        /// 화면에서 받은 값과 현재 저장 상태로 할 일을 정한다.
        /// </summary>
        /// <param name="incoming">속성에 들어온 값. <c>DialogPage</c> 가 되돌려 놓은 것일 수도 있다.</param>
        /// <param name="hasKey">지금 저장된 키가 있는가.</param>
        public static Action Decide(string incoming, bool hasKey)
        {
            /*
             * <c>null</c> 은 "이 칸이 한 번도 설정되지 않았다" 는 뜻이다 — 빈 문자열과 다르다.
             *
             * 이 둘을 같게 다루면, 키 칸을 건드리지도 않고 다른 설정만 고쳐 확인한 사용자의
             * 키가 지워진다. 고치려던 결함과 정확히 같은 일이다.
             */
            if (incoming == null) return Action.Keep;
            // 자리표시자는 "사용자가 손대지 않았다" 는 뜻이다. 되돌려 놓기가 이 값으로 온다.
            if (string.Equals(incoming, Placeholder, StringComparison.Ordinal)) return Action.Keep;
            if (string.IsNullOrWhiteSpace(incoming))
            {
                /*
                 * 빈 값은 <b>지우라는 뜻</b>이다 — 단, 지울 것이 있을 때만.
                 *
                 * 저장된 키가 없을 때의 빈 값은 화면이 처음 그려진 상태 그대로이고, 그때
                 * 지우기를 수행하면 없는 파일을 지우려 들 뿐 아니라 "아무것도 안 했는데
                 * 뭔가 일어났다" 가 기록에 남는다.
                 */
                return hasKey ? Action.Clear : Action.Keep;
            }
            return Action.Save;
        }
    }
}
