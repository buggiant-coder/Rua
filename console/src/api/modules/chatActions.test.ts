import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./chat", () => ({
  chatApi: {
    updateChat: vi.fn(),
    deleteChat: vi.fn(),
  },
}));

import { chatApi } from "./chat";
import { chatActions, isBusyChatDeleteError } from "./chatActions";

describe("chatActions", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("updates metadata through the Chat-addressed API", async () => {
    const updated = { id: "chat/one", name: "Renamed" };
    vi.mocked(chatApi.updateChat).mockResolvedValue(updated as never);

    await expect(
      chatActions.updateMetadata("chat/one", { name: "Renamed" }),
    ).resolves.toBe(updated);
    expect(chatApi.updateChat).toHaveBeenCalledWith("chat/one", {
      name: "Renamed",
    });
  });

  it("forces deletion immediately when the Chat is already known to be busy", async () => {
    vi.mocked(chatApi.deleteChat).mockResolvedValue({
      deleted: true,
      was_busy: true,
    } as never);

    await expect(
      chatActions.deleteChat("chat/one", { force: true }),
    ).resolves.toBe(true);
    expect(chatApi.deleteChat).toHaveBeenCalledWith("chat/one", {
      force: true,
    });
  });

  it("retries with force after a newly busy Chat only when confirmed", async () => {
    vi.mocked(chatApi.deleteChat)
      .mockRejectedValueOnce(new Error("Chat has active or pending work"))
      .mockResolvedValueOnce({ deleted: true, was_busy: true } as never);
    const confirmForce = vi.fn().mockResolvedValue(true);

    await expect(
      chatActions.deleteChat("chat/one", { confirmForce }),
    ).resolves.toBe(true);
    expect(chatApi.deleteChat).toHaveBeenNthCalledWith(1, "chat/one", {
      force: false,
    });
    expect(confirmForce).toHaveBeenCalledTimes(1);
    expect(chatApi.deleteChat).toHaveBeenNthCalledWith(2, "chat/one", {
      force: true,
    });
  });

  it("does not retry when the busy confirmation is declined", async () => {
    vi.mocked(chatApi.deleteChat).mockRejectedValue(
      new Error("chat is running"),
    );
    const confirmForce = vi.fn().mockResolvedValue(false);

    await expect(
      chatActions.deleteChat("chat/one", { confirmForce }),
    ).resolves.toBe(false);
    expect(chatApi.deleteChat).toHaveBeenCalledTimes(1);
  });

  it("propagates unrelated deletion failures without force", async () => {
    vi.mocked(chatApi.deleteChat).mockRejectedValue(new Error("not found"));
    const confirmForce = vi.fn().mockResolvedValue(true);

    await expect(
      chatActions.deleteChat("chat/one", { confirmForce }),
    ).rejects.toThrow("not found");
    expect(confirmForce).not.toHaveBeenCalled();
  });

  it("recognises busy deletion conflicts", () => {
    expect(isBusyChatDeleteError(new Error("Project Chat is busy"))).toBe(true);
    expect(isBusyChatDeleteError(new Error("Chat is running"))).toBe(true);
    expect(isBusyChatDeleteError(new Error("permission denied"))).toBe(false);
    expect(isBusyChatDeleteError("busy")).toBe(false);
  });
});
