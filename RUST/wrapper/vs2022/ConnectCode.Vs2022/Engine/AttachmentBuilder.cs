using System;
using System.Diagnostics;
using System.IO;
using System.Text;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 첨부 파일을 프롬프트로 조립한다 — Plan 163 (QA v50 BUG-021).
    ///
    /// ## 무엇이 잘못됐나
    ///
    /// 웹뷰의 📎 버튼과 이미지 붙여넣기는 <c>promptWithFile</c> 에 <c>files</c> 를 실어
    /// 보낸다. VS Code 호스트는 그것을 조립하는데, <b>이 호스트는 <c>value</c> 만 꺼내고
    /// <c>files</c> 를 쓰는 곳이 한 군데도 없었다.</b>
    ///
    /// 그래서 파일을 붙이고 보내면 화면에는 첨부가 보이는데 모델은 그 파일을 받지 못한 채
    /// "이 파일들을 봐 달라" 는 문장만 받는다. 조용히 틀린 답이 나오는 부류다 — 사용자는
    /// 모델이 파일을 봤다고 믿고 그 답을 신뢰한다.
    ///
    /// ## 규칙을 여기에 옮겨 적지 않는다
    ///
    /// 조립 규칙(예산·이미지 경로·잘림 안내)은 엔진의 <c>withAttachedFiles</c> 에 이미 있고
    /// VS Code 의존이 없다. C# 으로 옮겨 적으면 규칙이 두 벌이 되고, 두 벌은 조용히 갈라진다.
    /// 그래서 CLI 의 <c>ui-attach</c> 를 부른다 — <c>ui-html</c>·<c>ui-init</c> 과 같은 길이다.
    ///
    /// ## 왜 인자가 아니라 파일로 넘기나
    ///
    /// 첨부는 base64 라 수 MB 가 된다. 명령줄 인자로 넘기면 <b>첨부가 클수록 실패</b>하는,
    /// 가장 알아채기 어려운 실패가 된다.
    /// </summary>
    public static class AttachmentBuilder
    {
        /// <summary>조립이 오래 걸릴 이유가 없다 — 로컬 파일 쓰기와 문자열 조립뿐이다.</summary>
        public const int TimeoutMs = 30_000;

        public sealed class Result
        {
            /// <summary>조립에 성공했는가. 실패해도 <see cref="Prompt"/> 는 비어 있지 않다.</summary>
            public bool Ok { get; set; }
            /// <summary>실행에 쓸 프롬프트. 실패하면 원래 프롬프트 그대로다.</summary>
            public string Prompt { get; set; }
            /// <summary>실패했을 때 화면에 낼 한 줄. 성공이면 null.</summary>
            public string Problem { get; set; }
        }

        /// <summary>
        /// <paramref name="filesJson"/> 은 웹뷰가 보낸 <c>files</c> 배열의 JSON 이다.
        ///
        /// 실패하면 <b>조용히 넘어가지 않는다.</b> 첨부 없이 실행하더라도 그 사실을 화면이
        /// 말해야 한다 — 말하지 않으면 고치려던 결함과 같은 상태가 된다.
        /// </summary>
        public static Result Build(string cliPath, string workspaceRoot, string prompt, string filesJson, string apiKey, string configFile)
        {
            var fallback = new Result { Ok = false, Prompt = prompt };
            if (string.IsNullOrWhiteSpace(filesJson))
            {
                fallback.Ok = true;
                return fallback;
            }

            // B-3: Rust 래퍼 exe 면 NodeLocator 없이 직접 실행한다.
            string fileName;
            if (CliProcess.IsExecutableWrapper(cliPath))
            {
                fileName = cliPath;
            }
            else
            {
                // Plan 168 §14: 실행(`CliProcess`)과 같은 Node — 같은 설정 파일로 판정한다.
                var node = NodeLocator.LocateFor(configFile);
                if (!node.Found)
                {
                    fallback.Problem = NodeLocator.DescribeFailure(node);
                    return fallback;
                }
                fileName = node.Path;
            }

            string inputPath = null;
            try
            {
                inputPath = Path.Combine(Path.GetTempPath(), "connect-attach-" + Guid.NewGuid().ToString("N") + ".json");
                var payload = new StringBuilder();
                payload.Append("{\"prompt\":").Append(Newtonsoft.Json.JsonConvert.ToString(prompt ?? string.Empty))
                       .Append(",\"files\":").Append(filesJson).Append('}');
                File.WriteAllText(inputPath, payload.ToString(), new UTF8Encoding(false));

                var info = new ProcessStartInfo
                {
                    FileName = fileName,
                    // 실행 경로와 같은 규칙 — 솔루션이 없어도 설치 폴더에서 돌지 않는다 (QA v54).
                    Arguments = CliProcess.BuildAttachArguments(cliPath, inputPath, SessionPaths.WorkspaceFor(workspaceRoot), configFile),
                    WorkingDirectory = SessionPaths.WorkspaceFor(workspaceRoot),
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    StandardOutputEncoding = new UTF8Encoding(false),
                    StandardErrorEncoding = new UTF8Encoding(false),
                };
                info.EnvironmentVariables["NO_COLOR"] = "1";
                // 첨부는 중앙 데이터 폴더에 쓰인다 — 실행(CliProcess)과 같은 루트를 명시적으로 준다.
                SessionPaths.ApplyEngineEnvironment(info);
                // 실행과 같은 통로로 키를 준다. 조립 자체는 키를 쓰지 않지만, 설정 파일이
                // provider 를 물고 있으면 설정을 읽는 단계에서 필요할 수 있다.
                if (!string.IsNullOrWhiteSpace(apiKey))
                    info.EnvironmentVariables[Options.CredentialStore.EnvironmentVariable] = apiKey.Trim();

                using (var process = new Process { StartInfo = info })
                {
                    var stdout = new StringBuilder();
                    var stderr = new StringBuilder();
                    process.OutputDataReceived += (s, e) => { if (e.Data != null) stdout.AppendLine(e.Data); };
                    process.ErrorDataReceived += (s, e) => { if (e.Data != null) stderr.AppendLine(e.Data); };
                    process.Start();
                    process.BeginOutputReadLine();
                    process.BeginErrorReadLine();
                    if (!process.WaitForExit(TimeoutMs))
                    {
                        try { process.Kill(); } catch (Exception) { }
                        fallback.Problem = "첨부를 준비하는 데 시간이 너무 걸렸습니다(" + (TimeoutMs / 1000) + "초).";
                        return fallback;
                    }
                    if (process.ExitCode != 0)
                    {
                        fallback.Problem = "첨부를 준비하지 못했습니다: " + stderr.ToString().Trim();
                        return fallback;
                    }
                    var built = ReadPrompt(stdout.ToString());
                    if (built == null)
                    {
                        fallback.Problem = "첨부 준비 결과를 읽지 못했습니다.";
                        return fallback;
                    }
                    return new Result { Ok = true, Prompt = built };
                }
            }
            catch (Exception ex)
            {
                fallback.Problem = "첨부를 준비하지 못했습니다: " + ex.Message;
                return fallback;
            }
            finally
            {
                // 첨부 본문이 담긴 임시 파일이다. 남겨 두지 않는다.
                try { if (inputPath != null && File.Exists(inputPath)) File.Delete(inputPath); } catch (IOException) { }
            }
        }

        /// <summary>`{"type":"attachedPrompt","prompt":"…"}` 한 줄에서 프롬프트를 꺼낸다.</summary>
        private static string ReadPrompt(string stdout)
        {
            if (string.IsNullOrWhiteSpace(stdout)) return null;
            foreach (var line in stdout.Split('\n'))
            {
                var trimmed = line.Trim();
                if (trimmed.Length == 0 || trimmed[0] != '{') continue;
                try
                {
                    var obj = Newtonsoft.Json.Linq.JObject.Parse(trimmed);
                    if ((string)obj["type"] == "attachedPrompt") return (string)obj["prompt"];
                }
                catch (Exception) { /* 진단 줄이 섞일 수 있다 — 다음 줄을 본다 */ }
            }
            return null;
        }
    }
}
