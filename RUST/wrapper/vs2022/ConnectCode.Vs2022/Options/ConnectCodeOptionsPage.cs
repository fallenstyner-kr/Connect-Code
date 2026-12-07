using System;
using System.ComponentModel;
using System.Reflection;
using System.Runtime.InteropServices;
using Microsoft.VisualStudio.Shell;
using ConnectCode.Vs2022.Engine;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 도구 &gt; 옵션 &gt; Connect Code — Plan 136.
    ///
    /// 이 클래스는 <b>일부러 얇다.</b> 값이 인자로 어떻게 바뀌는지는 <see cref="EngineSettings"/>
    /// 가 정하고, 키 저장은 <see cref="CredentialStore"/> 가, 연결 확인은
    /// <see cref="ConnectionTest"/> 가 한다. 셋 다 VS SDK 를 참조하지 않아 실험 인스턴스 없이
    /// 시험할 수 있다 — 이 환경에서 확장을 실행해 볼 수 없다는 제약이 이 분리를 만들었다.
    ///
    /// 노출하는 것은 <b>연결에 필요한 것만</b>이다(D-1). 275키를 다 그리면 "저장만 되고
    /// 아무도 읽지 않는 설정" 을 다섯 번째 표면에서 재생산한다.
    /// </summary>
    [Guid("64cdd70d-a282-4636-8678-617b70fb2588")]
    public sealed class ConnectCodeOptionsPage : DialogPage
    {
        /*
         * 번호를 붙인 이유 — QA v55.
         *
         * PropertyGrid 는 범주를 **이름순으로** 줄세운다. 한글 이름을 그대로 두면
         * 실측된 순서가 이렇게 된다.
         *
         *     설정 파일  >  실행  >  연결  >  자격증명
         *
         * 즉 처음 쓰는 사람이 **가장 먼저 채워야 하는 둘**(연결·자격증명)이 맨 아래로
         * 가고, 거의 건들지 않는 설정 파일 경로가 맨 위에 온다. 화면은 멀줦하므로
         * 결함처럼 보이지 않고, 그만큼 그대로 남기 쉬운 종류다.
         *
         * 이름만 바꿔서는 고칠 수 없다 — ㅅ(실행·설정)은 ㅇ(연결)보다 항상 앞이다.
         * 그래서 정렬 키를 이름에 넣는다. 번호는 그 자체로 "이 순서로 하라" 는 안내가 된다.
         *
         * 저장과는 무관하다: `DialogPage` 는 페이지 GUID 로 값을 쓰므로, 범주 이름을
         * 바꿔도 이미 저장된 설정은 그대로 읽힌다.
         */
        private const string ConnectionCategory = "1. 연결";
        private const string CredentialCategory = "2. 자격증명";
        private const string RunCategory = "3. 실행";
        private const string SettingsFileCategory = "4. 설정 파일";

        /*
         * 고를 수 있는 칸은 고르게 한다 — Plan 161 (사용자 보고).
         *
         * 자유 입력이던 시절에는 오타 하나가 `Validate()` 에 걸려 `ApplyKind.Cancel` 이
         * 됐고, 그러면 **같은 화면에서 고친 다른 칸까지 함께 버려졌다.** 사용자에게는 그것이
         * "저장이 안 된다" 로 보인다. 후보는 `EngineSettings` 의 배열을 그대로 쓴다
         * (`ChoiceConverter.cs` 머리말 참조).
         */
        [Category(ConnectionCategory)]
        [DisplayName("엔진")]
        [Description("openai-compat | anthropic. 비워 두면 환경변수와 엔진 기본값을 따릅니다.")]
        [TypeConverter(typeof(ChoiceConverter))]
        public string Engine { get; set; } = string.Empty;

        [Category(ConnectionCategory)]
        [DisplayName("엔드포인트(baseUrl)")]
        [Description("예: http://127.0.0.1:8000/v1 . 비워 두면 환경변수를 따릅니다.")]
        public string BaseUrl { get; set; } = string.Empty;

        [Category(ConnectionCategory)]
        [DisplayName("모델")]
        [Description("서버가 서비스하는 모델 이름. 연결 확인을 한 번 하면 서버가 주는 목록이 후보로 뜹니다. 목록에 없는 이름도 쓸 수 있습니다. 비워 두면 프로필 기본값을 따릅니다.")]
        [TypeConverter(typeof(ChoiceConverter))]
        public string Model { get; set; } = string.Empty;

        [Category(RunCategory)]
        [DisplayName("Think 단계")]
        [Description("off | auto | xhigh | medium | low. Auto 는 이 모델이 낼 수 있는 최대입니다.")]
        [TypeConverter(typeof(ChoiceConverter))]
        public string Think { get; set; } = string.Empty;

        [Category(RunCategory)]
        [DisplayName("실행 모드")]
        [Description("plan | edit | multi-edit | run | auto. 채팅 화면의 드롭다운과 같은 값입니다. auto 는 승인을 묻지 않고 전부 실행합니다.")]
        [TypeConverter(typeof(ChoiceConverter))]
        public string Mode { get; set; } = string.Empty;

        [Category(RunCategory)]
        [DisplayName("권한 모드")]
        [Description("readOnly | workspaceWrite | dangerFullAccess.")]
        [TypeConverter(typeof(ChoiceConverter))]
        public string PermissionMode { get; set; } = string.Empty;

        [Category(RunCategory)]
        [DisplayName("출력 언어")]
        [Description("모델 응답 언어. 비워 두면 엔진 설정을 따릅니다.")]
        [TypeConverter(typeof(ChoiceConverter))]
        public string OutputLanguage { get; set; } = string.Empty;

        /*
         * 키는 이 클래스가 들고 있지 않다. 평문은 레지스트리에 남지 않는다(D-2) — 그 판단은
         * 그대로다. 바뀐 것은 **언제 저장하느냐** 다.
         *
         * 예전에는 setter 가 곧바로 저장했다. 그런데 DialogPage 는 화면을 열 때 레지스트리의
         * 값을 setter 로 **되돌려 놓는다.** getter 가 빈 문자열을 돌려줬으므로 되돌아오는
         * 값도 빈 문자열이었고, `CredentialStore.Save("")` 는 저장된 키를 **지운다.**
         * 그래서 키를 넣고 확인을 눌러도 다음에 옵션 화면을 여는 순간 사라졌다
         * (사용자 보고. 사용자 머신에서 레지스트리의 `ApiKey`=빈 값, `credential.dat` 없음을
         * 실제로 확인했다).
         *
         * 지금은 setter 가 **기억만** 하고 `OnApply` 가 적용한다. 화면을 열기만 해서는
         * 아무 일도 일어나지 않고, 덤으로 검증 실패로 저장을 취소했는데 키만 저장되던
         * 어긋남도 없어졌다. 판정은 `ApiKeyField` 에 있다 — VS SDK 없이 시험하기 위해서다.
         */
        private string _pendingApiKey;

        [Category(CredentialCategory)]
        [DisplayName("API 키 (입력하면 암호화 저장)")]
        [Description("입력한 값은 DPAPI로 암호화되어 저장되고, 실행할 때 자식 프로세스의 환경변수로만 전달됩니다. 저장돼 있으면 자리표시자가 보입니다 — 그대로 두면 유지되고, 칸을 비우고 확인하면 지워집니다.")]
        public string ApiKey
        {
            get { return ApiKeyField.Display(CredentialStore.HasKey()); }
            set { _pendingApiKey = value; }
        }

        [Category(CredentialCategory)]
        [DisplayName("API 키 상태")]
        [Description("저장 여부만 보여 줍니다. 키 자체는 화면에 내지 않습니다.")]
        [ReadOnly(true)]
        public string ApiKeyStatus
        {
            get { return CredentialStore.HasKey() ? "저장됨" : "없음"; }
            set { /* 읽기 전용. DialogPage 가 왕복시키므로 setter 가 있어야 한다. */ }
        }

        [Category(SettingsFileCategory)]
        [DisplayName("설정 파일 경로")]
        [Description("이 확장이 엔진에 넘길 설정 파일(JSON)입니다. VS Code 의 settings.json 을 그대로 가리켜도 됩니다 — connectCode. 접두사, 접두사 없는 점 표기, 중첩 객체, 주석을 모두 읽습니다. 이 화면에 없는 설정(스킬·MCP·되돌리기 등)은 여기서 옵니다. 비워 두면 설정 파일을 넘기지 않습니다.")]
        public string ConfigFilePath { get; set; } = string.Empty;

        [Category(RunCategory)]
        [DisplayName("저장할 때 연결 확인")]
        [Description("확인을 누를 때 doctor 를 실행해 엔드포인트 도달 여부를 검사합니다.")]
        public bool VerifyOnSave { get; set; } = true;

        /// <summary>
        /// 저장소에서 값을 되돌려 놓은 <b>뒤</b> 키 칸의 대기값을 버린다 — Plan 161.
        ///
        /// 되돌려 놓기는 사용자의 편집이 아니다. 이것이 없으면 옛 버전이 남긴
        /// <c>ApiKey=""</c> 가 대기값으로 남아, 키 칸을 건드리지도 않은 확인에서 키가 지워진다
        /// — 고치려던 결함이 업그레이드 직후 한 번 더 일어난다.
        /// </summary>
        public override void LoadSettingsFromStorage()
        {
            base.LoadSettingsFromStorage();
            _pendingApiKey = null;
        }

        public EngineSettings ToEngineSettings()
        {
            return new EngineSettings
            {
                Engine = Engine,
                BaseUrl = BaseUrl,
                Model = Model,
                Think = Think,
                PermissionMode = PermissionMode,
                Mode = Mode,
                OutputLanguage = OutputLanguage,
                ConfigFilePath = ConfigFilePath,
            };
        }

        /// <summary>
        /// 확인을 누를 때. 잘못된 값을 저장하게 두면 사용자는 자식 프로세스의 종료 코드로만
        /// 그 사실을 알게 된다 — 여기서 먼저 말한다.
        /// </summary>
        protected override void OnApply(PageApplyEventArgs e)
        {
            // VS 는 이 콜백을 UI 스레드에서 부른다. 단언을 남기는 것은 분석기를 달래려는 것이
            // 아니라, 나중에 누군가 여기서 백그라운드 작업을 부르면 그 자리에서 깨지게 하려는 것이다.
            ThreadHelper.ThrowIfNotOnUIThread();
            var settings = ToEngineSettings();
            var problems = settings.Validate();
            if (problems.Count > 0)
            {
                ShowMessage("설정을 저장하지 않았습니다." + Environment.NewLine + Environment.NewLine
                            + string.Join(Environment.NewLine, problems));
                e.ApplyBehavior = ApplyKind.Cancel;
                return;
            }

            /*
             * 키는 **여기서** 적용한다 — Plan 161. 검증을 통과한 뒤이므로, 위에서 취소된
             * 저장에 키만 따라가는 일이 없다.
             */
            switch (ApiKeyField.Decide(_pendingApiKey, CredentialStore.HasKey()))
            {
                case ApiKeyField.Action.Save: CredentialStore.Save(_pendingApiKey); break;
                case ApiKeyField.Action.Clear: CredentialStore.Clear(); break;
            }
            _pendingApiKey = null;

            base.OnApply(e);
            /*
             * Plan 157 ③: 저장됐다고 알린다.
             *
             * `VerifyOnSave` 확인보다 **먼저** 둔다. 연결 확인은 사용자가 켜고 끄는 부가
             * 동작이고 아래에서 `return` 으로 빠져나가는 길이 둘 있다 — 그 아래에 두면
             * 연결 확인을 꺼 둔 사용자에게는 통지가 영영 가지 않는다.
             */
            OptionsChanged.Raise();

            if (!VerifyOnSave) return;
            // Options 화면은 솔루션을 모르므로 환경변수와 어셈블리 위치에 기댄다. 연결 확인이
            // 엔진을 못 찾으면 그 사실을 그대로 말한다 — 조용히 통과시키지 않는다.
            var located = EngineLocator.LocateBundled();
            if (!located.Found)
            {
                ShowMessage(EngineLocator.DescribeFailure(located));
                return;
            }
            // 설정 파일을 그대로 넘긴다 — 여기서는 도구 화면과 합치지 않는다. doctor 는 연결만
            // 보므로 도구 설정은 결과를 바꾸지 않고, 합치면 확인 버튼이 솔루션 폴더에 파일을
            // 쓰게 된다(옵션 화면은 어느 솔루션인지도 모른다).
            var configFile = string.IsNullOrWhiteSpace(ConfigFilePath) ? null : ConfigFilePath.Trim();
            var result = ConnectionTest.Run(located.CliPath, settings, CredentialStore.Load(), null, configFile);
            /*
             * Plan 161: 모델 드롭다운 후보를 이 김에 받아 둔다. 드롭다운이 열릴 때 서버에
             * 물으면 서버가 죽어 있을 때 VS 가 멈춘다 — 목록을 보여 주려다 편집기를 세운다.
             * 실패해도 저장은 이미 끝났으므로 조용히 지나간다(후보가 없을 뿐이다).
             */
            ConnectionTest.RefreshModelCatalog(located.CliPath, settings, CredentialStore.Load(), null, configFile);
            ShowMessage(ConnectionTest.Summarize(result));
        }

        private void ShowMessage(string text)
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            Microsoft.VisualStudio.Shell.VsShellUtilities.ShowMessageBox(
                (IServiceProvider)Site ?? ServiceProvider.GlobalProvider,
                text,
                "Connect Code",
                Microsoft.VisualStudio.Shell.Interop.OLEMSGICON.OLEMSGICON_INFO,
                Microsoft.VisualStudio.Shell.Interop.OLEMSGBUTTON.OLEMSGBUTTON_OK,
                Microsoft.VisualStudio.Shell.Interop.OLEMSGDEFBUTTON.OLEMSGDEFBUTTON_FIRST);
        }
    }
}
