using System;
using System.Collections.Generic;
using System.IO;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>프롬프트가 <see cref="PromptFile.MaxChars"/> 를 넘었다. 메시지를 그대로 화면에 쓴다.</summary>
    public sealed class PromptTooLongException : InvalidOperationException
    {
        public PromptTooLongException(string message) : base(message) { }
    }

    /// <summary>
    /// 프롬프트를 명령줄 대신 파일로 넘긴다 — 2026-11-04 QA BUG-010.
    ///
    /// Windows 명령줄은 약 32K자가 끝이다. 33000자 프롬프트 · 40KB 첨부가 "파일 이름이나 확장명이 너무 깁니다" 로 실행되지 않았고(실제 DLL 4/4),
    /// 환경변수도 같은 길이 제한이 있다. 길이와 상관없이 언제나 이 길로 보낸다 — 길 하나면 매 실행이 그 길을 시험하고, 프롬프트가 프로세스 목록에도
    /// 남지 않으며, `--help` 로 시작하는 글이 플래그로 읽혀 거부되지도 않는다.
    ///
    /// 프롬프트에는 사용자가 붙여 넣은 비밀이 들어 있을 수 있어 현재 사용자만 읽게 만들고, 작업공간 밖(임시 폴더)에 둔다. 지우는 것은 <see cref="CliProcess"/> 다.
    /// VS 가 도중에 죽어 남은 파일은 다음에 쓸 때 하루가 지난 것부터 치운다.
    /// </summary>
    public static class PromptFile
    {
        /// <summary>
        /// 실행을 받아 줄 수 있는 입력의 상한. 모델 컨텍스트로 들어갈 수 있는 양은 엔진의 전송 전 검사가 따로 본다 — 이것은 잘못 붙여 넣은 수백 MB 로 VS 와 디스크를
        /// 힘들게 하지 않기 위한 바닥이다(엔진의 `MAX_PROMPT_FILE_BYTES` 안에 들어가는 값).
        /// </summary>
        public const int MaxChars = 16000000;

        private static string Folder { get { return Path.Combine(Path.GetTempPath(), "connect-code-prompts"); } }

        public static string DescribeTooLong(int chars)
        {
            return "입력이 너무 깁니다(" + chars.ToString("N0") + "자, 상한 " + MaxChars.ToString("N0") + "자). 글을 줄여 주세요. 큰 파일은 첨부로 보내면 엔진이 필요한 만큼만 싣습니다.";
        }

        /// <summary>새 파일에 쓰고 경로를 돌려준다. 상한을 넘으면 <see cref="PromptTooLongException"/>, 쓰기 실패는 그대로 던진다.</summary>
        public static string Write(string prompt)
        {
            var text = prompt ?? string.Empty;
            if (text.Length > MaxChars) throw new PromptTooLongException(DescribeTooLong(text.Length));
            Directory.CreateDirectory(Folder);
            SweepAbandoned();
            var path = Path.Combine(Folder, "prompt-" + Guid.NewGuid().ToString("N") + ".txt");
            var security = new FileSecurity();
            // 상속을 끊고 현재 사용자만 허용한다. 임시 폴더의 상속 권한이 넓게 잡힌 PC 에서도 같은 결과가 되게.
            security.SetAccessRuleProtection(true, false);
            security.AddAccessRule(new FileSystemAccessRule(WindowsIdentity.GetCurrent().User, FileSystemRights.FullControl, AccessControlType.Allow));
            // UTF-8 without BOM. `FileShare.Read` — 쓰고 닫은 뒤에 엔진이 읽으므로 겹치지 않지만, 쓰는 동안 다른 쓰기를 막는다.
            using (var stream = new FileStream(path, FileMode.CreateNew, FileSystemRights.Write, FileShare.Read, 4096, FileOptions.None, security))
            {
                var bytes = new UTF8Encoding(false).GetBytes(text);
                stream.Write(bytes, 0, bytes.Length);
            }
            return path;
        }

        /// <summary>실패해도 던지지 않는다 — 실행 종료 경로에서 불린다. 파일이 남으면 <see cref="SweepAbandoned"/> 가 치운다.</summary>
        public static void Delete(string path)
        {
            if (string.IsNullOrEmpty(path)) return;
            try { File.Delete(path); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }

        /// <summary>남아 있는 임시 파일 — 시험 · 진단용.</summary>
        public static List<string> Pending()
        {
            try { return new List<string>(Directory.GetFiles(Folder, "prompt-*.txt")); }
            catch (IOException) { return new List<string>(); }
            catch (UnauthorizedAccessException) { return new List<string>(); }
        }

        private static void SweepAbandoned()
        {
            foreach (var old in Pending())
            {
                try
                {
                    if (DateTime.UtcNow - File.GetLastWriteTimeUtc(old) > TimeSpan.FromDays(1)) Delete(old);
                }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            }
        }
    }
}
