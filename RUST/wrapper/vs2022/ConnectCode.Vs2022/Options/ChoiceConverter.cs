using System;
using System.Collections;
using System.Collections.Generic;
using System.ComponentModel;
using System.Globalization;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 정해진 값을 가진 칸을 드롭다운으로 그린다 — Plan 140.
    ///
    /// 생성된 화면(<see cref="ToolSettings"/>)의 값은 전부 문자열이다. 그래야 "빈 칸은 아무
    /// 말도 하지 않는다" 가 boolean·enum·숫자에 같은 규칙으로 적용된다. 그 대신 boolean 이
    /// 자유 입력 칸이 되어 버리므로, 목록이 있는 설정에는 이 변환기가 목록을 돌려준다.
    ///
    /// <b>목록의 첫 칸은 빈 문자열이다.</b> 골랐던 값을 다시 비울 방법이 없으면 사용자는
    /// "설정 파일을 따른다" 상태로 돌아갈 수 없고, 화면을 한 번 건드린 순간 그 키를 영구히
    /// 화면이 소유하게 된다.
    ///
    /// 설정마다 변환기를 하나씩 만들지 않는 이유: <see cref="ITypeDescriptorContext"/> 가
    /// 어느 속성인지 알려 주므로, 생성된 <see cref="ToolSettings.Choices"/> 한 장을 찾아보면
    /// 된다. 변환기를 25개 생성하면 그만큼이 사본이 된다.
    /// </summary>
    public sealed class ChoiceConverter : StringConverter
    {
        /*
         * 연결·실행 화면의 칸도 같은 변환기를 쓴다 — Plan 161 (사용자 보고).
         *
         * > 선택이 가능한건 콤보 박스 같은걸로 선택하게 해줬으면 좋겠음
         *
         * 이 목록 기능은 Plan 140 이 **도구 설정 화면에만** 걸어 두었다. 연결·실행 화면은
         * 자유 입력으로 남아 있었고, 거기서 오타가 나면 `Validate()` 가 걸어
         * `ApplyKind.Cancel` 이 된다 — 즉 <b>같은 화면에서 고친 다른 칸까지 함께 버려진다.</b>
         * 사용자에게는 그것이 "저장이 안 된다" 로 보인다.
         *
         * 후보는 `EngineSettings` 의 배열을 **그대로** 쓴다. 여기 다시 적으면 사본이 되고,
         * 사본은 값이 늘어날 때 조용히 뒤처진다.
         */
        private static readonly string[] OutputLanguages = { "ko", "en", "ja", "zh" };

        private static readonly IDictionary<string, string[]> ConnectionChoices = new Dictionary<string, string[]>(StringComparer.Ordinal)
        {
            { "Engine", EngineSettings.Engines },
            { "Think", EngineSettings.ThinkLevels },
            { "Mode", EngineSettings.Modes },
            { "PermissionMode", EngineSettings.PermissionModes },
            { "OutputLanguage", OutputLanguages },
        };

        /// <summary>
        /// 목록 밖의 값도 받아야 하는 칸.
        ///
        /// <b>모델</b>은 닫힌 집합이 아니다 — 서버마다 다르고, 목록을 아직 못 받았을 수도
        /// 있다. 여기서 막으면 "고를 것도 없는데 칠 수도 없는" 칸이 된다.
        /// <b>출력 언어</b>도 엔진이 검증하지 않으므로 후보만 보여 준다.
        /// </summary>
        private static bool IsOpenEnded(string propertyName)
        {
            return propertyName == "Model" || propertyName == "OutputLanguage";
        }

        public override bool GetStandardValuesSupported(ITypeDescriptorContext context)
        {
            return Lookup(context) != null;
        }

        /// <summary>
        /// 목록 밖의 값은 받지 않는다.
        ///
        /// 처음에는 반대로 두었다 — 매니페스트가 enum 을 넓혔을 때 화면이 엔진의 새 값을
        /// 거부하지 않게 하려고. 그런데 <b>그 상황은 생길 수 없다.</b> 이 목록은
        /// `package.json` 에서 생성되고 `vs2022:options:check` 게이트가 둘이 어긋난 채로
        /// 빌드되는 것을 막는다. 빌드된 VSIX 의 목록은 언제나 그 빌드의 매니페스트와 같다.
        ///
        /// 그리고 열어 두면 규칙이 둘로 갈린다: 자유 입력으로 받은 값을
        /// <see cref="ToolSettings.Validate"/> 가 저장할 때 다시 거부하므로, 사용자는 칠 수는
        /// 있는데 저장은 안 되는 값을 만나게 된다. 애초에 못 치게 하는 편이 정직하다.
        /// </summary>
        public override bool GetStandardValuesExclusive(ITypeDescriptorContext context)
        {
            if (Lookup(context) == null) return false;
            return !IsOpenEnded(context.PropertyDescriptor.Name);
        }

        public override StandardValuesCollection GetStandardValues(ITypeDescriptorContext context)
        {
            var choices = Lookup(context);
            if (choices == null) return base.GetStandardValues(context);
            var values = new List<string> { string.Empty };
            values.AddRange(choices);
            return new StandardValuesCollection((ICollection)values);
        }

        /// <summary>시험이 목록 구성을 실제 PropertyGrid 없이 잴 수 있도록 뗀다.</summary>
        public static IReadOnlyList<string> ValuesFor(string propertyName)
        {
            var choices = ChoicesFor(propertyName);
            if (choices == null) return null;
            var values = new List<string> { string.Empty };
            values.AddRange(choices);
            return values;
        }

        /// <summary>이 칸이 목록 밖의 값도 받는가. 목록이 없으면 <c>true</c>(자유 입력).</summary>
        public static bool IsOpenEndedField(string propertyName)
        {
            return ChoicesFor(propertyName) == null || IsOpenEnded(propertyName);
        }

        private static string[] ChoicesFor(string propertyName)
        {
            if (propertyName == null) return null;
            string[] choices;
            if (ToolSettings.Choices.TryGetValue(propertyName, out choices)) return choices;
            if (ConnectionChoices.TryGetValue(propertyName, out choices)) return choices;
            /*
             * 모델 후보는 **서버가 준 목록**이다. 연결 확인이 돌 때 받아 둔 것을 읽기만 한다
             * — 드롭다운이 열릴 때 서버에 물으면 서버가 죽어 있을 때 VS 가 통째로 멈춘다.
             *
             * 목록이 비어 있으면 후보는 빈 칸 하나뿐이고, 그것이 "아직 목록을 못 받았다" 는
             * 사실을 그대로 말한다. 없는 목록을 있는 척 채우지 않는다.
             */
            if (propertyName == "Model")
            {
                var cached = ModelCatalog.Load();
                var list = new string[cached.Count];
                cached.CopyTo(list, 0);
                return list;
            }
            return null;
        }

        private static string[] Lookup(ITypeDescriptorContext context)
        {
            // PropertyGrid 는 속성 없이도 변환기를 부른다(형 자체를 물을 때). 그때는 목록이 없다.
            if (context == null || context.PropertyDescriptor == null) return null;
            return ChoicesFor(context.PropertyDescriptor.Name);
        }

        public override object ConvertFrom(ITypeDescriptorContext context, CultureInfo culture, object value)
        {
            // 드롭다운의 빈 칸은 null 이 아니라 빈 문자열로 들어와야 한다 — 생성된 속성이
            // string 이고, null 이 들어오면 PropertyGrid 가 그 칸을 다르게 그린다.
            var converted = base.ConvertFrom(context, culture, value);
            return converted ?? string.Empty;
        }
    }
}
