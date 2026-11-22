using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// `--config` 로 넘길 파일을 정한다 — Plan 140 D-2.
    ///
    /// ## 무엇을 합치나
    ///
    /// 설정이 두 갈래로 들어온다.
    ///
    ///   1. <b>넘겨주기</b> — 사용자가 적은 설정 파일 경로. VS Code 의 `settings.json` 을
    ///      그대로 가리켜도 된다. 275키 전부가 여기로 온다.
    ///   2. <b>화면</b> — 생성된 도구 설정 25키 중 <b>사용자가 바꾼 것만</b>.
    ///
    /// CLI 는 `--config` 를 하나만 받으므로 둘이 다 있으면 여기서 하나로 만든다.
    ///
    /// ## 왜 "지우고 넣기" 인가
    ///
    /// `FileSettingsSource` 는 같은 키가 여러 번 나오면 <b>나중 것</b>을 쓴다. 그러니 점 표기
    /// 키를 파일 끝에 붙이기만 해도 화면이 이기기는 한다 — <b>JSON 키 순서에 기대서</b>.
    /// 그 의존은 어느 문서에도 적혀 있지 않고, 어느 날 누가 정렬을 넣으면 조용히 뒤집힌다.
    ///
    /// 그래서 넣기 전에 <b>그 키의 모든 표기를 지운다</b>: 접두사 있는 점 표기, 접두사 없는
    /// 점 표기, 그리고 중첩 객체의 그 자리. 순서와 무관하게 화면이 이긴다.
    /// </summary>
    public static class ConfigFile
    {
        private const string Prefix = "connectCode.";

        /// <summary>
        /// `--config` 에 넘길 경로. 넘길 것이 없으면 <c>null</c> — 그러면 인자를 아예 붙이지
        /// 않는다. <b>설정을 건드리지 않은 사용자의 실행이 예전과 같아야 한다</b>(Plan 139 수용
        /// 기준 5)는 것이 여기까지 이어진다.
        /// </summary>
        /// <param name="passThroughPath">사용자가 적은 설정 파일 경로. 비어 있을 수 있다.</param>
        /// <param name="tools">화면의 도구 설정. <c>null</c> 일 수 있다.</param>
        /// <param name="mergedPath">합쳐야 할 때 쓸 출력 경로.</param>
        public static string Resolve(string passThroughPath, ToolSettings tools, string mergedPath)
        {
            var overrides = tools == null
                ? new List<KeyValuePair<string, object>>()
                : tools.ToConfigEntries().ToList();
            var hasPassThrough = !string.IsNullOrWhiteSpace(passThroughPath);

            if (overrides.Count == 0)
            {
                // 화면이 아무 말도 하지 않으면 사용자의 파일을 <b>그대로</b> 넘긴다. 사본을
                // 만들면 "내가 고친 파일이 왜 안 먹지" 를 만들 수 있다 — 먹은 것은 사본이므로.
                return hasPassThrough ? passThroughPath.Trim() : null;
            }

            var root = hasPassThrough ? ReadRoot(passThroughPath.Trim()) : new JObject();
            foreach (var entry in overrides) Set(root, entry.Key, entry.Value);
            Write(mergedPath, root);
            return mergedPath;
        }

        /// <summary>
        /// <see cref="Resolve"/> 에 <b>이 호스트의 기본값</b>을 더한다 — 사용자 결정(2026-11-15): VS2022 의 언어 기본값은 <c>auto</c>.
        ///
        /// 엔진의 설치 기본값 <c>connectCode.language = "ko"</c>(package.json — VS Code 에도 쓰이므로 건드리지 않는다)가 VS2022 가 넘기는 <c>--host-language en-US</c> 를 이겨,
        /// 영어 IDE 에서도 <c>/storage</c> 같은 엔진 문구가 한국어로 나왔다. 화면(도구 옵션의 언어)과 사용자의 설정 파일이 둘 다 언어를 말하지 않았을 때만
        /// <c>auto</c> 를 넣어 IDE 표시 언어를 따르게 한다. 어느 쪽이든 <b>사용자가 말했으면 그대로</b> 따른다 — 이미 <c>ko</c> 로 저장된 설치는 바뀌지 않는다(기본값만).
        ///
        /// 사용자 파일이 깨졌으면 <see cref="Resolve"/> 와 같게 그대로 넘긴다(엔진이 실행 때 말한다).
        /// </summary>
        public static string ResolveWithHostDefaults(string passThroughPath, ToolSettings tools, string mergedPath)
        {
            var overrides = tools == null
                ? new List<KeyValuePair<string, object>>()
                : tools.ToConfigEntries().ToList();
            var hasPassThrough = !string.IsNullOrWhiteSpace(passThroughPath);
            JObject root = null;
            if (hasPassThrough)
            {
                try { root = ReadRoot(passThroughPath.Trim()); }
                catch (InvalidOperationException) { return Resolve(passThroughPath, tools, mergedPath); }
            }
            if (SpecifiesLanguage(root, overrides)) return Resolve(passThroughPath, tools, mergedPath);

            overrides.Add(new KeyValuePair<string, object>(Prefix + "language", "auto"));
            root = root ?? new JObject();
            foreach (var entry in overrides) Set(root, entry.Key, entry.Value);
            Write(mergedPath, root);
            return mergedPath;
        }

        /// <summary>사용자가 언어를 말했는가 — 화면의 값 또는 설정 파일의 어느 표기든(접두사 점 표기 · 접두사 없는 점 표기 · <c>connectCode</c> 객체 안).</summary>
        private static bool SpecifiesLanguage(JObject root, IEnumerable<KeyValuePair<string, object>> overrides)
        {
            if (overrides.Any(e => string.Equals(e.Key, Prefix + "language", StringComparison.Ordinal))) return true;
            if (root == null) return false;
            return root[Prefix + "language"] != null
                || root["language"] != null
                || (root["connectCode"] as JObject)?["language"] != null;
        }

        /// <summary>
        /// 병합 결과를 문자열로. 시험이 파일 없이 규칙을 잴 수 있게 뗀다 — 이 저장소가
        /// `ControlFile.SerializePermissionResponse` 에서 쓰는 것과 같은 방식이다.
        /// </summary>
        public static string Merge(string baseJson, IEnumerable<KeyValuePair<string, object>> overrides)
        {
            var root = string.IsNullOrWhiteSpace(baseJson) ? new JObject() : ParseRoot(baseJson, "(메모리)");
            if (overrides != null)
            {
                foreach (var entry in overrides) Set(root, entry.Key, entry.Value);
            }
            return root.ToString(Formatting.Indented);
        }

        /// <summary>
        /// 지금 이 설정으로 실행하면 엔진이 받게 될 JSON — Plan 157 ②.
        ///
        /// <c>Resolve</c> 와 같은 규칙을 쓰되 <b>파일을 쓰지 않고 문자열을 돌려준다.</b>
        /// 내보내기는 사용자가 고른 경로에 쓰는 일이라, 중간에 작업 폴더의 병합 파일을
        /// 건드릴 이유가 없다.
        ///
        /// 사용자가 설정 파일을 지정하지 않고 도구 화면도 비어 있으면 <c>{}</c> 가 된다 —
        /// 그것이 사실이다. 빈 파일을 내보내는 것과 "내보낼 것이 없다" 고 말하는 것 중
        /// 어느 쪽이 나은지는 부르는 쪽이 정한다.
        /// </summary>
        public static string EffectiveJson(string passThroughPath, ToolSettings tools)
        {
            var baseJson = string.IsNullOrWhiteSpace(passThroughPath)
                ? null
                : System.IO.File.ReadAllText(passThroughPath.Trim(), System.Text.Encoding.UTF8);
            var overrides = tools == null
                ? new List<KeyValuePair<string, object>>()
                : tools.ToConfigEntries().ToList();
            return Merge(baseJson, overrides);
        }

        /// <summary>
        /// <c>connectCode.contextStore.enabled</c> 가 켜져 있는가 — Plan 168 §14 (Plan 166 Q-6). <see cref="Engine.NodeLocator"/> 가
        /// <c>node:sqlite</c> 를 쓸 수 있는 Node 를 고를지 정한다.
        ///
        /// <paramref name="configFile"/> 은 엔진에 <c>--config</c> 로 넘길 바로 그 파일이다(<see cref="Resolve"/> 의 결과 — 넘겨주기 파일
        /// 또는 넘겨주기 + 화면 도구 설정의 병합). 엔진이 읽을 값과 같은 것을 본다. 표기는 <see cref="Set"/> 이 지우는 셋을 모두 본다:
        /// 접두사 있는 점 표기, 접두사 없는 점 표기, 중첩 객체.
        ///
        /// <b>파일 없음 · 읽기 실패 · 파싱 실패 · 키 없음 = 설치 기본값</b>(<see cref="ToolSettings.ContextStoreEnabledDefault"/>, package.json 에서
        /// 생성 — 1.7.3 은 true). 엔진도 키가 없으면 설치 기본값으로 읽으므로 여기서 false 로 읽으면 엔진은 저장소를 켜는데 Node 는
        /// <c>node:sqlite</c> 없는 것을 고를 수 있었다(2026-10-28 갭 보고서 #6). 키가 있으면 엔진 로더(<c>=== true</c>)와 같게 불리언 true 만 켜짐이다.
        /// <see cref="ReadRoot"/> 는 읽기 실패에 예외를 던지지만 여기서는 실행을 막지 않도록 잡는다 — 그 파일의 오류는 엔진이 실행 때 말한다.
        /// </summary>
        public static bool ContextStoreEnabled(string configFile)
        {
            if (string.IsNullOrWhiteSpace(configFile)) return ToolSettings.ContextStoreEnabledDefault;
            try
            {
                return ContextStoreEnabledFromJson(File.ReadAllText(configFile.Trim(), Encoding.UTF8));
            }
            catch (Exception)
            {
                return ToolSettings.ContextStoreEnabledDefault;
            }
        }

        /// <summary><see cref="ContextStoreEnabled"/> 의 문자열 판 — 시험이 파일 없이 규칙을 잰다.</summary>
        public static bool ContextStoreEnabledFromJson(string json)
        {
            if (string.IsNullOrWhiteSpace(json)) return ToolSettings.ContextStoreEnabledDefault;
            try
            {
                var root = ParseRoot(json, "(메모리)");
                var token = root[Prefix + "contextStore.enabled"]
                    ?? root["contextStore.enabled"]
                    ?? (root["contextStore"] as JObject)?["enabled"];
                if (token == null) return ToolSettings.ContextStoreEnabledDefault;
                return token.Type == JTokenType.Boolean && token.Value<bool>();
            }
            catch (Exception)
            {
                return ToolSettings.ContextStoreEnabledDefault;
            }
        }

        /// <summary>
        /// 키 하나를 넣는다. <b>먼저 지우고 넣는다</b> — 같은 설정을 가리키는 다른 표기가
        /// 파일에 남아 있으면 어느 쪽이 이길지 순서에 달리기 때문이다.
        /// </summary>
        private static void Set(JObject root, string fullKey, object value)
        {
            var bare = fullKey.StartsWith(Prefix, StringComparison.Ordinal) ? fullKey.Substring(Prefix.Length) : fullKey;
            root.Remove(Prefix + bare);
            root.Remove(bare);
            RemoveNested(root, bare.Split('.'));
            root[Prefix + bare] = value == null ? JValue.CreateNull() : JToken.FromObject(value);
        }

        /// <summary>
        /// 중첩 표기에서 그 자리를 지운다. 중간 객체는 남긴다 — 형제 설정이 거기 살고 있다.
        ///
        /// 빈 껍데기가 되어도 지우지 않는다. `{"tools": {}}` 는 `FileSettingsSource.has("tools")`
        /// 를 여전히 참으로 만들지만, 그것이 옳다: 사용자 파일이 그 절을 말한 사실은 남아야
        /// CLI 가 그 절을 파일에서 받는다.
        /// </summary>
        private static void RemoveNested(JObject root, string[] segments)
        {
            JObject node = root;
            for (var i = 0; i < segments.Length - 1; i++)
            {
                var child = node[segments[i]] as JObject;
                if (child == null) return;   // 그 경로가 없으면 지울 것도 없다
                node = child;
            }
            node.Remove(segments[segments.Length - 1]);
        }

        private static JObject ReadRoot(string path)
        {
            string raw;
            try
            {
                raw = File.ReadAllText(path);
            }
            catch (Exception error)
            {
                // 조용히 무시하지 않는다. 사용자가 <b>명시한</b> 경로이므로, 못 읽었다는 사실이
                // "설정했는데 안 먹는다" 로 나타나면 원인을 찾을 길이 없다 (Plan 139 D-5).
                throw new InvalidOperationException("설정 파일을 읽지 못했습니다: " + path + " (" + error.Message + ")", error);
            }
            return ParseRoot(raw, path);
        }

        private static JObject ParseRoot(string raw, string origin)
        {
            try
            {
                // JSON with comments: VS Code 의 settings.json 에는 주석과 뒤따르는 쉼표가 흔하다.
                // 그것을 거부하면 "그대로 붙여넣어도 읽힌다" 가 이 호스트에서만 거짓이 된다.
                using (var textReader = new StringReader(StripBom(raw)))
                using (var reader = new JsonTextReader(textReader))
                {
                    var token = JToken.ReadFrom(reader, new JsonLoadSettings
                    {
                        CommentHandling = CommentHandling.Ignore,
                        LineInfoHandling = LineInfoHandling.Ignore,
                    });
                    var obj = token as JObject;
                    if (obj == null) throw new InvalidOperationException("설정 파일의 최상위가 객체가 아닙니다: " + origin);
                    return obj;
                }
            }
            catch (JsonException error)
            {
                throw new InvalidOperationException("설정 파일이 올바른 JSON 이 아닙니다: " + origin + " (" + error.Message + ")", error);
            }
        }

        private static void Write(string path, JObject root)
        {
            var dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            // BOM 없는 UTF-8. 엔진은 이 파일을 `JSON.parse` 로 읽는데 BOM 이 앞에 붙으면 깨진다
            // (`ControlFile` 이 같은 이유로 같은 인코딩을 쓴다).
            File.WriteAllText(path, root.ToString(Formatting.Indented), new UTF8Encoding(false));
        }

        private static string StripBom(string text)
        {
            return text.Length > 0 && text[0] == '﻿' ? text.Substring(1) : text;
        }
    }
}
