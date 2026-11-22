import type { SidebarChatProvider } from "../SidebarChatProvider.js";

export function focusChat(provider: SidebarChatProvider): void {
  provider.focusInput();
}
