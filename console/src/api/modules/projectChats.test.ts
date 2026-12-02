import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("../request", () => ({ request: vi.fn() }));
vi.mock("../config", () => ({
  getApiUrl: (path: string) => `/api${path}`,
}));
vi.mock("../authHeaders", () => ({
  buildAuthHeaders: vi.fn(() => ({ "X-Test": "1" })),
}));

import { request } from "../request";
import { buildAuthHeaders } from "../authHeaders";
import { projectChatsApi } from "./projectChats";

describe("projectChatsApi", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("lists Project Chats with encoded search, pagination, auth, and total count", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      new Response(JSON.stringify([{ id: "chat-1", name: "Running" }]), {
        status: 200,
        headers: {
          "Content-Type": "application/json",
          "X-Total-Count": "27",
        },
      }),
    );
    vi.stubGlobal("fetch", fetchMock);

    await expect(
      projectChatsApi.listChats("project/one", {
        offset: 20,
        limit: 10,
        search: " fix race ",
        tag: "none",
      }),
    ).resolves.toEqual({
      data: [{ id: "chat-1", name: "Running" }],
      total: 27,
    });

    expect(buildAuthHeaders).toHaveBeenCalled();
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/chats?offset=20&limit=10&search=fix+race&tag=none&project_id=project%2Fone",
      {
        headers: { "X-Test": "1" },
        cache: "no-store",
      },
    );
  });

  it("rejects failed Project Chat list requests without fabricating rows", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(new Response("", { status: 503 })),
    );

    await expect(
      projectChatsApi.listChats("project-1", { offset: 0, limit: 20 }),
    ).rejects.toThrow("Failed to list chats: 503");
  });

  it("searches only within the Project membership scope", async () => {
    vi.mocked(request).mockResolvedValue({ results: [], next_offset: null });

    await projectChatsApi.searchChats("project/one", "fix race", 10, 25);

    expect(request).toHaveBeenCalledWith(
      "/chats/search?project_id=project%2Fone&view=user&archived=false&offset=10&limit=25&q=fix+race",
    );
  });

  it("clears the Project archive through the Project-only lifecycle route", async () => {
    vi.mocked(request).mockResolvedValue({ deleted: [], skipped: [] });

    await projectChatsApi.clearArchive("project/one", { view: "all" });

    expect(request).toHaveBeenCalledWith(
      "/projects/project%2Fone/chats/delete-archived?view=all",
      { method: "POST" },
    );
  });

  it("reads the Project resource policy for the Chat address", async () => {
    vi.mocked(request).mockResolvedValue({});

    await projectChatsApi.getResourcePolicy("chat/one");

    expect(request).toHaveBeenCalledWith("/chats/chat%2Fone/resource-policy");
  });
});
