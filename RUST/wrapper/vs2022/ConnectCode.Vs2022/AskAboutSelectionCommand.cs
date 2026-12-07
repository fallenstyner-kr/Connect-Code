using System;
using System.ComponentModel.Design;
using Microsoft.VisualStudio.Shell;
using Task = System.Threading.Tasks.Task;

namespace ConnectCode.Vs2022
{
    /// <summary>
    /// "편집기에서 고른 코드를 Connect Code 에 묻기" — Plan 141 ②-B.
    ///
    /// VS Code 확장에는 같은 것이 이미 있다(`src/ui/commands/explainSelection.ts`). 파리티의
    /// 일부이면서, <b>호스트가 대화를 시작하는 유일한 경로</b>이기도 하다 — 웹뷰의
    /// `injectPrompt` 가 그 자리에서 곧바로 전송까지 한다.
    ///
    /// 선택이 없으면 <b>아무 일도 하지 않는다.</b> 빈 프롬프트를 보내면 실행이 시작됐다가
    /// 곧 끝나고, 사용자는 그것을 "눌렀는데 이상하게 동작한다" 로 겪는다.
    /// </summary>
    internal sealed class AskAboutSelectionCommand
    {
        public const int CommandId = 0x0101;
        public static readonly Guid CommandSet = new Guid("44df5958-522a-4825-afe1-656609bcca65");

        private readonly ConnectCodePackage _package;

        private AskAboutSelectionCommand(ConnectCodePackage package, OleMenuCommandService commandService)
        {
            _package = package;
            commandService.AddCommand(new MenuCommand(Execute, new CommandID(CommandSet, CommandId)));
        }

        public static async Task InitializeAsync(ConnectCodePackage package)
        {
            await ThreadHelper.JoinableTaskFactory.SwitchToMainThreadAsync(package.DisposalToken);
            var commandService = await package.GetServiceAsync(typeof(IMenuCommandService)) as OleMenuCommandService;
            if (commandService == null) return;
            new AskAboutSelectionCommand(package, commandService);
        }

        private void Execute(object sender, EventArgs e)
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            var selection = _package.GetEditorSelection();
            var prompt = Engine.SelectionPrompt.Build(selection.Text, selection.FileName);
            if (prompt == null) return;

            var window = _package.FindToolWindow(typeof(ChatToolWindow), 0, true) as ChatToolWindow;
            if (window == null || window.Frame == null) return;
            // 배선은 한 곳에서만 한다 — Plan 154 (ChatToolWindow.OnToolWindowCreated).
            _package.AttachHost(window.Control);
            var frame = (Microsoft.VisualStudio.Shell.Interop.IVsWindowFrame)window.Frame;
            Microsoft.VisualStudio.ErrorHandler.ThrowOnFailure(frame.Show());
            window.Control.InjectPrompt(prompt);
        }
    }
}
