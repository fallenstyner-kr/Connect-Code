using System;
using System.ComponentModel.Design;
using System.Runtime.InteropServices;
using Microsoft.VisualStudio.Shell;
using Task = System.Threading.Tasks.Task;

namespace ConnectCode.Vs2022
{
    /// <summary>
    /// "보기 &gt; 다른 창 &gt; Connect Code" 명령.
    ///
    /// 창을 띄우면서 <b>솔루션 경로를 창에 알려 주는 것</b>이 이 명령이 하는 두 번째 일이다.
    /// 창이 스스로 알아낼 수도 있지만, 솔루션 서비스는 UI 스레드에서만 안전하므로 이미
    /// UI 스레드인 여기서 읽어 넘기는 편이 규칙이 하나 적다.
    /// </summary>
    internal sealed class ShowChatWindowCommand
    {
        public const int CommandId = 0x0100;
        public static readonly Guid CommandSet = new Guid("9c8d7e6f-5a4b-4c3d-2e1f-0a9b8c7d6e5f");

        private readonly ConnectCodePackage _package;

        private ShowChatWindowCommand(ConnectCodePackage package, OleMenuCommandService commandService)
        {
            _package = package;
            var id = new CommandID(CommandSet, CommandId);
            commandService.AddCommand(new MenuCommand(Execute, id));
        }

        public static async Task InitializeAsync(ConnectCodePackage package)
        {
            await ThreadHelper.JoinableTaskFactory.SwitchToMainThreadAsync(package.DisposalToken);
            var commandService = await package.GetServiceAsync(typeof(IMenuCommandService)) as OleMenuCommandService;
            if (commandService == null) return;
            new ShowChatWindowCommand(package, commandService);
        }

        private void Execute(object sender, EventArgs e)
        {
            ThreadHelper.ThrowIfNotOnUIThread();
            var window = _package.FindToolWindow(typeof(ChatToolWindow), 0, true) as ChatToolWindow;
            if (window == null || window.Frame == null)
                throw new NotSupportedException("Connect Code 창을 만들지 못했습니다.");

            // 배선은 한 곳에서만 한다 — Plan 154. 예전에는 이 다섯 줄이 여기 있었고,
            // VS 가 복원한 창은 이 명령을 거치지 않아 배선이 비어 있었다.
            // 이제 ChatToolWindow.OnToolWindowCreated 가 같은 것을 걸어 주고,
            // 여기서 다시 부르는 것은 두 번 불려도 안전하기 때문이다.
            _package.AttachHost(window.Control);
            var frame = (Microsoft.VisualStudio.Shell.Interop.IVsWindowFrame)window.Frame;
            Microsoft.VisualStudio.ErrorHandler.ThrowOnFailure(frame.Show());
        }
    }
}
