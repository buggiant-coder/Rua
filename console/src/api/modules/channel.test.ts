import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("../request", () => ({ request: vi.fn() }));
vi.mock("../authHeaders", () => ({
  getSelectedAgentId: vi.fn(() => "selected-agent"),
}));

import { getSelectedAgentId } from "../authHeaders";
import { request } from "../request";
import { channelApi } from "./channel";

describe("channelApi Rust route canaries", () => {
  afterEach(() => vi.clearAllMocks());

  it("uses the selected agent scope for type discovery and full replacement", async () => {
    const body = { console: { enabled: true } } as Parameters<
      typeof channelApi.updateChannels
    >[0];

    await channelApi.listChannelTypes();
    await channelApi.listChannelSchemas();
    await channelApi.listChannels();
    await channelApi.updateChannels(body);

    expect(getSelectedAgentId).toHaveBeenCalled();
    expect(request).toHaveBeenNthCalledWith(
      1,
      "/agents/selected-agent/config/channels/types",
    );
    expect(request).toHaveBeenNthCalledWith(
      2,
      "/agents/selected-agent/config/channels/schemas",
    );
    expect(request).toHaveBeenNthCalledWith(
      3,
      "/agents/selected-agent/config/channels",
    );
    expect(request).toHaveBeenNthCalledWith(
      4,
      "/agents/selected-agent/config/channels",
      {
        method: "PUT",
        body: JSON.stringify(body),
      },
    );
  });

  it("encodes channel ids for single-channel config and QR routes", async () => {
    await channelApi.getChannelConfig("wecom/aibot", "agent-1");
    await channelApi.updateChannelConfig(
      "wecom/aibot",
      { enabled: false },
      "agent-1",
    );
    await channelApi.getChannelQrcode("wechat", undefined, "agent-1");
    await channelApi.getChannelQrcodeStatus(
      "wechat",
      "token/with space",
      undefined,
      "agent-1",
    );

    expect(request).toHaveBeenNthCalledWith(
      1,
      "/agents/agent-1/config/channels/wecom%2Faibot",
    );
    expect(request).toHaveBeenNthCalledWith(
      2,
      "/agents/agent-1/config/channels/wecom%2Faibot",
      {
        method: "PUT",
        body: JSON.stringify({ enabled: false }),
      },
    );
    expect(request).toHaveBeenNthCalledWith(
      3,
      "/agents/agent-1/config/channels/wechat/qrcode",
    );
    expect(request).toHaveBeenNthCalledWith(
      4,
      "/agents/agent-1/config/channels/wechat/qrcode/status?token=token%2Fwith+space",
    );
  });

  it("passes QR code query parameters for domain-specific auth flows", async () => {
    await channelApi.getChannelQrcode("feishu", { domain: "lark" }, "agent-1");
    await channelApi.getChannelQrcodeStatus(
      "feishu",
      "dev-code",
      { domain: "lark" },
      "agent-1",
    );

    expect(request).toHaveBeenNthCalledWith(
      1,
      "/agents/agent-1/config/channels/feishu/qrcode?domain=lark",
    );
    expect(request).toHaveBeenNthCalledWith(
      2,
      "/agents/agent-1/config/channels/feishu/qrcode/status?domain=lark&token=dev-code",
    );
  });
});
