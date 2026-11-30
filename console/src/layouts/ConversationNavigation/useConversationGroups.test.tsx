import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { chatApi } from "@/api/modules/chat";
import type { ChatSpec } from "@/api/types";
import { invalidateConversationNavigation } from "../conversationNavigationEvents";
import { useConversationGroup } from "./useConversationGroups";

vi.mock("@/api/modules/chat", () => ({
  chatApi: { listChats: vi.fn() },
}));
vi.mock("@/api/modules/projectChats", () => ({
  projectChatsApi: { listChats: vi.fn() },
}));

function chat(id: string, updatedAt: string): ChatSpec {
  return {
    id,
    name: id,
    pinned: false,
    user_id: "",
    channel: "console",
    created_at: updatedAt,
    updated_at: updatedAt,
  };
}

const scope = { kind: "standalone" } as const;

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(chatApi.listChats).mockResolvedValue({
    data: [
      chat("one", "2026-01-01T00:00:00Z"),
      chat("two", "2026-01-02T00:00:00Z"),
    ],
    total: 2,
  });
});

describe("useConversationGroup", () => {
  it("keeps the same list identity when a refresh returns identical data", async () => {
    const { result } = renderHook(() => useConversationGroup(scope, true));
    await waitFor(() => expect(result.current.chats).toHaveLength(2));
    const loaded = result.current.chats;

    act(() => invalidateConversationNavigation());
    await waitFor(() => expect(chatApi.listChats).toHaveBeenCalledTimes(2));

    // An unchanged projection must not replace the array: that is what turns a
    // background poll into a visible sidebar reload.
    expect(result.current.chats).toBe(loaded);
  });

  it("replaces only the rows whose visible fields changed", async () => {
    const { result } = renderHook(() => useConversationGroup(scope, true));
    await waitFor(() => expect(result.current.chats).toHaveLength(2));
    const one = result.current.chats.find((item) => item.id === "one")!;
    const two = result.current.chats.find((item) => item.id === "two")!;

    vi.mocked(chatApi.listChats).mockResolvedValue({
      data: [
        { ...chat("one", "2026-01-01T00:00:00Z"), name: "renamed" },
        chat("two", "2026-01-02T00:00:00Z"),
      ],
      total: 2,
    });
    act(() => invalidateConversationNavigation());
    await waitFor(() =>
      expect(result.current.chats.some((item) => item.name === "renamed")).toBe(
        true,
      ),
    );

    const renamed = result.current.chats.find((item) => item.id === "one")!;
    const untouched = result.current.chats.find((item) => item.id === "two")!;
    expect(renamed).not.toBe(one);
    expect(untouched).toBe(two);
  });

  it("collapses a burst of invalidations into one list read", async () => {
    const { result } = renderHook(() => useConversationGroup(scope, true));
    await waitFor(() => expect(result.current.chats).toHaveLength(2));
    expect(chatApi.listChats).toHaveBeenCalledTimes(1);

    act(() => invalidateConversationNavigation());
    await new Promise((resolve) => setTimeout(resolve, 40));
    act(() => invalidateConversationNavigation());

    await waitFor(() => expect(chatApi.listChats).toHaveBeenCalledTimes(2));
    await new Promise((resolve) => setTimeout(resolve, 240));
    expect(chatApi.listChats).toHaveBeenCalledTimes(2);
  });

  it("does not report loading for a background refresh of loaded rows", async () => {
    const { result } = renderHook(() => useConversationGroup(scope, true));
    await waitFor(() => expect(result.current.chats).toHaveLength(2));

    act(() => invalidateConversationNavigation());
    await waitFor(() => expect(chatApi.listChats).toHaveBeenCalledTimes(2));

    expect(result.current.loading).toBe(false);
    expect(result.current.chats).toHaveLength(2);
  });
});
