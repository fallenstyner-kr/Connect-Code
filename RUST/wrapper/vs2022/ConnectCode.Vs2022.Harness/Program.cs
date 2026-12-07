using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;
using Newtonsoft.Json.Linq;
using ConnectCode.Vs2022.Engine;

namespace ConnectCode.Vs2022.Harness
{
    /// <summary>
    /// 웹뷰 버튼을 실제로 눌러 보는 검증 호스트 — Plan 141 ②-E.
    ///
    /// 회차마다 "보내기·승인 <b>버튼 클릭</b>은 재지 못했다" 를 적어 왔다. VS 안의 WebView2 를
    /// 밖에서 건드릴 수 없기 때문이다. 그래서 같은 페이지·같은 shim·같은 엔진 글루를 쓰는
    /// 호스트를 세우고 <see cref="CoreWebView2.ExecuteScriptAsync"/> 로 클릭을 몬다.
    ///
    /// <b>키보드·마우스를 쓰지 않는다.</b> 스크립트는 이 웹뷰 안에서만 도므로 사용자의 다른
    /// 창에 닿을 길이 없다 — 앞선 회차에 SendKeys 가 사용자 창에 글자를 흘린 일이 이 설계를
    /// 만들었다.
    ///
    /// 사용법: `ConnectCode.Vs2022.Harness.exe &lt;작업폴더&gt; &lt;설정파일&gt;`
    /// 종료 코드 0 = 전부 통과.
    /// </summary>
    internal static class Program
    {
        [DllImport("kernel32.dll")] private static extern bool AttachConsole(int pid);

        private static int _failed;
        private static readonly List<JObject> Received = new List<JObject>();
        private static WebView2 _web;
        private static CliProcess _run;
        private static string _workspace;
        private static string _configFile;
        private static string _questionConfigFile;
        private static TaskCompletionSource<bool> _runExited;

        [STAThread]
        private static int Main(string[] argv)
        {
            AttachConsole(-1);   // 부모 콘솔에 붙어 출력이 보이게
            if (argv.Length == 3 && argv[0] == "--bridge") return BridgeScenario.Run(argv[1], argv[2]);
            if (argv.Length < 2)
            {
                Console.Error.WriteLine("usage: harness <workspace> <config.json> [question-config.json]");
                return 2;
            }
            _workspace = argv[0];
            _configFile = argv[1];
            // 질문 카드는 다른 스텁이 띄운다 — 주지 않으면 그 시나리오만 건너뛴다.
            _questionConfigFile = argv.Length > 2 ? argv[2] : null;
            Directory.CreateDirectory(_workspace);

            /*
             * 창을 **화면 밖에** 만들고 띄우지 않는다. WebView2 는 HWND 를 요구하지만 보일
             * 필요는 없다 — 사용자 화면에 창이 튀어나오면 그것 자체가 방해다.
             */
            var form = new Form
            {
                StartPosition = FormStartPosition.Manual,
                Location = new Point(-32000, -32000),
                Size = new Size(900, 900),
                ShowInTaskbar = false,
            };
            _web = new WebView2 { Dock = DockStyle.Fill };
            form.Controls.Add(_web);

            var exit = 1;
            form.Shown += async (s, e) =>
            {
                try { exit = await RunAllAsync(); }
                catch (Exception ex) { Console.WriteLine("FAIL harness threw: " + ex); exit = 1; }
                finally { form.Close(); }
            };
            Application.Run(form);
            return exit;
        }

        /// <summary>
        /// 자산 폴더를 엔진 위치의 세 모양에서 모두 찾는가 — 35차 QA BUG-006. 설치본(`bin\` 의 Rust 래퍼)만 틀려서 저장소 빌드로는 드러나지 않았다.
        /// </summary>
        private static void TestAssetLayouts()
        {
            var root = Path.Combine(Path.GetTempPath(), "cc-asset-layout-" + Guid.NewGuid().ToString("N"));
            var assets = Path.Combine(root, "out", "src", "ui", "webview");
            Directory.CreateDirectory(assets);
            try
            {
                foreach (var relative in new[] { @"bin\connect-rust-wrapper.exe", "connect-rust-wrapper.exe", @"out\cli.js" })
                {
                    var found = WebviewAssets.FolderFor(Path.Combine(root, relative));
                    Check("assets found for " + relative, found != null && string.Equals(Path.GetFullPath(found), Path.GetFullPath(assets), StringComparison.OrdinalIgnoreCase), found ?? "(null)");
                }
            }
            finally { Directory.Delete(root, true); }
        }

        /// <summary>대체 화면의 파서가 Rust 엔진의 줄을 읽는가 — 35차 QA BUG-006. 줄 모양은 엔진 `webview_protocol.rs` 의 것이다.</summary>
        private static void TestFallbackEvents()
        {
            var delta = RuntimeEvent.Parse("{\"type\":\"streamChunk\",\"value\":\"안녕\"}");
            Check("fallback reads answer text", delta.Type == "text-delta" && delta.Text == "안녕", delta.Type);
            var ask = RuntimeEvent.Parse("{\"type\":\"permissionRequest\",\"request\":{\"requestId\":\"r1\",\"reason\":\"why\",\"critical\":true,\"toolUse\":{\"name\":\"bash\"}}}");
            Check("fallback reads approval request", ask.Type == "permission-request" && ask.RequestId == "r1" && ask.ToolName == "bash" && ask.Critical, ask.Type);
            var question = RuntimeEvent.Parse("{\"type\":\"userQuestion\",\"event\":{\"requestId\":\"q1\",\"question\":\"which\",\"options\":[\"a\",\"b\"]}}");
            Check("fallback reads question", question.Type == "user-question" && question.QuestionId == "q1" && question.Message == "which (a / b)", question.Message);
            Check("fallback hides state signals", RuntimeEvent.Parse("{\"type\":\"contextWindow\",\"event\":{}}").Type == "ignored");
        }

        private static async Task<int> RunAllAsync()
        {
            TestAssetLayouts();
            TestFallbackEvents();
            var located = EngineLocator.Locate(Directory.GetCurrentDirectory()); // 저장소 루트에서 돌리거나 환경변수로 지정한다 (BUG-011)
            if (!located.Found) { Console.WriteLine("FAIL " + EngineLocator.DescribeFailure(located)); return 1; }
            var assets = WebviewAssets.FolderFor(located.CliPath);
            var missing = WebviewAssets.DescribeMissing(assets);
            if (missing != null) { Console.WriteLine("FAIL " + missing); return 1; }

            var userData = Path.Combine(Path.GetTempPath(), "ConnectCodeHarnessWebView2");
            Directory.CreateDirectory(userData);
            var env = await CoreWebView2Environment.CreateAsync(null, userData, null);
            await _web.EnsureCoreWebView2Async(env);
            _web.CoreWebView2.WebMessageReceived += OnWebMessage;
            _web.CoreWebView2.SetVirtualHostNameToFolderMapping(
                WebviewAssets.VirtualHost, assets, CoreWebView2HostResourceAccessKind.DenyCors);
            await _web.CoreWebView2.AddScriptToExecuteOnDocumentCreatedAsync(WebviewAssets.HostApiShim);

            var page = UiHtmlLoader.Load(located.CliPath, WebviewAssets.AssetBase, _workspace);
            if (!page.Ok) { Console.WriteLine("FAIL " + page.Problem); return 1; }
            _web.CoreWebView2.NavigateToString(page.Html);

            // 웹뷰가 뜨자마자 `ready` 를 보낸다. 그것이 오지 않으면 shim 이 깨진 것이다.
            if (!await WaitForMessage("ready", 20000)) { Check("webview says ready", false); return Done(); }
            Check("webview says ready", true);

            await TestSendButtonAsync(located.CliPath);
            await TestPermissionButtonAsync();
            await TestStopButtonAsync(located.CliPath);
            if (_questionConfigFile != null) await TestQuestionButtonAsync(located.CliPath);
            else Console.WriteLine("       (질문 시나리오 건너뜀 — question-config.json 을 주지 않았다)");
            await TestFallbackPageAsync(located.CliPath);

            return Done();
        }

        /// <summary>
        /// 대체 화면(`Assets\chat.html`)에서 승인 버튼을 눌러 실행이 끝까지 가는가 — 35차 QA BUG-006. 호스트와 같은 모양으로 이벤트를 넘긴다
        /// (`ChatToolWindowControl.PostEvent` → `window.connectEvent`).
        /// </summary>
        private static async Task TestFallbackPageAsync(string cliPath)
        {
            var html = Path.Combine(Directory.GetCurrentDirectory(), "Assets", "chat.html");
            if (!File.Exists(html)) { Console.WriteLine("       (대체 화면 시나리오 건너뜀 — Assets\\chat.html 이 없다)"); return; }
            Received.Clear();
            _web.CoreWebView2.NavigateToString(File.ReadAllText(html, Encoding.UTF8));
            Check("fallback page ready", await WaitForMessage("ready", 20000));

            _runExited = new TaskCompletionSource<bool>();
            _run = new CliProcess();
            _run.EventReceived += evt => ConnectEvent(JObject.FromObject(new
            {
                type = evt.Type, text = evt.Text, toolName = evt.ToolName, message = evt.Message,
                requestId = evt.RequestId, questionId = evt.QuestionId, critical = evt.Critical, raw = evt.Raw,
            }).ToString(Newtonsoft.Json.Formatting.None));
            _run.Exited += code => _runExited.TrySetResult(true);
            _run.Start(cliPath, "임시 폴더를 정리해 주세요", SessionPaths.SessionFile(_workspace), SessionPaths.ControlFile(_workspace),
                _workspace, new Options.EngineSettings(), null, _configFile, "json", "ko-KR");

            var asked = await WaitForDomAsync(
                "(function(){return document.getElementById('ask').classList.contains('show') ? document.getElementById('askText').textContent : '';})()", 40000);
            Check("fallback shows an approval prompt", asked.Contains("bash"), asked);
            await EvalAsync("(function(){var b=document.querySelector('#askButtons button'); if(b) b.click();})()");
            var decision = await WaitForObject("permission", 10000);
            Check("fallback button posts the decision", decision != null && (bool)decision["approved"], DescribeReceived());
            if (decision != null)
            {
                ControlFile.WritePermissionResponse(SessionPaths.ControlFile(_workspace), (string)decision["requestId"], true, "fallback");
            }
            var finished = await Task.WhenAny(_runExited.Task, Task.Delay(40000));
            Check("fallback run finished after approval", finished == _runExited.Task);
            var text = await WaitForDomAsync("(function(){var t=document.getElementById('log').textContent; return /정리를 마쳤습니다/.test(t) ? t : '';})()", 10000);
            Check("fallback shows the answer", text.Length > 0);
            Check("fallback shows no raw JSON", await EvalAsync("(function(){return String(document.querySelectorAll('.row.unknown').length);})()") == "0",
                await EvalAsync("(function(){var u=document.querySelector('.row.unknown'); return u ? u.textContent.slice(0,200) : '';})()"));
        }

        private static void ConnectEvent(string json)
        {
            var web = _web;
            if (web == null || web.IsDisposed) return;
            if (web.InvokeRequired)
            {
                try { web.BeginInvoke((Action)(() => ConnectEvent(json))); } catch (Exception) { }
                return;
            }
            var ignored = web.CoreWebView2.ExecuteScriptAsync("window.connectEvent && window.connectEvent(" + Newtonsoft.Json.JsonConvert.SerializeObject(json) + ")");
        }

        // ------------------------------------------------------------------ 보내기 버튼

        /// <summary>
        /// 입력창에 글자를 넣고 <b>보내기 버튼을 실제로 누른다.</b>
        ///
        /// 지금까지 이 경로는 "선택 영역 명령" 으로만 재 봤다. 그쪽은 호스트가 `injectPrompt`
        /// 로 시작하므로 <b>버튼 자체는 눌린 적이 없었다.</b>
        /// </summary>
        private static async Task TestSendButtonAsync(string cliPath)
        {
            Received.Clear();
            await _web.CoreWebView2.ExecuteScriptAsync(
                "(function(){var i=document.getElementById('input');"
                + "i.value='임시 폴더를 정리해 주세요';"
                + "i.dispatchEvent(new Event('input',{bubbles:true}));"
                + "document.getElementById('sendButton').click();})()");

            var prompt = await WaitForObject("prompt", 10000);
            Check("send button posts prompt", prompt != null);
            if (prompt == null) return;
            Check("prompt carries the typed text", (string)prompt["value"] == "임시 폴더를 정리해 주세요", (string)prompt["value"]);

            // 진짜 실행을 건다 — 확장이 하는 것과 같은 인자로.
            _runExited = new TaskCompletionSource<bool>();
            _run = new CliProcess();
            _run.WebMessageReceived += line => Post(line);
            // 엔진이 stderr 로 내는 진단. 실행이 조용히 실패했을 때 유일한 단서다.
            _run.DiagnosticReceived += line => Console.WriteLine("       engine: " + line);
            _run.Exited += code => { Console.WriteLine("       engine exited code=" + code); _runExited.TrySetResult(true); };
            _run.Start(cliPath, (string)prompt["value"],
                SessionPaths.SessionFile(_workspace), SessionPaths.ControlFile(_workspace),
                _workspace, new Options.EngineSettings(), null, _configFile, "webview", "ko-KR");
            Check("run started", _run.IsRunning);
        }

        // ------------------------------------------------------------------ 승인 버튼

        /// <summary>
        /// 승인 카드가 뜰 때까지 기다렸다가 <b>Allow Once 를 실제로 누른다.</b>
        ///
        /// 그리고 그 클릭이 실행을 이어 가게 하는지까지 본다 — 메시지가 맞는 모양으로 나가는
        /// 것과, 그것이 엔진에 닿아 도구가 풀리는 것은 다른 이야기다.
        /// </summary>
        private static async Task TestPermissionButtonAsync()
        {
            /*
             * **DOM 에서 기다린다.** `Received` 는 웹뷰가 호스트로 보낸 것만 담는데
             * `permissionRequest` 는 반대 방향이라 거기 나타날 리가 없다.
             *
             * 그리고 DOM 을 보는 편이 더 강한 증거이기도 하다 — 메시지가 도착한 것과
             * 카드가 실제로 그려진 것은 다른 이야기다.
             */
            var reason = await WaitForDomAsync(
                "(function(){var c=document.querySelector('.permission-output .permission-reason');"
                + "return c ? c.textContent : '';})()", 40000);
            Check("permission card rendered", !string.IsNullOrWhiteSpace(reason), reason);
            if (string.IsNullOrWhiteSpace(reason)) return;

            /*
             * critical 요청에는 "Allow Always" 가 없어야 한다 — 조종 파일 채널에 기억 개념이
             * 없으므로 그 버튼은 지킬 수 없는 약속이다(Plan 103 F-4). 실험 인스턴스 캡처로
             * 눈으로 본 것을 여기서 기계가 잰다.
             */
            var buttons = await EvalAsync(
                "(function(){return Array.prototype.map.call("
                + "document.querySelectorAll('.permission-output .permission-actions button'),"
                + "function(b){return b.className;}).join(',');})()");
            Check("allow-once present", buttons.Contains("allow-once"), buttons);
            Check("deny present", buttons.Contains("deny"), buttons);
            Check("allow-always hidden for critical", !buttons.Contains("allow-always"), buttons);

            Received.Clear();
            // 메모를 적고 **버튼을 실제로 누른다** — 그 값이 엔진까지 가는지가 ②-C 에서 고친 자리다.
            var clicked = await EvalAsync(
                "(function(){var t=document.querySelector('.permission-output .permission-note');"
                + "if(t){t.value='작업 폴더 안에서만';t.dispatchEvent(new Event('input',{bubbles:true}));}"
                + "var b=document.querySelector('.permission-output .permission-button.allow-once');"
                + "if(b){b.click();return 'clicked';} return 'not-found';})()");
            Check("allow-once clicked", clicked == "clicked", clicked);

            var decision = await WaitForObject("permissionDecision", 10000);
            Check("click posts permissionDecision", decision != null, DescribeReceived());
            if (decision == null) return;
            Check("decision is allowOnce", (string)decision["decision"] == "allowOnce", (string)decision["decision"]);
            Check("requestId is carried", !string.IsNullOrWhiteSpace((string)decision["requestId"]));
            var note = (string)decision["note"];
            Check("note travels with the click", note == "작업 폴더 안에서만", note ?? "(null)");

            // 확장이 하는 것과 같은 방식으로 답을 돌려보낸다.
            ControlFile.WritePermissionResponse(
                SessionPaths.ControlFile(_workspace), (string)decision["requestId"],
                true, PermissionReason.Describe((string)decision["decision"], note));

            /*
             * 클릭이 <b>실행을 이어 가게 했는가.</b> 승인이 닿지 않으면 도구는 타임아웃까지
             * 매달려 있고, 그때도 결국 `streamEnd` 는 오므로 시간으로 가른다.
             */
            var finished = await Task.WhenAny(_runExited.Task, Task.Delay(40000));
            Check("run finished after approval", finished == _runExited.Task);

            /*
             * 화면이 **실행 중 상태에서 빠져나왔는가.**
             *
             * `streamEnd` 는 호스트→웹뷰라 `Received` 에는 없다(여기서 한 번 그렇게 잘못
             * 쟀다). 그 메시지가 실제로 닿았는지는 DOM 이 말해 준다 — `steerSelect` 는
             * 실행 중에만 보이고, 끝나면 다시 숨는다.
             *
             * 이 검사가 있어야 "실행은 끝났는데 화면은 계속 도는 것처럼 보인다" 를 잡는다.
             */
            var idle = await WaitForDomAsync(
                "(function(){var s=document.getElementById('steerSelect');"
                + "return (s && s.hidden) ? 'idle' : '';})()", 10000);
            Check("webview left the running state", idle == "idle", idle);
        }

        // ------------------------------------------------------------------ 중지 버튼

        /// <summary>
        /// 승인 카드가 떠 있는 동안 <b>중지 버튼을 실제로 누른다.</b>
        ///
        /// 이것이 ②-C 가 고친 자리다. 고치기 전에는 두 군데서 막혀 있었다 — 공백 한 칸짜리
        /// 중단이 `normalizeControlPrompts` 의 trim 에서 버려졌고, 설령 닿아도
        /// `submit("abort-redirect")` 가 승인 대기를 풀지 않았다. 실측으로 21.4초(타임아웃)
        /// 였던 것이 0.6초가 됐다.
        ///
        /// 그 측정은 조종 파일을 직접 써서 했다. 여기서는 <b>사용자가 하는 그대로</b> —
        /// 화면의 중지 버튼을 눌러서 — 같은 결과가 나오는지 본다.
        /// </summary>
        private static async Task TestStopButtonAsync(string cliPath)
        {
            Received.Clear();
            await EvalAsync(
                "(function(){var i=document.getElementById('input');"
                + "i.value='임시 폴더를 정리해 주세요';"
                + "i.dispatchEvent(new Event('input',{bubbles:true}));"
                + "document.getElementById('sendButton').click();})()");
            var prompt = await WaitForObject("prompt", 10000);
            Check("second run requested", prompt != null);
            if (prompt == null) return;

            _runExited = new TaskCompletionSource<bool>();
            _run = new CliProcess();
            _run.WebMessageReceived += line => Post(line);
            _run.Exited += code => _runExited.TrySetResult(true);
            _run.Start(cliPath, (string)prompt["value"],
                SessionPaths.SessionFile(_workspace), SessionPaths.ControlFile(_workspace),
                _workspace, new Options.EngineSettings(), null, _configFile, "webview", "ko-KR");

            /*
             * **새 카드가 떴는지**를 본다 — 앞 시나리오의 카드가 화면에 남아 있으므로
             * "카드가 있다" 만 보면 그 낡은 것을 읽고 통과한다. 개수로 가른다.
             */
            var before = int.Parse(await EvalAsync(
                "(function(){return String(document.querySelectorAll('.permission-output').length);})()"));
            Console.WriteLine("       두 번째 실행 전 카드 수: " + before);
            var grew = await WaitForDomAsync(
                "(function(){return document.querySelectorAll('.permission-output').length > " + before
                + " ? 'new' : '';})()", 40000);
            Check("a NEW card appeared before stopping", grew == "new",
                "카드 수가 " + before + " 에서 늘지 않았다");
            if (grew != "new") return;

            Received.Clear();
            var clicked = await EvalAsync(
                "(function(){var b=document.getElementById('stopButton');"
                + "if(b){b.click();return 'clicked';} return 'not-found';})()");
            Check("stop button clicked", clicked == "clicked", clicked);

            var stopMessage = await WaitForObject("stopGeneration", 5000) ?? await WaitForObject("cancelRun", 1000);
            Check("stop posts a message", stopMessage != null, DescribeReceived());
            if (stopMessage == null) return;

            // 확장이 하는 것과 같다 — 조종 파일에 텍스트 없는 중단을 쓴다.
            var startedAt = DateTime.UtcNow;
            ControlFile.WriteAbort(SessionPaths.ControlFile(_workspace));

            /*
             * <b>시간으로 가른다.</b> 고치기 전에도 결국은 끝났다 — 타임아웃이 끝냈을 뿐이다.
             * "끝났는가" 가 아니라 "중지가 끝냈는가" 를 재려면 얼마나 빨리 끝났는지를 봐야 한다.
             */
            var finished = await Task.WhenAny(_runExited.Task, Task.Delay(30000));
            var elapsed = (int)(DateTime.UtcNow - startedAt).TotalMilliseconds;
            Check("stop ended the run", finished == _runExited.Task, elapsed + "ms");
            Check("stop was prompt, not a timeout", elapsed < 10000, elapsed + "ms");
            Console.WriteLine("       중지 후 종료까지: " + elapsed + "ms");

            /*
             * **중지된 실행의 승인 카드는 어떻게 되나.**
             *
             * ②-C 가 중지를 고치면서 "승인 카드가 떠 있는 채로 실행이 끝나는" 상황이 처음
             * 실제로 가능해졌다. 카드가 `paused` 인 채로 남으면 사용자는 죽은 실행에 대해
             * 살아 있는 버튼을 보게 된다 — 눌러도 아무 일이 없는 그 부류다.
             */
            await Task.Delay(1500);
            /*
             * **마지막 카드**를 본다. 화면은 누적되므로 `querySelector` 는 앞 시나리오에서
             * 이미 승인된 카드를 잡는다 — 실제로 한 번 그렇게 잘못 읽었고, 그때 값은
             * `completed` 여서 "중지 뒤에 승인됐다" 로 보였다.
             */
            var cardState = await EvalAsync(
                "(function(){var all=document.querySelectorAll('.permission-output');"
                + "return all.length ? all[all.length-1].className : '(카드 없음)';})()");
            Console.WriteLine("       화면의 승인 카드 수: " + await EvalAsync(
                "(function(){return String(document.querySelectorAll('.permission-output').length);})()"));
            Console.WriteLine("       중지 후 카드 상태: " + cardState);
            Check("stopped run leaves no live permission card", !cardState.Contains("paused"), cardState);
        }

        // ------------------------------------------------------------------ 질문 버튼

        /// <summary>
        /// 질문 카드의 <b>선택지 버튼을 실제로 누른다.</b>
        ///
        /// 승인 카드와 배관이 비슷하지만 <b>같다고 가정하지 않는다</b> — 다른 메시지
        /// (`userQuestionDecision`)와 다른 조종 파일 형식(`kind: "question"`)을 쓴다.
        ///
        /// 고른 값이 모델에게까지 닿는지도 본다. 스텁이 그 값을 되읊도록 만들어 두었으므로,
        /// 화면에 그 문장이 나타나면 <b>화면 → 엔진 → 모델</b> 경로 전체가 증명된다.
        /// </summary>
        private static async Task TestQuestionButtonAsync(string cliPath)
        {
            Received.Clear();
            await EvalAsync(
                "(function(){var i=document.getElementById('input');"
                + "i.value='폴더를 정리해 주세요';"
                + "i.dispatchEvent(new Event('input',{bubbles:true}));"
                + "document.getElementById('sendButton').click();})()");
            var prompt = await WaitForObject("prompt", 10000);
            Check("question run requested", prompt != null);
            if (prompt == null) return;

            _runExited = new TaskCompletionSource<bool>();
            _run = new CliProcess();
            _run.WebMessageReceived += line => Post(line);
            _run.Exited += code => _runExited.TrySetResult(true);
            _run.Start(cliPath, (string)prompt["value"],
                SessionPaths.SessionFile(_workspace), SessionPaths.ControlFile(_workspace),
                _workspace, new Options.EngineSettings(), null, _questionConfigFile, "webview", "ko-KR");

            var text = await WaitForDomAsync(
                "(function(){var c=document.querySelector('.question-output');"
                + "return c ? c.textContent : '';})()", 40000);
            Check("question card rendered", text.Contains("어느 폴더를 정리할까요"), text);
            if (!text.Contains("어느 폴더를 정리할까요")) return;

            // 선택지가 버튼으로 그려졌는지 — 자유 입력만 뜨면 고를 수가 없다.
            var labels = await EvalAsync(
                "(function(){return Array.prototype.map.call("
                + "document.querySelectorAll('.question-output .question-button'),"
                + "function(b){return b.textContent;}).join('|');})()");
            Check("choices rendered as buttons", labels.Contains("임시 폴더"), labels);

            Received.Clear();
            var clicked = await EvalAsync(
                "(function(){var all=Array.prototype.slice.call("
                + "document.querySelectorAll('.question-output .question-button'));"
                + "var b=all.filter(function(x){return x.textContent==='임시 폴더';})[0];"
                + "if(b){b.click();return 'clicked';} return 'not-found';})()");
            Check("choice clicked", clicked == "clicked", clicked);

            var decision = await WaitForObject("userQuestionDecision", 10000);
            Check("click posts userQuestionDecision", decision != null, DescribeReceived());
            if (decision == null) return;
            Check("answer is the chosen option", (string)decision["answer"] == "임시 폴더", (string)decision["answer"]);
            Check("requestId is carried", !string.IsNullOrWhiteSpace((string)decision["requestId"]));

            // 확장이 하는 것과 같다 — 조종 파일의 `question` 응답.
            ControlFile.WriteQuestionResponse(
                SessionPaths.ControlFile(_workspace), (string)decision["requestId"], (string)decision["answer"]);

            /*
             * 고른 값이 <b>모델에게까지 닿았는가.</b> 스텁이 그 값을 되읊으므로, 화면에 그
             * 문장이 나타나면 화면 → 엔진 → 모델 경로가 전부 산 것이다. 답이 닿지 않았다면
             * 스텁은 "(받지 못함)" 을 되읊는다.
             */
            /*
             * **모델의 답변만** 본다. 처음에는 `#chat` 전체를 봤는데, 그 안에는 질문 카드의
             * 선택지 버튼("임시 폴더")이 들어 있어서 **모델이 못 받았는데도 통과했다.**
             * 찾는 문자열이 화면의 다른 곳에도 있으면 그 검사는 아무것도 지키지 않는다.
             */
            var echoed = await WaitForDomAsync(
                "(function(){var m=document.querySelectorAll('#chat .assistant-inline-output');"
                + "for(var i=m.length-1;i>=0;i--){if(/고르신 것은/.test(m[i].textContent)) return m[i].textContent;}"
                + "return '';})()", 30000);
            Check("model answered", !string.IsNullOrWhiteSpace(echoed), Head(echoed));
            Check("model received the choice", echoed.Contains("임시 폴더"), Head(echoed));
            Check("answer was not lost", !echoed.Contains("받지 못함"), Head(echoed));

            var finished = await Task.WhenAny(_runExited.Task, Task.Delay(20000));
            Check("question run finished", finished == _runExited.Task);
        }

        private static string Head(string value)
        {
            if (string.IsNullOrEmpty(value)) return "(빈 화면)";
            var flat = value.Replace("\r", " ").Replace("\n", " ");
            return flat.Length <= 160 ? flat : flat.Substring(flat.Length - 160);
        }

        // ------------------------------------------------------------------ 배관

        private static void OnWebMessage(object sender, CoreWebView2WebMessageReceivedEventArgs e)
        {
            try { Received.Add(JObject.Parse(e.TryGetWebMessageAsString())); }
            catch (Exception) { /* JSON 이 아닌 것은 이 계약에 없다 */ }
        }

        /// <summary>
        /// 웹뷰로 보낸다 — <b>반드시 UI 스레드에서.</b>
        ///
        /// 엔진 출력은 `Process` 의 읽기 스레드에서 온다. 거기서 곧바로 `CoreWebView2` 를
        /// 건드리면 `E_NOINTERFACE` 로 죽는다 — 실제로 이 하니스가 그렇게 죽었고, 그것이
        /// 확장의 `ChatToolWindowControl.Dispatch(...)` 가 있는 이유를 그대로 보여 준다.
        /// </summary>
        private static void Post(string json)
        {
            var web = _web;
            if (web == null || web.IsDisposed) return;
            if (web.InvokeRequired)
            {
                try { web.BeginInvoke((Action)(() => Post(json))); } catch (Exception) { }
                return;
            }
            if (web.CoreWebView2 == null) return;
            try { web.CoreWebView2.PostWebMessageAsString(json); } catch (Exception) { }
        }

        private static async Task<string> EvalAsync(string script)
        {
            var raw = await _web.CoreWebView2.ExecuteScriptAsync(script);
            // ExecuteScriptAsync 는 JSON 으로 감싼 값을 준다.
            if (string.IsNullOrEmpty(raw) || raw == "null") return string.Empty;
            return raw.Trim('"').Replace("\\\"", "\"");
        }

        /// <summary>무엇이 왔는지 한 줄로. 못 기다린 이유를 추측하지 않기 위해서다.</summary>
        private static string DescribeReceived()
        {
            var counts = new Dictionary<string, int>();
            foreach (var item in Received)
            {
                var key = (string)item["type"] ?? "?";
                counts[key] = counts.ContainsKey(key) ? counts[key] + 1 : 1;
            }
            var sb = new StringBuilder("받은 것: ");
            if (counts.Count == 0) sb.Append("(없음)");
            foreach (var pair in counts) sb.Append(pair.Key).Append('×').Append(pair.Value).Append(' ');
            return sb.ToString();
        }

        private static JObject FindType(string type)
        {
            foreach (var item in Received) if ((string)item["type"] == type) return item;
            return null;
        }

        private static async Task<bool> WaitForMessage(string type, int timeoutMs)
        {
            return await WaitForObject(type, timeoutMs) != null;
        }

        /// <summary>DOM 이 비어 있지 않은 값을 줄 때까지 기다린다.</summary>
        private static async Task<string> WaitForDomAsync(string script, int timeoutMs)
        {
            var deadline = DateTime.UtcNow.AddMilliseconds(timeoutMs);
            while (DateTime.UtcNow < deadline)
            {
                var value = await EvalAsync(script);
                if (!string.IsNullOrWhiteSpace(value)) return value;
                await Task.Delay(100);
                Application.DoEvents();
            }
            return string.Empty;
        }

        private static async Task<JObject> WaitForObject(string type, int timeoutMs)
        {
            var deadline = DateTime.UtcNow.AddMilliseconds(timeoutMs);
            while (DateTime.UtcNow < deadline)
            {
                var found = FindType(type);
                if (found != null) return found;
                await Task.Delay(50);
                Application.DoEvents();
            }
            return null;
        }

        private static void Check(string name, bool ok, string detail = null)
        {
            if (ok) { Console.WriteLine("  ok   " + name); return; }
            _failed++;
            Console.WriteLine("  FAIL " + name + (detail != null ? "  [" + detail + "]" : string.Empty));
        }

        private static int Done()
        {
            try { _run?.Dispose(); } catch (Exception) { }
            Console.WriteLine();
            Console.WriteLine(_failed == 0 ? "ALL PASS" : _failed + " FAILED");
            return _failed == 0 ? 0 : 1;
        }
    }
}
