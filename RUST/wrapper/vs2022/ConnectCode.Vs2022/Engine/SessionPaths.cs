using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using Newtonsoft.Json.Linq;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 솔루션마다 세션과 조종 파일을 가른다 — Plan 134 D-4. 그리고 그 파일들을 **솔루션 폴더가 아니라 앱 데이터 폴더**에 둔다 (1.8.0 중앙 데이터 폴더).
    ///
    /// ## 위치 (엔진의 <c>WorkspaceDataPaths</c> 와 같은 규칙)
    ///
    /// <c>&lt;DataRoot&gt;\workspaces\&lt;slug&gt;-&lt;key&gt;\vs2022\vs2022-{session,control,config}.json</c>
    ///
    /// - <see cref="DataRoot"/>: 환경변수 <c>CONNECT_CODE_DATA_DIR</c>(절대 경로만) → <c>%USERPROFILE%</c> → .NET 의 UserProfile, 뒤에 <c>\.connect-code</c>.
    /// - <see cref="WorkspaceKey"/>: 엔진 <c>Session.ts</c> 의 <c>workspaceSessionKey</c> 와 같은 알고리즘(전체 경로 → 끝 구분자 제거 → 소문자 → sha256 앞 16 hex).
    /// - 폴더 이름은 <c>&lt;slug&gt;-&lt;key&gt;</c>. 엔진이 이미 만든 폴더(<c>workspace.json</c> 의 <c>normalizedRoot</c> 가 같은 것)가 있으면 그것을 쓴다 — 두 호스트가 한 작업공간의 데이터를 두 곳으로 가르지 않는다.
    ///
    /// 이 클래스는 <b>솔루션 폴더에 아무것도 쓰지 않는다.</b> 예전에는 <c>&lt;솔루션&gt;\.connect-code</c> 에 쓰고 거기에 <c>.gitignore</c> 까지 만들었다 — 대화 전문이 <c>git add .</c> 한 번으로 커밋될 자리였다.
    /// 옛 위치의 세션 파일은 <see cref="SessionFile"/> 이 **한 번 복사**한다(원본은 지우지 않는다).
    ///
    /// 가르지 않으면 VS Code 호스트와 <b>세션 임차권을 다툰다</b>. 이 저장소는 이미
    /// `RunAdmissionCoordinator` 로 한 세션에 한 호스트만 들어가게 막고 있어서, 경로가
    /// 같으면 둘 중 하나가 busy 로 튕긴다.
    ///
    /// 솔루션이 없을 때(폴더 열기 등)는 데이터 루트 아래 고정 폴더(<c>vs2022\no-solution</c>)를 작업공간으로 쓰고, 그 경로로 위와 같은 규칙을 적용한다.
    /// </summary>
    public static class SessionPaths
    {
        public const string SessionFileName = "vs2022-session.json";
        public const string ControlFileName = "vs2022-control.json";
        public const string MergedConfigFileName = "vs2022-config.json";

        /// <summary>데이터 루트를 정하는 환경변수. 엔진도 같은 이름을 읽는다.</summary>
        public const string DataRootVariable = "CONNECT_CODE_DATA_DIR";

        /// <summary>이 호스트의 파일이 들어가는 하위 폴더 이름(엔진 쪽 <c>workspaceStatePaths().vs2022</c>).</summary>
        public const string HostFolderName = "vs2022";

        /// <summary>옛 위치에서 복사한 뒤 남기는 표식. 있으면 다시 복사하지 않는다 — 사용자가 중앙 세션을 지워도 옛 대화가 되살아나지 않는다.</summary>
        public const string MigrationMarkerFileName = "vs2022-migrated.json";

        private const string DataFolderName = ".connect-code";
        private const string WorkspacesFolderName = "workspaces";
        private const string WorkspaceManifestName = "workspace.json";
        private const int SlugMaxLength = 24;
        private const int MaxManifestBytes = 64 * 1024;
        // 폴더 열거: 이름만 훑는 상한과, 그중 매니페스트를 읽는 상한(읽기가 비싸다 — 4000개 전부 읽으면 350ms).
        private const int MaxListedFolders = 20000;
        private const int MaxManifestScans = 512;

        /// <summary>한 번에 복사하는 옛 세션 파일의 상한. UI 스레드에서 도는 복사가 오래 막지 않게 한다(DESIGN D8 의 512MiB 와 같다).</summary>
        internal static long MaxMigratedSessionBytes = 512L * 1024 * 1024; // 시험이 낮춰서 상한 동작을 잰다

        // 엔진 userDataRoot() 와 같은 절대 경로 판정: 드라이브 `X:\`, UNC `\\서버\공유`, `\\?\X:\`. `\foo` · `D:x` · 상대 경로는 거른다.
        private static readonly Regex AbsoluteWindowsPath =
            new Regex(@"^(?:[A-Za-z]:[\\/]|\\\\[^\\/?]+[\\/][^\\/]+|\\\\\?\\[A-Za-z]:[\\/])", RegexOptions.CultureInvariant);

        // ------------------------------------------------------------------ 데이터 루트

        /// <summary>
        /// 앱 데이터 루트. 디스크를 건드리지 않는다(동기 probe 금지 — 도달 불가 UNC 에서 <c>mkdir</c> 이 3.3초 막힌다, S0 실측).
        ///
        /// 순서: <c>CONNECT_CODE_DATA_DIR</c>(절대 경로만) → <c>%USERPROFILE%</c> 환경변수 → <c>Environment.GetFolderPath(UserProfile)</c>.
        /// .NET 의 UserProfile 은 USERPROFILE 환경변수를 <b>무시</b>하므로(S0 ④) 환경변수를 먼저 읽는다 — 격리 환경에서 엔진(Node 의 <c>os.homedir()</c>)과 같은 홈을 보게 한다.
        /// 홈을 끝내 알 수 없으면 OS 임시 폴더의 <c>connect-code-volatile</c> 을 데이터 루트로 쓴다(엔진 <c>volatileDataRoot</c> 와 같은 이름 — <c>.connect-code</c> 를 더 붙이지 않는다).
        /// 상대 경로가 되어 솔루션 폴더 안에 쓰게 되는 일은 없다.
        /// </summary>
        public static string DataRoot()
        {
            var primary = PrimaryDataRoot();
            // 쓸 수 없어 임시 폴더로 물러났으면(PrepareCentralDirectory) 이후 모든 경로가 그 루트를 본다. 원래 루트가 달라지면(환경변수가 바뀌면) 물러남은 적용되지 않는다.
            return DataRootFallbackActive ? VolatileRoot() : primary;
        }

        /// <summary>물러남을 보지 않은 원래 데이터 루트(환경변수 → 홈 → 임시). 디스크를 건드리지 않는다.</summary>
        private static string PrimaryDataRoot()
        {
            string ignored;
            var fromEnvironment = ParseDataRootOverride(Environment.GetEnvironmentVariable(DataRootVariable), out ignored);
            if (fromEnvironment != null) return fromEnvironment;
            var home = HomeDirectory();
            return home != null ? Path.Combine(home, DataFolderName) : VolatileRoot();
        }

        /// <summary>
        /// <c>CONNECT_CODE_DATA_DIR</c> 값을 해석한다. 쓸 수 있으면 정규화한 절대 경로, 아니면 <c>null</c>.
        /// 앞뒤 공백은 trim 해서 쓴다. 미설정 · 빈 값 · 공백만은 조용히 무시한다(<paramref name="ignoredReason"/> 도 <c>null</c>). 상대 · 루트 상대(<c>\x</c>) · 드라이브 상대(<c>D:x</c>) · 따옴표 · NUL ·
        /// 값 어디에든 있는 <c>%이름%</c> 꼴 · <c>~</c> 시작 · 접두만 있어 cwd 드라이브에 달린 값(<c>\\host</c> · <c>\\?\</c> · <c>\\.\</c>) · 드라이브 문자 뒤에 <c>:</c> 가 남은 값(<c>C:\x:s</c>)은 무시하고 이유를 돌려준다
        /// — 상대값을 그대로 쓰면 작업 디렉터리 기준이 되어 솔루션 폴더 안에 쓰게 된다. 완전한 UNC(<c>\\server\share[\…]</c>) · <c>\\?\C:\…</c> · <c>\\?\UNC\server\share[\…]</c> 는 허용한다.
        /// 엔진(<c>parseAbsoluteDirValue</c>)과 같은 판정이어야 두 호스트가 같은 루트를 본다.
        /// </summary>
        public static string ParseDataRootOverride(string raw, out string ignoredReason)
        {
            ignoredReason = null;
            if (raw == null) return null;
            var value = raw.Trim();
            if (value.Length == 0) return null;
            if (value.IndexOf('\0') >= 0) { ignoredReason = "NUL 문자가 있습니다"; return null; }
            if (value.IndexOf('"') >= 0 || value.IndexOf('\'') >= 0)
            {
                ignoredReason = "따옴표가 있습니다";
                return null;
            }
            if (UnexpandedVariable.IsMatch(value))
            {
                ignoredReason = "환경변수 자리표시(%이름%)가 풀리지 않은 채 있습니다";
                return null;
            }
            string rest;
            if (!TryAbsoluteRest(value.Replace('/', '\\'), out rest))
            {
                ignoredReason = "절대 경로가 아닙니다";
                return null;
            }
            if (rest.IndexOf(':') >= 0)
            {
                ignoredReason = "드라이브 문자 뒤에 ':' 가 있습니다";
                return null;
            }
            try
            {
                return TrimRoot(Path.GetFullPath(value));
            }
            catch (Exception)
            {
                ignoredReason = "경로 형식이 올바르지 않습니다";
                return null;
            }
        }

        /// <summary>환경변수가 설정돼 있는데 쓰지 못해 무시했다면 그 이유, 아니면 <c>null</c>. 호출부가 알림에 쓸 수 있다.</summary>
        public static string IgnoredDataRootReason()
        {
            string reason;
            ParseDataRootOverride(Environment.GetEnvironmentVariable(DataRootVariable), out reason);
            return reason;
        }

        // 값 안 어디서든 `%…%` 꼴(엔진 parseAbsoluteDirValue 의 /%[^%]+%/ 와 같다 — 구분자를 넘는 것도 거부한다).
        private static readonly Regex UnexpandedVariable = new Regex(@"%[^%]+%", RegexOptions.CultureInvariant);

        // 허용하는 절대 경로 꼴 넷(구분자는 `\` 로 맞춘 뒤). 앞부분을 떼고 남은 rest 에는 ':' 가 없어야 한다. 접두만 있는 `\\host` · `\\?\` · `\\.\` 는 어느 꼴에도 맞지 않는다.
        private static readonly Regex DriveAbsolute = new Regex(@"^[A-Za-z]:\\", RegexOptions.CultureInvariant);
        private static readonly Regex ExtendedDrive = new Regex(@"^\\\\\?\\[A-Za-z]:\\", RegexOptions.CultureInvariant);
        private static readonly Regex ExtendedUnc = new Regex(@"^\\\\\?\\UNC\\[^\\]+\\[^\\]+", RegexOptions.CultureInvariant | RegexOptions.IgnoreCase);
        private static readonly Regex PlainUnc = new Regex(@"^\\\\(?![.?]\\)[^\\]+\\[^\\]+", RegexOptions.CultureInvariant);

        private static bool TryAbsoluteRest(string value, out string rest)
        {
            rest = null;
            if (DriveAbsolute.IsMatch(value)) { rest = value.Substring(3); return true; }
            if (ExtendedDrive.IsMatch(value)) { rest = value.Substring(7); return true; }
            if (ExtendedUnc.IsMatch(value)) { rest = value.Substring(8); return true; }
            if (PlainUnc.IsMatch(value)) { rest = value.Substring(2); return true; }
            return false;
        }

        /// <summary>임시 폴더의 휘발성 데이터 루트(홈을 모를 때). 이름은 엔진과 같다.</summary>
        internal static string VolatileRoot()
        {
            var temp = Path.GetTempPath();
            if (!AbsoluteWindowsPath.IsMatch(temp))
            {
                try { temp = Path.GetFullPath(temp); } catch (Exception) { }
            }
            return Path.Combine(temp, "connect-code-volatile");
        }

        /// <summary>홈 디렉터리. 알 수 없으면 <c>null</c>.</summary>
        private static string HomeDirectory()
        {
            var profile = Environment.GetEnvironmentVariable("USERPROFILE");
            if (!string.IsNullOrEmpty(profile) && AbsoluteWindowsPath.IsMatch(profile)) return TrimRoot(profile);
            string folder = null;
            try { folder = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile); }
            catch (Exception) { }
            if (!string.IsNullOrEmpty(folder) && AbsoluteWindowsPath.IsMatch(folder)) return TrimRoot(folder);
            return null;
        }

        private static string TrimRoot(string path)
        {
            // `C:\` · `\\?\C:\` 처럼 드라이브 루트는 그대로 둔다(끝 구분자를 떼면 드라이브 상대 `C:` 가 된다).
            var trimmed = path.TrimEnd('\\', '/');
            return trimmed.EndsWith(":", StringComparison.Ordinal) ? path : trimmed;
        }

        /// <summary>
        /// 엔진을 띄우는 모든 자리에서 부른다 — 자식 환경에 방금 계산한 <see cref="DataRoot"/> 를 <b>항상 명시적으로</b> 넣는다.
        /// 엔진이 홈을 다시 계산하지 않으므로 .NET 과 Node 의 홈 해석 차이(S0 ④)가 사라지고, 두 쪽이 같은 폴더를 본다.
        /// </summary>
        public static void ApplyEngineEnvironment(ProcessStartInfo info)
        {
            if (info == null) return;
            info.EnvironmentVariables[DataRootVariable] = DataRoot();
        }

        // ------------------------------------------------------------------ 쓸 수 없는 데이터 루트 (4차 QA Q4-13)

        /// <summary>디렉터리 생성 한 번을 기다리는 시간(밀리초). 응답 없는 공유에서 <c>CreateDirectory</c> 가 약 21초 UI 스레드를 잡던 것을 이 안으로 줄인다. 시험이 낮춘다.</summary>
        internal static int CentralDirectoryTimeoutMs = 3000;

        /// <summary>디렉터리를 만드는 함수. 시험이 멈춘 공유를 흉내 내려고 바꾼다.</summary>
        internal static Action<string> DirectoryCreator = path => Directory.CreateDirectory(path);

        private static readonly object FallbackLock = new object();
        // 물러나기 전의 원래 데이터 루트. 환경변수 값이 바뀌어 원래 루트가 달라지면 물러남은 저절로 풀린다.
        private static string _fallbackFrom;
        private static string _fallbackReason;

        /// <summary>이 프로세스가 쓸 수 없는 데이터 루트 대신 임시 폴더(휘발)를 쓰고 있는가.</summary>
        public static bool DataRootFallbackActive
        {
            get
            {
                lock (FallbackLock)
                {
                    return _fallbackFrom != null && string.Equals(_fallbackFrom, PrimaryDataRoot(), StringComparison.OrdinalIgnoreCase);
                }
            }
        }

        /// <summary>시험이 물러남을 지운다.</summary>
        internal static void ResetDataRootFallback()
        {
            lock (FallbackLock)
            {
                _fallbackFrom = null;
                _fallbackReason = null;
            }
        }

        /// <summary>
        /// 실행 전에 중앙 폴더(<see cref="DirectoryFor"/>)를 만든다. 만들 수 없으면 엔진과 같은 규칙으로 <b>임시 폴더(휘발)</b>로 물러난다 — 4차 QA Q4-13 (VS22-BUG-006).
        ///
        /// 종전에는 <c>StartRun</c> 이 <c>Directory.CreateDirectory</c> 를 UI 스레드에서 직접 불러, 없는 드라이브 · 파일 아래 · 꺼진 공유인 <c>CONNECT_CODE_DATA_DIR</c> 에서
        /// "엔진을 실행하지 못했습니다: 경로의 일부를 찾을 수 없습니다" 만 보이고 실행이 막혔다(엔진은 같은 값에서 임시 폴더로 물러나 일한다). 응답 없는 공유에서는 약 21초 멈췄다.
        ///
        /// - 만들기는 별도 스레드에서 <see cref="CentralDirectoryTimeoutMs"/> 까지만 기다린다.
        /// - 물러나는 곳은 <see cref="VolatileRoot"/>(<c>&lt;임시&gt;\connect-code-volatile</c> — 엔진 <c>volatileDataRoot</c> 와 같다)다. 이후 <see cref="DataRoot"/> 가 그 루트를 돌려주므로 세션 · 조종 · 병합 설정과
        ///   엔진 환경(<see cref="ApplyEngineEnvironment"/>)이 모두 같은 곳을 본다.
        /// - <b>작업공간으로는 절대 물러나지 않는다.</b> 임시 폴더가 작업공간 안이거나 임시 폴더도 못 쓰면 <see cref="IOException"/> 을 던지되, 원인 설정 이름과 대처를 말한다.
        /// - 물러난 동안에는 호출할 때마다 <paramref name="warning"/> 이 채워진다(이 대화는 임시 폴더에 있어 정리될 수 있다).
        /// </summary>
        public static string PrepareCentralDirectory(string solutionDirectory, out string warning)
        {
            warning = null;
            var primaryRoot = PrimaryDataRoot();
            var directory = DirectoryFor(solutionDirectory);
            string reason = null;
            if (!DataRootFallbackActive)
            {
                if (TryCreateDirectory(directory, out reason)) return directory;

                var workspace = string.IsNullOrWhiteSpace(solutionDirectory) ? NoSolutionWorkspace() : solutionDirectory;
                if (IsSameOrInside(VolatileRoot(), workspace))
                    throw Unusable(primaryRoot, reason, "임시 폴더가 작업공간 안에 있어 물러날 수 없습니다(작업공간에는 쓰지 않습니다)");
                lock (FallbackLock)
                {
                    _fallbackFrom = primaryRoot;
                    _fallbackReason = reason;
                }
                directory = DirectoryFor(solutionDirectory);
            }
            string volatileReason;
            if (!TryCreateDirectory(directory, out volatileReason))
            {
                string primaryReason;
                lock (FallbackLock) primaryReason = _fallbackReason ?? reason;
                ResetDataRootFallback();
                throw Unusable(primaryRoot, primaryReason, "임시 폴더도 쓸 수 없습니다(" + volatileReason + ")");
            }
            string why;
            lock (FallbackLock) why = _fallbackReason;
            warning = DataRootDescription(primaryRoot) + " 쓸 수 없어(" + why + ") 이번 실행은 임시 폴더에서 일합니다. "
                + "이 대화와 기록은 임시 폴더에 저장되어 PC를 정리하면 사라질 수 있습니다. "
                + (IsEnvironmentRoot() ? "CONNECT_CODE_DATA_DIR 가 가리키는 드라이브 · 폴더 · 공유와 쓰기 권한을 확인하세요." : "사용자 홈의 쓰기 권한을 확인하세요.")
                + " 고친 뒤 Visual Studio 를 다시 시작하면 원래 위치를 다시 씁니다.";
            return directory;
        }

        private static bool IsEnvironmentRoot()
        {
            string ignored;
            return ParseDataRootOverride(Environment.GetEnvironmentVariable(DataRootVariable), out ignored) != null;
        }

        private static string DataRootDescription(string primaryRoot)
        {
            return IsEnvironmentRoot() ? "CONNECT_CODE_DATA_DIR 가 가리키는 데이터 폴더를" : "사용자 홈의 데이터 폴더(.connect-code)를";
        }

        private static IOException Unusable(string primaryRoot, string reason, string detail)
        {
            var setting = IsEnvironmentRoot() ? "CONNECT_CODE_DATA_DIR" : "사용자 홈(USERPROFILE)의 .connect-code";
            return new IOException("데이터 폴더를 쓸 수 없습니다. 원인 설정: " + setting + " — " + reason + ". " + detail + ". "
                + (IsEnvironmentRoot() ? "그 값이 가리키는 드라이브 · 폴더 · 공유에 쓸 수 있는지 확인하거나, 환경변수를 지워 기본 위치(사용자 홈)를 쓰게 하세요."
                                        : "사용자 홈에 쓸 수 있는지 확인하거나, CONNECT_CODE_DATA_DIR 로 쓸 수 있는 폴더를 지정하세요."));
        }

        /// <summary>디렉터리를 만들되 <see cref="CentralDirectoryTimeoutMs"/> 안에 끝나지 않으면 포기한다(남은 스레드는 배경 스레드라 종료를 막지 않는다).</summary>
        private static bool TryCreateDirectory(string directory, out string reason)
        {
            reason = null;
            Exception error = null;
            var creator = DirectoryCreator;
            var worker = new System.Threading.Thread(() =>
            {
                try { creator(directory); }
                catch (Exception ex) { error = ex; }
            })
            { IsBackground = true, Name = "connect-mkdir" };
            worker.Start();
            if (!worker.Join(CentralDirectoryTimeoutMs))
            {
                reason = "응답이 없습니다(" + Math.Max(1, CentralDirectoryTimeoutMs / 1000) + "초 안에 만들지 못했습니다)";
                return false;
            }
            if (error == null) return true;
            reason = DescribeFailure(error);
            return false;
        }

        // 예외 원문은 경로(계정명)를 담으므로 말하지 않고 분류만 한다.
        private static string DescribeFailure(Exception error)
        {
            if (error is DirectoryNotFoundException) return "드라이브나 상위 폴더가 없습니다";
            if (error is UnauthorizedAccessException) return "쓸 권한이 없습니다";
            if (error is PathTooLongException) return "경로가 너무 깁니다";
            if (error is IOException) return "폴더를 만들 수 없습니다 — 같은 이름의 파일이 있거나 공유에 닿지 않습니다";
            if (error is ArgumentException || error is NotSupportedException) return "경로 형식이 올바르지 않습니다";
            return error.GetType().Name;
        }

        private static bool IsSameOrInside(string child, string parent)
        {
            try
            {
                var c = Path.GetFullPath(child).TrimEnd('\\', '/');
                var p = Path.GetFullPath(parent).TrimEnd('\\', '/');
                return string.Equals(c, p, StringComparison.OrdinalIgnoreCase) || c.StartsWith(p + "\\", StringComparison.OrdinalIgnoreCase);
            }
            catch (Exception)
            {
                return false;
            }
        }

        // ------------------------------------------------------------------ 창을 다시 열 때의 대화 복원 (4차 QA Q4-11)

        /// <summary>
        /// 저장된 대화를 화면에 다시 그려도 되는가 — 독립 검토 M-1. 복원은 먼저 화면을 지운다(`clearChat`). 엔진이 돌고 있거나 사용자가 이미 이 창에서 대화를 시작했으면
        /// 그 화면이 곧 현재 대화이므로 지우지 않는다(솔루션 없는 창의 마지막 시도가 도는 대화를 지우던 것).
        /// </summary>
        public static bool RestoreIsSafe(bool engineRunning, bool conversationStarted)
        {
            return !engineRunning && !conversationStarted;
        }

        /// <summary>지금까지 <paramref name="attemptsSoFar"/> 번 시도했을 때 다음 시도가 마지막인가(시도 횟수는 새 타이머마다 0 에서 센다 — M-2).</summary>
        public static bool IsLastRestoreAttempt(int attemptsSoFar, int maxAttempts)
        {
            return attemptsSoFar + 1 >= maxAttempts;
        }

        /// <summary>
        /// 화면에 그려 둔 세션과 이번 실행이 쓸 세션이 다른가 — L-4. 솔루션 없는 대화를 그린 뒤 솔루션이 열리면 다음 실행은 솔루션의 세션을 쓰는데 화면은 옛 대화를 보여 준다.
        /// 그린 적이 없으면(<c>null</c>) 알릴 것이 없다.
        /// </summary>
        public static bool SessionChangedSinceDraw(string drawnSessionFile, string nextSessionFile)
        {
            if (string.IsNullOrEmpty(drawnSessionFile)) return false;
            return !string.Equals(drawnSessionFile, nextSessionFile, StringComparison.OrdinalIgnoreCase);
        }

        /// <summary>저장된 대화를 화면에 다시 그릴 때 엔진에 줄 것.</summary>
        public sealed class RestoreTarget
        {
            /// <summary>엔진에 줄 <c>--session</c> 파일.</summary>
            public string SessionFile;
            /// <summary>엔진의 작업 폴더(<c>--cwd</c>). 솔루션이 없으면 중립 폴더. 엔진을 부를 일이 없으면 <c>null</c>.</summary>
            public string WorkingDirectory;
            /// <summary>그릴 대화가 있을 수 있는가. 거짓이면 엔진을 부르지 않고 끝낸다.</summary>
            public bool HasSession;
        }

        /// <summary>
        /// 복원 대상을 정한다. <c>null</c> 이면 아직 기다린다.
        ///
        /// 솔루션이 알려져 있으면 그 솔루션의 세션이다(종전과 같다). 솔루션이 비어 있으면 <paramref name="allowNoSolution"/> 이 참일 때만 — 재시도의 마지막 시도 — 솔루션 없는 창의
        /// 중앙 세션(<c>workspaces\no-solution-&lt;키&gt;\vs2022</c>)을 쓴다. 창은 솔루션 로드보다 먼저 뜰 수 있어 처음에는 기다려야 하고(없는 솔루션의 대화를 그리면 어긋난다),
        /// 끝내 솔루션이 없는 창은 종전에 <c>false</c> 만 돌려받아 대화가 안 그려졌다(모델은 같은 세션 파일로 이전 맥락을 받았다 — VS22-BUG-004).
        /// </summary>
        public static RestoreTarget RestoreTargetFor(string solutionDirectory, bool allowNoSolution)
        {
            if (!string.IsNullOrWhiteSpace(solutionDirectory))
            {
                return new RestoreTarget { SessionFile = SessionFile(solutionDirectory), WorkingDirectory = solutionDirectory, HasSession = true };
            }
            if (!allowNoSolution) return null;
            var file = SessionFile(null);
            var exists = false;
            try { exists = File.Exists(file); }
            catch (Exception) { }
            // 엔진은 작업 폴더가 있어야 뜬다. 세션이 있을 때만 중립 폴더를 보장한다(없으면 만들 이유가 없다).
            return new RestoreTarget { SessionFile = file, WorkingDirectory = exists ? WorkspaceFor(null) : null, HasSession = exists };
        }

        // ------------------------------------------------------------------ 작업공간 키 · 이름

        /// <summary>
        /// 작업공간 키 — 엔진 <c>workspaceSessionKey</c>(<c>Session.ts</c>)와 같은 규칙: 전체 경로 → 끝 구분자 제거 → 소문자 → sha256 앞 16 hex.
        /// 소문자는 JS <c>toLowerCase</c> 를 흉내 낸 <see cref="JsLower"/> 다(.NET 의 <c>ToLowerInvariant</c> 와 터키어 İ · 그리스어 끝 시그마 등에서 갈린다).
        /// 예외를 던지지 않는다.
        /// </summary>
        public static string WorkspaceKey(string workspacePath)
        {
            return Digest(NormalizedWorkspacePath(workspacePath));
        }

        /// <summary>
        /// 키를 만드는 문자열(엔진 <c>workspace.json</c> 의 <c>normalizedRoot</c>). <c>GetFullPath</c> 가 던지는 경로(빈 문자열 · NUL · <c>&lt;&gt;</c> · <c>*?</c> · <c>:</c>)는
        /// 원문에 같은 규칙(끝 구분자 제거 + <see cref="JsLower"/>)을 적용해 물러난다 — 엔진은 이런 경로에서도 키를 내므로 던지면 호스트만 갈린다.
        /// </summary>
        public static string NormalizedWorkspacePath(string workspacePath)
        {
            return JsLower(FullPathOrRaw(workspacePath).TrimEnd('\\', '/'));
        }

        private static string FullPathOrRaw(string path)
        {
            var raw = path ?? string.Empty;
            try { return Path.GetFullPath(raw); }
            catch (Exception) { return raw; }
        }

        /// <summary>
        /// 폴더 이름의 읽을 수 있는 앞부분 — 마지막 경로 요소에서 글자·숫자·<c>._-</c> 만 남기고 나머지는 <c>_</c>(코드 포인트마다 하나), 최대 24자, 끝의 점·공백 제거,
        /// 첫 점 앞 부분이 Windows 예약 이름(<c>CON</c> · <c>NUL</c> · <c>COM1</c> …)이면 그 부분 끝에 <c>_</c> 를 붙이고(<c>nul.txt</c> → <c>nul_.txt</c>), 비면 <c>ws</c>. 식별은 키로만 한다 — 슬러그는 보기 좋으라고 붙인다.
        /// </summary>
        public static string WorkspaceSlug(string workspacePath)
        {
            // 끝의 공백 · 점은 `_` 로 바꾸지 않고 떼어 낸다(Windows 가 폴더 이름 끝에서 어차피 지우는 글자).
            var name = BaseName(workspacePath).TrimEnd('.', ' ');
            var slug = new StringBuilder();
            var count = 0;
            for (var i = 0; i < name.Length && count < SlugMaxLength; count++)
            {
                var width = char.IsHighSurrogate(name[i]) && i + 1 < name.Length && char.IsLowSurrogate(name[i + 1]) ? 2 : 1;
                var category = CharUnicodeInfo.GetUnicodeCategory(name, i);
                var c = name[i];
                if (IsLetterOrNumber(category) || (width == 1 && (c == '.' || c == '_' || c == '-')))
                    slug.Append(name, i, width);
                else
                    slug.Append('_');
                i += width;
            }
            var text = slug.ToString().TrimEnd('.', ' ');
            if (text.Length == 0) return "ws";
            return MarkReservedDeviceName(text);
        }

        private static bool IsLetterOrNumber(UnicodeCategory category)
        {
            switch (category)
            {
                case UnicodeCategory.UppercaseLetter:
                case UnicodeCategory.LowercaseLetter:
                case UnicodeCategory.TitlecaseLetter:
                case UnicodeCategory.ModifierLetter:
                case UnicodeCategory.OtherLetter:
                case UnicodeCategory.DecimalDigitNumber:
                case UnicodeCategory.LetterNumber:
                case UnicodeCategory.OtherNumber:
                    return true;
                default:
                    return false;
            }
        }

        /// <summary>
        /// 첫 점 앞 부분(확장자 제외)이 Windows 예약 장치 이름이면 **그 부분 끝에** <c>_</c> 를 붙인다: <c>nul</c> → <c>nul_</c>, <c>nul.txt</c> → <c>nul_.txt</c>, <c>NUL.tar.gz</c> → <c>NUL_.tar.gz</c>.
        /// 예약어는 CON PRN AUX NUL, COM1–9, LPT1–9 와 상위 첨자 COM¹ ² ³ LPT¹ ² ³ (대소문자 무시) — 엔진 <c>workspaceSlug</c> 와 같은 계약.
        /// </summary>
        private static string MarkReservedDeviceName(string slug)
        {
            var dot = slug.IndexOf('.');
            var stemLength = dot >= 0 ? dot : slug.Length;
            if (!IsReservedStem(slug.Substring(0, stemLength).ToUpperInvariant())) return slug;
            // 붙인 `_` 로 24자를 넘으면 다시 24자(코드 포인트)로 자르고 끝 점을 뗀다 — 엔진과 같다.
            var marked = slug.Insert(stemLength, "_");
            var cut = marked.Length;
            var points = 0;
            for (var i = 0; i < marked.Length; points++)
            {
                if (points == SlugMaxLength) { cut = i; break; }
                i += char.IsHighSurrogate(marked[i]) && i + 1 < marked.Length && char.IsLowSurrogate(marked[i + 1]) ? 2 : 1;
            }
            return marked.Substring(0, cut).TrimEnd('.');
        }

        private static bool IsReservedStem(string stem)
        {
            if (stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL") return true;
            if (stem.Length == 4 && (stem.StartsWith("COM", StringComparison.Ordinal) || stem.StartsWith("LPT", StringComparison.Ordinal)))
            {
                var digit = stem[3];
                return (digit >= '1' && digit <= '9') || digit == '\u00B9' || digit == '\u00B2' || digit == '\u00B3';
            }
            return false;
        }

        private static bool HasDotSegment(string path)
        {
            foreach (var segment in path.Split('\\', '/'))
                if (segment == "." || segment == "..") return true;
            return false;
        }

        /// <summary>Node 의 <c>path.win32.basename</c> 과 같다: 끝 구분자를 떼고 마지막 요소, 드라이브만 있으면(<c>C:</c>) 빈 문자열.</summary>
        private static string BaseName(string workspacePath)
        {
            // 절대 경로에 `.` · `..` 요소가 없으면 입력의 마지막 요소를 그대로 쓴다. GetFullPath 는 요소 끝의 점 · 공백을 지우지만(`C:\w\...` → `C:\w\`)
            // Node 의 path.resolve 는 지우지 않는다 — 엔진과 같은 이름이 나오게 한다. 상대 경로 · `.`/`..` 가 있는 경로는 전체 경로로 푼다.
            var raw = workspacePath ?? string.Empty;
            var full = (AbsoluteWindowsPath.IsMatch(raw) && !HasDotSegment(raw) ? raw : FullPathOrRaw(raw)).TrimEnd('\\', '/');
            var cut = full.LastIndexOfAny(new[] { '\\', '/' });
            var name = cut >= 0 ? full.Substring(cut + 1) : full;
            if (cut < 0 && name.Length >= 2 && name[1] == ':' && ((name[0] >= 'A' && name[0] <= 'Z') || (name[0] >= 'a' && name[0] <= 'z')))
                name = name.Substring(2);
            return name;
        }

        // ------------------------------------------------------------------ JS toLowerCase 흉내

        /// <summary>
        /// JS <c>String.prototype.toLowerCase</c> 를 흉내 낸 소문자 변환 — 엔진과 같은 키를 내려고 쓴다.
        ///
        /// .NET 의 <c>ToLowerInvariant</c> 와 달라지는 것을 바로잡는다(S0 ②):
        /// U+0130(İ)는 <c>i</c> + U+0307, 그리스어 대문자 시그마(Σ)는 단어 끝(앞에 글자가 있고 뒤에 글자가 없을 때)에서 ς, 나머지는 σ.
        /// 오래된 .NET Framework 의 대소문자 표에 없는 글자(ẞ · 켈빈 K · 옴 Ω · ǅ 등 titlecase 이중자 · 조지아 Mtavruli · 체로키)는 JS 가 내는 값을 표로 넣는다.
        /// 그 밖의 글자는 <c>ToLowerInvariant</c> 에 맡긴다 — 최신 유니코드에만 있는 글자(예: 신규 문자 체계)는 OS 표에 달려 있어 같다고 보장하지 못한다.
        /// 끝 시그마의 "글자" · "무시 가능 문자"는 유니코드 Final_Sigma 규칙의 근사다(범주 Lu · Ll · Lt / Mn · Me · Cf · Lm · Sk + 단어 경계 구두점).
        /// </summary>
        public static string JsLower(string value)
        {
            if (string.IsNullOrEmpty(value)) return value ?? string.Empty;
            StringBuilder result = null;
            var runStart = 0;
            for (var i = 0; i < value.Length; i++)
            {
                string special = SpecialLower(value, i);
                if (special == null) continue;
                if (result == null) result = new StringBuilder(value.Length + 4);
                if (i > runStart) result.Append(value.Substring(runStart, i - runStart).ToLowerInvariant());
                result.Append(special);
                runStart = i + 1;
            }
            if (result == null) return value.ToLowerInvariant();
            if (runStart < value.Length) result.Append(value.Substring(runStart).ToLowerInvariant());
            return result.ToString();
        }

        private static string SpecialLower(string s, int i)
        {
            var c = s[i];
            switch (c)
            {
                case '\u0130': return "i\u0307";
                case '\u03A3': return IsFinalSigma(s, i) ? "\u03C2" : "\u03C3";
                case '\u1E9E': return "\u00DF";
                case '\u212A': return "k";
                case '\u2126': return "\u03C9";
                case '\u01C5': return "\u01C6";
                case '\u01C8': return "\u01C9";
                case '\u01CB': return "\u01CC";
                case '\u01F2': return "\u01F3";
            }
            // 조지아 Mtavruli U+1C90–1CBA, 1CBD–1CBF → Mkhedruli U+10D0–10FA, 10FD–10FF
            if ((c >= '\u1C90' && c <= '\u1CBA') || (c >= '\u1CBD' && c <= '\u1CBF')) return ((char)(c - 0x0BC0)).ToString();
            // 체로키 U+13A0–13EF → U+AB70–ABBF, 13F0–13F5 → 13F8–13FD
            if (c >= '\u13A0' && c <= '\u13EF') return ((char)(c + 0x97D0)).ToString();
            if (c >= '\u13F0' && c <= '\u13F5') return ((char)(c + 8)).ToString();
            return null;
        }

        private static bool IsFinalSigma(string s, int index)
        {
            var before = index - 1;
            while (before >= 0 && IsCaseIgnorable(s, StartOfCodePoint(s, before))) before = StartOfCodePoint(s, before) - 1;
            if (before < 0 || !IsCased(s, StartOfCodePoint(s, before))) return false;
            var after = index + 1;
            while (after < s.Length && IsCaseIgnorable(s, after)) after += char.IsHighSurrogate(s[after]) && after + 1 < s.Length && char.IsLowSurrogate(s[after + 1]) ? 2 : 1;
            return !(after < s.Length && IsCased(s, after));
        }

        private static int StartOfCodePoint(string s, int index)
        {
            return index > 0 && char.IsLowSurrogate(s[index]) && char.IsHighSurrogate(s[index - 1]) ? index - 1 : index;
        }

        private static bool IsCased(string s, int index)
        {
            var category = CharUnicodeInfo.GetUnicodeCategory(s, index);
            return category == UnicodeCategory.UppercaseLetter || category == UnicodeCategory.LowercaseLetter || category == UnicodeCategory.TitlecaseLetter;
        }

        private static bool IsCaseIgnorable(string s, int index)
        {
            switch (CharUnicodeInfo.GetUnicodeCategory(s, index))
            {
                case UnicodeCategory.NonSpacingMark:
                case UnicodeCategory.EnclosingMark:
                case UnicodeCategory.Format:
                case UnicodeCategory.ModifierLetter:
                case UnicodeCategory.ModifierSymbol:
                    return true;
            }
            switch (s[index])
            {
                case '\'': case '.': case ':': case '\u00B7': case '\u0387': case '\u055F': case '\u05F4':
                case '\u2018': case '\u2019': case '\u2024': case '\u2027': case '\uFE13': case '\uFE52':
                case '\uFE55': case '\uFF07': case '\uFF0E': case '\uFF1A':
                    return true;
            }
            return false;
        }

        // ------------------------------------------------------------------ 중앙 폴더

        /// <summary>
        /// 이 작업공간의 중앙 데이터 폴더(<c>&lt;DataRoot&gt;\workspaces\&lt;slug&gt;-&lt;key&gt;</c>). 만들지 않는다.
        /// 솔루션이 없으면(null · 빈 값 · 공백) <see cref="NoSolutionWorkspace"/> 를 작업공간으로 본다.
        /// </summary>
        public static string WorkspaceDataDir(string solutionDirectory)
        {
            var workspace = string.IsNullOrWhiteSpace(solutionDirectory) ? NoSolutionWorkspace() : solutionDirectory;
            return ResolveWorkspaceFolder(DataRoot(), workspace);
        }

        /// <summary>
        /// 엔진이 이미 만든 폴더를 우선한다: 계산한 <c>&lt;slug&gt;-&lt;key&gt;</c> 가 있으면 그것(<c>workspace.json</c> 의 <c>normalizedRoot</c> 가 다르면 충돌이므로 <c>-2</c> … 로),
        /// 없으면 <c>workspaces\*</c> 에서 <c>normalizedRoot</c> 가 같은 폴더(이름 끝이 <c>-&lt;key&gt;</c> 인 것을 포함)를 찾고, 그래도 없으면 계산한 이름.
        /// 이 열거는 부수효과가 없고 실패해도 계산한 이름으로 물러난다. 데이터 루트가 네트워크(UNC)면 디스크를 건드리지 않는다.
        /// </summary>
        internal static string ResolveWorkspaceFolder(string dataRoot, string workspacePath)
        {
            var normalized = NormalizedWorkspacePath(workspacePath);
            var key = Digest(normalized);
            var parent = Path.Combine(dataRoot, WorkspacesFolderName);
            var computed = Path.Combine(parent, WorkspaceSlug(workspacePath) + "-" + key);
            if (IsNetworkPath(dataRoot)) return computed;
            try
            {
                if (Directory.Exists(computed))
                {
                    for (var n = 1; n <= 9; n++)
                    {
                        var candidate = n == 1 ? computed : computed + "-" + n;
                        if (!Directory.Exists(candidate)) return candidate;
                        if (ManifestMatches(candidate, normalized) != ManifestState.Different) return candidate;
                    }
                    return computed;
                }
                if (!Directory.Exists(parent)) return computed;

                // 폴더가 아직 없을 때만 여기까지 온다. 열거는 비싸서(폴더 4000개에 약 350ms) 프로세스 안에서 같은 작업공간은 한 번만 한다.
                var cacheKey = dataRoot + "|" + normalized;
                string cached;
                if (TryGetCachedFolder(cacheKey, computed, out cached)) return cached;
                var found = ScanForWorkspaceFolder(parent, key, normalized) ?? computed;
                StoreCachedFolder(cacheKey, found);
                return found;
            }
            catch (Exception)
            {
                return computed;
            }
        }

        /// <summary>
        /// <c>workspaces\*</c> 에서 이 작업공간의 폴더를 찾는다. 부수효과 없음. 이름만으로 거르는 1차(이름 끝이 <c>-&lt;key&gt;</c>)는 매니페스트를 읽지 않고도 싸게 끝나고,
        /// 키가 갈리는 드문 경우를 위한 2차(나머지 폴더의 <c>normalizedRoot</c>)는 <see cref="MaxManifestScans"/> 개까지만 읽는다 — 넘으면 계산한 이름으로 진행한다.
        /// </summary>
        private static string ScanForWorkspaceFolder(string parent, string key, string normalized)
        {
            var suffix = "-" + key;
            string byKeySuffix = null;
            var others = new List<string>();
            var listed = 0;
            foreach (var folder in Directory.EnumerateDirectories(parent))
            {
                if (++listed > MaxListedFolders) break;
                var name = Path.GetFileName(folder);
                if (name.EndsWith(suffix, StringComparison.Ordinal) || name.IndexOf(suffix + "-", StringComparison.Ordinal) >= 0)
                {
                    var state = ManifestMatches(folder, normalized);
                    if (state == ManifestState.Same) return folder;
                    if (state == ManifestState.Unknown && byKeySuffix == null) byKeySuffix = folder;
                }
                else
                {
                    others.Add(folder);
                }
            }
            var read = 0;
            foreach (var folder in others)
            {
                if (++read > MaxManifestScans) break;
                if (ManifestMatches(folder, normalized) == ManifestState.Same) return folder;
            }
            return byKeySuffix;
        }

        private sealed class FolderCacheEntry
        {
            public string Folder;
            public long Stamp;
        }

        private static readonly Dictionary<string, FolderCacheEntry> FolderCache = new Dictionary<string, FolderCacheEntry>(StringComparer.OrdinalIgnoreCase);

        /// <summary>찾기 결과를 기억하는 시간. 길면 그 사이 엔진이 만든 다른 이름의 폴더를 놓칠 수 있고, 짧으면 열거가 되풀이된다.</summary>
        internal static int FolderCacheSeconds = 30;

        private static bool TryGetCachedFolder(string cacheKey, string computed, out string folder)
        {
            folder = null;
            FolderCacheEntry entry;
            lock (FolderCache)
            {
                if (!FolderCache.TryGetValue(cacheKey, out entry)) return false;
            }
            var ageSeconds = (Stopwatch.GetTimestamp() - entry.Stamp) / (double)Stopwatch.Frequency;
            if (ageSeconds > FolderCacheSeconds) return false;
            // 찾은 폴더가 지워졌으면 다시 찾는다. 계산한 이름(아직 없음)은 그대로 쓴다.
            if (!string.Equals(entry.Folder, computed, StringComparison.OrdinalIgnoreCase) && !Directory.Exists(entry.Folder)) return false;
            folder = entry.Folder;
            return true;
        }

        private static void StoreCachedFolder(string cacheKey, string folder)
        {
            lock (FolderCache)
            {
                if (FolderCache.Count > 256) FolderCache.Clear();
                FolderCache[cacheKey] = new FolderCacheEntry { Folder = folder, Stamp = Stopwatch.GetTimestamp() };
            }
        }

        /// <summary>시험이 열거를 다시 하게 한다.</summary>
        internal static void ResetWorkspaceFolderCache()
        {
            lock (FolderCache) FolderCache.Clear();
        }

        private enum ManifestState { Unknown, Same, Different }

        private static ManifestState ManifestMatches(string folder, string normalized)
        {
            try
            {
                var file = Path.Combine(folder, WorkspaceManifestName);
                var info = new FileInfo(file);
                if (!info.Exists || info.Length > MaxManifestBytes) return ManifestState.Unknown;
                var token = JObject.Parse(File.ReadAllText(file, Encoding.UTF8))["normalizedRoot"];
                if (token == null || token.Type != JTokenType.String) return ManifestState.Unknown;
                return SameRoot((string)token, normalized) ? ManifestState.Same : ManifestState.Different;
            }
            catch (Exception)
            {
                return ManifestState.Unknown;
            }
        }

        /// <summary>
        /// 저장된 <c>normalizedRoot</c> 와 이쪽 정규 경로가 같은 작업공간인가. 키 계산이 갈리는 드문 경우(최신 유니코드 글자, 세그먼트 끝 점)를 견디려고
        /// 구분자 · 대소문자 · 세그먼트 끝의 점/공백을 접어서 비교한다. 접두 <c>\\?\</c> 경로에는 접기를 적용하지 않는다(글자 그대로 비교, 대소문자만 무시).
        /// </summary>
        internal static bool SameRoot(string stored, string normalized)
        {
            if (stored == null || normalized == null) return false;
            // `\\?\` 접두 경로는 Windows 가 끝 점 · 공백을 지우지 않는 글자 그대로의 경로다 — 접으면 서로 다른 폴더가 한 작업공간이 된다.
            if (stored.StartsWith(@"\\?\", StringComparison.Ordinal) || normalized.StartsWith(@"\\?\", StringComparison.Ordinal))
                return string.Equals(stored.TrimEnd('\\', '/'), normalized.TrimEnd('\\', '/'), StringComparison.OrdinalIgnoreCase);
            var a = FoldRoot(stored);
            var b = FoldRoot(normalized);
            return string.Equals(a, b, StringComparison.OrdinalIgnoreCase);
        }

        private static string FoldRoot(string value)
        {
            var path = JsLower(value).Replace('/', '\\').TrimEnd('\\');
            var segments = path.Split('\\');
            for (var i = 0; i < segments.Length; i++)
            {
                if (i > 0 || segments[i].Length != 2 || segments[i][1] != ':') segments[i] = segments[i].TrimEnd('.', ' ');
            }
            return string.Join("\\", segments);
        }

        private static bool IsNetworkPath(string path)
        {
            return path != null && path.StartsWith(@"\\", StringComparison.Ordinal) && !path.StartsWith(@"\\?\", StringComparison.Ordinal);
        }

        // ------------------------------------------------------------------ 이 호스트의 파일

        /// <summary>
        /// 이 솔루션의 세션 · 조종 · 병합 설정 파일이 사는 중앙 폴더(<c>…\workspaces\&lt;이름&gt;\vs2022</c>). 솔루션 폴더가 아니다. 만들지 않는다.
        /// 솔루션이 없으면 <see cref="NoSolutionWorkspace"/> 로 같은 규칙을 적용한다.
        /// </summary>
        public static string DirectoryFor(string solutionDirectory)
        {
            return Path.Combine(WorkspaceDataDir(solutionDirectory), HostFolderName);
        }

        /// <summary>
        /// 솔루션이 없을 때 엔진이 돌 폴더: <c>&lt;DataRoot&gt;\vs2022\no-solution</c>. 사용자 소유의 중립 폴더이고 앱 데이터 루트 아래라 솔루션/저장소와 무관하다.
        /// </summary>
        public static string NoSolutionWorkspace()
        {
            return Path.Combine(DataRoot(), HostFolderName, "no-solution");
        }

        /// <summary>
        /// 옛 위치(1.7.9 이하): 솔루션이 있으면 <c>&lt;솔루션&gt;\.connect-code</c>, 없으면 <c>&lt;DataRoot&gt;\vs2022\no-solution</c>.
        /// 읽기 호환 — 세션 파일을 한 번 복사해 올 때만 본다.
        /// </summary>
        internal static string LegacyDirectoryFor(string solutionDirectory)
        {
            return string.IsNullOrWhiteSpace(solutionDirectory)
                ? NoSolutionWorkspace()
                : Path.Combine(solutionDirectory, DataFolderName);
        }

        /// <summary>
        /// 엔진이 <b>돌 자리</b>. 솔루션이 없을 때 확장의 설치 폴더로 떨어지지 않게 한다 — QA v54.
        ///
        /// <para>
        /// 종전에는 <c>CliProcess.Start</c> 가 <c>workingDirectory ?? Path.GetDirectoryName(cliPath)</c>
        /// 로 물러났다. <c>cliPath</c> 는 VSIX 안의 <c>out\cli.js</c> 이므로, 솔루션을 열지 않고
        /// 대화를 시작하면 <b>확장 설치 폴더가 곧 작업공간</b>이 됐다. 그 상태에서 <c>--cwd</c> 도
        /// 붙지 않아 엔진의 파일 도구까지 같은 곳을 봤다.
        /// </para>
        /// <para>
        /// 실측(v54): 솔루션 없이 한 번 실행하자 설치 폴더 아래에 <c>out\.connect-code\</c> 와
        /// <c>out\LOG\</c> 가 생겼다. 읽기만 해도 엔진 자신의 파일이 대화에 실리고,
        /// <c>workspaceWrite</c> 권한이면 <b>설치된 엔진을 고칠 수 있다.</b>
        /// </para>
        /// <para>
        /// 1.8.0: 같은 자리를 <see cref="NoSolutionWorkspace"/>(데이터 루트 아래 중립 폴더)로 쓴다. 이 폴더는 엔진의 작업공간 <b>경로</b>일 뿐이고
        /// 세션 · 조종 파일은 <see cref="DirectoryFor"/> 의 중앙 폴더에 있다.
        /// </para>
        /// </summary>
        public static string WorkspaceFor(string solutionDirectory)
        {
            if (!string.IsNullOrWhiteSpace(solutionDirectory)) return solutionDirectory;
            var fallback = NoSolutionWorkspace();
            // 없으면 만든다. 엔진이 여기서 작업공간으로 돈다(프로세스의 작업 디렉터리가 존재해야 한다).
            try { Directory.CreateDirectory(fallback); }
            catch (Exception) { /* 만들지 못해도 경로는 돌려준다 — 엔진이 그 실패를 말한다. */ }
            return fallback;
        }

        /// <summary>
        /// 세션 파일의 중앙 경로. 처음 부를 때 옛 위치(<see cref="LegacyDirectoryFor"/>)의 같은 이름 파일이 있고 중앙에는 없으면 **한 번 복사**한다(<see cref="TryMigrateSessionFile"/>).
        /// 부르는 쪽에서 던지지 않는다.
        /// </summary>
        public static string SessionFile(string solutionDirectory)
        {
            TryMigrateSessionFile(solutionDirectory);
            return Path.Combine(DirectoryFor(solutionDirectory), SessionFileName);
        }

        public static string ControlFile(string solutionDirectory)
        {
            return Path.Combine(DirectoryFor(solutionDirectory), ControlFileName);
        }

        /// <summary>
        /// 화면의 도구 설정과 사용자의 설정 파일을 합친 결과가 놓이는 자리 — Plan 140.
        ///
        /// 세션·조종 파일과 같은 폴더에 둔다. 임시 폴더가 아니라 <b>보이는 곳</b>인 이유:
        /// "화면에서 고친 값이 실제로 무엇이 되었나" 를 사용자가 열어 볼 수 있어야 한다.
        /// 합치는 규칙을 설명으로만 남기면 그것이 맞는지 확인할 방법이 없다.
        /// </summary>
        public static string MergedConfigFile(string solutionDirectory)
        {
            return Path.Combine(DirectoryFor(solutionDirectory), MergedConfigFileName);
        }

        // ------------------------------------------------------------------ 옛 세션 파일 이주

        /// <summary>
        /// 옛 <c>&lt;솔루션&gt;\.connect-code\vs2022-session.json</c> 을 중앙 폴더로 **복사**한다(원본은 지우지 않는다). 복사했으면 true.
        ///
        /// - 중앙에 세션이 이미 있거나 표식(<see cref="MigrationMarkerFileName"/>)이 있으면 하지 않는다 — 한 번만, 멱등. 이후에는 중앙만 읽고 쓴다.
        /// - 임시 파일에 복사한 뒤 <c>File.Move</c>(대상이 있으면 실패)로 놓는다 — 동시에 두 인스턴스가 돌아도 한쪽이 이기고 덮어쓰지 않는다.
        /// - 조종 파일(<c>-control</c>)과 병합 설정(<c>-config</c>)은 복사하지 않는다. 조종 파일은 실행 시작마다 <c>ClearStale</c> 이 지우는 일회성이고, 병합 설정은 실행마다 다시 쓴다
        ///   — 옛 위치에 심어 둔 파일을 채택할 이유가 없다.
        /// - 링크(재해석 지점)인 파일 · 폴더와 상한(512MiB) 초과는 건너뛴다. 어떤 실패도 던지지 않는다(대화는 새로 시작되고 원본은 남는다).
        /// </summary>
        internal static bool TryMigrateSessionFile(string solutionDirectory)
        {
            LastMigrationNote = null;
            try
            {
                var legacyDirectory = LegacyDirectoryFor(solutionDirectory);
                var source = Path.Combine(legacyDirectory, SessionFileName);
                var info = new FileInfo(source);
                // 대부분의 호출은 여기서 끝난다 — 옛 파일이 없으면 중앙 폴더를 찾는 열거도 하지 않는다.
                if (!info.Exists) return false;

                var directory = DirectoryFor(solutionDirectory);
                var target = Path.Combine(directory, SessionFileName);
                var marker = Path.Combine(directory, MigrationMarkerFileName);
                if (File.Exists(target) || File.Exists(marker)) return false;
                if ((info.Attributes & FileAttributes.ReparsePoint) != 0 || (new DirectoryInfo(legacyDirectory).Attributes & FileAttributes.ReparsePoint) != 0)
                {
                    LastMigrationNote = "옛 세션 파일이 링크라서 복사하지 않았습니다. 새 대화로 시작하고 원본은 그대로 둡니다.";
                    return false;
                }
                if (info.Length > MaxMigratedSessionBytes)
                {
                    LastMigrationNote = "옛 세션 파일이 상한을 넘어 복사하지 않았습니다. 새 대화로 시작하고 원본은 그대로 둡니다.";
                    return false;
                }

                Directory.CreateDirectory(directory);
                // 임시 파일 이름은 짧게 — 대상 이름보다 길면 데이터 루트가 긴 곳(약 146자)에서 MAX_PATH 를 먼저 넘어 복사가 조용히 건너뛰어졌다.
                var temp = Path.Combine(directory, ".t" + Guid.NewGuid().ToString("N").Substring(0, 8));
                var copied = false;
                try
                {
                    File.Copy(source, temp, false);
                    try
                    {
                        File.Move(temp, target);
                        copied = true;
                    }
                    catch (IOException)
                    {
                        // 다른 인스턴스가 먼저 놓았다 — 그쪽이 이긴 것으로 두고 덮어쓰지 않는다.
                    }
                }
                finally
                {
                    try { if (File.Exists(temp)) File.Delete(temp); } catch (Exception) { }
                }
                if (!File.Exists(target)) return false;
                WriteMarker(marker, copied);
                return copied;
            }
            catch (Exception ex)
            {
                // 안전한 실패: 대화는 새로 시작되고 원본은 그대로 남는다. 이유는 호출부가 알릴 수 있게 남긴다.
                LastMigrationNote = "옛 세션 파일을 복사하지 못했습니다(" + ex.GetType().Name + "). 새 대화로 시작하고 원본은 그대로 둡니다.";
                return false;
            }
        }

        /// <summary>마지막 <see cref="TryMigrateSessionFile"/> 이 복사하지 않은 이유(복사했거나 할 것이 없으면 null). 스레드마다 따로다.</summary>
        [ThreadStatic]
        internal static string LastMigrationNote;

        private static void WriteMarker(string marker, bool copied)
        {
            try
            {
                var body = new JObject
                {
                    ["migratedFrom"] = "solution-folder",
                    ["file"] = SessionFileName,
                    ["copied"] = copied,
                    ["migratedAt"] = DateTime.UtcNow.ToString("o", CultureInfo.InvariantCulture),
                };
                using (var stream = new FileStream(marker, FileMode.CreateNew, FileAccess.Write, FileShare.Read))
                using (var writer = new StreamWriter(stream, new UTF8Encoding(false)))
                {
                    writer.Write(body.ToString(Newtonsoft.Json.Formatting.Indented));
                }
            }
            catch (Exception)
            {
                // 표식을 못 써도 대화는 이미 복사됐다. 중앙 세션이 있으면 다시 복사하지 않으므로 해가 없다.
            }
        }

        /// <summary>
        /// 경로를 짧고 충돌하지 않는 조각으로. 파일명에 그대로 쓸 수 있어야 하므로 hex 다.
        /// 보안 목적이 아니라 구분 목적이지만, 경로를 되돌릴 수 없게 해 두는 편이 낫다.
        /// </summary>
        public static string Digest(string value)
        {
            using (var sha = SHA256.Create())
            {
                var bytes = sha.ComputeHash(Encoding.UTF8.GetBytes(value ?? string.Empty));
                var sb = new StringBuilder();
                for (var i = 0; i < 8; i++) sb.Append(bytes[i].ToString("x2"));
                return sb.ToString();
            }
        }
    }
}
