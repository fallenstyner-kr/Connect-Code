using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using ConnectCode.Vs2022.Options;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// Node 엔진을 띄우고 stdout 의 JSON Lines 를 읽는다 — Plan 134 D-1/D-6.
    ///
    /// 엔진을 C# 으로 옮기지 않는다. 이미 호스트 독립이고, 재구현하면 이 저장소가 지키는
    /// "하나의 엔진" 규율이 깨진다. 프로세스는 요청 하나에 하나이고, 끝나면 죽는다.
    /// </summary>
    public sealed class CliProcess : IDisposable
    {
        private Process _process;
        private readonly object _gate = new object();

        public event Action<RuntimeEvent> EventReceived;
        /// <summary>
        /// `--output-format webview` 로 돌 때의 stdout 한 줄 — Plan 141 ②-B.
        ///
        /// 파싱하지 않는다. 엔진이 이미 웹뷰가 아는 모양으로 냈으므로, 여기서 다시 뜯으면
        /// **뜯는 코드가 곧 두 번째 프로토콜 구현**이 된다. 그대로 넘긴다.
        /// </summary>
        public event Action<string> WebMessageReceived;
        public event Action<string> DiagnosticReceived;
        public event Action<int> Exited;

        /// <summary>임시 프롬프트 파일(BUG-010). 엔진이 말을 꺼내면 이미 읽은 것이므로 그때, 늦어도 종료 때 지운다.</summary>
        private string _promptFile;
        private string _apiKey;
        private readonly Queue<string> _stderrTail = new Queue<string>();
        private const int StderrTailLines = 40;
        private const int StderrLineChars = 4000;
        private readonly ManualResetEventSlim _stdoutClosed = new ManualResetEventSlim();
        private readonly ManualResetEventSlim _stderrClosed = new ManualResetEventSlim();
        /// <summary>엔진이 띄운 자식이 파이프를 물고 있으면 닫힘이 오지 않는다. 그때 종료 알림이 영원히 밀리지 않게 한다.</summary>
        private const int StreamDrainMs = 1000;

        /// <summary>stdout 에 한 줄이라도 냈는가. 없이 실패했으면 프롬프트가 처리되지 않은 것이다.</summary>
        public bool SawStdout { get; private set; }

        /// <summary>stderr 의 마지막 의미 있는 줄(마스킹 · 길이 상한, BUG-025). 없으면 null.</summary>
        public string LastDiagnostic
        {
            get { lock (_gate) { return EngineStderr.Summarize(_stderrTail.ToArray(), _apiKey); } }
        }

        public bool IsRunning
        {
            get
            {
                lock (_gate)
                {
                    // 시작이 실패하면 `_process` 를 비운다(아래 Start). 그래도 이 값은 창의 모든 경로가 먼저 읽으므로 어떤 상태에서도 던지지 않는다 (2026-11-04 QA BUG-010).
                    try { return _process != null && !_process.HasExited; }
                    catch (InvalidOperationException) { return false; }
                    catch (System.ComponentModel.Win32Exception) { return false; }
                }
            }
        }

        /// <summary>
        /// 실행 인자를 만든다. 시험이 인자 구성을 확인할 수 있도록 순수 함수로 뗀다.
        ///
        /// `--interactive-control` 은 언제나, `--yes` 는 <b>AUTO · RUN 에만</b> 넘긴다 (사용자 결정, 2026-11-04 QA BUG-006 — Plan 138 D-3 을 고침).
        /// 예전에는 언제나 함께 넘겨, PLAN · EDIT · MULTI-EDIT 의 카드가 눌리지 않았는데도 스스로 승인되고 파일이 바뀌었다(6/6).
        /// 그 세 모드는 모드 설명대로 카드에서 사람을 기다린다. 모드를 모르거나 없으면(엔진 기본값 · 설정 파일의 값) 묻는 쪽이다 — 엔진 기본 AUTO 는 애초에 묻지 않으므로 잃는 것이 없다.
        /// </summary>
        /// <param name="promptFile">있으면 프롬프트를 명령줄 대신 이 파일로 넘긴다(BUG-010). 실행은 언제나 이 길이고, 없을 때의 인라인은 시험 · 하네스용이다.</param>
        /// <summary>B-3: Rust 래퍼(.exe)는 node 없이 직접 실행한다.</summary>
        public static bool IsExecutableWrapper(string cliPath)
        {
            return !string.IsNullOrWhiteSpace(cliPath)
                && cliPath.EndsWith(".exe", StringComparison.OrdinalIgnoreCase);
        }

        public static string BuildArguments(string cliPath, string prompt, string sessionFile, string controlFile,
            EngineSettings settings = null, string workspaceRoot = null, string configFile = null,
            string outputFormat = "json", string hostLanguage = null, bool contextStoreDisabled = false, string promptFile = null, string promptId = null)
        {
            var sb = new StringBuilder();
            if (!IsExecutableWrapper(cliPath))
            {
                sb.Append(Quote(cliPath)).Append(' ');
            }
            sb.Append("run ");
            if (!string.IsNullOrEmpty(promptFile)) sb.Append("--prompt-file ").Append(Quote(promptFile));
            else sb.Append(Quote(prompt));
            /*
             * Plan 141 ②-B: `webview` 면 엔진이 **웹뷰 메시지로 번역해서** 낸다.
             *
             * 그러면 이 확장은 줄을 그대로 WebView2 에 넣기만 한다 — 엔진 이벤트를 화면
             * 메시지로 옮기는 번역이 C# 에 생기지 않는다. 그 번역이 호스트마다 한 벌씩 생긴
             * 대가는 이미 기록되어 있다(`DesktopAgentRuntime.ts` 의 agentStatus 이야기).
             */
            sb.Append(" --output-format ").Append(outputFormat == "webview" ? "webview" : "json");
            // 엔진이 상태 문구를 번역할 때 쓰는 언어. VS 의 UI 문화권을 넘긴다.
            if (!string.IsNullOrWhiteSpace(hostLanguage)) sb.Append(" --host-language ").Append(Quote(hostLanguage.Trim()));
            // 웹뷰가 첫 지시에 붙인 id(못 읽은 지시를 합쳐 다시 띄우면 쉼표로 여럿) — 엔진이 차례마다 `streamStart.promptIds` 를 싣는다 (R183-07 독립 검토).
            // 모양이 맞는 조각만 넘긴다 — 영숫자로 시작하므로 플래그로 읽힐 수 없고, 따옴표 · 공백이 없어 인자를 나누지 못한다.
            var ids = ControlFile.JoinPromptIds(ControlFile.SplitPromptIds(promptId));
            if (ids != null) sb.Append(" --prompt-id ").Append(ids);
            sb.Append(" --session ").Append(Quote(sessionFile));
            sb.Append(" --queue-control-file ").Append(Quote(controlFile));
            sb.Append(" --interactive-control");
            if (SkipsNonCriticalCards(settings)) sb.Append(" --yes");
            sb.Append(" --memory-log-disabled");
            /*
             * 작업 디렉터리만 맞추는 것으로는 부족하다. 엔진은 `--cwd` 로 작업공간 루트를
             * 정하고 파일 도구가 그것을 기준으로 읽는다 — 어긋나면 엉뚱한 곳을 읽는다
             * (`surface.json` 의 cwd 항목이 적어 둔 위험).
             */
            if (!string.IsNullOrWhiteSpace(workspaceRoot)) sb.Append(" --cwd ").Append(Quote(workspaceRoot.Trim()));
            /*
             * Plan 171 §6.3 · §9: 재개 스냅샷의 클라이언트 식별자. 같은 작업공간이면 같은 값이라 대화(세션 파일)를 바꾼 다음 run 만 재개로
             * 잡힌다(엔진의 재개 사건 2). 값은 경로가 아니라 해시다 — 명령줄 · 저장소에 경로가 남지 않는다.
             */
            var clientInstance = ClientInstanceFor(workspaceRoot);
            if (clientInstance != null) sb.Append(" --client-instance ").Append(clientInstance);
            /*
             * Plan 168 리뷰 권장 10: 솔루션이 없으면 작업공간은 홈 아래의 공용 폴더(`SessionPaths.WorkspaceFor(null)`)다. 그 자리는
             * 프로젝트가 아니므로 컨텍스트 저장소를 만들지 않는다 — 엔진의 작업자 run 과 같은 플래그로 끈다.
             */
            if (contextStoreDisabled) sb.Append(" --context-store-disabled");
            /*
             * Plan 140: 275키가 이 한 인자로 들어간다.
             *
             * 아래 플래그보다 **먼저** 붙이는 것은 형식이 아니라 의미다 — CLI 는 "명시 플래그
             * &gt; 설정 파일" 로 읽으므로, 화면에서 고른 모델·권한 모드가 파일의 같은 값을
             * 이긴다. 순서가 그 우선순위를 만드는 것은 아니지만, 읽는 사람에게 그렇게 보인다.
             *
             * 넘길 것이 없으면 인자 자체가 없다(`ConfigFile.Resolve` 가 null 을 준다).
             * 설정을 건드리지 않은 사용자의 실행이 예전과 같아야 한다.
             */
            if (!string.IsNullOrWhiteSpace(configFile)) sb.Append(" --config ").Append(Quote(configFile.Trim()));
            // Plan 136 D-3: 비어 있는 화면 값은 **아예 넘기지 않는다.** 빈 문자열로 넘기면
            // 환경변수와 엔진 기본값을 덮어써, 1·2단계를 환경변수로 쓰던 사용자가 깨진다.
            if (settings != null)
            {
                foreach (var pair in settings.ToFlagPairs())
                {
                    sb.Append(" --").Append(pair.Key).Append(' ').Append(Quote(pair.Value));
                }
            }
            return sb.ToString();
        }

        private static bool SkipsNonCriticalCards(EngineSettings settings)
        {
            var mode = settings == null || settings.Mode == null ? null : settings.Mode.Trim();
            return mode == "auto" || mode == "run";
        }

        /// <summary>
        /// `vs2022:` + 작업공간 루트 정규 경로(전체 경로 · 끝 구분자 없음 · 소문자 — Windows 경로는 대소문자를 가리지 않는다) UTF-8 의
        /// SHA-256 앞 16 hex (Plan 171 §6.3). 루트가 없으면 null — 그때 엔진은 `cli:&lt;store_id&gt;` 를 쓴다.
        /// </summary>
        public static string ClientInstanceFor(string workspaceRoot)
        {
            if (string.IsNullOrWhiteSpace(workspaceRoot)) return null;
            string normalized;
            try
            {
                normalized = Path.GetFullPath(workspaceRoot.Trim());
            }
            catch (Exception)
            {
                normalized = workspaceRoot.Trim();
            }
            normalized = normalized.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar).ToLowerInvariant();
            using (var sha = SHA256.Create())
            {
                var hash = sha.ComputeHash(Encoding.UTF8.GetBytes(normalized));
                var hex = new StringBuilder(16);
                for (var i = 0; i < 8; i++) hex.Append(hash[i].ToString("x2"));
                return "vs2022:" + hex;
            }
        }

        /// <summary>
        /// `doctor` 실행 인자 — Plan 136 D-5. 연결 판정을 새로 만들지 않고 엔진의 것을 쓴다.
        /// 별도로 만들면 두 판정이 갈리고, 그때 어느 쪽이 옳은지 알 수 없다.
        /// </summary>
        public static string BuildDoctorArguments(string cliPath, EngineSettings settings, string configFile = null)
        {
            var sb = new StringBuilder();
            if (!IsExecutableWrapper(cliPath)) sb.Append(Quote(cliPath)).Append(' ');
            sb.Append("doctor");
            // 연결 확인도 같은 설정으로 해야 한다. 파일이 프로필을 물고 있으면 그것 없이 부른
            // doctor 는 **다른 대상**을 진단하고, 그 결과는 사용자를 잘못된 곳으로 보낸다.
            if (!string.IsNullOrWhiteSpace(configFile)) sb.Append(" --config ").Append(Quote(configFile.Trim()));
            if (settings != null)
            {
                foreach (var pair in settings.ToFlagPairs())
                {
                    // doctor 는 실행 모드와 무관한 값을 받지 않는다. 연결에 관한 셋만 넘긴다.
                    if (pair.Key != "engine" && pair.Key != "base-url" && pair.Key != "model") continue;
                    sb.Append(" --").Append(pair.Key).Append(' ').Append(Quote(pair.Value));
                }
            }
            sb.Append(" --memory-log-disabled");
            return sb.ToString();
        }

        /// <summary>
        /// `models` 실행 인자 — Plan 161. 옵션 화면의 모델 드롭다운 후보를 받아 온다.
        ///
        /// `doctor` 와 같은 셋만 넘긴다(engine·base-url·config). 여기에 `--model` 을 넘기면
        /// <b>물어보려는 대상</b>이 그 모델로 좁혀질 이유가 없고, 지금 설정된 이름이 서버에
        /// 없을 때가 바로 목록이 필요한 순간이다.
        /// </summary>
        public static string BuildModelsArguments(string cliPath, EngineSettings settings, string configFile = null)
        {
            var sb = new StringBuilder();
            if (!IsExecutableWrapper(cliPath)) sb.Append(Quote(cliPath)).Append(' ');
            sb.Append("models");
            if (!string.IsNullOrWhiteSpace(configFile)) sb.Append(" --config ").Append(Quote(configFile.Trim()));
            if (settings != null)
            {
                foreach (var pair in settings.ToFlagPairs())
                {
                    if (pair.Key != "engine" && pair.Key != "base-url") continue;
                    sb.Append(" --").Append(pair.Key).Append(' ').Append(Quote(pair.Value));
                }
            }
            return sb.ToString();
        }

        /// <summary>
        /// `ui-attach` 실행 인자 — Plan 163. 첨부를 프롬프트로 조립한다.
        ///
        /// 설정 파일을 넘기는 이유는 `maxContextFiles` 가 거기 있기 때문이다 — 넘기지 않으면
        /// 사용자가 정한 첨부 개수 한도가 이 통로에서만 다르게 적용된다.
        /// 작업공간은 이미지가 **어디에 쓰이는지**를 정한다(중앙 데이터 폴더의 `workspaces/&lt;이름&gt;/attachments/` — 1.8.0 부터 솔루션 폴더가 아니다).
        /// </summary>
        public static string BuildAttachArguments(string cliPath, string inputPath, string workspaceRoot, string configFile = null)
        {
            var sb = new StringBuilder();
            if (!IsExecutableWrapper(cliPath)) sb.Append(Quote(cliPath)).Append(' ');
            sb.Append("ui-attach");
            sb.Append(" --attach-input ").Append(Quote(inputPath));
            if (!string.IsNullOrWhiteSpace(workspaceRoot)) sb.Append(" --cwd ").Append(Quote(workspaceRoot.Trim()));
            if (!string.IsNullOrWhiteSpace(configFile)) sb.Append(" --config ").Append(Quote(configFile.Trim()));
            return sb.ToString();
        }

        public void Start(string cliPath, string prompt, string sessionFile, string controlFile, string workingDirectory,
            EngineSettings settings = null, string apiKey = null, string configFile = null,
            string outputFormat = "json", string hostLanguage = null, string promptId = null)
        {
            lock (_gate)
            {
                if (_process != null) throw new InvalidOperationException("A run is already active.");
                /*
                 * Plan 143: node 를 **전체 경로**로 띄운다.
                 *
                 * 이름으로 띄우면 PATH 에 없을 때 "지정된 파일을 찾을 수 없습니다" 가 나는데,
                 * 그 문장은 사용자를 **엔진** 쪽으로 보낸다. VS 는 실행될 때의 PATH 를
                 * 물려받으므로, VS 를 띄운 뒤 Node 를 설치한 사용자가 그대로 여기 걸린다.
                 */
                // Plan 168 §14: 컨텍스트 저장소가 켜져 있으면 node:sqlite 를 쓸 수 있는 Node 를 고른다(엔진이 받을 같은 설정 파일로 판정).
                // 솔루션이 없어 엔진에 --context-store-disabled 를 넘기는 실행은 저장소를 쓰지 않으므로 요구하지 않는다(리뷰 L3) — 같은 값 하나로 둘을 정한다.
                var contextStoreDisabled = string.IsNullOrWhiteSpace(workingDirectory);
                // B-3: Rust 래퍼 exe 면 NodeLocator 없이 직접 실행한다 (node.exe 불필요).
                var isExeWrapper = IsExecutableWrapper(cliPath);
                string fileName;
                if (isExeWrapper)
                {
                    fileName = cliPath;
                }
                else
                {
                    var node = NodeLocator.LocateFor(configFile, contextStoreDisabled);
                    if (!node.Found) throw new InvalidOperationException(NodeLocator.DescribeFailure(node));
                    fileName = node.Path;
                }
                /*
                 * 솔루션이 없어도 **확장 설치 폴더에서 돌지 않는다** — QA v54.
                 *
                 * 여기 한 곳에서 정하는 이유: `--cwd` 와 프로세스의 작업 디렉터리가 같은 값에서
                 * 나와야 엔진의 파일 도구와 셸이 같은 곳을 본다. 호출부마다 정하게 두면 언젠가
                 * 한쪽만 고쳐진다.
                 */
                var workspace = SessionPaths.WorkspaceFor(workingDirectory);
                _promptFile = PromptFile.Write(prompt);
                _apiKey = apiKey;
                var info = new ProcessStartInfo
                {
                    FileName = fileName,
                    Arguments = BuildArguments(cliPath, prompt, sessionFile, controlFile, settings, workspace, configFile,
                        outputFormat, hostLanguage, promptFile: _promptFile, promptId: promptId, contextStoreDisabled: contextStoreDisabled),
                    WorkingDirectory = workspace,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    // Plan 134 D-7: 한국어가 섞인 text-delta 가 깨지지 않게 UTF-8 로 못박는다.
                    // Windows 기본 콘솔 인코딩(949 등)으로 읽으면 조용히 망가진다.
                    StandardOutputEncoding = new UTF8Encoding(false),
                    StandardErrorEncoding = new UTF8Encoding(false),
                };
                info.EnvironmentVariables["PYTHONIOENCODING"] = "utf-8";
                // ANSI 이스케이프가 JSON 줄에 섞이면 파서가 깨진다 (`surface.json` 의 NO_COLOR).
                info.EnvironmentVariables["NO_COLOR"] = "1";
                /*
                 * 1.8.0 중앙 데이터 폴더: 방금 계산한 데이터 루트를 **항상 명시적으로** 준다. 엔진이 홈을 다시 계산하면 .NET(UserProfile 은 USERPROFILE 환경변수를 무시)과
                 * Node(os.homedir() 는 따른다)가 다른 폴더를 볼 수 있다. 이 값으로 두 쪽이 같은 `workspaces\<이름>` 을 본다.
                 */
                SessionPaths.ApplyEngineEnvironment(info);
                /*
                 * Plan 136 D-2: 복호화한 키는 **자식 프로세스에만** 준다. 사용자 환경 전역에
                 * 쓰지 않는다 — 다른 프로그램이 읽을 수 있고 사용자가 지우기도 어렵다.
                 *
                 * 키가 없으면 건드리지 않는다. 그래야 환경변수로 이미 쓰던 사용자가 깨지지
                 * 않는다(D-3의 우선순위: 화면 값 > 환경변수 > 기본값).
                 */
                if (!string.IsNullOrWhiteSpace(apiKey))
                {
                    info.EnvironmentVariables[Options.CredentialStore.EnvironmentVariable] = apiKey.Trim();
                }
                _process = new Process { StartInfo = info, EnableRaisingEvents = true };
                _process.OutputDataReceived += OnStdout;
                _process.ErrorDataReceived += OnStderr;
                _process.Exited += OnExited;
                try
                {
                    _process.Start();
                    _process.BeginOutputReadLine();
                    _process.BeginErrorReadLine();
                }
                catch (Exception)
                {
                    /*
                     * 시작하지 못한 Process 를 들고 있으면 `HasExited` 가 던진다 — `IsRunning` · `Kill` 을 먼저 읽는 전송 · 중지 · 세션 전환이 전부 그 예외를 맞아 창을 더 쓸 수 없었다(실제 DLL 4/4).
                     * 시작 전 상태로 되돌린다 (2026-11-04 QA BUG-010). `Start` 는 성공하고 읽기 시작에서 던졌으면 엔진이 키 · lease 를 든 채 고아로 남으니 끝낸다 (독립 검토 C L7).
                     */
                    try { if (!_process.HasExited) _process.Kill(); } catch (Exception) { }
                    ReleaseProcess();
                    throw;
                }
            }
        }

        /// <summary>구독을 풀고 Process · 임시 파일을 놓는다. `_gate` 안에서 부른다.</summary>
        private void ReleaseProcess()
        {
            if (_process != null)
            {
                _process.OutputDataReceived -= OnStdout;
                _process.ErrorDataReceived -= OnStderr;
                _process.Exited -= OnExited;
                _process.Dispose();
                _process = null;
            }
            DeletePromptFile();
        }

        private void DeletePromptFile()
        {
            var file = _promptFile;
            _promptFile = null;
            PromptFile.Delete(file);
        }

        private void OnStdout(object sender, DataReceivedEventArgs e)
        {
            if (e.Data == null) { _stdoutClosed.Set(); return; }
            if (!SawStdout)
            {
                // 엔진은 프롬프트를 읽은 뒤에야 stdout 에 쓴다. 실행 내내 민감한 글을 디스크에 둘 이유가 없다.
                SawStdout = true;
                lock (_gate) { DeletePromptFile(); }
            }
            // webview 모드에서는 **뜯지 않는다.** 구독자가 하나뿐이므로 둘 다 부르지 않는다 —
            // 둘 다 부르면 같은 내용이 화면에 두 번 뜬다.
            var raw = WebMessageReceived;
            if (raw != null)
            {
                raw(e.Data);
                return;
            }
            var parsed = RuntimeEvent.Parse(e.Data);
            if (parsed == null) return;
            var handler = EventReceived;
            if (handler != null) handler(parsed);
        }

        private void OnStderr(object sender, DataReceivedEventArgs e)
        {
            if (e.Data == null) { _stderrClosed.Set(); return; }
            lock (_gate)
            {
                _stderrTail.Enqueue(e.Data.Length <= StderrLineChars ? e.Data : e.Data.Substring(0, StderrLineChars));
                while (_stderrTail.Count > StderrTailLines) _stderrTail.Dequeue();
            }
            var handler = DiagnosticReceived;
            if (handler != null) handler(e.Data);
        }

        private void OnExited(object sender, EventArgs e)
        {
            int code;
            lock (_gate)
            {
                if (_process == null) return;
                code = _process.ExitCode;
                DeletePromptFile();
            }
            // 프로세스 종료 알림이 파이프의 마지막 줄보다 먼저 올 수 있다. 이유를 말하는 줄이 그 끝에 있으므로(BUG-025) 먼저 받는다.
            _stdoutClosed.Wait(StreamDrainMs);
            _stderrClosed.Wait(StreamDrainMs);
            var handler = Exited;
            if (handler != null) handler(code);
        }

        /// <summary>
        /// 마지막 수단. 정상 경로는 조종 파일의 `abort-redirect` 이고(엔진이 스스로 정리한다),
        /// 이것은 그것이 듣지 않을 때만 쓴다.
        /// </summary>
        public void Kill()
        {
            lock (_gate)
            {
                if (_process == null) return;
                try { if (!_process.HasExited) _process.Kill(); } catch (InvalidOperationException) { } catch (System.ComponentModel.Win32Exception) { }
            }
        }

        public void Dispose()
        {
            lock (_gate)
            {
                if (_process == null) { DeletePromptFile(); return; }
                try { if (!_process.HasExited) _process.Kill(); } catch (Exception) { }
                ReleaseProcess();
            }
        }

        /// <summary>
        /// 인자 하나를 Windows 명령줄 규칙(CommandLineToArgvW · MS CRT)대로 감싼다 — QA1029 VS-BUG-001/002.
        ///
        /// 예전 구현은 `"` 만 `\"` 로 바꾸고 백슬래시는 그대로 두었다. 그 규칙에서 **따옴표 바로 앞의
        /// 백슬래시 n 개는 n/2 개로 줄고, 홀수면 따옴표가 글자가 된다.** 그래서 실측(설치 DLL · 번들 엔진, 4/4):
        /// <list type="bullet">
        /// <item>`look at C:\work\` → 끝의 `\"` 가 닫는 따옴표를 글자로 바꿔, 뒤의 `--base-url` · `--model` · `--cwd`
        /// 전부가 프롬프트 안으로 들어갔다. 엔진은 기본 127.0.0.1:8000 으로 API 키를 보냈다.</item>
        /// <item>`say \"hi\"` → `say \hi\` 로 조용히 바뀌었다.</item>
        /// <item>솔루션이 드라이브 루트(`D:\`)면 `--cwd` 가 `D:" --client-instance …` 로 깨졌다.</item>
        /// </list>
        /// 표준 알고리즘: 따옴표 앞의 백슬래시는 2n+1 개로, 닫는 따옴표 앞(값 끝)의 백슬래시는 2n 개로 늘린다.
        /// 그 밖의 백슬래시는 그대로다. 빈 값 · null 은 `""`(빈 인자 하나)다.
        /// </summary>
        internal static string Quote(string value)
        {
            if (value == null) value = string.Empty;
            var sb = new StringBuilder(value.Length + 2);
            sb.Append('"');
            var backslashes = 0;
            foreach (var c in value)
            {
                if (c == '\\')
                {
                    backslashes++;
                    continue;
                }
                if (c == '"')
                {
                    sb.Append('\\', backslashes * 2 + 1);
                }
                else
                {
                    sb.Append('\\', backslashes);
                }
                sb.Append(c);
                backslashes = 0;
            }
            sb.Append('\\', backslashes * 2);
            sb.Append('"');
            return sb.ToString();
        }
    }
}
