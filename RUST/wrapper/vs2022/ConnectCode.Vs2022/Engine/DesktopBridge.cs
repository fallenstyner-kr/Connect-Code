using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading;
using Microsoft.Web.WebView2.Core;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 데스크톱 앱과 <b>같은 호스트·같은 화면</b>을 WebView2 에 띄운다.
    ///
    /// `bin\connect-desktop.exe --bridge vs2022` 가 화면과 스크립트를 stdout 으로 주고, 화면이 보낸
    /// 메시지는 stdin 으로 간다. C# 은 옮기기만 한다 — 기능을 데스크톱에 넣으면 여기에도 나온다.
    /// VS API 를 쓰지 않아 검증 프로그램이 같은 클래스를 그대로 돌린다.
    /// </summary>
    public sealed class DesktopBridge : IDisposable
    {
        private const string VirtualHost = "connect-code.invalid";

        /// <summary>
        /// 호스트가 끝나면 화면에 남기는 안내. 그대로 두면 화면은 살아 있는 것처럼 보이고 입력은 조용히 버려진다.
        /// "다시 시작" 은 `bridge:restart` 를 보낸다 — 호스트가 아니라 이 클래스가 받는다 (VS Code 의 `hostStoppedScript` 와 같다).
        /// </summary>
        private const string HostStoppedScript = @"(function(){
if(document.getElementById('connectHostStopped'))return;
var ko=String(window.__connectLocale||navigator.language||'').toLowerCase().indexOf('ko')===0;
var bar=document.createElement('div');bar.id='connectHostStopped';bar.setAttribute('role','alert');
bar.style.cssText='position:fixed;left:0;right:0;top:0;z-index:2147483647;display:flex;gap:10px;align-items:center;justify-content:center;flex-wrap:wrap;padding:10px 14px;background:#3a2a0c;color:#ffd98a;border-bottom:1px solid #b7791f;font-size:12.5px';
var text=document.createElement('span');
text.textContent=ko?'Connect Code 호스트가 종료되었습니다. 지금 입력하는 것은 전달되지 않습니다.':'The Connect Code host has stopped. Anything you enter now is not delivered.';
var button=document.createElement('button');button.type='button';button.textContent=ko?'다시 시작':'Restart';
button.addEventListener('click',function(){window.chrome.webview.postMessage(JSON.stringify({type:'bridge:restart'}));});
bar.appendChild(text);bar.appendChild(button);(document.body||document.documentElement).appendChild(bar);
})()";

        private readonly string _executable;
        private readonly CoreWebView2 _web;
        private readonly Action<Action> _onUi;
        private readonly Action<string> _openLink;
        private readonly Func<string, string> _decoratePage;
        private readonly string _pageFolder;
        private readonly List<string> _waiting = new List<string>();
        private Process _host;
        private volatile bool _disposed;

        /// <summary>화면이 `ready` 를 보냈는가.</summary>
        public bool PageReady { get; private set; }

        /// <summary>지금 호스트가 일하는 폴더.</summary>
        public string Workspace { get; private set; }

        /// <summary>호스트가 스스로 끝났을 때.</summary>
        public event Action<string> Failed;

        /// <summary>번들에 호스트와 엔진이 모두 있으면 호스트 경로, 아니면 null.</summary>
        public static string ExecutableFor(string bundleDirectory)
        {
            if (string.IsNullOrEmpty(bundleDirectory)) return null;
            var bin = Path.Combine(bundleDirectory, "bin");
            var host = Path.Combine(bin, "connect-desktop.exe");
            return File.Exists(host) && File.Exists(Path.Combine(bin, "connect-engine.exe")) ? host : null;
        }

        /// <param name="onUi">WebView2 를 만지는 일을 UI 스레드에서 순서대로 실행한다.</param>
        /// <param name="openLink">화면에서 누른 외부 링크.</param>
        /// <param name="decoratePage">화면 문자열을 싣기 전에 손볼 것(테마).</param>
        public DesktopBridge(string executable, CoreWebView2 web, Action<Action> onUi, Action<string> openLink, Func<string, string> decoratePage = null)
        {
            _executable = executable;
            _web = web;
            _onUi = onUi;
            _openLink = openLink;
            _decoratePage = decoratePage;
            _pageFolder = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "ConnectCode", "Vs2022", "page-" + Process.GetCurrentProcess().Id + "-" + Guid.NewGuid().ToString("N").Substring(0, 8));
        }

        /// <summary>호스트를 (다시) 띄운다. UI 스레드에서 부른다.</summary>
        public void Start(string workspace)
        {
            StopHost();
            Workspace = workspace;
            PageReady = false;
            var args = "--bridge vs2022";
            if (!string.IsNullOrWhiteSpace(workspace) && Directory.Exists(workspace))
            {
                args += " --workspace \"" + workspace.TrimEnd('\\', '/') + "\"";
            }
            var start = new ProcessStartInfo(_executable, args)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardInput = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = Encoding.UTF8,
                StandardErrorEncoding = Encoding.UTF8,
            };
            Process host;
            try { host = Process.Start(start); }
            catch (Exception ex) when (ex is System.ComponentModel.Win32Exception || ex is InvalidOperationException || ex is IOException)
            {
                // V-03: 실행 파일이 없거나 잠겨 있으면 UI 스레드에서 예외가 터지지 않고 실패로 알린다.
                host = null;
            }
            if (host == null)
            {
                Execute(HostStoppedScript);
                var failed = Failed;
                if (failed != null) failed("Connect Code 호스트를 시작하지 못했습니다.");
                return;
            }
            _host = host;
            host.ErrorDataReceived += (s, e) => { if (e.Data != null) Debug.WriteLine("[connect-bridge] " + e.Data); };
            host.BeginErrorReadLine();
            new Thread(() => ReadHost(host)) { IsBackground = true, Name = "connect-bridge" }.Start();
        }

        private void ReadHost(Process host)
        {
            try
            {
                string line;
                while ((line = host.StandardOutput.ReadLine()) != null)
                {
                    if (_disposed || host != _host) return;
                    var captured = line;
                    _onUi(() => { if (!_disposed && host == _host) Receive(captured); });
                }
            }
            catch (IOException) { /* 호스트가 끝나는 중 */ }
            catch (ObjectDisposedException) { /* 창을 닫는 중 */ }
            if (!_disposed && host == _host)
            {
                _onUi(() =>
                {
                    if (_disposed || host != _host) return;
                    StopHost(); // 끝난 호스트를 정리한다 — `_host == null` 이 "멈춤" 이다.
                    Execute(HostStoppedScript);
                    var failed = Failed;
                    if (failed != null) failed("Connect Code 호스트가 종료되었습니다.");
                });
            }
        }

        private void Receive(string line)
        {
            JObject message;
            try { message = JObject.Parse(line); }
            catch (JsonReaderException) { return; }
            var kind = (string)message["bridge"];
            if (kind == "page")
            {
                var html = (string)message["html"];
                if (_decoratePage != null) html = _decoratePage(html);
                Directory.CreateDirectory(_pageFolder);
                File.WriteAllText(Path.Combine(_pageFolder, "index.html"), html, new UTF8Encoding(false));
                _web.SetVirtualHostNameToFolderMapping(VirtualHost, _pageFolder, CoreWebView2HostResourceAccessKind.DenyCors);
                _web.Navigate("https://" + VirtualHost + "/index.html?" + Guid.NewGuid().ToString("N"));
            }
            else if (kind == "eval")
            {
                Execute((string)message["js"]);
            }
            else if (kind == "openLink")
            {
                var url = (string)message["url"];
                if (url != null && _openLink != null) _openLink(url);
            }
        }

        private void Execute(string script)
        {
            // 결과는 쓰지 않는다. 부르는 순서대로 UI 스레드에 쌓여 순서가 지켜진다.
            var ignored = _web.ExecuteScriptAsync(script);
        }

        /// <summary>화면이 보낸 메시지(문자열)를 호스트에 넘긴다.</summary>
        public void HandlePageMessage(string message)
        {
            if (string.IsNullOrEmpty(message)) return;
            var host = _host;
            // 첨부가 실린 큰 메시지를 매번 풀지 않게 글자를 먼저 본다.
            if (message.Contains("bridge:restart") && IsMessageType(message, "bridge:restart"))
            {
                if (host == null && !_disposed) Start(Workspace);
                return;
            }
            if (host == null) return;
            try
            {
                var bytes = Encoding.UTF8.GetBytes(message.Replace("\r", " ").Replace("\n", " ") + "\n");
                host.StandardInput.BaseStream.Write(bytes, 0, bytes.Length);
                host.StandardInput.BaseStream.Flush();
            }
            catch (IOException) { return; }
            catch (ObjectDisposedException) { return; } // V-03: StopHost() 와 겹쳐 입력이 닫힌 경우
            catch (InvalidOperationException) { return; }
            if (!PageReady && IsMessageType(message, "ready"))
            {
                PageReady = true;
                foreach (var script in _waiting) Execute(script);
                _waiting.Clear();
            }
        }

        /// <summary>V-10: 문자열에 "ready" 가 들어 있는 일반 메시지가 아니라 `{ "type": "ready" }` 만 준비 신호로 본다.</summary>
        private static bool IsMessageType(string message, string type)
        {
            try { return (string)JObject.Parse(message)["type"] == type; }
            catch (JsonReaderException) { return false; }
        }

        /// <summary>화면이 준비됐으면 바로, 아니면 준비된 뒤에 실행한다.</summary>
        public void Run(string script)
        {
            if (PageReady) Execute(script);
            else _waiting.Add(script);
        }

        /// <summary>편집기에서 고른 코드를 데스크톱과 같은 `injectPrompt` 로 넣는다.</summary>
        public void InjectPrompt(string prompt)
        {
            var json = JsonConvert.SerializeObject(new { type = "injectPrompt", value = prompt });
            Run("window.__onMessage && window.__onMessage(" + JsonConvert.SerializeObject(json) + ")");
        }

        private void StopHost()
        {
            var host = _host;
            if (host == null) return;
            _host = null;
            try
            {
                // stdin 을 닫으면 호스트가 데스크톱 창 닫기와 같은 정리를 하고 끝난다.
                host.StandardInput.Close();
            }
            catch (InvalidOperationException) { /* 이미 끝났다 */ }
            catch (IOException) { }
            catch (System.ComponentModel.Win32Exception) { }
            // H-7: 종료 대기(최대 4초)를 UI 스레드에서 하면 Visual Studio 창이 그동안 멈춘다 — 뒤에서 기다리고,
            // 끝나지 않으면 강제 종료한 뒤 정리한다.
            new Thread(() =>
            {
                try
                {
                    if (!host.WaitForExit(4000)) host.Kill();
                }
                catch (InvalidOperationException) { }
                catch (System.ComponentModel.Win32Exception) { }
                try { host.Dispose(); } catch (InvalidOperationException) { }
            }) { IsBackground = true, Name = "connect-bridge-stop" }.Start();
        }

        public void Dispose()
        {
            _disposed = true;
            StopHost();
            try { if (Directory.Exists(_pageFolder)) Directory.Delete(_pageFolder, true); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
    }
}
