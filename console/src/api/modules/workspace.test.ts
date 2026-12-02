import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("../config", () => ({
  getApiUrl: (path: string) => `/api${path}`,
}));
vi.mock("../authHeaders", () => ({
  buildAuthHeaders: vi.fn(() => ({ "X-Test": "1" })),
}));

import { workspaceApi } from "./workspace";

describe("workspaceApi zip import/export", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("downloads the Rust workspace zip route and honors response filename", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValueOnce(
        new Response("zip", {
          status: 200,
          headers: {
            "Content-Disposition":
              'attachment; filename="workspace_default.zip"',
          },
        }),
      ),
    );

    const result = await workspaceApi.downloadWorkspace();

    expect(fetch).toHaveBeenCalledWith("/api/workspace/download", {
      method: "GET",
      headers: { "X-Test": "1" },
    });
    expect(result.filename).toBe("workspace_default.zip");
    await expect(result.blob.text()).resolves.toBe("zip");
  });

  it("uploads a zip through /workspace/upload and surfaces HTTP failures", async () => {
    const file = new File(["bad"], "bad.zip", { type: "application/zip" });
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValueOnce(
        new Response("invalid zip", {
          status: 422,
          statusText: "Unprocessable Entity",
        }),
      ),
    );

    await expect(workspaceApi.uploadFile(file)).rejects.toThrow(
      "Upload failed: 422 Unprocessable Entity - invalid zip",
    );

    expect(fetch).toHaveBeenCalledWith(
      "/api/workspace/upload",
      expect.objectContaining({
        method: "POST",
        headers: { "X-Test": "1" },
      }),
    );
  });
});
