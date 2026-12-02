import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("../request", () => ({ request: vi.fn() }));

import { request } from "../request";
import { mcpApi } from "./mcp";

describe("mcpApi Rust route canaries", () => {
  afterEach(() => vi.clearAllMocks());

  it("uses the agent-scoped MCP status route", async () => {
    vi.mocked(request).mockResolvedValue([]);

    await mcpApi.listStatus("agent-1");

    expect(request).toHaveBeenCalledWith("/agents/agent-1/mcp/status");
  });
});
