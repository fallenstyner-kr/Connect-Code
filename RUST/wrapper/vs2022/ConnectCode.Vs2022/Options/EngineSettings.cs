using System;
using System.Collections.Generic;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 화면에서 고른 연결 설정 — Plan 136 D-1.
    ///
    /// VS SDK 를 참조하지 않는 순수 값 객체다. `ConnectCodeOptionsPage`(DialogPage)는 VS 가
    /// 있어야 돌지만 <b>인자로 어떻게 바뀌는가</b>는 여기서 결정되므로, 실험 인스턴스 없이도
    /// 시험이 그 규칙을 잴 수 있다. 이 환경에서 확장을 실행해 볼 수 없다는 제약이 설계를
    /// 이렇게 민 것이다.
    ///
    /// 275키를 다 노출하지 않는 이유는 AGENTS §8.3.3 이다 — "저장만 되고 아무도 읽지 않는
    /// 설정을 만들지 않는다". VS2022 가 전달하지 않는 설정을 화면에 그리면 그 결함을 다섯
    /// 번째 표면에서 재생산한다.
    /// </summary>
    public sealed class EngineSettings
    {
        public string Engine { get; set; }
        public string BaseUrl { get; set; }
        public string Model { get; set; }
        public string Think { get; set; }
        public string PermissionMode { get; set; }
        /// <summary>
        /// 실행 모드 — Plan 141 ②-D.
        ///
        /// 웹뷰 헤더의 드롭다운(PLAN·EDIT·MULTI-EDIT·RUN)이 고르는 값이다. 여기 없던 동안
        /// 그 드롭다운은 <b>아무것도 하지 않았다</b> — 고를 수 있는 것처럼 보이기만 했다.
        /// </summary>
        public string Mode { get; set; }
        public string OutputLanguage { get; set; }

        /// <summary>
        /// 설정 파일 경로 — Plan 139.
        ///
        /// 이 한 칸이 나머지 <b>275키 전부</b>를 연다. 도구(`tools.*`)·되돌리기·스킬·MCP 처럼
        /// 이 화면에 없는 설정은 여기서 온다. 사용자의 VS Code `settings.json` 을 그대로
        /// 가리켜도 된다 — 엔진이 `connectCode.` 접두사를 벗겨 읽는다.
        ///
        /// 275키를 이 화면에 그리지 않는 이유는 AGENTS §8.3.3 이다 — "저장만 되고 아무도
        /// 읽지 않는 설정을 만들지 않는다". 화면을 키 목록의 사본으로 만들면 매니페스트가
        /// 바뀔 때마다 조용히 낡는다.
        /// </summary>
        public string ConfigFilePath { get; set; }

        /// <summary>화면에 내는 Think 단계. 옛 이름 `mid` 는 CLI 가 받되 가르치지 않는다 (D-6).</summary>
        public static readonly string[] ThinkLevels = { "off", "auto", "xhigh", "medium", "low" };

        public static readonly string[] Engines = { "openai-compat", "anthropic" };

        public static readonly string[] PermissionModes = { "readOnly", "workspaceWrite", "dangerFullAccess" };

        /// <summary>
        /// `auto` 도 목록에 둔다 — 엔진이 받는 값이므로 화면에서 막으면 설정할 길이 사라진다.
        /// 다만 <b>웹뷰 드롭다운은 넷만 보여 준다</b>(auto 는 승인을 통째로 건너뛴다).
        /// </summary>
        public static readonly string[] Modes = { "plan", "edit", "multi-edit", "run", "auto" };

        /// <summary>
        /// 비어 있지 않은 값만 `--flag value` 쌍으로 낸다 — Plan 136 D-3.
        ///
        /// <b>빈 칸을 빈 문자열로 넘기지 않는 것이 핵심이다.</b> 넘기면 엔진 기본값과
        /// 환경변수를 빈 값이 덮어쓴다. 이 저장소가 여러 번 겪은 함정이고, 그래서 우선순위가
        /// "화면 값 &gt; 환경변수 &gt; 엔진 기본값" 이 되려면 화면이 비었을 때 <b>아무 말도
        /// 하지 않아야</b> 한다.
        /// </summary>
        public IEnumerable<KeyValuePair<string, string>> ToFlagPairs()
        {
            foreach (var pair in Pairs())
            {
                if (string.IsNullOrWhiteSpace(pair.Value)) continue;
                yield return new KeyValuePair<string, string>(pair.Key, pair.Value.Trim());
            }
        }

        private IEnumerable<KeyValuePair<string, string>> Pairs()
        {
            yield return new KeyValuePair<string, string>("engine", Engine);
            yield return new KeyValuePair<string, string>("base-url", BaseUrl);
            yield return new KeyValuePair<string, string>("model", Model);
            yield return new KeyValuePair<string, string>("think", Think);
            yield return new KeyValuePair<string, string>("permission-mode", PermissionMode);
            yield return new KeyValuePair<string, string>("mode", Mode);
            yield return new KeyValuePair<string, string>("output-language", OutputLanguage);
        }

        /// <summary>
        /// 화면 값이 유효한지. 잘못된 값을 엔진에 넘기면 CLI 가 인자 오류로 죽는데, 그때
        /// 사용자는 "왜 안 되는지" 를 자식 프로세스의 종료 코드로만 본다. 여기서 먼저 잡는다.
        /// </summary>
        public IReadOnlyList<string> Validate()
        {
            var problems = new List<string>();
            CheckEnum(problems, "엔진", Engine, Engines);
            CheckEnum(problems, "Think 단계", Think, ThinkLevels);
            CheckEnum(problems, "권한 모드", PermissionMode, PermissionModes);
            CheckEnum(problems, "실행 모드", Mode, Modes);
            /*
             * 설정 파일은 <b>저장할 때</b> 존재를 확인한다 — Plan 140.
             *
             * 엔진도 없는 파일에 죽는다(Plan 139 D-5). 하지만 그때 사용자가 보는 것은 실행이
             * 시작하자마자 끝나는 화면이고, 원인은 자식 프로세스의 stderr 안에 있다. 경로를
             * 친 그 자리에서 말하는 편이 훨씬 싸다.
             */
            if (!string.IsNullOrWhiteSpace(ConfigFilePath) && !System.IO.File.Exists(ConfigFilePath.Trim()))
            {
                problems.Add("설정 파일이 없습니다: " + ConfigFilePath.Trim());
            }
            if (!string.IsNullOrWhiteSpace(BaseUrl))
            {
                Uri parsed;
                if (!Uri.TryCreate(BaseUrl.Trim(), UriKind.Absolute, out parsed)
                    || (parsed.Scheme != Uri.UriSchemeHttp && parsed.Scheme != Uri.UriSchemeHttps))
                {
                    problems.Add("엔드포인트가 http/https 절대 URL 이 아닙니다: " + BaseUrl);
                }
            }
            return problems;
        }

        private static void CheckEnum(List<string> problems, string label, string value, string[] allowed)
        {
            if (string.IsNullOrWhiteSpace(value)) return;   // 비어 있으면 넘기지 않으므로 유효하다
            foreach (var candidate in allowed)
            {
                if (string.Equals(candidate, value.Trim(), StringComparison.OrdinalIgnoreCase)) return;
            }
            problems.Add(label + " 값이 올바르지 않습니다: " + value + " (가능: " + string.Join(", ", allowed) + ")");
        }
    }
}
