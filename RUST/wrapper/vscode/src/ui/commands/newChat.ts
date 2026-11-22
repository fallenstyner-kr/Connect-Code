import type { SidebarChatProvider } from "../SidebarChatProvider.js";

export async function newChat(provider: SidebarChatProvider): Promise<void> {
  await provider.resetChat();
}
