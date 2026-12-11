using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using Microsoft.VisualStudio;
using Microsoft.VisualStudio.Shell;
using Microsoft.VisualStudio.Shell.Interop;
using Task = System.Threading.Tasks.Task;

namespace ConnectCode.Vs2022
{
    /// <summary>
    /// 확장 진입점.
    ///
    /// <see cref="AsyncPackage"/> 를 쓰는 이유는 VS 시작을 막지 않기 위해서다. 도구 창이
    /// 열릴 때 로드되도록 <c>ProvideAutoLoad</c> 없이 <c>ProvideToolWindow</c> 만 둔다 —
    /// 쓰지 않는 사용자의 VS 를 느리게 만들 이유가 없다.
    /// </summary>
    [PackageRegistration(UseManagedResourcesOnly = true, AllowsBackgroundLoading = true)]
    [Guid(PackageGuidString)]
    // 110/112 는 VSPackage.resx 의 항목이다 — 도움말 > Visual Studio 정보 에 뜨는 이름과 설명.
    // 이 특성이 참조하는 리소스가 없으면 그 화면이 빈칸으로 뜬다.
    [InstalledProductRegistration("#110", "#112", "1.2.30")]
    [ProvideMenuResource("Menus.ctmenu", 1)]
    // 도구 > 옵션 > Connect Code > 연결 (Plan 136 D-1)
    [ProvideOptionPage(typeof(Options.ConnectCodeOptionsPage), "Connect Code", "1. 연결", 0, 0, true)]
    // 도구 > 옵션 > Connect Code > 도구 (Plan 140) — package.json 에서 생성된 25키.
    [ProvideOptionPage(typeof(Options.ConnectCodeToolsOptionsPage), "Connect Code", "2. 도구", 0, 0, true)]
    // Style=Tabbed + Window=솔루션 탐색기 GUID → 오른쪽 도킹 영역에 탭으로 붙는다.
    [ProvideToolWindow(typeof(ChatToolWindow),
        Style = VsDockStyle.Tabbed,
        Window = "3AE79031-E1BC-11D0-8F78-00A0C9110057",
        Orientation = ToolWindowOrientation.Right)]
    public sealed class ConnectCodePackage : AsyncPackage
    {
        public const string PackageGuidString = "ed643316-96fd-4bc6-9373-3cda2cb69617";

        protected override async Task InitializeAsync(CancellationToken cancellationToken, IProgress<ServiceProgressData> progress)
        {
            await JoinableTaskFactory.SwitchToMainThreadAsync(cancellationToken);
            await ShowChatWindowCommand.InitializeAsync(this);
            await AskAboutSelectionCommand.InitializeAsync(this);
        }

        /// <summary>
        /// 열려 있는 솔루션의 폴더. 세션·조종 파일을 솔루션마다 가르는 근거가 된다
        /// (Plan 134 D-4/D-5). 솔루션이 없으면 null 을 돌려주고 <see cref="Engine.SessionPaths"/>
        /// 가 홈 아래로 보낸다.
        /// </summary>
        public string GetSolutionDirectory()
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            var solution = GetService(typeof(SVsSolution)) as IVsSolution;
            if (solution == null) return null;
            string directory, file, options;
            if (solution.GetSolutionInfo(out directory, out file, out options) != VSConstants.S_OK) return null;
            return string.IsNullOrEmpty(directory) ? null : directory.TrimEnd(Path.DirectorySeparatorChar);
        }

        /// <summary>편집기에서 고른 텍스트와 그 파일 이름. 없으면 둘 다 null.</summary>
        public struct EditorSelection
        {
            public string Text;
            public string FileName;
        }

        /// <summary>
        /// 활성 편집기의 선택 영역 — Plan 141 ②-B.
        ///
        /// DTE 로 읽는다. `IVsTextManager` 쪽이 더 정확하지만 이 쓰임에는 과하고, DTE 는
        /// 편집기가 없을 때 조용히 빈 값을 준다 — 그것이 여기서 원하는 동작이다.
        /// </summary>
        public EditorSelection GetEditorSelection()
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            try
            {
                var dte = GetService(typeof(EnvDTE._DTE)) as EnvDTE._DTE;
                var document = dte != null ? dte.ActiveDocument : null;
                var selection = document != null ? document.Selection as EnvDTE.TextSelection : null;
                if (selection == null) return new EditorSelection();
                return new EditorSelection { Text = selection.Text, FileName = document.Name };
            }
            catch (Exception)
            {
                // 편집기가 없거나 자동화가 막혀 있을 수 있다. 그때는 아무 일도 하지 않는다 —
                // 여기서 던지면 메뉴를 누른 사용자에게 예외 대화상자가 뜬다.
                return new EditorSelection();
            }
        }

        /// <summary>
        /// Options 화면의 현재 값. 페이지가 아직 만들어지지 않았으면 빈 설정을 돌려준다 —
        /// 그래야 <see cref="Engine.CliProcess.BuildArguments"/> 가 아무 플래그도 붙이지 않고,
        /// 1·2단계처럼 환경변수와 엔진 기본값이 그대로 산다(Plan 136 D-3).
        /// </summary>
        public Options.EngineSettings GetEngineSettings()
        {
            try
            {
                var page = GetDialogPage(typeof(Options.ConnectCodeOptionsPage)) as Options.ConnectCodeOptionsPage;
                return page != null ? page.ToEngineSettings() : new Options.EngineSettings();
            }
            catch (Exception)
            {
                return new Options.EngineSettings();
            }
        }

        /// <summary>연결 옵션 화면 자체. 헤더에서 고른 값을 여기에 적는다 — Plan 141 ②-D.</summary>
        public Options.ConnectCodeOptionsPage GetOptionsPage()
        {
            try { return GetDialogPage(typeof(Options.ConnectCodeOptionsPage)) as Options.ConnectCodeOptionsPage; }
            catch (Exception) { return null; }
        }

        /// <summary>
        /// 도구 창 컨트롤을 이 패키지에 <b>붙인다</b> — Plan 154.
        ///
        /// 예전에는 이 배선이 <c>ShowChatWindowCommand.Execute</c> 와
        /// <c>AskAboutSelectionCommand.Execute</c> <b>안에만</b> 있었다. 그런데
        /// <c>ProvideToolWindow</c> 에 <c>Transient</c> 가 없어 VS 는 이 창을 다음 실행 때
        /// 복원하고, <b>복원 경로는 명령을 거치지 않는다.</b> 그래서 창을 띄워 둔 채 VS 를
        /// 다시 켜면 배선이 하나도 걸리지 않았다.
        ///
        /// 눈에 보이는 결과는 ⚙ 설정 · 🔌 프로필 · 🧩 스킬이 <b>아무 반응 없이 죽는 것</b>
        /// 이었다. 셋 다 <c>OpenOptionsRequested?.Invoke()</c> 로 가는데 <c>?.</c> 이라
        /// 구독자가 없으면 예외도 로그도 남기지 않는다. 모드·모델·Think 선택기는 더 나빴다 —
        /// 저장에 실패하고도 상태를 되보내서 <b>반영된 것처럼 보였다.</b>
        ///
        /// 그래서 배선을 명령에서 빼고 창이 만들어지는 곳 <b>한 군데</b>로 옮겼다
        /// (<c>ChatToolWindow.OnToolWindowCreated</c>). 메뉴 · 우클릭 · VS 복원 세 경로가
        /// 모두 그곳을 지난다. 명령들도 이 메서드를 부르므로 두 번 불려도 안전해야 한다.
        /// </summary>
        public void AttachHost(ChatToolWindowControl control)
        {
            if (control == null) return;

            // 솔루션 경로는 찍어 두지 않고 물어본다. 복원 시 이 창은 솔루션 로드보다 먼저
            // 만들어질 수 있어서, 지금 찍으면 null 이 굳는다.
            control.SetSolutionDirectoryProvider(GetSolutionDirectory);
            control.SetSettingsProvider(GetEngineSettings);
            control.SetConfigFileProvider(ResolveConfigFile);
            control.SetOptionsPageProvider(GetOptionsPage);
            // Plan 157 ②: 설정 내보내기가 도구 화면의 값까지 담으려면 이 통로가 필요하다.
            control.SetToolSettingsProvider(GetToolSettings);

            // 두 번 꽂히면 옵션 화면이 두 번 열린다. 먼저 뗀다.
            control.OpenOptionsRequested -= OpenOptions;
            control.OpenOptionsRequested += OpenOptions;
        }

        /// <summary>도구 &gt; 옵션 &gt; Connect Code 를 연다. 웹뷰의 설정·프로필 버튼이 여기로 온다.</summary>
        public void OpenOptions()
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            // VS 가 이 GUID 로 페이지를 찾는다 — ConnectCodeOptionsPage 의 [Guid] 와 같아야 한다.
            ShowOptionPage(typeof(Options.ConnectCodeOptionsPage));
        }

        /// <summary>
        /// 도구 화면의 현재 값. 페이지가 없으면 <b>빈 설정</b>이고, 빈 설정은 아무 키도 내지
        /// 않는다 — 이 확장을 쓰던 사용자의 실행이 그대로여야 한다.
        /// </summary>
        public Options.ToolSettings GetToolSettings()
        {
            try
            {
                var page = GetDialogPage(typeof(Options.ConnectCodeToolsOptionsPage)) as Options.ConnectCodeToolsOptionsPage;
                return page != null ? page.Settings : new Options.ToolSettings();
            }
            catch (Exception)
            {
                return new Options.ToolSettings();
            }
        }

        /// <summary>
        /// `--config` 에 넘길 파일 — Plan 140. 넘길 것이 없으면 <c>null</c>.
        ///
        /// 실행마다 다시 만든다. 화면에서 값을 바꾸고 바로 실행했을 때 그것이 반영되지 않으면
        /// 사용자는 "설정이 안 먹는다" 를 겪는데, 그것이 이 계획 전체가 고치려던 문제다.
        /// </summary>
        public string ResolveConfigFile(string solutionDirectory)
        {
            var engine = GetEngineSettings();
            var tools = GetToolSettings();
            // 병합 파일은 거의 항상 쓰인다(언어 기본값 auto 가 들어가므로 — 아래). 중앙 폴더를 먼저 준비한다: 데이터 루트를 쓸 수 없으면(4차 QA Q4-13) 쓰다 던지기 전에 호스트도 임시 폴더로 물러난다.
            // 창을 여는 경로(화면 · 세션 목록)도 여기를 지나므로 같은 판정을 쓴다. 둘 다 쓸 수 없으면 종전처럼 아래 쓰기가 던지고, 원인은 실행을 시작할 때 설정 이름과 함께 말한다.
            try { string ignored; Engine.SessionPaths.PrepareCentralDirectory(solutionDirectory, out ignored); }
            catch (Exception) { }
            var merged = Engine.SessionPaths.MergedConfigFile(solutionDirectory);
            // 병합 결과는 중앙 데이터 폴더에 쓰인다(1.8.0) — 솔루션 폴더에는 아무것도 생기지 않으므로 더는 `.gitignore` 를 만들지 않는다 (BUG-028 의 근본 해결).
            // 사용자 결정(2026-11-15): 화면과 설정 파일이 언어를 말하지 않았으면 `language: auto`(IDE 표시 언어)를 넘긴다 — 사용자가 고른 ko/en 은 그대로.
            return Options.ConfigFile.ResolveWithHostDefaults(engine.ConfigFilePath, tools, merged);
        }
    }
}
