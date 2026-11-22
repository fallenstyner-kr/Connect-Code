using System;
using System.ComponentModel.Design;
using System.Runtime.InteropServices;
using Microsoft.VisualStudio;
using Microsoft.VisualStudio.Shell;

namespace ConnectCode.Vs2022
{
    /// <summary>
    /// 사이드에 도킹되는 도구 창.
    ///
    /// VS2022 에는 VS Code 의 "사이드바" 에 딱 맞는 개념이 없다. 가장 가까운 것이
    /// <see cref="ToolWindowPane"/> 이고, 기본 도킹 위치는 패키지의
    /// <c>ProvideToolWindow</c> 특성이 정한다 — 거기서 <c>Style = VsDockStyle.Tabbed</c> 와
    /// 솔루션 탐색기를 기준 창으로 지정해 오른쪽에 붙게 한다.
    /// </summary>
    [Guid(WindowGuidString)]
    public sealed class ChatToolWindow : ToolWindowPane
    {
        public const string WindowGuidString = "1b0f7c2e-9a34-4c1f-8d6a-3e5b7c9d1f20";

        private readonly ChatToolWindowControl _control;

        public ChatToolWindow() : base(null)
        {
            Caption = "CONNECT Code";
            _control = new ChatToolWindowControl();
            Content = _control;
        }

        public ChatToolWindowControl Control { get { return _control; } }

        /// <summary>
        /// Ctrl+C(편집 › 복사)를 이 창이 받는다 — 2026-11-01 사용자 보고("선택은 되는데 Ctrl+C 가 안 먹음").
        ///
        /// VS 는 Ctrl+C 를 <c>Edit.Copy</c> 명령으로 바꿔 <b>활성 창</b>에 보낸다. 이 창이 그 명령을 몰라 웹뷰까지 키가
        /// 가지 않았고, 오른쪽 메뉴도 꺼 두어(<c>AreDefaultContextMenusEnabled = false</c>) 복사할 길이 없었다. 명령을 받으면
        /// 웹뷰에서 고른 글을 읽어 클립보드에 넣는다. 키가 웹뷰에 바로 닿는 경우에는 이 명령이 오지 않고 웹뷰가 스스로 복사한다.
        /// </summary>
        protected override void Initialize()
        {
            base.Initialize();
            var commands = GetService(typeof(IMenuCommandService)) as OleMenuCommandService;
            if (commands == null) return;
            var copy = new OleMenuCommand(
                (sender, args) => _control.CopySelectionToClipboard(),
                new CommandID(VSConstants.GUID_VSStandardCommandSet97, (int)VSConstants.VSStd97CmdID.Copy));
            copy.BeforeQueryStatus += (sender, args) =>
            {
                var command = (OleMenuCommand)sender;
                command.Supported = true;
                command.Enabled = _control.CanCopySelection;
            };
            commands.AddCommand(copy);
        }

        /// <summary>
        /// 호스트 배선이 걸리는 <b>유일한</b> 지점 — Plan 154.
        ///
        /// 이 창은 <c>Transient</c> 가 아니라 VS 가 다음 실행 때 복원한다. 복원 경로는
        /// 메뉴 명령을 거치지 않으므로, 배선을 명령 쪽에 두면 <b>복원된 창에는 걸리지 않는다.</b>
        /// 실제로 그렇게 되어 있었고 ⚙·🔌·🧩 가 아무 반응 없이 죽어 있었다
        /// (실험적 인스턴스에서 UIA 로 눌러 확인: 복원 상태 0회, 메뉴로 연 뒤 1회 열림).
        ///
        /// <c>OnToolWindowCreated</c> 는 창이 어떤 경로로 생기든 반드시 지나고, 이 시점에는
        /// <see cref="ToolWindowPane.Package"/> 가 이미 꽂혀 있다.
        /// </summary>
        public override void OnToolWindowCreated()
        {
            base.OnToolWindowCreated();
            var package = Package as ConnectCodePackage;
            if (package != null) package.AttachHost(_control);
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing) _control.Dispose();
            base.Dispose(disposing);
        }
    }
}
