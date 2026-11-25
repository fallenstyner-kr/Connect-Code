using System;
using System.Diagnostics;
using System.IO;
using System.Text;
using ConnectCode.Vs2022.Engine;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 연결 확인 — Plan 136 D-5.
    ///
    /// <b>판정을 새로 만들지 않는다.</b> CLI 의 `doctor` 가 이미 엔드포인트 도달 여부와
    /// 모델 목록 일치까지 본다(`describeReachableProvider` — 설정한 모델이 서버 목록에
    /// 없으면 그 사실을 말한다). 별도로 만들면 두 판정이 갈리고, 그때 어느 쪽이 옳은지
    /// 알 수 없게 된다.
    /// </summary>
    public static class ConnectionTest
    {
        /// <summary>doctor 가 오래 걸릴 이유가 없다. 죽은 포트를 찌를 때가 가장 느린데 그것도 프로브 타임아웃이 있다.</summary>
        public const int TimeoutMs = 60_000;

        public sealed class Result
        {
            public bool Ran { get; set; }
            public int ExitCode { get; set; }
            public string Output { get; set; }
        }

        public static Result Run(string cliPath, EngineSettings settings, string apiKey, string workingDirectory, string configFile = null)
        {
            return Execute(CliProcess.BuildDoctorArguments(cliPath, settings, configFile), apiKey, workingDirectory, cliPath, configFile);
        }

        /// <summary>
        /// 서버가 제공하는 모델 이름을 받아 <see cref="ModelCatalog"/> 에 적는다 — Plan 161.
        ///
        /// 연결 확인이 도는 김에 함께 한다. 드롭다운이 열릴 때 서버에 물으면 서버가 느리거나
        /// 죽어 있을 때 VS 가 통째로 멈춘다 — 목록을 보여 주려다 편집기를 세우는 셈이다.
        ///
        /// 실패하면 <b>아무것도 적지 않는다.</b> 옛 목록을 새 것처럼 두면 사용자가 지금은
        /// 없는 모델을 고르고, 그 실패를 옵션 화면과 잇지 못한다.
        /// </summary>
        public static void RefreshModelCatalog(string cliPath, EngineSettings settings, string apiKey, string workingDirectory, string configFile = null)
        {
            var result = Execute(CliProcess.BuildModelsArguments(cliPath, settings, configFile), apiKey, workingDirectory, cliPath, configFile);
            if (!result.Ran || result.ExitCode != 0) return;
            ModelCatalog.Save((result.Output ?? string.Empty).Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries));
        }

        private static Result Execute(string arguments, string apiKey, string workingDirectory, string cliPath, string configFile)
        {
            // Plan 143: 연결 확인도 같은 길을 탄다. 여기만 이름으로 띄우면 "확인은 되는데
            // 실행은 안 된다"(또는 그 반대)가 되고, 그때 어느 쪽을 믿을지 알 수 없다.
            // Plan 168 §14: 실행과 같은 Node — 같은 설정 파일로 판정한다.
            // Rust 래퍼 exe 가 엔진이면 Node 없이 그 exe 를 직접 실행한다 (인자에도 cli.js 경로가 들어가지 않는다 —
            // CliProcess.BuildDoctorArguments 와 같은 규칙). 그렇지 않으면 종전대로 번들 Node 로 cli.js 를 돌린다.
            string fileName;
            if (Engine.CliProcess.IsExecutableWrapper(cliPath))
            {
                fileName = cliPath;
            }
            else
            {
                var node = Engine.NodeLocator.LocateFor(configFile);
                if (!node.Found)
                {
                    return new Result { Ran = false, ExitCode = -1, Output = Engine.NodeLocator.DescribeFailure(node) };
                }
                fileName = node.Path;
            }
            var info = new ProcessStartInfo
            {
                FileName = fileName,
                Arguments = arguments,
                WorkingDirectory = workingDirectory ?? Path.GetDirectoryName(cliPath),
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = new UTF8Encoding(false),
                StandardErrorEncoding = new UTF8Encoding(false),
            };
            info.EnvironmentVariables["NO_COLOR"] = "1";
            // 실행과 같은 데이터 루트를 본다(엔진이 홈을 따로 계산하지 않게).
            Engine.SessionPaths.ApplyEngineEnvironment(info);
            // 실행과 같은 통로로 키를 준다 — 확인은 통과하는데 실행은 실패하는 일이 없어야 한다.
            if (!string.IsNullOrWhiteSpace(apiKey))
                info.EnvironmentVariables[CredentialStore.EnvironmentVariable] = apiKey.Trim();

            var output = new StringBuilder();
            try
            {
                using (var process = new Process { StartInfo = info })
                {
                    process.OutputDataReceived += (s, e) => { if (e.Data != null) output.AppendLine(e.Data); };
                    process.ErrorDataReceived += (s, e) => { if (e.Data != null) output.AppendLine(e.Data); };
                    process.Start();
                    process.BeginOutputReadLine();
                    process.BeginErrorReadLine();
                    if (!process.WaitForExit(TimeoutMs))
                    {
                        try { process.Kill(); } catch (Exception) { }
                        return new Result { Ran = false, ExitCode = -1, Output = "시간이 초과됐습니다(" + (TimeoutMs / 1000) + "초). 엔드포인트가 응답하지 않는지 확인하세요." + Environment.NewLine + output };
                    }
                    return new Result { Ran = true, ExitCode = process.ExitCode, Output = output.ToString() };
                }
            }
            catch (Exception ex)
            {
                // node 가 PATH 에 없는 것이 가장 흔한 실패다. 그 사실을 그대로 말한다.
                return new Result { Ran = false, ExitCode = -1, Output = "엔진을 실행하지 못했습니다: " + ex.Message };
            }
        }

        /// <summary>화면에 낼 한 줄 요약. 실패했을 때 무엇이 왜 실패했는지 말해야 한다(수용 기준 5).</summary>
        public static string Summarize(Result result)
        {
            if (result == null) return "확인하지 못했습니다.";
            if (!result.Ran) return result.Output;
            return (result.ExitCode == 0 ? "연결 확인 완료" : "연결 확인 실패 (종료 코드 " + result.ExitCode + ")")
                   + Environment.NewLine + Environment.NewLine + result.Output;
        }
    }
}
