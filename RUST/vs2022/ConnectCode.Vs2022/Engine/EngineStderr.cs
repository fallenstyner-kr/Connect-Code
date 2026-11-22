using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

namespace ConnectCode.Vs2022.Engine
{
    /// <summary>
    /// 비정상 종료의 이유를 stderr 에서 한 줄로 뽑는다 — 2026-11-04 QA BUG-025.
    ///
    /// 엔진은 `--` 플래그 오류 · 세션 lease("최대 30초 뒤 자동으로 풀리므로…")를 stderr 로만 말하는데, 그 줄을 보내던 `window.connectEvent` 는 VS Code 웹뷰에 없어 화면에는
    /// "엔진이 종료 코드 1 로 끝났습니다." 만 남았다(5/5). 비정상 종료 때 마지막 의미 있는 몇 줄만 고른다 — 정상 실행의 stderr(AUTO 경고 · 진단)를 화면에 흘리지 않는다.
    ///
    /// 화면으로 나가는 글이라 비밀값과 홈 경로를 가린다. 정규식은 모두 입력을 잘라 먼저 줄이고 시간 상한을 둔다(이 저장소에서 반복된 결함이다).
    /// </summary>
    public static class EngineStderr
    {
        public const int MaxLength = 500;
        public const int MaxLines = 3;

        /// <summary>정규식에 넣기 전 줄의 상한. 엔진이 한 줄을 수 MB 로 내도 시간이 늘지 않게.</summary>
        private const int MaxInspected = 4000;

        private static readonly TimeSpan RegexLimit = TimeSpan.FromMilliseconds(200);

        private static readonly Regex Bearer = new Regex(@"\bbearer[ \t]{1,16}[^\s""']{1,512}", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant, RegexLimit);
        private static readonly Regex OpenAiStyleKey = new Regex(@"\bsk-[A-Za-z0-9_\-]{8,512}", RegexOptions.CultureInvariant, RegexLimit);
        /// <summary>스킴이 무엇이든 값 전체다 — 줄 끝까지 가린다. `Basic xxx` · `token xxx` 는 첫 낱말만 가리면 토큰이 남았다(독립 검토 C M1).</summary>
        private static readonly Regex AuthorizationHeader = new Regex(
            @"(?<![A-Za-z0-9])(authorization)[""']?[ \t]{0,16}[:=][^\r\n]{0,4000}",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant, RegexLimit);
        /// <summary>`_` · `-` 접두를 허용한다(`OPENAI_API_KEY` · `access_token` · `db_password`). `\b` 는 `_` 뒤에서 걸리지 않았다. 따옴표 안의 값은 공백까지 값이다.</summary>
        private static readonly Regex NamedSecret = new Regex(
            @"(?<![A-Za-z0-9])([A-Za-z0-9_\-]{0,64}(?:api[_-]?key|token|secret|password|passwd|pwd))[""']?[ \t]{0,16}[:=][ \t]{0,16}(?:""[^""]{0,512}""?|'[^']{0,512}'?|[^\s""'&,;]{1,512})",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant, RegexLimit);
        private static readonly Regex UrlCredentials = new Regex(@"://[^/\s:@]{1,256}:[^/\s@]{1,512}@", RegexOptions.CultureInvariant, RegexLimit);
        /// <summary>형태로 알 수 있는 토큰: JWT · GitHub · AWS · Slack. 이름 없이 혼자 나온 불투명 토큰은 가릴 길이 없다(남은 위험).</summary>
        private static readonly Regex KnownTokenShape = new Regex(
            @"\b(?:eyJ[A-Za-z0-9_\-]{5,2048}\.[A-Za-z0-9_\-]{5,2048}(?:\.[A-Za-z0-9_\-]{0,2048})?|gh[pousr]_[A-Za-z0-9_]{8,512}|github_pat_[A-Za-z0-9_]{8,512}|AKIA[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9\-]{8,512})",
            RegexOptions.CultureInvariant, RegexLimit);
        /// <summary>슬래시 · 이중 역슬래시 · 다른 사용자의 홈. 프로필 경로 비교로는 잡히지 않는다.</summary>
        private static readonly Regex HomePath = new Regex(
            @"(?:(?<![A-Za-z0-9])[A-Za-z]:[\\/]+Users[\\/]+|(?<![A-Za-z0-9_.\-])/(?:Users|home)/)[^\\/\s""']{1,256}",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant, RegexLimit);

        /// <summary>
        /// 마지막 의미 있는 줄들(최대 <see cref="MaxLines"/>)을 가려서 돌려준다. 없으면 null. 한 줄이 아닌 이유: 엔진의 lease 안내는 세 줄이고 "30초 뒤 풀린다" 는 말이 가운데에 있다.
        /// </summary>
        public static string Summarize(IEnumerable<string> lines, string apiKey = null)
        {
            if (lines == null) return null;
            var picked = lines.Where(line => !IsNoise(line)).Reverse().Take(MaxLines).Reverse().Select(line => Clean(line, apiKey)).ToList();
            if (picked.Count == 0) return null;
            var text = string.Join(Environment.NewLine, picked);
            return text.Length <= MaxLength ? text : text.Substring(0, MaxLength) + "…";
        }

        /// <summary>실행의 이유가 아닌 줄 — 정상 실행에서도 나오는 안내 · Node 경고 · 스택 프레임.</summary>
        private static bool IsNoise(string line)
        {
            if (string.IsNullOrWhiteSpace(line)) return true;
            var text = line.TrimStart();
            return text.StartsWith("[auto]", StringComparison.Ordinal)
                || text.StartsWith("[control]", StringComparison.Ordinal)
                || text.StartsWith("[interaction]", StringComparison.Ordinal)
                || text.StartsWith("memory log disabled by flag", StringComparison.Ordinal)
                || text.StartsWith("(node:", StringComparison.Ordinal)
                || text.StartsWith("(Use `node", StringComparison.Ordinal)
                || text.StartsWith("at ", StringComparison.Ordinal);
        }

        private static string Clean(string line, string apiKey)
        {
            var text = line.Length > MaxInspected ? line.Substring(0, MaxInspected) : line;
            // 공백뿐인 키는 `Replace("")` 가 던지고, 그 예외가 종료 처리를 통째로 없앤다(독립 검토 C L1).
            if (!string.IsNullOrWhiteSpace(apiKey)) text = text.Replace(apiKey.Trim(), "***");
            text = BlankControl(text).Trim();
            text = ReplaceIgnoreCase(text, Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "~");
            try
            {
                text = HomePath.Replace(text, "~");
                text = UrlCredentials.Replace(text, "://***@");
                text = AuthorizationHeader.Replace(text, "$1=***");
                text = NamedSecret.Replace(text, "$1=***");
                text = Bearer.Replace(text, "Bearer ***");
                text = OpenAiStyleKey.Replace(text, "sk-***");
                text = KnownTokenShape.Replace(text, "***");
            }
            catch (RegexMatchTimeoutException)
            {
                // 가리지 못한 글을 내보내지 않는다.
                return "(이유를 표시하지 못했습니다)";
            }
            return text;
        }

        /// <summary>지우지 않고 공백으로 바꾼다 — 지우면 `Bearer&lt;TAB&gt;값` 이 한 낱말이 되어 위 규칙이 빗나간다(독립 검토 C M1).</summary>
        private static string BlankControl(string text)
        {
            var sb = new StringBuilder(text.Length);
            foreach (var c in text) sb.Append(char.IsControl(c) ? ' ' : c);
            return sb.ToString();
        }

        private static string ReplaceIgnoreCase(string text, string find, string replacement)
        {
            if (string.IsNullOrEmpty(find)) return text;
            var at = text.IndexOf(find, StringComparison.OrdinalIgnoreCase);
            while (at >= 0)
            {
                text = text.Substring(0, at) + replacement + text.Substring(at + find.Length);
                at = text.IndexOf(find, at + replacement.Length, StringComparison.OrdinalIgnoreCase);
            }
            return text;
        }
    }
}
