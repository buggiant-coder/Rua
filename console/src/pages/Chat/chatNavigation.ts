import { useAgentStore } from "@/stores/agentStore";
import type { ModelSlot } from "@/api/types";
import { rememberProjectId } from "../Projects/projectSelection";
import * as drafts from "./drafts";
import { saveDraftChatContext } from "./chatContext";
import {
  chatDraftScope,
  forgetConversation,
  loadDraftConversationId,
  loadLastConversationId,
  loadRecentConversationIds,
  rememberConversation,
  resolveOrCreateDraftConversationId,
} from "./conversationLifecycle";

export function saveLastChatId(chatId: string): void {
  rememberConversation(chatDraftScope(), chatId);
}

export function forgetChatId(chatId: string): void {
  forgetConversation(chatDraftScope(), chatId);
}

export function createLazyChatId(): string {
  return crypto.randomUUID();
}

export function openChatDraft(
  projectId?: string,
  inheritedModel?: ModelSlot | null,
): string {
  const chatId = resolveOrCreateDraftConversationId(
    chatDraftScope(projectId),
    inheritedModel,
  );
  saveDraftChatContext(chatId, {
    agentId: useAgentStore.getState().selectedAgent,
    projectId,
  });
  if (projectId) rememberProjectId(projectId);
  return chatId;
}

/** Standalone composer drafts are keyed by the view identity. */
function standaloneDraftKey(chatId: string): string {
  return `chat:${chatId}`;
}

export function resolveChatEntry(): string {
  const scope = chatDraftScope();
  const draftId = loadDraftConversationId(scope);
  // The draft being edited is the live return position; older saved-chat
  // records must not preempt it. An empty draft still falls back to them.
  if (draftId && drafts.hasDraftContent(standaloneDraftKey(draftId)))
    return draftId;
  return (
    loadLastConversationId(scope) ??
    loadRecentConversationIds(scope)[0] ??
    draftId ??
    openChatDraft()
  );
}
