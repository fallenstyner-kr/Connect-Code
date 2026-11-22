using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 엔진(`out/cli.js`)을 찾는다 — 기본은 <b>VSIX 에 담긴 번들 하나</b>다 (사용자 결정, 2026-11-04 QA BUG-011).
    ///
    /// 예전에는 솔루션 폴더와 그 조상을 8단계까지 먼저 뒤졌다(Plan 138 D-2). 받은 저장소에 `out/cli.js` 가 있으면 도구 창을 여는 것만으로 그 파일이 실행됐고(실제 DLL 2/2),
    /// 실행에는 API 키까지 넘어갔으며, 평범한 TypeScript 프로젝트의 `out/cli.js` 와도 부딪혔다. 그래서 저장소 파일은 환경변수로 <b>명시했을 때만</b> 쓴다.
    ///
    /// <b>못 찾았을 때 조용히 죽지 않는 것</b>이 이 클래스의 절반이다. 본 경로를 들고 돌아와 창에 적는다. 번들이 없다고 다른 파일로 몰래 대체하지 않는다.
    /// </summary>
    public sealed class EngineLocation
    {
        public string CliPath { get; set; }
        public IReadOnlyList<string> Searched { get; set; }
        public bool Found { get { return !string.IsNullOrEmpty(CliPath); } }
    }

    public static class EngineLocator
    {
        /// <summary>
        /// 개발 중에 저장소 빌드를 물릴 때 저장소 <b>루트</b>를 적는다. 절대 경로만 받는다 — 상대 경로는 VS 의 현재 폴더에 달려 있다.
        /// 적었는데 그 자리에 엔진이 없으면 번들로 넘어가지 않고 실패로 말한다("고쳤는데 안 바뀐다" 를 만들지 않는다).
        /// </summary>
        public const string OverrideVariable = "CONNECT_CODE_ENGINE_ROOT";

        /// <summary>이 확장이 쓰는 엔진 — 번들(이 DLL 옆의 `bin\connect-rust-wrapper.exe`), 환경변수가 있으면 그쪽. (B-3: `out\cli.js` 대신 래퍼 exe — 02 §3 row B-3, 플래그 18종 그대로.)</summary>
        public static EngineLocation LocateBundled()
        {
            return Locate(Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location));
        }

        /// <param name="bundleDirectory">래퍼 exe 를 담은 폴더 (`bin\`). 위로 올라가지 않는다.</param>
        /// <param name="readEnvironment">시험용. 없으면 프로세스 환경변수.</param>
        public static EngineLocation Locate(string bundleDirectory, Func<string, string> readEnvironment = null)
        {
            var searched = new List<string>();
            readEnvironment = readEnvironment ?? Environment.GetEnvironmentVariable;

            var overrideRoot = readEnvironment(OverrideVariable);
            if (!string.IsNullOrWhiteSpace(overrideRoot))
            {
                var root = overrideRoot.Trim();
                // 값이 경로가 아니어도(따옴표 포함 등) 던지지 않는다 — 창을 망가뜨리지 않고 "찾지 못했다" 로 말한다 (독립 검토 C L2).
                try
                {
                    var candidate = Path.Combine(root, "bin", "connect-rust-wrapper.exe"); // B-3: 래퍼 exe — 인자 패스스루 (05 §2.2)
                    searched.Add(candidate);
                    var usable = IsAbsolute(root) && File.Exists(candidate);
                    return new EngineLocation { CliPath = usable ? candidate : null, Searched = searched };
                }
                catch (Exception ex) when (ex is ArgumentException || ex is NotSupportedException || ex is IOException)
                {
                    searched.Add(root + " (경로로 쓸 수 없는 값)");
                    return new EngineLocation { CliPath = null, Searched = searched };
                }
            }

            if (!string.IsNullOrWhiteSpace(bundleDirectory))
            {
                var candidate = Path.Combine(bundleDirectory, "bin", "connect-rust-wrapper.exe"); // B-3: 래퍼 exe (csproj 가 담는 자리 — 02 §3 row B-4)
                searched.Add(candidate);
                if (File.Exists(candidate)) return new EngineLocation { CliPath = candidate, Searched = searched };
            }

            return new EngineLocation { CliPath = null, Searched = searched };
        }

        /// <summary>드라이브 + 구분자 또는 UNC. `C:foo` · `\foo` 는 `IsPathRooted` 를 통과하지만 현재 폴더 · 드라이브에 달려 있다 (독립 검토 C L3).</summary>
        private static bool IsAbsolute(string path)
        {
            if (path.Length >= 3 && char.IsLetter(path[0]) && path[1] == ':' && (path[2] == '\\' || path[2] == '/')) return true;
            return path.StartsWith(@"\\", StringComparison.Ordinal) || path.StartsWith("//", StringComparison.Ordinal);
        }

        /// <summary>창에 그대로 띄울 수 있는 안내문.</summary>
        public static string DescribeFailure(EngineLocation location)
        {
            var lines = new List<string>
            {
                "Connect Code 엔진 래퍼(bin/connect-rust-wrapper.exe)를 찾지 못했습니다.",
                "",
                "다음 경로를 확인했습니다:",
            };
            foreach (var path in location.Searched) lines.Add("  " + path);
            lines.Add("");
            lines.Add("설치가 손상됐을 수 있습니다. 확장을 다시 설치해 주세요.");
            lines.Add("개발 중이면 환경변수 " + OverrideVariable + " 에 빌드한 저장소의 루트(절대 경로)를 지정합니다. 값이 틀렸으면 고치거나 지워 주세요.");
            return string.Join(Environment.NewLine, lines);
        }
    }
}
