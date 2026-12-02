import type { ChatSpec, ChatUpdateRequest } from "../types";
import { chatApi } from "./chat";

export type DeleteChatOptions = {
  force?: boolean;
  /** Asked only when a non-forced delete discovers the Chat became busy. */
  confirmForce?: () => Promise<boolean>;
};

/**
 * Chat metadata and deletion are addressed by the isolated Chat id. Project
 * membership never changes the route or the mutation semantics.
 */
export const chatActions = {
  updateMetadata: (
    chatId: string,
    update: ChatUpdateRequest,
  ): Promise<ChatSpec> => chatApi.updateChat(chatId, update),

  deleteChat: async (
    chatId: string,
    options: DeleteChatOptions = {},
  ): Promise<boolean> => {
    const force = options.force ?? false;
    try {
      await chatApi.deleteChat(chatId, { force });
      return true;
    } catch (error) {
      if (force || !isBusyChatDeleteError(error) || !options.confirmForce) {
        throw error;
      }
    }
    if (!(await options.confirmForce())) return false;
    await chatApi.deleteChat(chatId, { force: true });
    return true;
  },
};

export function isBusyChatDeleteError(error: unknown): boolean {
  if (!(error instanceof Error)) return false;
  const message = error.message.toLowerCase();
  return (
    message.includes("busy") ||
    message.includes("running") ||
    message.includes("active or pending work")
  );
}
