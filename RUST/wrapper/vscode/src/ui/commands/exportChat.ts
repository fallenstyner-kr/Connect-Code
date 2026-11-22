import type { SidebarChatProvider } from "../SidebarChatProvider.js";

export async function exportChat(provider: SidebarChatProvider): Promise<void> {
  await provider.exportChat();
}
