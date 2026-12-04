import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  createLazyChatId,
  forgetChatId,
  openChatDraft,
  resolveChatEntry,
  saveLastChatId,
} from "./chatNavigation";

import { useAgentStore } from "@/stores/agentStore";
import { readDraftChatContext } from "./chatContext";
import { loadDraft, save as saveDraft } from "./drafts";
import {
  projectChatDraftKey,
  resolveProjectChatPath,
} from "@/pages/Projects/projectChatNavigation";
import {
  chatDraftScope,
  clearDraftConversation,
  isDraftConversation,
  loadLastConversationId,
  loadRecentConversationIds,
} from "./conversationLifecycle";

describe("chatNavigation", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
    sessionStorage.clear();
  });

  it("keeps one ordered standalone history across Agent selections", () => {
    useAgentStore.setState({ selectedAgent: "agent-a" });
    saveLastChatId("chat-a");
    useAgentStore.setState({ selectedAgent: "agent-b" });
    saveLastChatId("chat-b");
    expect(loadLastConversationId(chatDraftScope())).toBe("chat-b");
    expect(loadRecentConversationIds(chatDraftScope())).toEqual([
      "chat-b",
      "chat-a",
    ]);
    expect(loadRecentConversationIds(chatDraftScope("project-one"))).toEqual(
      [],
    );
  });

  it("resolves chat entry from stored standalone history before creating a lazy id", () => {
    const randomUUID = vi
      .spyOn(crypto, "randomUUID")
      .mockReturnValue("lazy-chat");
    saveLastChatId("stored-chat");

    expect(resolveChatEntry()).toBe("stored-chat");
    expect(randomUUID).not.toHaveBeenCalled();
    forgetChatId("stored-chat");
    expect(resolveChatEntry()).toBe("lazy-chat");
  });

  it("clears only the matching standalone chat id", () => {
    saveLastChatId("chat-a");

    forgetChatId("other-chat");
    expect(loadLastConversationId(chatDraftScope())).toBe("chat-a");

    forgetChatId("chat-a");
    expect(loadLastConversationId(chatDraftScope())).toBeNull();
  });

  it("falls back to the next recent chat when the active hint is forgotten", () => {
    const randomUUID = vi
      .spyOn(crypto, "randomUUID")
      .mockReturnValue("lazy-chat");
    saveLastChatId("older-chat");
    saveLastChatId("newer-chat");

    forgetChatId("newer-chat");

    expect(loadLastConversationId(chatDraftScope())).toBeNull();
    expect(loadRecentConversationIds(chatDraftScope())).toEqual(["older-chat"]);
    expect(resolveChatEntry()).toBe("older-chat");
    expect(randomUUID).not.toHaveBeenCalled();
  });

  it("ignores empty inputs and unavailable storage", () => {
    const setSpy = vi
      .spyOn(Storage.prototype, "setItem")
      .mockImplementation(() => {
        throw new Error("storage disabled");
      });
    const getSpy = vi
      .spyOn(Storage.prototype, "getItem")
      .mockImplementation(() => {
        throw new Error("storage disabled");
      });

    expect(() => saveLastChatId("")).not.toThrow();
    expect(() => saveLastChatId("chat-a")).not.toThrow();
    expect(loadLastConversationId(chatDraftScope())).toBeNull();

    expect(setSpy).toHaveBeenCalledTimes(1);
    expect(getSpy).toHaveBeenCalledTimes(1);
  });

  it("creates lazy chat ids from crypto UUIDs", () => {
    vi.spyOn(crypto, "randomUUID").mockReturnValue("lazy-chat");

    expect(createLazyChatId()).toBe("lazy-chat");
  });

  it("reuses the no-Project draft across Agents without changing its input identity", () => {
    const randomUUID = vi
      .spyOn(crypto, "randomUUID")
      .mockReturnValue("fresh-draft");
    useAgentStore.setState({ selectedAgent: "agent-a" });
    const id = openChatDraft();
    expect(readDraftChatContext(id)).toEqual({
      agentId: "agent-a",
      projectId: null,
    });
    useAgentStore.setState({ selectedAgent: "agent-b" });
    expect(resolveChatEntry()).toBe(id);
    expect(readDraftChatContext(id)?.agentId).toBe("agent-a");
    expect(openChatDraft()).toBe(id);
    expect(readDraftChatContext(id)).toEqual({
      agentId: "agent-b",
      projectId: null,
    });
    expect(randomUUID).toHaveBeenCalledOnce();
  });

  it("prefers the standalone draft being edited over older saved-chat records", () => {
    vi.spyOn(crypto, "randomUUID").mockReturnValue("draft-with-input");
    saveLastChatId("older-chat");
    const draftId = openChatDraft();

    expect(resolveChatEntry()).toBe("older-chat");

    saveDraft(`chat:${draftId}`, "unfinished input");
    expect(resolveChatEntry()).toBe(draftId);

    saveDraft(`chat:${draftId}`, "");
    expect(resolveChatEntry()).toBe("older-chat");
  });

  it("treats a standalone draft with only attachments as the return position", () => {
    vi.spyOn(crypto, "randomUUID").mockReturnValue("draft-with-attachment");
    saveLastChatId("older-chat");
    const draftId = openChatDraft();
    saveDraft(`chat:${draftId}`, "   ", [
      {
        id: "attachment-1",
        name: "note.txt",
        type: "file",
        url: "media/attachment-1",
      },
    ]);

    expect(resolveChatEntry()).toBe(draftId);
  });

  it("keeps each group's draft separate across navigation and refresh", async () => {
    vi.spyOn(crypto, "randomUUID")
      .mockReturnValueOnce("independent-draft")
      .mockReturnValueOnce("project-one-draft")
      .mockReturnValueOnce("project-two-draft");

    const independent = openChatDraft();
    const one = openChatDraft("project-1");
    const two = openChatDraft("project-2");
    saveDraft(`chat:${independent}`, "independent input");
    saveDraft(projectChatDraftKey("project-1", one), "one input");
    saveDraft(projectChatDraftKey("project-2", two), "two input");

    // New Chat inside a group returns to that group's unfinished draft.
    expect(openChatDraft()).toBe(independent);
    expect(openChatDraft("project-1")).toBe(one);
    expect(openChatDraft("project-2")).toBe(two);
    expect(resolveChatEntry()).toBe(independent);
    await expect(resolveProjectChatPath("project-1")).resolves.toBe(
      `/chats/${one}`,
    );
    await expect(resolveProjectChatPath("project-2")).resolves.toBe(
      `/chats/${two}`,
    );

    // A refresh reads back the same text under each group's own key.
    expect(loadDraft(`chat:${independent}`).text).toBe("independent input");
    expect(loadDraft(projectChatDraftKey("project-1", one)).text).toBe(
      "one input",
    );
    expect(loadDraft(projectChatDraftKey("project-2", two)).text).toBe(
      "two input",
    );
    expect(loadDraft(projectChatDraftKey("project-1", two)).text).toBe("");
  });

  it("clears only the matching draft, preserving other Project and existing Chat state", () => {
    const first = openChatDraft();
    const other = openChatDraft("project-1");
    clearDraftConversation(chatDraftScope(), other);
    expect(isDraftConversation(chatDraftScope(), first)).toBe(true);
    clearDraftConversation(chatDraftScope(), first);
    expect(readDraftChatContext(first)).toBeNull();
    expect(isDraftConversation(chatDraftScope("project-1"), other)).toBe(true);
    expect(openChatDraft()).not.toBe(first);
  });
});
