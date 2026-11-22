using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 웹뷰에서 사용자가 고른 글을 읽는다 — 편집 › 복사(Ctrl+C), 2026-11-01 사용자 보고("선택은 되는데 Ctrl+C 가 안 먹음").
    ///
    /// VS 가 Ctrl+C 를 <c>Edit.Copy</c> 명령으로 바꿔 도구 창에 보내면 키가 웹뷰까지 가지 않는다. 도구 창은 이 스크립트로 고른 글을
    /// 읽어 클립보드에 넣는다. VS SDK 에 묶이지 않게 여기 두어 시험 프로젝트가 그대로 쓴다.
    /// </summary>
    internal static class WebviewSelection
    {
        /// <summary>
        /// 고른 글을 돌려주는 스크립트. 입력칸 안의 선택은 문서 선택(<c>getSelection</c>)에 잡히지 않으므로 따로 읽는다.
        /// </summary>
        internal const string SelectedTextScript =
            "(() => { const a = document.activeElement;" +
            " if (a && (a.tagName === 'TEXTAREA' || (a.tagName === 'INPUT' && /^(text|search|url|email)$/i.test(a.type || 'text'))))" +
            " return a.value.substring(a.selectionStart || 0, a.selectionEnd || 0);" +
            " return String(window.getSelection ? window.getSelection() : ''); })()";

        /// <summary><c>ExecuteScriptAsync</c> 는 결과를 JSON 으로 돌려준다 — 문자열이 아니면 고른 글이 없는 것이다.</summary>
        internal static string TextFromScriptResult(string raw)
        {
            if (string.IsNullOrEmpty(raw)) return null;
            try
            {
                var token = JToken.Parse(raw);
                return token.Type == JTokenType.String ? (string)token : null;
            }
            catch (JsonException)
            {
                return null;
            }
        }
    }
}
