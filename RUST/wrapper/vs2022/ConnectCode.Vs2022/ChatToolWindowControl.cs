using System;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
using System.Windows;
using System.Windows.Controls;
using Microsoft.VisualStudio.PlatformUI;   // VSColorTheme · ThemeChangedEventArgs (Plan 151)
using Microsoft.VisualStudio.Shell;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.Wpf;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;
using ConnectCode.Vs2022.Engine;

namespace ConnectCode.Vs2022
{
    /// <summary>
    /// 도구 창의 알맹이 — WebView2 하나를 띄우고 엔진과 이어 준다.
    ///
    /// XAML 을 쓰지 않고 코드로 구성한다. 클래식 csproj 에서 XAML 을 컴파일하려면 WPF
    /// 타깃 배관이 하나 더 늘어나는데, 이 창은 자식이 하나뿐이라 그 값을 치를 이유가 없다.
    /// </summary>
    public sealed class ChatToolWindowControl : UserControl, IDisposable
    {
        private readonly WebView2 _web = new WebView2();
        private CliProcess _run;
        /// <summary>
        /// 열려 있는 솔루션의 폴더. 세션 파일과 `--config` 가 이 값에 달려 있다.
        ///
        /// <b>값이 아니라 함수로 받는다</b> — Plan 154. VS 가 도구 창을 복원할 때 창은
        /// 솔루션 로드보다 <b>먼저</b> 만들어질 수 있고, 그 시점에 한 번 찍어 두면 영원히
        /// null 로 남는다. null 이면 세션이 솔루션별로 갈리지 않고 홈 아래에 섞인다 —
        /// 오류 한 줄 없이 <b>다른 솔루션의 대화가 한 곳에 쌓이는</b> 종류의 결함이다.
        /// </summary>
        private Func<string> _solutionDirectoryProvider;

        /// <summary>쓰는 시점에 묻는다. 공급자가 없으면 창을 연 사람이 알려 준 값.</summary>
        private string SolutionDirectory
        {
            get
            {
                if (_solutionDirectoryProvider != null)
                {
                    try { return _solutionDirectoryProvider(); }
                    catch (Exception)
                    {
                        // 솔루션 서비스가 아직 없거나 UI 스레드가 아닐 수 있다. 그때는
                        // 마지막으로 알려진 값으로 돈다 — 여기서 던지면 대화가 시작되지 않는다.
                    }
                }
                return _solutionDirectorySnapshot;
            }
        }

        private string _solutionDirectorySnapshot;
        private bool _webReady;
        /// <summary>
        /// Options 화면의 현재 값을 가져오는 통로. 패키지가 꽂아 준다 — 이 컨트롤이 VS 서비스를
        /// 직접 찾지 않게 해서, 값이 없을 때(시험·미초기화) 빈 설정으로 그냥 도는 길을 남긴다.
        /// </summary>
        private Func<Options.EngineSettings> _settingsProvider;
        private Func<string, string> _configFileProvider;
        private Func<Options.ConnectCodeOptionsPage> _optionsPageProvider;
        /// <summary>
        /// VS Code 웹뷰가 떠 있는가 — Plan 141 ②-B.
        ///
        /// 두 화면은 <b>어휘가 다르다.</b> 옛 `chat.html` 은 `host-notice`/`host-running` 을
        /// 알아듣고, VS Code 웹뷰는 49종 프로토콜을 알아듣는다. 어느 쪽이 떠 있는지 모르면
        /// 호스트가 저쪽이 모르는 말을 보내게 되고, 그러면 <b>메시지가 조용히 버려진다</b> —
        /// 화면은 멀쩡한데 아무 일이 없는 종류의 결함이다.
        /// </summary>
        private bool _vsCodeWebview;

        /// <summary>데스크톱 호스트 브리지. 있으면 화면 · 기능은 전부 그쪽이고, 아래의 C# 처리는 쓰지 않는다.</summary>
        private DesktopBridge _bridge;
        private System.Windows.Threading.DispatcherTimer _solutionWatch;

        public ChatToolWindowControl()
        {
            /*
             * 도킹 최소 폭.
             *
             * 실험 인스턴스에서 처음 열었을 때 도킹 폭이 약 65px 였다 — 제목만 보이고 입력창도
             * 버튼도 가려져, 처음 여는 사용자에게는 빈 띠로 보인다. VS 는 도구 창 콘텐츠의
             * 최소 크기를 도킹 폭에 반영하므로 여기서 바닥을 정한다.
             *
             * 320 은 입력창 · 보내기 · 멈춤이 한 줄에 들어가는 폭이다(chat.html 의 #bar).
             */
            MinWidth = 320;
            MinHeight = 200;
            Content = _web;
            _web.NavigationCompleted += (s, e) => { };
            _web.WebMessageReceived += OnWebMessage;
            // Plan 151: 실행 중에 사용자가 테마를 바꾸면 화면도 따라간다. 해제는 Dispose 에서 —
            // 정적 이벤트라 붙여만 두면 닫힌 창이 살아남는다.
            VSColorTheme.ThemeChanged += OnThemeChanged;
            /*
             * Plan 157 ③: 도구 > 옵션에서 설정을 바꾸면 **지금 화면에** 반영한다.
             *
             * 실행 인자는 매 실행 새로 읽으므로 값은 이미 살아 있었다. 살아 있지 않던 것은
             * 헤더(모델·모드·Think)였고, 그래서 사용자에게는 "껐다 켜야 반영된다" 로 보였다.
             * VS Code 는 `onDidChangeConfiguration` 으로 같은 일을 한다.
             *
             * 해제는 Dispose 에서 — 테마 이벤트와 같은 정적 이벤트다.
             */
            Options.OptionsChanged.Applied += OnOptionsApplied;
            /*
             * async void 람다를 쓰지 않는다(VSTHRD101). 그 안에서 처리되지 않은 예외는
             * 델리게이트가 잡아 주지 않아 **VS 프로세스를 통째로 죽인다.** WebView2 초기화는
             * 런타임이 없거나 사용자 데이터 폴더를 못 만들면 실제로 던지는 경로다.
             */
            Loaded += (s, e) => ThreadHelper.JoinableTaskFactory.RunAsync(async () =>
            {
                try { await InitializeAsync(); }
                catch (Exception ex) { ShowFatal(ex); }
            }).FileAndForget("connectcode/webview-init");
        }

        /// <summary>패키지가 솔루션 경로를 알려 준다. 없으면 홈 아래로 간다(SessionPaths).</summary>
        public void SetSolutionDirectory(string directory)
        {
            _solutionDirectorySnapshot = directory;
        }

        /// <summary>
        /// 솔루션 경로를 <b>쓸 때마다</b> 물어볼 통로 — Plan 154.
        /// <see cref="SetSolutionDirectory"/> 보다 우선한다.
        /// </summary>
        public void SetSolutionDirectoryProvider(Func<string> provider)
        {
            _solutionDirectoryProvider = provider;
        }

        public void SetSettingsProvider(Func<Options.EngineSettings> provider)
        {
            _settingsProvider = provider;
        }

        /// <summary>헤더에서 고른 값을 적을 Options 화면. 없으면 적지 않고 상태만 되보낸다.</summary>
        public void SetOptionsPageProvider(Func<Options.ConnectCodeOptionsPage> provider)
        {
            _optionsPageProvider = provider;
        }

        /// <summary>
        /// `--config` 로 넘길 파일을 실행 직전에 만들어 주는 함수 — Plan 140.
        ///
        /// 값이 아니라 <b>함수</b>를 받는 이유는 도구 창이 한 번 열린 뒤에도 사용자가 옵션을
        /// 고치기 때문이다. 열 때의 값을 붙들면 고친 설정이 다음 실행에 반영되지 않는다.
        /// </summary>
        public void SetConfigFileProvider(Func<string, string> provider)
        {
            _configFileProvider = provider;
        }

        /// <summary>
        /// 호스트가 대화를 시작한다 — Plan 141 ②-B.
        ///
        /// 웹뷰의 `injectPrompt` 는 입력창을 채우고 <b>그 자리에서 전송까지</b> 한다. 그래서
        /// 이 한 줄이 "보내기를 누른 것" 과 같은 경로를 탄다.
        ///
        /// 웹뷰가 아직 준비되지 않았으면 붙들어 두었다가 준비될 때 보낸다. 준비 전에 보내면
        /// 조용히 사라지는데, 사용자에게는 <b>메뉴를 눌렀는데 아무 일도 없는 것</b>으로 보인다.
        /// </summary>
        public void InjectPrompt(string prompt)
        {
            if (string.IsNullOrWhiteSpace(prompt)) return;
            if (_bridge != null) { _bridge.InjectPrompt(prompt); return; }
            if (!_webReady || !_vsCodeWebview) { _pendingInjection = prompt; return; }
            PostRaw2(JsonConvert.SerializeObject(new { type = "injectPrompt", value = prompt }));
        }

        /// <summary>웹뷰가 뜨기 전에 온 주입. 하나만 붙든다 — 여러 개면 마지막이 사용자의 뜻이다.</summary>
        private string _pendingInjection;

        /// <summary>
        /// 화면이 준비되기 전에 해야 했던 말 — Plan 144.
        ///
        /// 폴백으로 떨어질 때 그 <b>이유</b>를 `NavigateToString` 바로 뒤에 보내고 있었다.
        /// 그 시점에 페이지는 아직 로드 전이라 `PostWebMessageAsString` 이 아무 데도 닿지
        /// 않는다 — <b>왜 옛 화면이 떴는지가 통째로 사라졌다.</b> 실제로 이 결함 때문에
        /// 폴백 원인을 화면에서 읽지 못했다.
        /// </summary>
        private string _pendingNotice;

        private async System.Threading.Tasks.Task InitializeAsync()
        {
            if (_webReady) return;
            try
            {
                /*
                 * 사용자 데이터 폴더를 **반드시 지정한다.**
                 *
                 * `EnsureCoreWebView2Async(null)` 은 호스트 실행 파일 옆에 폴더를 만들려 하는데,
                 * VS 안에서 호스트는 `C:\Program Files\...\devenv.exe` 라 쓰기가 거부된다.
                 * 실험 인스턴스에서 실제로 그렇게 깨졌다 — 창에
                 * "WebView2를 초기화하지 못했습니다 … 액세스가 거부되었습니다 0x80070005" 가 떴다.
                 *
                 * 빌드·패키징·단위 시험은 전부 통과했고, VS 를 띄워 봐야만 드러났다.
                 */
                var userData = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "ConnectCode", "Vs2022", "WebView2");
                Directory.CreateDirectory(userData);
                var environment = await CoreWebView2Environment.CreateAsync(null, userData, null);
                await _web.EnsureCoreWebView2Async(environment);
                _web.CoreWebView2.Settings.AreDevToolsEnabled = false;
                _web.CoreWebView2.Settings.AreDefaultContextMenusEnabled = false;
                await NavigateToChatAsync();
                _webReady = true;
            }
            catch (Exception ex)
            {
                ShowFatal(ex);
            }
        }

        /// <summary>
        /// WebView2 런타임이 없을 수 있다. VS2022 가 보통 함께 설치하지만, 없으면 빈 창을
        /// 보여 주는 대신 무엇이 문제인지 적는다 — 빈 창은 결함인지 로딩 중인지 구분되지 않는다.
        /// </summary>
        private void ShowFatal(Exception ex)
        {
            Content = new TextBlock
            {
                Text = "WebView2를 초기화하지 못했습니다." + Environment.NewLine + ex.Message,
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(12),
            };
        }

        /// <summary>
        /// VS Code 웹뷰를 띄운다 — Plan 141 ②-A. 못 띄우면 <b>지금까지 쓰던 화면</b>으로 간다.
        ///
        /// 되돌아갈 곳을 남기는 이유: 번들이 손상되면(`out/src/ui/webview`) 이 경로가 동작하지 않는다.
        /// 빈 창을 주는 것보다, 예전 화면과 <b>왜 그렇게 되었는지</b>를 주는 편이 낫다.
        /// </summary>
        private async System.Threading.Tasks.Task NavigateToChatAsync()
        {
            if (StartDesktopBridge()) return;
            var located = EngineLocator.LocateBundled();
            var folder = located.Found ? WebviewAssets.FolderFor(located.CliPath) : null;
            var missing = WebviewAssets.DescribeMissing(folder);
            if (!located.Found || missing != null)
            {
                _vsCodeWebview = false;
                _web.NavigateToString(LoadHtml());
                // 페이지가 준비되면 보낸다 — 지금 보내면 사라진다(위 `_pendingNotice` 머리말).
                _pendingNotice = missing ?? EngineLocator.DescribeFailure(located);
                return;
            }

            // Plan 168 §14: 화면을 그리는 Node 도 실행과 같은 규칙으로 고른다(같은 설정 파일로 판정).
            var page = UiHtmlLoader.Load(located.CliPath, WebviewAssets.AssetBase, SolutionDirectory,
                _configFileProvider != null ? _configFileProvider(SolutionDirectory) : null);
            if (!page.Ok)
            {
                _vsCodeWebview = false;
                _web.NavigateToString(LoadHtml());
                _pendingNotice = "VS Code 와 같은 화면을 띄우지 못해 기본 화면으로 엽니다: " + page.Problem;
                return;
            }

            /*
             * 자산을 파일이 아니라 **가상 호스트**로 준다.
             *
             * `file://` 로 주면 페이지의 CSP(`default-src 'none'` + 출처 목록)가 그것을 막고,
             * 막히면 화면은 뜨는데 스타일과 스크립트가 없는 상태가 된다 — 그것은 결함처럼
             * 보이지 않고 그냥 망가진 화면으로 보인다.
             *
             * DenyCors: 이 페이지가 자산을 <script>/<link> 로만 읽으므로 교차 출처 요청을
             * 열어 줄 이유가 없다.
             */
            _web.CoreWebView2.SetVirtualHostNameToFolderMapping(
                WebviewAssets.VirtualHost, folder,
                Microsoft.Web.WebView2.Core.CoreWebView2HostResourceAccessKind.DenyCors);

            // `messaging.js` 가 최상위에서 곧바로 `acquireVsCodeApi()` 를 부른다. 문서 생성
            // 시점에 심지 않으면 이미 늦는다 — 그러면 웹뷰 전체가 뜨지 않는다.
            await _web.CoreWebView2.AddScriptToExecuteOnDocumentCreatedAsync(WebviewAssets.HostApiShim);

            _vsCodeWebview = true;
            /*
             * 테마를 **띄우기 전에** 박는다 — Plan 151 (사용자 보고).
             *
             * VS Code 에서는 웹뷰 호스트가 `body` 에 `vscode-light`/`vscode-dark` 를 붙여 준다.
             * VS2022 에는 그런 것이 없어서 VS 가 밝은 테마여도 화면은 언제나 어두웠다.
             * 문서 생성 뒤에 스크립트로 붙이면 어두운 화면이 한 번 번쩍이므로 문자열에 넣는다.
             */
            _web.CoreWebView2.NavigateToString(WebviewAssets.WithThemeClass(page.Html, IsLightTheme()));
        }

        /// <summary>번들에 데스크톱 호스트가 있으면 데스크톱 화면을 띄운다. 없으면 false — 기존 화면으로 간다.</summary>
        private bool StartDesktopBridge()
        {
            var executable = DesktopBridge.ExecutableFor(Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location));
            if (executable == null) return false;
            _bridge = new DesktopBridge(
                executable,
                _web.CoreWebView2,
                action => Dispatcher.BeginInvoke(action), // 같은 우선순위의 큐라 스크립트 순서가 지켜진다.
                OpenLinkAfterAsking,
                html => WebviewAssets.WithThemeClass(html, IsLightTheme()));
            _bridge.Failed += message =>
            {
                var again = MessageBox.Show(message + Environment.NewLine + "다시 시작할까요?", "Connect Code", MessageBoxButton.YesNo);
                if (again == MessageBoxResult.Yes) _bridge.Start(SolutionDirectory);
            };
            _vsCodeWebview = true; // 테마 변경이 화면에 반영되게.
            _bridge.Start(SolutionDirectory);
            // 화면이 뜨기 전에 온 "선택 코드 질문" 을 넘긴다(브리지는 화면이 준비될 때까지 스스로 붙든다). 예전엔 브리지가
            // 있으면 `OnWebMessage` 가 모든 메시지를 브리지로만 보내 `_pendingInjection` 이 영영 비워지지 않아 첫 요청이 사라졌다.
            if (_pendingInjection != null)
            {
                var pending = _pendingInjection;
                _pendingInjection = null;
                _bridge.InjectPrompt(pending);
            }
            // 솔루션을 바꾸면 그 폴더로 호스트를 다시 띄운다.
            _solutionWatch = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromSeconds(3) };
            _solutionWatch.Tick += (s, e) =>
            {
                var now = SolutionDirectory;
                if (_bridge != null && !string.Equals(now, _bridge.Workspace, StringComparison.OrdinalIgnoreCase)) _bridge.Start(now);
            };
            _solutionWatch.Start();
            return true;
        }

        private static void OpenLinkAfterAsking(string url)
        {
            if (!url.StartsWith("http://", StringComparison.OrdinalIgnoreCase) && !url.StartsWith("https://", StringComparison.OrdinalIgnoreCase)) return;
            if (MessageBox.Show("이 링크를 브라우저에서 열까요?" + Environment.NewLine + url, "Connect Code", MessageBoxButton.YesNo) != MessageBoxResult.Yes) return;
            try { System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(url) { UseShellExecute = true }); }
            catch (Exception ex) when (ex is System.ComponentModel.Win32Exception || ex is InvalidOperationException)
            {
                // V-03: 기본 브라우저를 못 열어도 UI 스레드 예외로 번지지 않게 한다.
                MessageBox.Show("링크를 열지 못했습니다." + Environment.NewLine + url, "Connect Code", MessageBoxButton.OK);
            }
        }

        private static string LoadHtml()
        {
            // 어셈블리 옆의 Assets\chat.html. 빌드가 VSIX 에 함께 싣는다.
            var dir = Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location);
            var path = Path.Combine(dir ?? ".", "Assets", "chat.html");
            if (File.Exists(path)) return File.ReadAllText(path, Encoding.UTF8);
            return "<html><body style='font-family:sans-serif;padding:12px'>chat.html을 찾지 못했습니다: "
                   + WebUtilityEncode(path) + "</body></html>";
        }

        private static string WebUtilityEncode(string value)
        {
            return (value ?? string.Empty).Replace("&", "&amp;").Replace("<", "&lt;").Replace(">", "&gt;");
        }

        // ------------------------------------------------------------ 웹뷰 → 호스트

        private void OnWebMessage(object sender, Microsoft.Web.WebView2.Core.CoreWebView2WebMessageReceivedEventArgs e)
        {
            if (_bridge != null)
            {
                string message;
                try { message = e.TryGetWebMessageAsString(); }
                catch (ArgumentException) { return; }
                _bridge.HandlePageMessage(message);
                return;
            }
            JObject msg;
            try
            {
                msg = JObject.Parse(e.TryGetWebMessageAsString());
            }
            catch (Exception)
            {
                return;
            }
            var type = (string)msg["type"];
            switch (type)
            {
                case "ready":
                    // VS Code 웹뷰에는 안내 문장 대신 **상태**를 보낸다 — 그 화면은 자기
                    // 환영 카드를 이미 그렸고, 필요한 것은 어느 프로필에 붙어 있는지다.
                    if (_vsCodeWebview) { SendInitState(); RestoreConversation(); }
                    else PostNotice("Connect Code 준비됨. 프롬프트를 입력하세요.");
                    // 폴백 이유를 여기서 흘려보낸다 — 이 시점에야 화면이 받을 수 있다.
                    if (_pendingNotice != null)
                    {
                        var notice = _pendingNotice;
                        _pendingNotice = null;
                        PostNotice(notice);
                    }
                    // 웹뷰가 뜨기 전에 온 주입을 여기서 흘려보낸다.
                    if (_pendingInjection != null)
                    {
                        var pending = _pendingInjection;
                        _pendingInjection = null;
                        InjectPrompt(pending);
                    }
                    else
                    {
                        // 주입이 있으면 그쪽이 입력창을 쓰므로 커서를 뺏지 않는다.
                        FocusInput();
                    }
                    break;
                case "send":
                    StartRun((string)msg["text"]);
                    break;
                case "stop":
                    Stop();
                    break;
                case "permission":
                    WriteResponse(() => ControlFile.WritePermissionResponse(
                        ControlPath(), (string)msg["requestId"], (bool?)msg["approved"] ?? false, "VS2022에서 응답"));
                    break;
                case "question":
                    WriteResponse(() => ControlFile.WriteQuestionResponse(
                        ControlPath(), (string)msg["questionId"], (string)msg["answer"] ?? string.Empty));
                    break;
                // Plan 141 ②-A: VS Code 웹뷰가 뜨자마자 보내는 셋 중 하나. 답하지 않으면
                // 마크업에 박힌 영어가 그대로 남는데, 그것은 고장처럼 보이지 않는다 —
                // 한국어 사용자에게는 그냥 "번역 안 된 확장" 으로 보인다.
                case "i18n:get":
                    SendI18n();
                    break;

                // ---------------------------------------------- VS Code 웹뷰 어휘 (Plan 141 ②-B)
                //
                // 웹뷰는 같은 뜻을 여러 이름으로 보낸다(`prompt`/`submitPrompt`/`queuePrompt`).
                // 하나만 받으면 그 길로 온 전송이 조용히 사라지므로 전부 같은 자리로 보낸다.
                case "prompt":
                case "submitPrompt":
                case "continuationResume":
                    // `promptId`: 웹뷰가 이 지시에 붙인 id — 엔진이 그 차례의 `streamStart.promptIds` 로 돌려준다 (R183-07 독립 검토). 없는 메시지(이어서 하기 등)는 그대로다.
                    StartRun((string)(msg["value"] ?? msg["text"]), null, ControlFile.PromptIdOf(msg["promptId"]));
                    break;
                /*
                 * 실행 중에 보낸 후속 지시 — 2026-11-04 QA BUG-009. 예전에는 위 묶음이라 `StartRun` 이 "이미 실행 중" 으로 버렸다(5/5). 방식(queue · inject · abort-redirect)과 첨부를 들고 간다.
                 * 뜻은 VS Code 와 같다: queue 는 지금 일이 끝난 뒤, inject 는 지금 실행에 끼워 넣기(못 끼우는 실행이면 대기), abort-redirect 는 끊고 이 지시부터.
                 */
                case "queuePrompt":
                    StartRunWithAttachments((string)(msg["value"] ?? msg["text"]), msg["files"], (string)msg["mode"], ControlFile.PromptIdOf(msg["promptId"]));
                    break;
                /*
                 * 첨부는 **따로 받는다** — Plan 163 (QA v50 BUG-021).
                 *
                 * 예전에는 이 줄도 위와 한 묶음이라 `value` 만 꺼내고 `files` 를 버렸다.
                 * 화면에는 첨부가 보이는데 모델은 파일을 못 받은 채 "이 파일들을 봐 달라" 는
                 * 문장만 받았다 — 사용자는 모델이 파일을 봤다고 믿고 그 답을 신뢰한다.
                 */
                case "promptWithFile":
                    StartRunWithAttachments((string)(msg["value"] ?? msg["text"]), msg["files"], "queue", ControlFile.PromptIdOf(msg["promptId"]));
                    break;
                case "stopGeneration":
                case "cancelRun":
                    Stop();
                    break;
                case "permissionDecision":
                {
                    /*
                     * 웹뷰는 넷으로 말한다(allowOnce · allowForRun · allowAlways · deny).
                     *
                     * `allowForRun` 은 엔진이 이 프로세스의 메모리에만 기억한다 — 다음 실행은 다시 묻는다(2026-11-05 사용자 결정).
                     * `allowAlways` 는 **이번 한 번 허용**으로 보낸다. 파일에 남기는 기억이 이 호스트에는 없어(VS Code 는 TrustStore 에 적는다) 거짓으로 "기억했다" 고
                     * 할 수 없다. 그래서 이 호스트의 카드에는 그 버튼이 없다 — 엔진이 `cannotRemember` 를 실어 보낸다(2026-11-04 QA BUG-006). 그래도 처리는 해 둔다.
                     */
                    var decision = (string)msg["decision"];
                    var approved = decision == "allowOnce" || decision == "allowAlways" || decision == "allowForRun";
                    WriteResponse(() => ControlFile.WritePermissionResponse(
                        ControlPath(), (string)msg["requestId"], approved,
                        PermissionReason.Describe(decision, (string)msg["note"]), decision == "allowForRun"));
                    break;
                }
                case "approvePermission":
                {
                    // 같은 뜻을 다른 이름으로 보내는 옛 경로. 이름만 옮기고 같은 자리로 보낸다.
                    var decision = (string)msg["decision"];
                    var approved = decision == "approve" || decision == "always";
                    WriteResponse(() => ControlFile.WritePermissionResponse(
                        ControlPath(), (string)(msg["requestId"] ?? msg["runId"]), approved,
                        PermissionReason.Describe(decision == "approve" ? "allowOnce" : decision == "always" ? "allowAlways" : "deny",
                            (string)msg["note"])));
                    break;
                }
                case "userQuestionDecision":
                    WriteResponse(() => ControlFile.WriteQuestionResponse(
                        ControlPath(), (string)msg["requestId"], (string)msg["answer"] ?? string.Empty));
                    break;
                case "answerQuestion":
                    WriteResponse(() => ControlFile.WriteQuestionResponse(
                        ControlPath(), (string)msg["questionId"], (string)msg["answer"] ?? string.Empty));
                    break;
                case "getModels":
                    SendInitState();
                    break;

                /*
                 * 아직 없는 것은 **없다고 말한다** — Plan 141 ②-D.
                 *
                 * 조용히 무시하면 사용자는 버튼이 고장난 줄 알고 여러 번 누른다. 이 회차 내내
                 * 고쳐 온 결함이 정확히 그 부류라, 새로 만들지 않는다.
                 *
                 * 여기 있는 것은 전부 화면에 **보이는** 버튼이다. 보이지 않는 메시지
                 * (`continueRun` 처럼 호스트가 먼저 신호를 보내야 뜨는 것)는 목록에 넣지
                 * 않는다 — 올 리가 없고, 넣으면 목록만 낡는다.
                 */
                case "exportSettings":
                    ExportSettings();
                    break;
                case "importSettings":
                    ImportSettings();
                    break;
                case "selectSecondBrainFolder":
                    PostError("폴더 선택은 아직 VS2022 에서 지원하지 않습니다. 설정 파일에 경로를 적어 주세요.");
                    break;
                case "regenerate":
                    PostError("다시 생성은 아직 VS2022 에서 지원하지 않습니다. 같은 요청을 다시 보내 주세요.");
                    break;

                // ---------------------------------------------- 헤더 컨트롤 (Plan 141 ②-D)
                //
                // 이 셋은 **다음 실행이 무엇을 할지**를 바꾼다. 화면에서 고른 값이 Options 에
                // 저장되고, 저장된 값이 `--mode`/`--model`/`--think` 로 나간다.
                //
                // 고친 뒤 반드시 상태를 되보낸다. Think 선택기는 고르는 순간 스스로를 잠그고
                // 호스트의 응답을 기다리므로(Plan 130), 되보내지 않으면 **영원히 잠긴다.**
                case "modeSelected":
                    ApplySetting(page => page.Mode = (string)msg["mode"], "실행 모드를 바꿨습니다 — 다음 실행부터 적용됩니다.");
                    break;
                case "modelSelected":
                    ApplySetting(page => page.Model = (string)msg["model"], "모델을 바꿨습니다 — 다음 실행부터 적용됩니다.");
                    break;
                case "setThinkMode":
                    ApplySetting(page => page.Think = (string)msg["mode"], "Think 단계를 바꿨습니다 — 다음 실행부터 적용됩니다.");
                    break;

                // ---------------------------------------------- 세션
                case "continueRun":
                    /*
                     * "이어서 하기" — Plan 141 ②-D 후속.
                     *
                     * 이 버튼은 호스트가 `incompleteRun` 을 보낸 뒤에만 뜬다. 그것을 내보내기
                     * 시작한 순간 <b>여기가 비어 있으면 죽은 버튼이 된다</b> — 이 회차 내내
                     * 고쳐 온 결함을 내 손으로 새로 만드는 셈이다.
                     *
                     * VS Code 확장과 **같은 문장**을 보낸다. 다르게 쓰면 같은 버튼이 호스트마다
                     * 다른 요청을 보내고, 그 차이는 모델의 답에서만 드러난다.
                     */
                    StartRun("Continue from the previous incomplete run.");
                    break;
                case "requestSessionList":
                    SendSessionList();
                    break;
                case "newChat":
                    SwitchSession(null);
                    break;
                case "loadSession":
                    SwitchSession((string)msg["sessionId"]);
                    break;
                // 대화 이름 바꾸기 (2026-11-18). 엔진이 이름표만 고치고 새 목록 · 지금 대화 이름을 돌려준다.
                case "renameSession":
                    RenameSession((string)msg["sessionId"], (string)msg["title"]);
                    break;
                /*
                 * 내보내기는 슬래시 명령이다 — VS Code 확장도 `/export` 를 실행한다.
                 * 저장 대화상자를 여기서 새로 만들면 엔진의 내보내기 규칙(형식·경로·요약)을
                 * 두 벌로 만들게 된다.
                 */
                case "exportChat":
                    StartRun("/export");
                    break;

                /*
                 * 이 다섯은 VS Code 에서 QuickPick 을 연다. VS2022 의 같은 자리는 옵션 화면이다 —
                 * 프로필·모델·모드·스킬·설정이 전부 거기 있다. 아무 일도 하지 않는 것보다
                 * 낫고, 다른 화면을 새로 만드는 것보다 정직하다(같은 값을 두 곳에서 고치게
                 * 되면 어느 쪽이 이겼는지 사용자가 알 수 없다).
                 */
                case "openSettings":
                case "pickEngine":
                case "pickProfile":
                case "pickMode":
                case "pickModel":
                case "manageSkills":
                    OpenOptionsRequested?.Invoke();
                    break;

                // 멀티에이전트 관리 모드 — Rust 엔진 `ui-agent-manager` 로 직접 위임하여
                // Desktop · VS Code · VS 2022 간 동일한 agents_config.json / DPAPI / 연결 테스트를 공유한다.
                case "agentManager:get":
                    DispatchAgentManagerCommand("get", null, "agentManager:state", null);
                    break;
                case "agentManager:save":
                    DispatchAgentManagerCommand("save", msg["config"] != null ? msg["config"].ToString(Formatting.None) : "{}", "agentManager:saved", null);
                    break;
                case "agentManager:saveSecret":
                    DispatchAgentManagerCommand(
                        "save-secret",
                        JsonConvert.SerializeObject(new { agentId = (string)msg["agentId"] ?? "main_agent", apiKey = (string)msg["apiKey"] ?? string.Empty }),
                        "agentManager:secretSaved",
                        (string)msg["agentId"] ?? "main_agent");
                    break;
                case "agentManager:testConnection":
                    DispatchAgentManagerCommand(
                        "test",
                        msg["server"] != null ? msg["server"].ToString(Formatting.None) : "{}",
                        "agentManager:testResult",
                        (string)msg["agentId"] ?? "main_agent");
                    break;
                case "agentManager:importSkill":
                    DispatchAgentManagerCommand(
                        "import-skill",
                        JsonConvert.SerializeObject(new { fileName = (string)msg["fileName"] ?? "SKILL.md", content = (string)msg["content"] ?? string.Empty }),
                        "agentManager:skillImported",
                        (string)msg["agentId"]);
                    break;
            }
        }

        private void DispatchAgentManagerCommand(string action, string stdinJson, string responseType, string agentId)
        {
            var located = EngineLocator.LocateBundled();
            var cwd = !string.IsNullOrWhiteSpace(SolutionDirectory) ? SolutionDirectory : Environment.CurrentDirectory;
            var configFile = _configFileProvider != null ? _configFileProvider(cwd) : null;
            if (!located.Found)
            {
                var err = new JObject { ["type"] = responseType, ["ok"] = false, ["message"] = EngineLocator.DescribeFailure(located) };
                if (!string.IsNullOrEmpty(agentId)) err["agentId"] = agentId;
                PostRaw2(err.ToString(Formatting.None));
                return;
            }
            var cliPath = located.CliPath;
            System.Threading.Tasks.Task.Run(() =>
            {
                JObject resultObj;
                try
                {
                    var isExe = cliPath.EndsWith(".exe", StringComparison.OrdinalIgnoreCase);
                    var args = new StringBuilder();
                    if (!isExe) args.Append('"').Append(cliPath).Append("\" ");
                    args.Append("ui-agent-manager ").Append(action);
                    if (stdinJson != null) args.Append(" -");
                    args.Append(" --cwd \"").Append(cwd.Replace("\"", "\\\"")).Append('"');
                    // 설정 language=auto 일 때 엔진이 UI 언어를 정할 수 있도록 VS 의 UI 로캘을 넘긴다.
                    args.Append(" --host-language \"").Append(System.Globalization.CultureInfo.CurrentUICulture.Name).Append('"');
                    if (!string.IsNullOrWhiteSpace(configFile) && File.Exists(configFile))
                    {
                        args.Append(" --config \"").Append(configFile.Replace("\"", "\\\"")).Append('"');
                    }
                    var psi = new System.Diagnostics.ProcessStartInfo
                    {
                        FileName = isExe ? cliPath : "node",
                        Arguments = args.ToString(),
                        UseShellExecute = false,
                        RedirectStandardInput = stdinJson != null,
                        RedirectStandardOutput = true,
                        RedirectStandardError = true,
                        CreateNoWindow = true,
                        StandardOutputEncoding = Encoding.UTF8,
                        StandardErrorEncoding = Encoding.UTF8,
                    };
                    using (var proc = System.Diagnostics.Process.Start(psi))
                    {
                        if (stdinJson != null)
                        {
                            using (var sw = new StreamWriter(proc.StandardInput.BaseStream, new UTF8Encoding(false)))
                            {
                                sw.Write(stdinJson);
                            }
                        }
                        // SH-06(코드감사 2026-12-01): `WaitForExit` 전에 `StandardOutput.ReadToEnd()`
                        // 를 동기로 부르면, 자식이 stderr 버퍼를 다 채우고 우리가 그걸 읽어 줘야
                        // 다음 stdout 을 더 쓸 수 있는 상황에서 양쪽 다 서로를 기다리며 영원히
                        // 멈춘다(고전적 .NET Process 교착). 두 스트림을 비동기로 동시에 비운
                        // 뒤에 기다린다.
                        var stdoutTask = proc.StandardOutput.ReadToEndAsync();
                        var stderrTask = proc.StandardError.ReadToEndAsync();
                        var exited = proc.WaitForExit(30000);
                        if (!exited)
                        {
                            try { proc.Kill(); } catch { }
                        }
                        System.Threading.Tasks.Task.WaitAll(new System.Threading.Tasks.Task[] { stdoutTask, stderrTask }, 5000);
                        var stdout = stdoutTask.Status == System.Threading.Tasks.TaskStatus.RanToCompletion ? stdoutTask.Result : string.Empty;
                        var stderr = stderrTask.Status == System.Threading.Tasks.TaskStatus.RanToCompletion ? stderrTask.Result : string.Empty;
                        JObject parsed = null;
                        var lines = stdout.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries);
                        for (int i = lines.Length - 1; i >= 0; i--)
                        {
                            var t = lines[i].Trim();
                            if (t.StartsWith("{", StringComparison.Ordinal))
                            {
                                try { parsed = JObject.Parse(t); break; } catch { }
                            }
                        }
                        resultObj = parsed ?? new JObject
                        {
                            ["ok"] = false,
                            ["message"] = !string.IsNullOrWhiteSpace(stderr) ? stderr.Trim() : "엔진 응답을 해석하지 못했습니다.",
                        };
                    }
                }
                catch (Exception ex)
                {
                    resultObj = new JObject { ["ok"] = false, ["message"] = ex.Message };
                }
                resultObj["type"] = responseType;
                if (!string.IsNullOrEmpty(agentId) && resultObj["agentId"] == null)
                {
                    resultObj["agentId"] = agentId;
                }
                Dispatch(() => PostRaw2(resultObj.ToString(Formatting.None)));
            });
        }

        /// <summary>
        /// 헤더가 어느 프로필에 붙어 있는지 알려 준다 — Plan 141 ②-B.
        ///
        /// 엔진이 `init` 과 `modelsList` 두 줄을 내고 이 메서드는 그것을 그대로 옮긴다.
        /// 활성 프로필 결정 규칙을 C# 이 옮겨 적으면 네 번째 호스트만 다른 프로필을 보여 주는
        /// 날이 온다.
        /// </summary>
        private void SendInitState()
        {
            if (!_vsCodeWebview) return;
            var located = EngineLocator.LocateBundled();
            if (!located.Found) return;
            var cliPath = located.CliPath;
            var configFile = _configFileProvider != null ? _configFileProvider(SolutionDirectory) : null;
            var settings = _settingsProvider != null ? _settingsProvider() : null;
            var solutionDir = SolutionDirectory;
            // SH-06(코드감사 2026-12-01): `UiHtmlLoader.LoadInit` 의 엔진 호출은
            // `UiHtmlLoader.TimeoutMs`(20초)까지 동기로 멈출 수 있다 — 이 메서드는 VS
            // 메인 UI 스레드에서 직접 불린다(`Dispatch(() => ...)` 안에서도 그렇다). 엔진
            // 호출만 백그라운드로 돌리고, 받은 줄만 다시 UI 스레드로 들여온다.
            System.Threading.Tasks.Task.Run(() =>
            {
                string[] lines;
                try { lines = UiHtmlLoader.LoadInit(cliPath, configFile, settings, solutionDir); }
                catch { lines = null; }
                if (lines == null) return;
                Dispatch(() => { foreach (var line in lines) PostRaw2(line); });
            });
        }

        /// <summary>도구 &gt; 옵션 화면을 열어 달라는 요청. 패키지가 꽂아 준다.</summary>
        public event Action OpenOptionsRequested;

        /// <summary>
        /// 헤더에서 고른 값을 Options 에 적고 <b>상태를 되보낸다</b> — Plan 141 ②-D.
        ///
        /// 되보내는 것이 선택이 아니다. 웹뷰는 값을 바꾸는 순간 그 컨트롤을 잠그고 권위 있는
        /// 상태를 기다린다(Plan 130 의 "낙관적 잠금, 낙관적 값 아님"). 호스트가 침묵하면
        /// <b>그 컨트롤은 영원히 잠긴다</b> — 사용자에게는 한 번 건드리면 못 쓰게 되는 칸이다.
        ///
        /// 저장까지 하는 이유: 이 값들은 다음 실행의 인자가 되고, 다음 실행은 VS 를 다시 켠
        /// 뒤일 수 있다. 화면에만 두면 껐다 켰을 때 조용히 되돌아간다.
        /// </summary>
        private void ApplySetting(Action<Options.ConnectCodeOptionsPage> apply, string changed = null)
        {
            var page = _optionsPageProvider != null ? _optionsPageProvider() : null;
            if (page != null)
            {
                try
                {
                    apply(page);
                    page.SaveSettingsToStorage();
                }
                catch (Exception ex)
                {
                    PostError("설정을 저장하지 못했습니다: " + ex.Message);
                }
            }
            // 저장에 실패해도 상태는 되보낸다 — 실패한 칸이 잠긴 채로 남는 것이 더 나쁘다.
            SendInitState();
            /*
             * 무엇이 언제부터 먹는지 한 줄로 알린다 — Plan 141 ②-D 후속.
             *
             * 이 값들은 **다음 실행부터** 적용된다. 도는 중에 모드를 바꾼 사용자는 그것이
             * 지금 실행에 반영됐다고 읽기 쉽고, 그러면 결과를 잘못 해석한다.
             */
            if (changed != null) PostRaw2(JsonConvert.SerializeObject(new { type = "configNotice", changes = new[] { changed } }));
        }

        /// <summary>
        /// 새 대화를 열거나 지난 대화를 연다 — Plan 141 ②-D.
        ///
        /// 실행 중에는 막는다. 세션 파일을 바꾸는 동안 실행이 그 파일에 쓰고 있으면 <b>둘 중
        /// 하나를 잃는다</b> — 그리고 어느 쪽을 잃었는지는 나중에야 드러난다.
        /// </summary>
        private void SwitchSession(string sessionId)
        {
            if (!_vsCodeWebview) return;
            _titleRefreshGen++; // 재검토 M-A: 늦은 머리글 갱신이 바뀐 대화를 옛 이름으로 덮지 않게
            _sessionSwitchGen++;
            if (_run != null && _run.IsRunning)
            {
                PostError("실행이 끝난 뒤에 다른 대화로 전환할 수 있습니다.");
                return;
            }
            var located = EngineLocator.LocateBundled();
            if (!located.Found) { PostError(EngineLocator.DescribeFailure(located)); return; }
            var lines = UiHtmlLoader.SwitchSession(
                located.CliPath,
                SessionPaths.SessionFile(SolutionDirectory),
                _configFileProvider != null ? _configFileProvider(SolutionDirectory) : null,
                sessionId,
                SolutionDirectory);
            if (lines == null) { PostError("대화를 전환하지 못했습니다."); return; }
            foreach (var line in lines) PostRaw2(line);
            // 전환 직후에는 바로 이어서 치는 것이 보통이다.
            FocusInput();
        }

        /// <summary>
        /// 저장된 대화를 화면에 **다시 그린다** — QA v47 BUG-004.
        ///
        /// VS 를 껐다 켜면 채팅 영역이 빈 환영 화면이었는데, 세션 파일에는 대화가 그대로
        /// 있었다. 그래서 이어서 물으면 <b>모델은 기억하는데 사용자만 못 보는</b> 상태가 됐다
        /// (실측 2/2: 재시작 뒤 "앞서 뭐라고 답하랬지?" 에 모델이 정확히 답했다).
        ///
        /// 화면이 비어 있으면 사용자는 (1) 대화를 잃었다고 오해하거나, (2) 새 대화인 줄 알고
        /// 민감한 내용을 넣거나, (3) 보이지 않는 맥락을 참조하는 답을 받고 혼란스러워한다.
        ///
        /// `SendInitState()` 는 헤더만 채운다 — 대화 내용은 `ui-session` 쪽에서 온다.
        /// 전환이 아니라 <b>복구</b>이므로 보관은 하지 않는다(그러면 창을 열 때마다 목록에
        /// 같은 대화가 쌓인다).
        ///
        /// 실패는 조용히 넘긴다. 복구하지 못한 화면은 지금까지의 동작(빈 화면)이고,
        /// 여기서 오류를 띄우면 첫 실행인 사용자에게 매번 경고가 뜬다.
        /// </summary>
        private void RestoreConversation()
        {
            if (!_vsCodeWebview) return;
            if (TryRestoreConversation()) return;

            /*
             * 아직 못 했으면 **작업공간이 잡힐 때까지 기다린다.**
             *
             * 웹뷰의 `ready` 는 창이 뜨자마자 온다. 그 시점에는 폴더/솔루션이 아직 로드
             * 중이라 `GetSolutionDirectory()` 가 빈 값을 줄 수 있고, 그러면 세션 경로가
             * 홈 아래 `vs2022/no-solution` 으로 잡힌다 — 거기에는 대화가 없으므로 CLI 가
             * 아무 줄도 내지 않고 복구는 조용히 실패한다(실측: 재시작 뒤 화면이 계속 비었다).
             *
             * 솔루션 이벤트를 구독하는 편이 정확하지만, 이 창이 필요한 것은 "작업공간 이름을
             * 알게 되는 순간" 하나뿐이라 그 배관을 들일 값이 없다. 대신 **횟수가 정해진**
             * 재시도를 둔다 — 폴더가 끝내 없으면(솔루션 없이 띄운 VS) 10초 뒤 조용히 멈춘다.
             */
            if (_restoreTimer != null) return;
            _restoreAttempts = 0; // 새 타이머는 0 에서 센다 — 지난 타이머가 남긴 횟수로 곧바로 "마지막 시도" 가 되지 않게 (독립 검토 M-2).
            _restoreTimer = new System.Windows.Threading.DispatcherTimer
            {
                Interval = TimeSpan.FromSeconds(1),
            };
            _restoreTimer.Tick += (sender, args) =>
            {
                // 그 사이 사용자가 대화를 시작했거나 엔진이 돌고 있으면 복원은 현재 대화를 지운다(`clearChat`) — 건너뛰고 멈춘다 (독립 검토 M-1).
                if (!SessionPaths.RestoreIsSafe(_run != null && _run.IsRunning, _conversationStarted)) { StopRestoreTimer(); return; }
                // 마지막 시도에서도 솔루션이 비어 있으면 솔루션 없는 창이다 — 그 창의 중앙 세션에서 다시 그린다 (4차 QA Q4-11).
                if (TryRestoreConversation(SessionPaths.IsLastRestoreAttempt(_restoreAttempts, RestoreMaxAttempts)) || ++_restoreAttempts >= RestoreMaxAttempts) StopRestoreTimer();
            };
            _restoreTimer.Start();
        }

        /*
         * 설정 JSON 저장/불러오기 — Plan 157 ②.
         *
         * 사용자 보고: "json 저장 로드기능도 안된다." 실제로 이 둘은 "아직 VS2022 에서
         * 지원하지 않습니다" 한 줄만 답하고 있었다 — 버튼은 있는데 하는 일이 없었다.
         *
         * ## 무엇을 저장하는가
         *
         * VS Code 는 자기 설정 저장소(`connectCode.*`)를 내보낸다. VS2022 의 설정은 다른
         * 모양이다 — 옵션 화면 둘과, 사용자가 지정한 설정 파일이다. 그 셋이 합쳐져 실행 때
         * `--config` 로 나가는 JSON 이 곧 **이 호스트의 설정**이고, 그것을 저장한다
         * (`ConfigFile.EffectiveJson`). 다른 것을 지어내면 "화면에서 본 값과 파일의 값이
         * 다르다" 가 된다.
         *
         * ## 불러오기는 값을 흩뿌리지 않는다
         *
         * 파일의 키들을 옵션 화면에 하나씩 되박지 않는다. 그 화면은 278키 중 25키만 들고
         * 있어서, 되박는 순간 나머지는 **조용히 버려진다.** 대신 그 파일을 설정 파일 경로로
         * 가리키게 한다 — 엔진이 그대로 읽으므로 한 키도 잃지 않는다.
         *
         * ## 대화상자
         *
         * `SaveFileDialog`/`OpenFileDialog` 는 UI 스레드에서만 연다. 이 핸들러는
         * `OnWebMessage` 에서 동기로 불리므로 이미 UI 스레드다(`ThrowIfNotOnUIThread` 로
         * 그 사실을 붙든다 — 나중에 누가 비동기로 만들면 그 자리에서 깨지게).
         */
        private void ExportSettings()
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            try
            {
                var page = _optionsPageProvider != null ? _optionsPageProvider() : null;
                var json = Options.ConfigFile.EffectiveJson(page == null ? null : page.ConfigFilePath, ToolSettingsOrNull());
                // WPF 컨트롤이므로 `Microsoft.Win32` 대화상자를 쓴다 — WinForms 는 이 프로젝트가
                // 참조하지 않는다(참조를 늘리는 것보다 이미 있는 것을 쓰는 편이 낫다).
                var dialog = new Microsoft.Win32.SaveFileDialog
                {
                    Title = "Connect Code 설정 내보내기",
                    Filter = "JSON 파일 (*.json)|*.json|모든 파일 (*.*)|*.*",
                    FileName = "connect-code-settings-" + DateTime.Now.ToString("yyyyMMdd-HHmmss") + ".json",
                };
                if (!string.IsNullOrWhiteSpace(SolutionDirectory)) dialog.InitialDirectory = SolutionDirectory;
                if (dialog.ShowDialog() != true) return;
                File.WriteAllText(dialog.FileName, json, new UTF8Encoding(false));
                PostNotice("설정을 저장했습니다: " + dialog.FileName);
            }
            catch (Exception ex)
            {
                PostError("설정을 저장하지 못했습니다: " + ex.Message);
            }
        }

        private void ImportSettings()
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            try
            {
                var dialog = new Microsoft.Win32.OpenFileDialog
                {
                    Title = "Connect Code 설정 불러오기",
                    Filter = "JSON 파일 (*.json)|*.json|모든 파일 (*.*)|*.*",
                    CheckFileExists = true,
                };
                if (!string.IsNullOrWhiteSpace(SolutionDirectory)) dialog.InitialDirectory = SolutionDirectory;
                if (dialog.ShowDialog() != true) return;
                var picked = dialog.FileName;
                // 읽히는 JSON 인지 **먼저** 본다. 깨진 파일을 가리키게 해 두면 다음 실행이
                // 엉뚱한 곳에서 실패하고, 사용자는 방금 한 일과 그 실패를 잇지 못한다.
                var text = File.ReadAllText(picked, Encoding.UTF8);
                try { Newtonsoft.Json.Linq.JObject.Parse(text); }
                catch (Exception parse)
                {
                    PostError("JSON 으로 읽을 수 없는 파일입니다: " + parse.Message);
                    return;
                }

                var page = _optionsPageProvider != null ? _optionsPageProvider() : null;
                if (page == null)
                {
                    PostError("설정 화면을 찾지 못해 적용하지 못했습니다. 도구 > 옵션 > Connect Code 에서 설정 파일 경로를 직접 지정해 주세요.");
                    return;
                }
                page.ConfigFilePath = picked;
                page.SaveSettingsToStorage();
                // 헤더가 새 값을 보여 주게 한다 — 옵션 화면에서 저장했을 때와 같은 길이다.
                Options.OptionsChanged.Raise();
                PostNotice("설정을 불러왔습니다: " + picked + " — 다음 실행부터 이 파일이 쓰입니다.");
            }
            catch (Exception ex)
            {
                PostError("설정을 불러오지 못했습니다: " + ex.Message);
            }
        }

        /// <summary>도구 화면의 값. 없으면 null — 그러면 내보내기는 설정 파일만 담는다.</summary>
        private Options.ToolSettings ToolSettingsOrNull()
        {
            try { return _toolSettingsProvider != null ? _toolSettingsProvider() : null; }
            catch (Exception) { return null; }
        }

        private Func<Options.ToolSettings> _toolSettingsProvider;

        /// <summary>도구 설정을 읽을 통로. 패키지가 꽂아 준다 — Plan 157 ②.</summary>
        public void SetToolSettingsProvider(Func<Options.ToolSettings> provider)
        {
            _toolSettingsProvider = provider;
        }

        /// <summary>
        /// 설정이 저장됐다 — 헤더를 다시 채운다 (Plan 157 ③).
        ///
        /// `SendInitState()` 하나면 충분하다. 그것이 `ui-init` 을 다시 돌리고, 그 명령은
        /// 이제 서버에 모델 목록까지 물어보므로(Plan 157 ①) 엔드포인트를 바꾼 경우에도
        /// 드롭다운이 새 서버의 모델로 갈린다.
        ///
        /// `Dispatch` 를 거치는 이유: `OnApply` 는 UI 스레드에서 오지만, 이 신호를 다른 곳에서
        /// 내게 되는 날 조용히 스레드가 틀리지 않게 한다.
        /// </summary>
        private void OnOptionsApplied()
        {
            if (_bridge != null) return; // 설정은 데스크톱 화면의 설정 창을 쓴다.
            Dispatch(() => { if (_vsCodeWebview) SendInitState(); });
        }

        private System.Windows.Threading.DispatcherTimer _restoreTimer;
        private int _restoreAttempts;
        private const int RestoreMaxAttempts = 10;
        /// <summary>이 창에서 사용자가 메시지를 보낸 적이 있는가. 있으면 지연 복원이 현재 대화를 지우지 않는다.</summary>
        private bool _conversationStarted;
        /// <summary>복원으로 화면에 그려 둔 세션 파일. 실행할 세션이 달라지면 알린다.</summary>
        private string _drawnSessionFile;
        /// <summary>휘발 물러남 경고를 이 창에서 이미 보였는가(창당 한 번).</summary>
        private bool _dataWarningShown;

        private void StopRestoreTimer()
        {
            if (_restoreTimer == null) return;
            _restoreTimer.Stop();
            _restoreTimer = null;
        }

        /// <summary>
        /// 한 번 시도한다. 작업공간을 아직 모르거나 엔진이 아무 줄도 내지 않으면 false.
        /// <paramref name="allowNoSolution"/> 은 마지막 시도다 — 그때도 솔루션이 비어 있으면 솔루션 없는 창의 세션을 다시 그린다 (4차 QA Q4-11, 규칙은 <see cref="SessionPaths.RestoreTargetFor"/>).
        /// </summary>
        private bool TryRestoreConversation(bool allowNoSolution = false)
        {
            var target = SessionPaths.RestoreTargetFor(SolutionDirectory, allowNoSolution);
            if (target == null) return false;
            // 솔루션 없는 창에 저장된 대화가 없으면 그릴 것도 엔진을 부를 이유도 없다.
            if (!target.HasSession) return true;
            var located = EngineLocator.LocateBundled();
            if (!located.Found) return false;
            var lines = UiHtmlLoader.SwitchSession(
                located.CliPath,
                target.SessionFile,
                _configFileProvider != null ? _configFileProvider(target.WorkingDirectory) : null,
                UiHtmlLoader.RestoreAction,
                target.WorkingDirectory);
            if (lines == null) return false;
            foreach (var line in lines) PostRaw2(line);
            _drawnSessionFile = target.SessionFile;
            return true;
        }

        /// <summary>
        /// 대화 이름 바꾸기 — 2026-11-18. 엔진(<c>ui-session rename</c>)이 이름표만 고치고 새 목록 · 지금 대화 이름을 낸다. 엔진이 아무 줄도
        /// 내지 못하면 목록을 다시 보내 이름 칸을 닫는다(선택기가 편집 중인 채 멈추지 않게).
        /// </summary>
        private void RenameSession(string sessionId, string title)
        {
            if (!_vsCodeWebview) return;
            // 이 요청 뒤에 늦게 끝나는 머리글 갱신(드라이브 끝)이 이 결과를 옛 이름으로 덮지 않게 세대를 올린다(재검토 M-A).
            _titleRefreshGen++;
            // 이 결과를 버릴지는 대화가 바뀌었는지로만 정한다 — 그 사이 새 실행이 시작된 것만으로 버리면 이름 칸이 편집 중인 채 멈춘다.
            // 대화가 바뀌는 길(전환 · 새 대화)은 웹뷰가 선택기를 닫으므로 버려도 멈출 칸이 없다.
            var switchGeneration = _sessionSwitchGen;
            /*
             * 어떤 경우에도 웹뷰에 답한다(검토 L-6) — 아무 줄도 보내지 않으면 선택기의 이름 칸이 편집 중인 채 멈춘다. 실패는 범용 `error` 가 아니라
             * `sessionRenameFailed` 로 — `error` 는 실행 중인 답을 끊고 대화에 오류 카드를 남긴다(재검토 M-B). 세션 id 는 엔진이 짓는 모양만(L-11).
             */
            if (!UiHtmlLoader.IsSessionId(sessionId))
            {
                PostRenameFailed("이름을 바꿀 대화를 알아보지 못했습니다. 목록을 다시 열어 시도하세요.");
                return;
            }
            var located = EngineLocator.LocateBundled();
            if (!located.Found)
            {
                PostRenameFailed(EngineLocator.DescribeFailure(located));
                return;
            }
            var solutionDirectory = SolutionDirectory;
            var sessionFile = SessionPaths.SessionFile(solutionDirectory);
            var configFile = _configFileProvider != null ? _configFileProvider(solutionDirectory) : null;
            // 엔진(node)을 UI 스레드에서 기다리지 않는다(재검토 L-j) — 결과만 UI 스레드에서 보낸다.
            System.Threading.Tasks.Task.Run(() =>
            {
                var lines = UiHtmlLoader.RenameSession(located.CliPath, sessionFile, configFile, sessionId, title, solutionDirectory);
                var list = lines == null ? UiHtmlLoader.LoadSessions(located.CliPath, sessionFile, configFile, solutionDirectory) : null;
                Dispatch(() =>
                {
                    // 그 사이 다른 대화로 바뀌었다(선택기는 이미 닫혔다) — 옛 결과로 머리글 · 목록을 덮지 않는다.
                    if (switchGeneration != _sessionSwitchGen) return;
                    if (lines == null)
                    {
                        PostRenameFailed("대화 이름을 바꾸지 못했습니다. 다시 시도하세요.");
                        if (list != null) PostRaw2(list);
                        return;
                    }
                    foreach (var line in lines) PostRaw2(line);
                });
            });
        }

        /// <summary>이름 바꾸기 실패 안내 — 선택기 안에서만 보인다(재검토 M-B).</summary>
        private void PostRenameFailed(string message)
        {
            PostRaw2(JsonConvert.SerializeObject(new { type = "sessionRenameFailed", message }));
        }

        /// <summary>
        /// 머리글 이름 갱신의 세대 — 대화 전환 · 새 대화 · 이름 바꾸기 · 새 실행마다 올린다. 늦게 끝난 <see cref="RefreshChatTitleAfterDrive"/> ·
        /// <see cref="RenameSession"/> 결과는 세대가 같을 때만 보낸다(재검토 M-A).
        /// </summary>
        private int _titleRefreshGen;

        /// <summary>대화 전환 · 새 대화의 세대 — <see cref="RenameSession"/> 결과는 이것이 같을 때만 보낸다.</summary>
        private int _sessionSwitchGen;

        /// <summary>세션 목록. 못 읽으면 빈 목록을 보낸다 — 선택기가 열린 채 비어 있는 편이 낫다.</summary>
        private void SendSessionList()
        {
            if (!_vsCodeWebview) return;
            var located = EngineLocator.LocateBundled();
            if (!located.Found) return;
            var line = UiHtmlLoader.LoadSessions(
                located.CliPath,
                SessionPaths.SessionFile(SolutionDirectory),
                _configFileProvider != null ? _configFileProvider(SolutionDirectory) : null,
                SolutionDirectory);
            PostRaw2(line ?? "{\"type\":\"sessionList\",\"sessions\":[]}");
        }

        /// <summary>
        /// 번역 번들을 엔진에서 받아 웹뷰에 전달한다 — Plan 141 ②-A.
        ///
        /// 문자열을 C# 이 갖지 않는다. 수백 개를 옮겨 적으면 사본이 되고, 새 문자열이 생길
        /// 때마다 네 번째 호스트만 조용히 낡는다 — 마크업을 엔진에서 받는 것과 같은 이유다.
        ///
        /// 실패하면 <b>조용히 넘어간다.</b> 번역이 없으면 영어 화면이 되는데, 그것은 화면이
        /// 안 뜨는 것보다 훨씬 가벼운 결과다. 여기서 오류 카드를 띄우면 쓸 수 있는 화면 위에
        /// 지울 수 없는 경고가 남는다.
        /// </summary>
        private void SendI18n()
        {
            var located = EngineLocator.LocateBundled();
            if (!located.Found) return;
            // VS 의 표시 언어. 엔진은 이 값으로 `language: auto` 를 푼다 — VS Code 가
            // `vscode.env.language` 로 하는 일과 같은 자리다.
            var payload = UiHtmlLoader.LoadI18n(
                located.CliPath,
                System.Globalization.CultureInfo.CurrentUICulture.Name,
                _configFileProvider != null ? _configFileProvider(SolutionDirectory) : null,
                SolutionDirectory);
            if (payload == null) return;
            PostRaw2(payload);
        }

        /// <summary>
        /// 입력창에 커서를 준다 — Plan 141 ②-D 후속.
        ///
        /// 창을 연 직후와 대화를 바꾼 직후에 보낸다. 이것이 없으면 사용자가 창을 띄운 뒤
        /// <b>입력창을 한 번 더 눌러야</b> 타이핑이 시작된다 — 작지만 매번 걸린다.
        /// </summary>
        private void FocusInput()
        {
            if (!_vsCodeWebview) return;
            PostRaw2("{\"type\":\"focusInput\"}");
        }

        /// <summary>이미 JSON 인 것을 그대로 웹뷰로. 다시 감싸면 웹뷰가 두 겹을 벗겨야 한다.</summary>
        private void PostRaw2(string json)
        {
            try { _web.CoreWebView2.PostWebMessageAsString(json); }
            catch (Exception) { /* 창이 닫히는 중일 수 있다 */ }
        }

        private string ControlPath() { return SessionPaths.ControlFile(SolutionDirectory); }

        private void WriteResponse(Action write)
        {
            try { write(); }
            catch (Exception ex) { PostError("응답을 보내지 못했습니다: " + ex.Message); }
        }

        // ------------------------------------------------------------ 실행

        /// <summary>
        /// 첨부가 딸린 전송 — Plan 163 (QA v50 BUG-021).
        ///
        /// 조립은 엔진(`ui-attach`)이 한다. 규칙을 C# 으로 옮겨 적으면 두 벌이 되고, 두 벌은
        /// 조용히 갈라진다 — 이 저장소가 반복해서 치른 대가다.
        ///
        /// <b>UI 스레드에서 자식 프로세스를 기다리지 않는다.</b> 첨부가 크면 그만큼 VS 가
        /// 통째로 멈춘다. 백그라운드에서 조립하고 결과만 UI 스레드로 돌려보낸다.
        ///
        /// 실패해도 <b>조용히 넘어가지 않는다.</b> 첨부 없이 실행하더라도 그 사실을 화면이
        /// 말해야 한다 — 말하지 않으면 고치려던 결함과 똑같은 상태가 된다.
        /// </summary>
        private void StartRunWithAttachments(string prompt, Newtonsoft.Json.Linq.JToken files, string mode = "queue", string promptId = null)
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            if (files == null || files.Type != Newtonsoft.Json.Linq.JTokenType.Array || !files.HasValues)
            {
                DeliverPrompt(prompt, mode, null, promptId);
                return;
            }

            // UI 스레드에서만 읽을 수 있는 것들을 **먼저** 집는다.
            var solutionDirectory = SolutionDirectory;
            var configFile = _configFileProvider != null ? _configFileProvider(solutionDirectory) : null;
            var apiKey = Options.CredentialStore.Load();
            var located = EngineLocator.LocateBundled();
            if (!located.Found)
            {
                PostError(EngineLocator.DescribeFailure(located));
                return;
            }
            var filesJson = files.ToString(Newtonsoft.Json.Formatting.None);

            PostNotice("첨부를 준비하는 중입니다…");
            System.Threading.Tasks.Task.Run(() =>
            {
                var built = Engine.AttachmentBuilder.Build(located.CliPath, solutionDirectory, prompt, filesJson, apiKey, configFile);
                Dispatch(() =>
                {
                    if (!built.Ok && !string.IsNullOrWhiteSpace(built.Problem))
                    {
                        PostError(built.Problem + " 첨부 없이 보냅니다.");
                    }
                    DeliverPrompt(built.Prompt, mode, prompt, promptId);
                });
            });
        }

        /// <summary>엔진이 돌면 그 실행으로, 아니면 새 실행으로. 첨부를 조립하는 사이에 실행이 끝났을 수도 있어 시점마다 다시 본다.</summary>
        /// <param name="typedText">첨부를 조립하기 전에 사용자가 친 글. 되돌릴 때 쓴다 (독립 검토 C M4).</param>
        private void DeliverPrompt(string prompt, string mode, string typedText = null, string promptId = null)
        {
            if (_run != null && _run.IsRunning) SendToRunningEngine(prompt, mode, typedText, promptId);
            else StartRun(prompt, typedText, promptId);
        }

        /// <summary>
        /// 도는 엔진에 지시를 전한다 — 조종 파일 하나로 (2026-11-04 QA BUG-009). 엔진이 그 사이 끝나 못 읽으면 <see cref="OnEngineExited"/> 가 건진다.
        /// `/cancel` 은 일감이 아니라 중지다(VS Code 와 같다).
        /// </summary>
        private void SendToRunningEngine(string text, string mode, string typedText = null, string promptId = null)
        {
            if (string.IsNullOrWhiteSpace(text)) return;
            if (ControlFile.IsStopCommand(text)) { Stop(); return; }
            _conversationStarted = true;
            try
            {
                ControlFile.WritePrompt(ControlPath(), text, ControlFile.NormalizePromptMode(mode), promptId);
                // 멈춘 실행이 이 지시로 새 턴을 돌면 그 턴은 멈춘 실행이 아니다(아래 `streamStart`, 독립 검토 C L6).
                if (_stopRequested) _promptSentAfterStop = true;
            }
            catch (Exception ex)
            {
                PostError("지시를 전달하지 못했습니다: " + ex.Message);
                RestoreToInput(text, typedText, promptId);
            }
        }

        /// <summary>
        /// 보내지 못한 글을 입력칸으로 되돌린다 — 다시 치지 않게. 웹뷰가 이미 지웠다.
        /// <paramref name="promptIds"/>: 그 지시들의 id(쉼표로 여럿) — 웹뷰가 글자가 아니라 id 로 그 말풍선만 거둔다(R183-07 2차 검토 N2).
        /// </summary>
        private void RestoreToInput(string text, string typedText = null, string promptIds = null)
        {
            if (!_vsCodeWebview || string.IsNullOrEmpty(text)) return;
            PostRaw2(ControlFile.RestoreInputMessage(text, typedText, promptIds));
        }

        private void StartRun(string prompt, string typedText = null, string promptId = null)
        {
            if (string.IsNullOrWhiteSpace(prompt)) return;
            _titleRefreshGen++; // 재검토 M-A: 앞 드라이브의 늦은 머리글 갱신을 버린다(이 실행이 끝나면 다시 맞춘다)
            // 대화가 시작됐다 — 아직 도는 지연 복원이 이 화면을 지우지 않게 멈추고 기록한다 (독립 검토 M-1).
            _conversationStarted = true;
            StopRestoreTimer();
            // 전송 · 이어서 하기 · 내보내기가 실행 끝과 겹쳐도 버리지 않는다. 다음 차례로 간다.
            if (_run != null && _run.IsRunning) { SendToRunningEngine(prompt, "queue", typedText, promptId); return; }

            // 번들만 본다 — 솔루션의 `out/cli.js` 는 실행하지 않는다 (2026-11-04 QA BUG-011).
            var located = EngineLocator.LocateBundled();
            if (!located.Found)
            {
                PostError(EngineLocator.DescribeFailure(located));
                RestoreToInput(prompt, typedText, promptId);
                return;
            }

            /*
             * 중앙 데이터 폴더(1.8.0)를 먼저 준비한다 — 4차 QA Q4-13. 솔루션 폴더에는 만들지 않으므로 `.gitignore` 도 쓰지 않는다.
             *
             * 쓸 수 없는 데이터 루트(없는 드라이브 · 파일 아래 · 꺼진 공유)에서 종전에는 여기서 던져 "경로의 일부를 찾을 수 없습니다" 만 보였다.
             * 엔진은 같은 값에서 임시 폴더(휘발)로 물러나 일하므로 호스트도 같게 물러나고, 그 사실을 알린다. 응답 없는 공유에서 UI 스레드가
             * 21초 멈추던 것은 시간 제한(`SessionPaths.CentralDirectoryTimeoutMs`)으로 줄였다. 세션 · 조종 경로는 물러난 루트를 따라가도록 준비 뒤에 정한다.
             */
            string dataWarning;
            try { SessionPaths.PrepareCentralDirectory(SolutionDirectory, out dataWarning); }
            catch (Exception ex)
            {
                PostError("엔진을 실행하지 못했습니다: " + ex.Message);
                RestoreToInput(prompt, typedText, promptId);
                return;
            }
            // 휘발 물러남 경고는 창당 한 번 — 매 전송마다 같은 카드가 쌓이지 않게 한다. 물러남이 풀리면 다시 알릴 수 있다 (독립 검토 L-6).
            if (dataWarning != null && !_dataWarningShown) { PostNotice(dataWarning); _dataWarningShown = true; }
            else if (dataWarning == null) { _dataWarningShown = false; }
            var session = SessionPaths.SessionFile(SolutionDirectory);
            var control = ControlPath();
            // 화면에 그려 둔 대화(솔루션 없는 창)와 이번에 이어질 세션(솔루션이 열린 뒤)이 다르면 한 줄 알린다 — 화면과 모델이 다른 대화를 보는 상태를 숨기지 않는다 (독립 검토 L-4).
            if (SessionPaths.SessionChangedSinceDraw(_drawnSessionFile, session))
            {
                PostNotice("화면에 보이는 이전 대화는 솔루션이 열리기 전의 것입니다. 이번 대화는 이 솔루션의 세션에서 이어지며, 이전 대화는 세션 목록에서 열 수 있습니다.");
            }
            _drawnSessionFile = session;

            // 옛 화면만 이 둘을 알아듣는다. VS Code 웹뷰는 사용자 거품을 스스로 그리고
            // 시작·끝은 엔진의 streamStart/streamEnd 로 안다 — 여기서 보내면 버려진다.
            if (!_vsCodeWebview)
            {
                PostUser(prompt);
                PostRunning(true);
            }

            if (_run != null) _run.Dispose();
            var run = new CliProcess();
            _run = run;
            _lastPrompt = prompt;
            _lastTypedText = typedText;
            _lastPromptIds = promptId;
            _stopRequested = false;
            _promptSentAfterStop = false;
            /*
             * Plan 141 ②-B: 어느 화면이 떠 있느냐에 따라 **한쪽만** 구독한다.
             *
             * VS Code 웹뷰면 엔진이 이미 웹뷰 어휘로 내므로 줄을 그대로 넘긴다. 옛 화면이면
             * 예전처럼 이벤트를 뜯어 `host-*` 로 옮긴다. 둘 다 구독하면 같은 내용이 두 번 뜬다.
             */
            if (_vsCodeWebview)
            {
                run.WebMessageReceived += line => Dispatch(() =>
                {
                    if (_promptSentAfterStop && ReferenceEquals(run, _run) && line.StartsWith("{\"type\":\"streamStart\"", StringComparison.Ordinal))
                    {
                        _promptSentAfterStop = false;
                        _stopRequested = false;
                    }
                    PostRaw2(line);
                });
            }
            else
            {
                run.EventReceived += evt => Dispatch(() => PostEvent(evt));
                // 옛 화면만 줄을 받는다(`window.connectEvent`). VS Code 웹뷰에는 그 함수가 없다 — 이유는 종료 때 `error` 로 한 줄 보낸다 (2026-11-04 QA BUG-025).
                run.DiagnosticReceived += line => Dispatch(() => PostRaw(line));
            }
            run.Exited += code => Dispatch(() => OnEngineExited(run, code));
            try
            {
                // 지난 실행이 못 읽은 중지 · 응답이 이 실행을 끊지 않게 (2026-11-04 QA BUG-026). 아직 아무 엔진도 돌지 않는 시점이다.
                ControlFile.ClearStale(control);
                var settings = _settingsProvider != null ? _settingsProvider() : new Options.EngineSettings();
                // Plan 140: 화면의 도구 설정과 사용자의 설정 파일을 합쳐 경로 하나로 만든다.
                // 둘 다 비어 있으면 null 이고, 그러면 `--config` 자체가 붙지 않는다.
                var configFile = _configFileProvider != null ? _configFileProvider(SolutionDirectory) : null;
                // 키는 실행 직전에만 복호화하고 자식 프로세스 환경변수로만 간다 (Plan 136 D-2).
                // Plan 141 ②-B: VS Code 웹뷰가 떠 있으면 엔진이 웹뷰 어휘로 내고, 이 확장은
                // 줄을 그대로 넘긴다 — 번역이 C# 에 생기지 않는다.
                run.Start(located.CliPath, prompt, session, control, SolutionDirectory, settings, Options.CredentialStore.Load(), configFile,
                    _vsCodeWebview ? "webview" : "json",
                    System.Globalization.CultureInfo.CurrentUICulture.Name,
                    _vsCodeWebview ? promptId : null);
            }
            catch (Exception ex)
            {
                // 다음 전송 · 중지 · 세션 전환이 그대로 동작해야 한다 (2026-11-04 QA BUG-010). `error` 가 웹뷰의 실행 표시를 끈다.
                run.Dispose();
                _run = null;
                if (!_vsCodeWebview) PostRunning(false);
                PostError(ex is PromptTooLongException ? ex.Message : "엔진을 실행하지 못했습니다: " + ex.Message);
                RestoreToInput(prompt, typedText, promptId);
            }
        }

        /// <summary>
        /// 엔진이 끝났다 — 실패를 말하고, 끝나는 순간 도착해 못 읽은 지시를 건진다.
        ///
        /// 엔진이 0 이 아닌 코드로 끝났는데 화면이 그것을 모르면, 사용자는 **답이 오다 만 화면**을 보고 기다린다. VS Code 웹뷰에는 `streamEnd` 를 함께 보내 거품을 닫는다 — 정상 종료에서는
        /// 엔진이 이미 냈으므로 여기서는 실패일 때만 낸다. 이유는 stderr 의 마지막 의미 있는 줄이다(BUG-025). 사용자가 멈춘 실행은 실패가 아니므로 종료 코드 카드를 띄우지 않는다.
        /// </summary>
        private void OnEngineExited(CliProcess run, int code)
        {
            if (!ReferenceEquals(run, _run)) return;
            var stopped = _stopRequested;
            if (!_vsCodeWebview) PostRunning(false);
            if (code != 0)
            {
                if (!stopped)
                {
                    var why = run.LastDiagnostic;
                    PostError("엔진이 종료 코드 " + code + " 로 끝났습니다." + (why == null ? string.Empty : Environment.NewLine + why));
                    // 엔진이 아무 말도 꺼내지 못했다 = 이 글은 처리되지 않았다(예: 세션 lease). 다시 치지 않게 되돌린다.
                    if (!run.SawStdout) RestoreToInput(_lastPrompt, _lastTypedText, _lastPromptIds);
                }
                if (_vsCodeWebview) PostRaw2("{\"type\":\"streamEnd\"}");
            }
            // 언제나 끈다 — 엔진이 `queue` 사건 뒤 끝맺음 없이 죽으면(크래시 · Kill) 칩이 "실행 중" 으로 남는다. 다음 실행은 거두지 않는다 (독립 검토 C L4).
            _hostRelit = false;
            var unread = ControlFile.TakeUnreadPromptEntries(ControlPath());
            var restarting = unread.Count > 0 && !stopped;
            var text = string.Join("\n\n", unread.Select(entry => entry.Key));
            // 못 읽은 지시의 id 도 함께 (N3) — 다시 띄우는 실행이 그 말풍선들을 가리키고, 되돌릴 때는 id 로 거둔다(id 가 없던 지시의 글만 웹뷰가 글자로 고른다, 3차 검토 L1).
            var someIds = ControlFile.JoinPromptIds(unread.Select(entry => entry.Value));
            // 되돌림은 드라이브 끝 신호보다 **먼저** — 먼저 끝을 알리면 웹뷰가 그 말풍선을 "실행되지 않음" 으로 정리한 뒤에 되돌림이 온다(L1).
            if (unread.Count > 0 && stopped) RestoreToInput(text, null, someIds);
            // 다시 띄울 지시가 없으면 드라이브가 끝난 것이다 — `driveEnded` 로 웹뷰가 시작하지 못한 말풍선을 "실행되지 않음" 으로 정리한다(R183-07 2차 검토 N1).
            if (_vsCodeWebview) PostRaw2(restarting ? RunningOffMessage : DriveEndedMessage);
            if (restarting) StartRun(text, null, someIds);
            else RefreshChatTitleAfterDrive();
        }

        /// <summary>
        /// 드라이브가 끝나면 머리글의 대화 이름을 맞춘다 — 사용자 결정 L-5 (2026-11-18). 새 대화의 첫 질문이 자동 제목이 되고, `/rename` 이 이름을
        /// 바꿨을 수 있다. 새 엔진 명령 없이 기존 `ui-sessions` 를 다시 받는다 — 웹뷰가 목록의 지금 대화(`active`)로 머리글을 그린다(선택기가 닫혀 있으면
        /// 목록 자체는 그리지 않는다). 엔진 호출은 UI 스레드 밖에서(실행이 끝날 때마다 창이 멈추지 않게), 결과만 UI 스레드에서 보낸다. 실패는 조용히 넘어간다 — 표시뿐이다.
        /// </summary>
        private void RefreshChatTitleAfterDrive()
        {
            if (!_vsCodeWebview) return;
            var located = EngineLocator.LocateBundled();
            if (!located.Found) return;
            var solutionDirectory = SolutionDirectory;
            var sessionFile = SessionPaths.SessionFile(solutionDirectory);
            var configFile = _configFileProvider != null ? _configFileProvider(solutionDirectory) : null;
            var generation = _titleRefreshGen;
            System.Threading.Tasks.Task.Run(() =>
            {
                var line = UiHtmlLoader.LoadSessions(located.CliPath, sessionFile, configFile, solutionDirectory);
                if (line == null) return;
                Dispatch(() =>
                {
                    // 그 사이 대화 전환 · 새 대화 · 이름 바꾸기 · 새 실행이 있었다 — 옛 목록으로 머리글을 덮지 않는다(재검토 M-A).
                    if (generation != _titleRefreshGen || (_run != null && _run.IsRunning)) return;
                    PostRaw2(line);
                });
            });
        }

        /// <summary>마지막으로 보낸 지시의 id(쉼표로 여럿). 엔진이 받지 못하고 끝나 되돌릴 때 그 말풍선을 가리킨다.</summary>
        private string _lastPromptIds;

        /// <summary>마지막으로 보낸 글. 엔진이 받지 못하고 끝나면 입력칸으로 되돌린다.</summary>
        private string _lastPrompt;

        /// <summary>그 글을 조립하기 전에 사용자가 친 글. 첨부가 없었으면 null.</summary>
        private string _lastTypedText;

        /// <summary>멈춘 뒤에 새 지시를 보냈다 — 그 턴의 `streamStart` 에서 멈춤 표시를 내린다.</summary>
        private bool _promptSentAfterStop;

        /// <summary>사용자가 이 실행을 멈췄다. 종료 코드 카드를 띄우지 않고, 못 읽은 지시를 돌리지 않는다.</summary>
        private bool _stopRequested;

        /// <summary>호스트 `error` 뒤에 실행 중을 다시 켰다 — 끝에서 칩을 거둔다.</summary>
        private bool _hostRelit;

        private const string RunningOnMessage = "{\"type\":\"queue\",\"running\":true,\"queued\":0}";
        private const string RunningOffMessage = "{\"type\":\"queue\",\"running\":false,\"queued\":0}";
        private const string DriveEndedMessage = "{\"type\":\"queue\",\"running\":false,\"queued\":0,\"driveEnded\":true}";

        private void Stop()
        {
            if (_run == null || !_run.IsRunning) return;
            _stopRequested = true;
            var runSnapshot = _run;
            // 정상 경로는 조종 파일이다 — 엔진이 스스로 정리하고 세션을 남긴다.
            try
            {
                ControlFile.WriteAbort(ControlPath());
                // SH-06(코드감사 2026-12-01): 정상 종료 신호만 쓰고 끝내면, 엔진이
                // 무응답(행)일 때 VS 2022를 재시작할 때까지 멈췄다 — 유예 시간 뒤에도
                // 아직 돌고 있으면 강제 종료한다.
                System.Threading.Tasks.Task.Run(async () =>
                {
                    await System.Threading.Tasks.Task.Delay(2000).ConfigureAwait(false);
                    try
                    {
                        if (runSnapshot != null && runSnapshot.IsRunning) runSnapshot.Kill();
                    }
                    catch { /* 그 사이 스스로 끝났으면 무시 */ }
                });
            }
            catch (Exception ex) { PostError("멈춤 신호를 쓰지 못했습니다: " + ex.Message); _run.Kill(); }
        }

        // ------------------------------------------------------------ 호스트 → 웹뷰

        /// <summary>
        /// 엔진 이벤트는 프로세스의 읽기 스레드에서 온다. 화면을 만지려면 UI 스레드여야 하므로
        /// 옮긴다 — `Dispatcher.BeginInvoke` 대신 JoinableTaskFactory 를 쓰는 이유는
        /// VSTHRD001 이다. VS 안에서는 JTF 가 우선순위·교착을 함께 관리한다.
        /// </summary>
        private void Dispatch(Action action)
        {
            if (Dispatcher.CheckAccess()) { action(); return; }
            ThreadHelper.JoinableTaskFactory.RunAsync(async () =>
            {
                await ThreadHelper.JoinableTaskFactory.SwitchToMainThreadAsync();
                try { action(); }
                catch (Exception) { /* 창이 닫히는 중일 수 있다 */ }
            }).FileAndForget("connectcode/dispatch");
        }

        private void PostEvent(RuntimeEvent evt)
        {
            Send(JsonConvert.SerializeObject(new
            {
                type = evt.Type,
                text = evt.Text,
                toolName = evt.ToolName,
                message = evt.Message,
                stopReason = evt.StopReason,
                requestId = evt.RequestId,
                questionId = evt.QuestionId,
                critical = evt.Critical,
                raw = evt.Raw,
            }));
        }

        /*
         * 두 화면의 어휘가 다르다 — Plan 141 ②-B.
         *
         * 옛 `chat.html` 은 `host-notice`/`host-error` 를 알아듣고, VS Code 웹뷰는 그 둘을
         * 모른다. 어휘를 가리지 않고 보내면 **메시지가 조용히 버려진다** — 사용자에게는
         * "엔진을 못 찾았다" 같은 가장 중요한 문장이 통째로 사라지는 것으로 나타난다.
         *
         * VS Code 웹뷰에서 안내는 `focusInput.notice`, 문제는 `error` 다. 안내를 `error` 로 보내면 빨간 카드로 남는다("첨부를 준비하는 중입니다…", 7/7).
         */
        private void PostNotice(string message)
        {
            if (_vsCodeWebview) { PostRaw2(JsonConvert.SerializeObject(new { type = "focusInput", notice = message })); return; }
            Send(JsonConvert.SerializeObject(new { type = "host-notice", message }));
        }

        /// <summary>
        /// 웹뷰는 `error` 를 실행의 끝으로 읽어 중지 버튼을 끈다(`endStream`). 호스트의 문장은 엔진과 무관하므로, 엔진이 돌고 있으면 곧바로 다시 켠다 — 그러지 않으면 도는 실행을 멈출 수단이 사라진다
        /// (2026-11-04 QA BUG-009). 엔진 쪽 `error` 에 대한 `WebviewRenderer` 의 처방과 같은 메시지다. 끝에서 <see cref="OnEngineExited"/> 가 거둔다.
        /// </summary>
        private void PostError(string message)
        {
            if (_vsCodeWebview)
            {
                PostRaw2(JsonConvert.SerializeObject(new { type = "error", message }));
                if (_run != null && _run.IsRunning)
                {
                    _hostRelit = true;
                    PostRaw2(RunningOnMessage);
                }
                return;
            }
            Send(JsonConvert.SerializeObject(new { type = "host-error", message }));
        }
        private void PostUser(string message) { Send(JsonConvert.SerializeObject(new { type = "host-user", message })); }
        private void PostRunning(bool running) { Send(JsonConvert.SerializeObject(new { type = "host-running", running })); }
        private void PostRaw(string line) { Send(JsonConvert.SerializeObject(new { type = "raw-line", raw = line, message = line })); }

        /// <summary>웹뷰가 떠 있어 고른 글을 읽을 수 있는가 — 편집 › 복사 명령의 사용 가능 여부.</summary>
        public bool CanCopySelection { get { return _webReady && _web.CoreWebView2 != null; } }

        /// <summary>
        /// 편집 › 복사(Ctrl+C) — 웹뷰에서 고른 글을 클립보드에 넣는다(<see cref="WebviewSelection"/>). 고른 글이 없으면 클립보드를 건드리지 않는다.
        /// </summary>
        public void CopySelectionToClipboard()
        {
            if (!CanCopySelection) return;
            ThreadHelper.JoinableTaskFactory.RunAsync(async () =>
            {
                var raw = await _web.CoreWebView2.ExecuteScriptAsync(WebviewSelection.SelectedTextScript);
                var text = WebviewSelection.TextFromScriptResult(raw);
                if (string.IsNullOrEmpty(text)) return;
                await ThreadHelper.JoinableTaskFactory.SwitchToMainThreadAsync();
                Clipboard.SetText(text);
            }).FileAndForget("connectcode/copy-selection");
        }

        private void Send(string json)
        {
            if (!_webReady || _web.CoreWebView2 == null) return;
            // 문자열 리터럴로 넘기므로 JSON 을 한 번 더 감싼다.
            var script = "window.connectEvent(" + JsonConvert.SerializeObject(json) + ")";
            try
            {
                // 결과를 기다리지 않는 것은 의도다 — 웹뷰의 반환값에 쓸 일이 없고, 이벤트가
                // 초당 수십 개 올 수 있어 순서대로 기다리면 스트리밍이 끊긴다. 다만 버리지 않고
                // FileAndForget 으로 넘겨 예외가 조용히 사라지지 않게 한다(VSTHRD110).
                // `ExecuteScriptAsync` 는 Task<string> 이라 FileAndForget 이 직접 붙지 않으므로
                // JoinableTask 로 한 번 감싼다.
                ThreadHelper.JoinableTaskFactory
                    .RunAsync(async () => { await _web.CoreWebView2.ExecuteScriptAsync(script); })
                    .FileAndForget("connectcode/post-event");
            }
            catch (Exception) { /* 창이 닫히는 중일 수 있다 */ }
        }

        /// <summary>
        /// VS 의 현재 테마가 밝은가 — Plan 151.
        ///
        /// 도구 창 배경색의 **밝기**로 판정한다. VS 는 테마 이름을 묻는 안정적인 공개 API 를
        /// 주지 않고(사용자가 만든 테마도 있다), 우리가 알아야 하는 것은 이름이 아니라
        /// "이 배경 위에서 어두운 글씨가 보이는가" 이므로 밝기가 곧 답이다.
        ///
        /// 실패하면 <b>어둡다고 본다</b>. 이 웹뷰의 기본 팔레트가 어두운 쪽이라, 판정이
        /// 틀렸을 때 예전과 같은 화면이 되고 새로 깨지는 것이 없다.
        /// </summary>
        private static bool IsLightTheme()
        {
            try
            {
                var background = VSColorTheme.GetThemedColor(EnvironmentColors.ToolWindowBackgroundColorKey);
                // ITU-R BT.601 luma. 흰 글씨/검은 글씨를 가르는 통상적인 기준점이 128 이다.
                var luma = (background.R * 299 + background.G * 587 + background.B * 114) / 1000.0;
                return luma >= 128;
            }
            catch (Exception)
            {
                return false;
            }
        }

        /// <summary>
        /// 실행 중에 테마가 바뀌면 화면도 따라간다 — Plan 151.
        ///
        /// 다시 navigate 하지 <b>않는다</b>. 그러면 대화 내용이 통째로 사라진다 — 테마를 바꿨을
        /// 뿐인데 하던 작업을 잃는 것은 고치려던 것보다 나쁜 결과다. 클래스만 바꿔 끼운다.
        /// </summary>
        private void OnThemeChanged(ThemeChangedEventArgs e)
        {
            if (!_vsCodeWebview || !_webReady || _web.CoreWebView2 == null) return;
            var script = "(function(){var b=document.body;if(!b)return;b.classList.remove('"
                + WebviewAssets.ThemeClass(true) + "','" + WebviewAssets.ThemeClass(false)
                + "');b.classList.add('" + WebviewAssets.ThemeClass(IsLightTheme()) + "');})();";
            // `Send` 는 웹뷰의 이벤트 통로(`window.connectEvent`)라 여기 맞지 않는다 — 이것은
            // 프로토콜 메시지가 아니라 화면 표시다. UI 스레드는 `Dispatch` 로 맞춘다.
            Dispatch(() =>
            {
                try
                {
                    ThreadHelper.JoinableTaskFactory
                        .RunAsync(async () => { await _web.CoreWebView2.ExecuteScriptAsync(script); })
                        .FileAndForget("connectcode/theme-changed");
                }
                catch (Exception) { /* 창이 닫히는 중일 수 있다 */ }
            });
        }

        public void Dispose()
        {
            VSColorTheme.ThemeChanged -= OnThemeChanged;
            // 정적 이벤트라 떼지 않으면 닫힌 창이 살아남는다 — 테마와 같은 이유 (Plan 157 ③).
            Options.OptionsChanged.Applied -= OnOptionsApplied;
            // 창이 닫혀도 디스패처 타이머는 스스로 멈추지 않는다 — 닫힌 창의 웹뷰에 계속
            // 말을 걸게 된다(QA v47 BUG-004 의 재시도).
            StopRestoreTimer();
            if (_run != null) { _run.Dispose(); _run = null; }
            if (_solutionWatch != null) { _solutionWatch.Stop(); _solutionWatch = null; }
            if (_bridge != null) { _bridge.Dispose(); _bridge = null; }
            _web.Dispose();
        }
    }
}
