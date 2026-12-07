using System;
using System.Drawing;
using System.IO;
using System.Threading.Tasks;
using System.Windows.Forms;
using ConnectCode.Vs2022.Engine;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

namespace ConnectCode.Vs2022.Harness
{
    /// <summary>
    /// `--bridge &lt;번들 폴더&gt; &lt;작업 폴더&gt;` — 도구 창이 쓰는 <see cref="DesktopBridge"/> 로 데스크톱 화면을 띄우고
    /// 실제 클릭으로 확인한다. 모델 서버 주소는 환경변수(`CONNECT_CODE_BASE_URL`)로 호스트에 전달된다.
    /// </summary>
    internal static class BridgeScenario
    {
        private static int _failures;

        public static int Run(string bundle, string workspace)
        {
            var executable = DesktopBridge.ExecutableFor(bundle);
            Check("bundle has the desktop host", executable != null, bundle);
            if (executable == null) return 1;
            var form = new Form { StartPosition = FormStartPosition.Manual, Location = new Point(-32000, -32000), Size = new Size(1100, 820), ShowInTaskbar = false };
            var web = new WebView2 { Dock = DockStyle.Fill };
            form.Controls.Add(web);
            form.Shown += async (s, e) =>
            {
                DesktopBridge bridge = null;
                try
                {
                    var userData = Path.Combine(Path.GetTempPath(), "cc-bridge-webview-" + Guid.NewGuid().ToString("N"));
                    var environment = await CoreWebView2Environment.CreateAsync(null, userData, null);
                    await web.EnsureCoreWebView2Async(environment);
                    bridge = new DesktopBridge(executable, web.CoreWebView2, a => form.BeginInvoke(a), url => { });
                    var current = bridge;
                    web.CoreWebView2.WebMessageReceived += (w, m) => current.HandlePageMessage(m.TryGetWebMessageAsString());
                    bridge.Start(workspace);
                    await Drive(web.CoreWebView2, bridge);
                }
                catch (Exception ex) { Check("bridge scenario threw", false, ex.ToString()); }
                finally
                {
                    if (bridge != null) bridge.Dispose();
                    form.Close();
                }
            };
            Application.Run(form);
            Console.WriteLine(_failures == 0 ? "BRIDGE ALL PASS" : "BRIDGE FAILURES " + _failures);
            return _failures == 0 ? 0 : 1;
        }

        private static async Task Drive(CoreWebView2 web, DesktopBridge bridge)
        {
            Check("page sends ready", await Until(() => Task.FromResult(bridge.PageReady)), "");
            Check("explorer lists the workspace folder", await Js(web, "!!document.querySelector('#connectDesktopFileTree') && document.querySelector('#connectDesktopFileTree').textContent.indexOf('readme.txt') >= 0"), "");
            await web.ExecuteScriptAsync("[].find.call(document.querySelectorAll('#connectDesktopFileTree summary'), function(s){return s.title==='src'}).click()");
            Check("folder opens through the host", await Js(web, "document.querySelector('#connectDesktopFileTree').textContent.indexOf('main.rs') >= 0"), "");
            bridge.InjectPrompt("선택한 코드를 설명해 줘 BRIDGE-INJECT");
            Check("selection is injected and answered", await Js(web, "document.querySelector('#chat').textContent.indexOf('MOCK-ANSWER 한글') >= 0"), "");
            await web.ExecuteScriptAsync("(document.getElementById('connectEnhAgentsBtn') || document.getElementById('agentManagerButton')).click()");
            Check("agent window with run panel opens", await Js(web, "!!document.querySelector('#connectAgentManagerModal.is-open #ccAmRuns')"), "");
            await web.ExecuteScriptAsync("document.querySelector('#ccAmCloseBtn').click(); document.getElementById('settingsButton').click()");
            await Until(async () => await web.ExecuteScriptAsync(@"!![].find.call(document.querySelectorAll('.session-modal button'),function(b){return b.textContent.indexOf('설정 편집')>=0||b.textContent.indexOf('Edit')>=0})") == "true");
            await web.ExecuteScriptAsync(@"[].find.call(document.querySelectorAll('.session-modal button'),function(b){return b.textContent.indexOf('설정 편집')>=0||b.textContent.indexOf('Edit')>=0}).click()");
            Check("desktop settings window opens", await Js(web, "document.body.textContent.indexOf('전체 설정 저장') >= 0 || document.body.textContent.indexOf('Save All Settings') >= 0"), "");
            Check("localStorage works on the virtual host", await Js(web, "(function(){try{localStorage.setItem('a','1');return localStorage.getItem('a')==='1'}catch(e){return false}})()"), "");
        }

        private static async Task<bool> Js(CoreWebView2 web, string expression)
        {
            return await Until(async () => await web.ExecuteScriptAsync(expression) == "true");
        }

        private static async Task<bool> Until(Func<Task<bool>> condition)
        {
            for (var i = 0; i < 150; i++)
            {
                if (await condition()) return true;
                await Task.Delay(100);
            }
            return false;
        }

        private static void Check(string name, bool ok, string detail)
        {
            Console.WriteLine((ok ? "  ok   " : "  FAIL ") + name + (ok || detail.Length == 0 ? "" : " — " + detail));
            if (!ok) _failures++;
        }
    }
}
