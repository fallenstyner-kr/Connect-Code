using System;
using System.Diagnostics;
using System.IO;
using System.Text;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// VS Code 웹뷰를 WebView2 에서 그대로 쓰기 위한 부속 — Plan 141 ②-A.
    ///
    /// ## 왜 재구현하지 않나
    ///
    /// 채팅 화면은 `main.js` 2,589줄 + `main.css` 1,416줄이다. C# 으로 다시 그리면 이 저장소의
    /// <b>세 번째 화면 구현</b>이 되고, 두 벌이 갈라지는 것은 이미 겪었다 — 데스크톱이 VS Code
    /// 확장의 `agentStatus` 를 한동안 그리지 않았던 일이 `DesktopAgentRuntime.cs` 주석에 남아 있다.
    ///
    /// 재 보니 그 웹뷰는 <b>이미 호스트 비의존</b>이었다. VS Code 에 붙어 있는 곳은 두 군데뿐이다.
    ///
    ///   1. `messaging.js` 의 `acquireVsCodeApi()` — <see cref="HostApiShim"/> 이 대신한다
    ///   2. `--vscode-font-family` CSS 변수 — 폴백이 딸린 첫 선택이라 그냥 시스템 글꼴이 된다
    ///
    /// 그래서 이 클래스가 하는 일은 <b>자산을 찾아 주고 shim 한 조각을 주는 것</b>이 전부다.
    /// </summary>
    public static class WebviewAssets
    {
        /// <summary>
        /// 가상 호스트 이름.
        ///
        /// `.invalid` 는 RFC 2606 이 "절대 해석되지 않는다" 고 못박은 최상위 도메인이다.
        /// 매핑이 어떤 이유로 걸리지 않았을 때 WebView2 가 <b>진짜 인터넷으로 나가지 않도록</b>
        /// 하려는 것이다 — 나갔다면 그 요청이 남의 서버에 도착한다.
        /// </summary>
        public const string VirtualHost = "connect-code.invalid";

        public static string AssetBase
        {
            get { return "https://" + VirtualHost + "/"; }
        }

        /// <summary>
        /// 자산 폴더(`out/src/ui/webview`)를 찾는다.
        ///
        /// 엔진 루트는 <see cref="EngineLocator"/> 가 이미 아는 값이다. 그 값의 모양이 셋이라
        /// 번들 루트를 각각 되짚는다 — 따로 탐색하지 않는다.
        ///
        /// - `루트\out\cli.js` (Node 래퍼) — 자산은 `cli.js` 옆의 `src\ui\webview`
        /// - `루트\bin\connect-rust-wrapper.exe` (VSIX 번들) — 자산은 `루트\out\src\ui\webview`
        /// - `루트\connect-rust-wrapper.exe` — 자산은 `루트\out\src\ui\webview`
        ///
        /// 첫 번째 모양만 알고 있어서, Rust 래퍼를 담은 설치본은 **항상** 대체 화면으로
        /// 떨어졌다 (35차 QA BUG-006).
        /// </summary>
        public static string FolderFor(string cliPath)
        {
            if (string.IsNullOrWhiteSpace(cliPath)) return null;
            var directory = Path.GetDirectoryName(cliPath);
            if (string.IsNullOrEmpty(directory)) return null;
            if (!CliProcess.IsExecutableWrapper(cliPath)) return Existing(Path.Combine(directory, "src", "ui", "webview"));

            var root = string.Equals(Path.GetFileName(directory), "bin", StringComparison.OrdinalIgnoreCase)
                ? Path.GetDirectoryName(directory)
                : directory;
            return string.IsNullOrEmpty(root) ? null : Existing(Path.Combine(root, "out", "src", "ui", "webview"));
        }

        private static string Existing(string folder)
        {
            return Directory.Exists(folder) ? folder : null;
        }

        /// <summary>자산이 실제로 있는지. 없으면 화면이 <b>스타일 없이</b> 뜨는데, 그것은 결함처럼 보이지 않는다.</summary>
        public static bool IsComplete(string folder)
        {
            if (string.IsNullOrEmpty(folder)) return false;
            foreach (var name in RequiredFiles)
            {
                if (!File.Exists(Path.Combine(folder, name))) return false;
            }
            return true;
        }

        public static readonly string[] RequiredFiles = { "main.js", "main.css", "messaging.js", "formatter.js" };

        /// <summary>없는 파일을 이름으로 말한다 — "안 뜬다" 보다 "main.css 가 없다" 가 쓸모 있다.</summary>
        public static string DescribeMissing(string folder)
        {
            if (string.IsNullOrEmpty(folder))
            {
                return "웹뷰 자산 폴더를 찾지 못했습니다. 저장소를 빌드했는지 확인하세요 (npm run compile).";
            }
            var missing = new StringBuilder();
            foreach (var name in RequiredFiles)
            {
                if (File.Exists(Path.Combine(folder, name))) continue;
                if (missing.Length > 0) missing.Append(", ");
                missing.Append(name);
            }
            if (missing.Length == 0) return null;
            return "웹뷰 자산이 모자랍니다 (" + folder + "): " + missing + Environment.NewLine
                   + "npm run compile 을 실행하면 out/src/ui/webview 에 복사됩니다.";
        }

        /// <summary>
        /// `acquireVsCodeApi()` 를 세워 주는 조각 — 웹뷰가 VS Code 에 붙어 있는 <b>유일한 지점</b>.
        ///
        /// <b>문서 생성 시점에 심어야 한다.</b> `messaging.js` 는 최상위에서 곧바로
        /// `acquireVsCodeApi()` 를 부르므로, 페이지가 실행된 뒤에 넣으면 이미 늦다.
        /// (`AddScriptToExecuteOnDocumentCreatedAsync` 가 그 시점을 준다.)
        ///
        /// `postMessage` 는 WebView2 의 것으로 그대로 잇는다. 반대 방향(호스트→웹뷰)은 호스트가
        /// `window.postMessage` 를 부르는데, 웹뷰가 `window.addEventListener("message")` 로 듣고
        /// 있어 VS Code 와 같은 모양이 된다 — 그래서 `main.js` 를 한 글자도 고치지 않는다.
        ///
        /// `getState`/`setState` 는 VS Code 가 웹뷰를 숨겼다 되살릴 때 쓰는 것이다. 여기서는
        /// 메모리에만 둔다 — 도구 창은 살아 있는 동안 파괴되지 않고, 없는 영속성을 흉내 내면
        /// "껐다 켜면 사라진다" 가 결함처럼 보인다.
        /// </summary>
        /// <summary>
        /// 웹뷰가 테마를 읽는 유일한 표시 — Plan 151 (사용자 보고).
        ///
        /// VS Code 에서는 **웹뷰 호스트가** `<c>body</c>` 에 이 클래스를 붙여 준다.
        /// VS2022 에는 그런 것이 없어서 테마를 읽는 코드가 하나도 없었고, 그래서 VS 가 밝은
        /// 테마여도 화면은 언제나 어두웠다.
        ///
        /// 이름을 `vscode-` 로 두는 것은 페이지를 고치지 않기 위해서다. 이 웹뷰는 VS Code 의
        /// 것을 그대로 쓰고 있고(<see cref="WebviewAssets"/> 머리말), 선택자를 호스트마다
        /// 갈라 놓으면 그것이 곧 두 벌이 된다.
        /// </summary>
        public static string ThemeClass(bool isLight)
        {
            return isLight ? "vscode-light" : "vscode-dark";
        }

        /// <summary>
        /// 페이지를 띄우기 **전에** 테마 클래스를 박아 넣는다.
        ///
        /// 문서 생성 후에 스크립트로 붙이면 CSS 가 먼저 적용돼 **어두운 화면이 한 번 번쩍인다.**
        /// `NavigateToString` 에 넘기기 전 문자열을 고치면 그 순간이 없다.
        ///
        /// `class` 가 이미 있는 것을 전제한다(`&lt;body class="is-empty" …&gt;`). 없으면 원문을
        /// 그대로 돌려준다 — 화면이 안 뜨는 것보다 테마가 안 맞는 편이 낫다.
        /// </summary>
        public static string WithThemeClass(string html, bool isLight)
        {
            if (string.IsNullOrEmpty(html)) return html;
            const string marker = "<body class=\"";
            var at = html.IndexOf(marker, StringComparison.OrdinalIgnoreCase);
            if (at < 0) return html;
            var insert = at + marker.Length;
            return html.Substring(0, insert) + ThemeClass(isLight) + " " + html.Substring(insert);
        }

        public const string HostApiShim = @"
(function () {
  if (window.acquireVsCodeApi) return;
  var state = undefined;
  window.acquireVsCodeApi = function () {
    return {
      postMessage: function (message) {
        window.chrome.webview.postMessage(JSON.stringify(message));
      },
      getState: function () { return state; },
      setState: function (value) { state = value; return value; }
    };
  };
  // 호스트가 보낸 것을 VS Code 와 같은 모양으로 웹뷰에 전달한다.
  window.chrome.webview.addEventListener('message', function (event) {
    var data = event.data;
    if (typeof data === 'string') {
      try { data = JSON.parse(data); } catch (e) { return; }
    }
    window.postMessage(data, '*');
  });
})();
";
    }
}
