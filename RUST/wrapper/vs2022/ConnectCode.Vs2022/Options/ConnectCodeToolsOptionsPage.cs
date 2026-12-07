using System;
using System.Runtime.InteropServices;
using Microsoft.VisualStudio.Shell;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 도구 &gt; 옵션 &gt; Connect Code &gt; 도구 — Plan 140.
    ///
    /// 이 클래스는 <b>속성을 하나도 갖지 않는다.</b> 화면에 걸리는 것은 생성된
    /// <see cref="ToolSettings"/> 이고, <see cref="AutomationObject"/> 를 그것으로 바꾸면
    /// PropertyGrid 도 레지스트리 저장도 그 객체를 쓴다.
    ///
    /// 왜 이렇게 하나: 속성을 여기에 두면 생성된 코드가 VS SDK 를 참조하게 되고, 그러면
    /// 시험 프로젝트가 그것을 링크할 수 없다(`ConnectCode.Vs2022.Tests.csproj` 가 SDK 를
    /// 참조하지 않는 이유 그대로). 형변환·검증·병합 규칙은 실험 인스턴스 없이 재야 한다.
    /// </summary>
    [Guid("3979c550-b42e-457d-853e-df78eeda4483")]
    public sealed class ConnectCodeToolsOptionsPage : DialogPage
    {
        private readonly ToolSettings _settings = new ToolSettings();

        /// <summary>DialogPage 가 그리고 저장하는 대상. 기본값은 <c>this</c> 다.</summary>
        public override object AutomationObject
        {
            get { return _settings; }
        }

        /// <summary>패키지가 실행 인자를 만들 때 읽는다.</summary>
        public ToolSettings Settings
        {
            get { return _settings; }
        }

        protected override void OnApply(PageApplyEventArgs e)
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            var problems = _settings.Validate();
            if (problems.Count > 0)
            {
                // 잘못된 값을 그냥 저장하면 그 키는 설정 파일에 나가지 않고, 사용자는 화면에
                // 값이 있는데 안 먹는 것을 겪는다 — 아무 데도 원인이 적히지 않은 채로.
                VsShellUtilities.ShowMessageBox(
                    (IServiceProvider)Site ?? ServiceProvider.GlobalProvider,
                    "도구 설정을 저장하지 않았습니다." + Environment.NewLine + Environment.NewLine
                        + string.Join(Environment.NewLine, problems),
                    "Connect Code",
                    Microsoft.VisualStudio.Shell.Interop.OLEMSGICON.OLEMSGICON_WARNING,
                    Microsoft.VisualStudio.Shell.Interop.OLEMSGBUTTON.OLEMSGBUTTON_OK,
                    Microsoft.VisualStudio.Shell.Interop.OLEMSGDEFBUTTON.OLEMSGDEFBUTTON_FIRST);
                e.ApplyBehavior = ApplyKind.Cancel;
                return;
            }
            base.OnApply(e);
            // Plan 157 ③: 저장됐다고 알린다. 알리지 않으면 열려 있는 도구 창이 옛 값을 계속
            // 보여 주고, 사용자에게는 "껐다 켜야 반영된다" 로 보인다.
            OptionsChanged.Raise();
        }
    }
}
