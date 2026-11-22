using System;
using System.Collections.Generic;
using System.IO;
using System.Text;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// Node.js 실행 파일을 찾는다 — Plan 143.
    ///
    /// ## 왜 필요했나
    ///
    /// 세 자리(`CliProcess`·`UiHtmlLoader`·`ConnectionTest`)가 `FileName = "node"` 로 프로세스를
    /// 띄웠다. PATH 에 node 가 없으면 `Win32Exception` 이 나고, 사용자가 보는 것은 이랬다:
    ///
    ///   "엔진을 실행하지 못했습니다: 지정된 파일을 찾을 수 없습니다"
    ///
    /// **그 문장은 엔진을 가리킨다** — 방금 `npm run compile` 로 성공적으로 빌드한 그것을.
    /// Node.js 는 한 글자도 나오지 않는다. 실측으로 확인한 문장이다.
    ///
    /// 그리고 이것은 드문 일이 아니다. VS 는 **실행될 때의 PATH 를 물려받는다.** VS 를 띄운
    /// 뒤에 Node 를 설치했거나, 설치 관리자가 PATH 를 사용자 범위에만 넣었거나, nvm 으로
    /// 버전을 바꾼 사용자는 전부 여기로 떨어진다.
    ///
    /// ## 무엇을 하나
    ///
    /// PATH 를 먼저 보고, 없으면 **흔한 설치 위치**를 본다. 찾으면 그 <b>전체 경로</b>를
    /// 쓴다 — 이름으로 띄우는 것과 달리, PATH 가 비어 있어도 동작한다. 그래서 이 클래스는
    /// 메시지를 고치는 것에 그치지 않고 <b>실패 자체를 없앤다.</b>
    ///
    /// 못 찾으면 <b>Node.js 를 이름으로 말하고 어디를 봤는지 적는다.</b> 이 저장소의
    /// `EngineLocator.DescribeFailure` 와 같은 규율이다 — 찾지 못한 것은 "어디를 봤는지" 를
    /// 함께 말해야 사용자가 다음에 무엇을 할지 안다.
    ///
    /// ## Plan 164 — 담아 온 런타임이 마지막 후보다
    ///
    /// 위의 안내는 **사용자에게 설치를 시키는 것**이었고, 세 호스트 중 VS2022 만 그것을
    /// 요구했다(VS Code 는 확장 호스트에 Node 가 있고, 데스크톱은 Electron 을 동봉한다).
    /// 이제 VSIX 가 공식 Node 를 함께 담고, 이 탐색의 **맨 끝**에 그 자리를 둔다.
    ///
    /// 끝에 두는 것이 핵심이다. 앞에 두면 nvm 으로 고른 버전 대신 담아 온 것으로 돌게 되고,
    /// 그것은 위 머리말이 피하려던 바로 그 일이다. 끝에 두면 <b>Node 가 있는 사람의 동작은
    /// 한 글자도 바뀌지 않고</b>, 없는 사람만 건진다.
    ///
    /// ## Plan 168 §14 (Plan 166 Q-6) — 컨텍스트 저장소가 켜졌을 때만의 예외
    ///
    /// <c>requireSqlite</c> 가 참이면(설정 <c>connectCode.contextStore.enabled</c> 가 켜져 있으면) 후보마다
    /// <c>node:sqlite</c> · FTS5 · trigram · <c>isTransaction</c> · <c>backup</c> 을 한 번 확인하고, 안 되는 후보는 건너뛴다
    /// (PATH → 흔한 설치 위치 → 번들). 이것이 Plan 143 D-2 "PATH 우선" 의 유일한 예외다.
    /// 확인 결과는 실행 파일 경로 · 수정 시각 · 크기를 열쇠로 캐시한다(<c>%LOCALAPPDATA%\ConnectCode\node-sqlite-cache.json</c>).
    /// 어느 후보도 되지 않으면 <b>처음 찾은 Node 로 돈다</b> — 저장소만 꺼지고 실행은 막지 않는다(엔진이 이유를 말한다).
    /// <c>requireSqlite</c> 가 거짓이면(사용자가 저장소를 끈 경우) 순서도 확인도 예전과 한 글자도 다르지 않다. 1.7.3 부터 설치 기본값이
    /// 켜짐이라 키가 없는 설정도 참으로 읽는다(<see cref="Options.ConfigFile.ContextStoreEnabled"/>, 2026-10-28 갭 보고서 #6).
    ///
    /// 로그 계약: 계측 없음 — 확인 결과는 캐시 파일(경로 · 판정만)에만 남는다. 확인 실패는 "쓸 수 없음" 으로 읽는다(무해).
    /// </summary>
    public static class NodeLocator
    {
        public sealed class Result
        {
            public bool Found { get; set; }
            /// <summary>찾았으면 실행 파일의 전체 경로. 못 찾았으면 null.</summary>
            public string Path { get; set; }
            /// <summary>어디를 봤는지. 실패 메시지가 이것을 싣는다.</summary>
            public IReadOnlyList<string> Searched { get; set; }
            /// <summary>
            /// Plan 168: <c>requireSqlite</c> 로 찾을 때 고른 Node 가 컨텍스트 저장소를 쓸 수 있는가. 아무 후보도 안 되면 거짓이고
            /// 그때 <c>Path</c> 는 처음 찾은 Node 다. <c>requireSqlite</c> 가 거짓이면 확인하지 않았으므로 null.
            /// </summary>
            public bool? SqliteCapable { get; set; }
        }

        public const string ExecutableName = "node.exe";

        /// <summary>
        /// 컨텍스트 저장소 설정을 반영해 찾는다 — 호출부 넷(<c>CliProcess</c> · <c>UiHtmlLoader</c> · <c>ConnectionTest</c> ·
        /// <c>AttachmentBuilder</c>)이 같은 규칙을 쓰게 한 곳에 둔다. <paramref name="configFile"/> 은 엔진에 <c>--config</c> 로
        /// 넘길 바로 그 파일이다(넘겨주기 파일 + 화면 도구 설정의 병합 결과).
        /// </summary>
        /// <param name="contextStoreDisabled">
        /// 엔진에 <c>--context-store-disabled</c> 를 넘기는 실행인가(솔루션 없음 — <see cref="CliProcess"/>). 그러면 설정과 무관하게
        /// 저장소를 쓰지 않으므로 <c>node:sqlite</c> 를 요구하지 않는다 — 엔진과 같은 조건으로 판정한다(2026-10-28 리뷰 L3).
        /// </param>
        public static Result LocateFor(string configFile, bool contextStoreDisabled = false)
        {
            return Locate(requireSqlite: !contextStoreDisabled && Options.ConfigFile.ContextStoreEnabled(configFile));
        }

        /// <summary>
        /// Plan 168: 이 Node 가 컨텍스트 저장소를 쓸 수 있는가 — 엔진의 능력 검사(§5.1)와 같은 항목. 한 번 실행, 5초 상한.
        /// 결과는 경로 · 수정 시각 · 크기를 열쇠로 캐시한다. 어떤 실패도 "쓸 수 없음" 이다. 단 **확정된 판정**(확인 스크립트의 종료 코드
        /// 0 · 1 · 2)만 캐시한다 — 시간 초과 · 실행 실패(백신 검사 · 일시적 부하)를 캐시하면 그 Node 를 영영 "못 씀" 으로 본다(리뷰 권장 13).
        /// </summary>
        public static bool ProbeSqlite(string nodePath)
        {
            string key;
            try
            {
                var info = new FileInfo(nodePath);
                key = nodePath + "|" + info.LastWriteTimeUtc.Ticks + "|" + info.Length;
            }
            catch (Exception)
            {
                return false;
            }
            var cached = SqliteProbeCache.Read(key);
            if (cached.HasValue) return cached.Value;
            var exitCode = RunSqliteProbe(nodePath);
            if (exitCode.HasValue && exitCode.Value >= 0 && exitCode.Value <= 2) SqliteProbeCache.Write(key, exitCode.Value == 0);
            return exitCode == 0;
        }

        /// <summary>
        /// 확인 스크립트 — 큰따옴표가 없게 쓴다(명령줄 인자에 그대로 들어간다). SQL 은 템플릿 문자열로 감싼다.
        /// </summary>
        public const string SqliteProbeScript =
            "try{const s=require('node:sqlite');const D=s.DatabaseSync||s.Database;const d=new D(':memory:');"
            + "d.exec(`CREATE VIRTUAL TABLE a USING fts5(x)`);d.exec(`CREATE VIRTUAL TABLE b USING fts5(x, tokenize='trigram')`);"
            + "if(typeof d.isTransaction!=='boolean'||typeof s.backup!=='function'){process.exit(2)}d.close();process.exit(0)}catch(e){process.exit(1)}";

        /// <summary>확인 스크립트의 종료 코드. 시간 초과 · 실행 실패는 null(판정 없음).</summary>
        private static int? RunSqliteProbe(string nodePath)
        {
            try
            {
                var info = new System.Diagnostics.ProcessStartInfo
                {
                    FileName = nodePath,
                    Arguments = "-e \"" + SqliteProbeScript + "\"",
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                };
                using (var process = System.Diagnostics.Process.Start(info))
                {
                    if (process == null) return null;
                    if (!process.WaitForExit(5000))
                    {
                        try { process.Kill(); } catch (Exception) { /* 이미 끝났다 */ }
                        return null;
                    }
                    return process.ExitCode;
                }
            }
            catch (Exception)
            {
                return null;
            }
        }

        /// <summary>
        /// 찾는다. 환경 조회를 주입받는 것은 <b>시험을 위해서</b>다 — 이 머신에는 Node 가
        /// 설치돼 있으므로, 주입 없이는 "없을 때" 갈래를 영영 재지 못한다.
        /// </summary>
        /// <param name="readEnvironment">환경변수 읽기. 주지 않으면 실제 환경.</param>
        /// <param name="fileExists">파일 존재 확인. 주지 않으면 실제 파일계.</param>
        /// <param name="bundledRuntimeDirectory">
        /// VSIX 가 담아 온 런타임이 있는 폴더. 주지 않으면 이 어셈블리 옆의 <c>Runtime</c>.
        /// 시험이 주입한다 — 시험 출력 폴더에는 런타임이 없기 때문이다.
        /// </param>
        public static Result Locate(Func<string, string> readEnvironment = null, Func<string, bool> fileExists = null,
            string bundledRuntimeDirectory = null, bool requireSqlite = false, Func<string, bool> sqliteProbe = null)
        {
            var env = readEnvironment ?? Environment.GetEnvironmentVariable;
            var exists = fileExists ?? File.Exists;
            var searched = new List<string>();
            var probe = sqliteProbe ?? ProbeSqlite;
            string firstFound = null;

            foreach (var candidate in Candidates(env, bundledRuntimeDirectory ?? DefaultBundledDirectory()))
            {
                searched.Add(candidate);
                if (!exists(candidate)) continue;
                if (!requireSqlite) return new Result { Found = true, Path = candidate, Searched = searched };
                // Plan 168 §14: 저장소가 켜져 있으면 node:sqlite 를 쓸 수 있는 후보만 고른다(PATH → 설치 위치 → 번들).
                if (firstFound == null) firstFound = candidate;
                if (probe(candidate)) return new Result { Found = true, Path = candidate, Searched = searched, SqliteCapable = true };
            }
            // 쓸 수 있는 후보가 없으면 처음 찾은 Node 로 돈다 — 저장소만 꺼지고 실행은 막지 않는다.
            if (firstFound != null) return new Result { Found = true, Path = firstFound, Searched = searched, SqliteCapable = false };
            return new Result { Found = false, Path = null, Searched = searched, SqliteCapable = requireSqlite ? (bool?)false : null };
        }

        /// <summary>
        /// VSIX 가 담아 온 런타임의 자리 — 어셈블리 옆 <c>Runtime\</c> (Plan 164).
        /// <see cref="EngineLocator"/> 가 엔진을 어셈블리 옆 <c>out\</c> 에서 찾는 것과 같은 규칙이다.
        /// </summary>
        public static string DefaultBundledDirectory()
        {
            try
            {
                var dir = System.IO.Path.GetDirectoryName(typeof(NodeLocator).Assembly.Location);
                return string.IsNullOrEmpty(dir) ? null : System.IO.Path.Combine(dir, "Runtime");
            }
            catch (Exception)
            {
                // 어셈블리 위치를 못 읽는 호스팅 형태가 있다. 번들이 없는 것과 같게 다룬다.
                return null;
            }
        }

        /// <summary>
        /// 볼 곳을 순서대로. PATH 가 먼저다 — 사용자가 고른 버전(nvm 등)이 그 앞에 있고,
        /// 고정 경로를 먼저 보면 <b>사용자가 고른 것과 다른 Node 로 돌게 된다.</b>
        /// </summary>
        private static IEnumerable<string> Candidates(Func<string, string> env, string bundledRuntimeDirectory)
        {
            var path = env("PATH") ?? string.Empty;
            foreach (var part in path.Split(';'))
            {
                var trimmed = part.Trim().Trim('"');
                if (trimmed.Length == 0) continue;
                string combined;
                // PATH 에는 사람이 손으로 넣은 잘못된 항목이 섞인다. 한 줄 때문에 탐색 전체가
                // 죽지 않도록 건너뛴다.
                try { combined = System.IO.Path.Combine(trimmed, ExecutableName); }
                catch (ArgumentException) { continue; }
                yield return combined;
            }

            // PATH 에 없을 때의 흔한 설치 위치. 설치 관리자가 PATH 를 갱신했어도 **이미 떠 있는
            // VS 는 그것을 모른다** — 이 목록이 그 경우를 건진다.
            foreach (var variable in new[] { "ProgramFiles", "ProgramW6432", "ProgramFiles(x86)", "LOCALAPPDATA" })
            {
                var root = env(variable);
                if (string.IsNullOrWhiteSpace(root)) continue;
                yield return System.IO.Path.Combine(root, "nodejs", ExecutableName);
                yield return System.IO.Path.Combine(root, "Programs", "nodejs", ExecutableName);
            }

            /*
             * VSIX 가 담아 온 런타임 — **맨 마지막이다** (Plan 164).
             *
             * 순서가 이 기능의 절반이다. 앞에 두면 사용자가 nvm 으로 고른 버전 대신 우리가
             * 담은 것으로 돌게 되고, 그것은 이 클래스가 처음부터 피하려던 일이다(위 머리말).
             * 뒤에 두면 **시스템 Node 가 있는 사람의 동작은 한 글자도 바뀌지 않고**, 없는
             * 사람만 건진다.
             */
            if (!string.IsNullOrWhiteSpace(bundledRuntimeDirectory))
            {
                string bundled;
                try { bundled = System.IO.Path.Combine(bundledRuntimeDirectory, ExecutableName); }
                catch (ArgumentException) { yield break; }
                yield return bundled;
            }
        }

        /// <summary>
        /// 못 찾았을 때 사람에게 할 말. <b>Node.js 를 이름으로 말한다</b> — 그러지 않으면
        /// 사용자가 엔진을 의심하며 엉뚱한 곳을 고친다.
        /// </summary>
        public static string DescribeFailure(Result result)
        {
            var sb = new StringBuilder();
            sb.Append("Node.js 를 찾지 못했습니다. CONNECT Code 엔진은 Node 로 실행됩니다.");
            sb.Append(Environment.NewLine).Append(Environment.NewLine);
            sb.Append("Node.js LTS 를 설치한 뒤 Visual Studio 를 다시 시작하세요 — ");
            sb.Append("이미 떠 있는 Visual Studio 는 설치 관리자가 바꾼 PATH 를 알지 못합니다.");
            if (result != null && result.Searched != null && result.Searched.Count > 0)
            {
                sb.Append(Environment.NewLine).Append(Environment.NewLine).Append("다음을 확인했습니다:");
                // 전부 적으면 PATH 항목 수십 개가 쏟아진다. 앞뒤만 보여 주고 수를 말한다.
                var shown = 0;
                foreach (var item in result.Searched)
                {
                    if (shown++ >= 8) break;
                    sb.Append(Environment.NewLine).Append("  ").Append(item);
                }
                if (result.Searched.Count > 8)
                {
                    sb.Append(Environment.NewLine).Append("  … 외 ").Append(result.Searched.Count - 8).Append("곳");
                }
            }
            return sb.ToString();
        }

        /// <summary>
        /// 프로세스를 띄울 때 쓸 이름. 찾았으면 전체 경로, 못 찾았으면 <c>node</c>.
        ///
        /// 못 찾았을 때도 이름을 돌려주는 이유: 이 탐색이 놓치는 설치 방식이 있을 수 있고
        /// (PATH 를 프로세스 실행 직전에 바꾸는 래퍼 등), 그때는 <b>예전처럼 동작하는 편</b>이
        /// 낫다. 새 코드가 옛 경로를 막지 않게 한다.
        /// </summary>
        public static string ExecutableOrFallback(Result result)
        {
            return result != null && result.Found ? result.Path : "node";
        }
    }

    /// <summary>
    /// Node 별 <c>node:sqlite</c> 확인 결과의 캐시 — Plan 168 §14. <c>%LOCALAPPDATA%\ConnectCode\node-sqlite-cache.json</c>.
    /// 열쇠는 실행 파일 경로 · 수정 시각 · 크기라 Node 를 바꾸면 다시 확인한다. 읽기 · 쓰기 실패는 "캐시 없음" 이다.
    /// </summary>
    internal static class SqliteProbeCache
    {
        /// <summary>시험이 캐시 위치를 바꾼다. null 이면 기본 위치.</summary>
        internal static string PathOverride { get; set; }

        private static string CachePath()
        {
            if (!string.IsNullOrEmpty(PathOverride)) return PathOverride;
            var root = Environment.GetEnvironmentVariable("LOCALAPPDATA");
            return string.IsNullOrWhiteSpace(root) ? null : System.IO.Path.Combine(root, "ConnectCode", "node-sqlite-cache.json");
        }

        internal static bool? Read(string key)
        {
            try
            {
                var file = CachePath();
                if (file == null || !File.Exists(file)) return null;
                var root = Newtonsoft.Json.Linq.JObject.Parse(File.ReadAllText(file, Encoding.UTF8));
                var token = root[key];
                return token != null && token.Type == Newtonsoft.Json.Linq.JTokenType.Boolean ? (bool)token : (bool?)null;
            }
            catch (Exception)
            {
                return null;
            }
        }

        internal static void Write(string key, bool capable)
        {
            try
            {
                var file = CachePath();
                if (file == null) return;
                var dir = System.IO.Path.GetDirectoryName(file);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                Newtonsoft.Json.Linq.JObject root;
                try { root = File.Exists(file) ? Newtonsoft.Json.Linq.JObject.Parse(File.ReadAllText(file, Encoding.UTF8)) : new Newtonsoft.Json.Linq.JObject(); }
                catch (Exception) { root = new Newtonsoft.Json.Linq.JObject(); }
                root[key] = capable;
                File.WriteAllText(file, root.ToString(Newtonsoft.Json.Formatting.Indented), new UTF8Encoding(false));
            }
            catch (Exception)
            {
                // 캐시는 최적화일 뿐이다 — 쓰지 못하면 다음에 다시 확인한다.
            }
        }
    }
}
