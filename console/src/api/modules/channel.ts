import { request } from "../request";
import { getSelectedAgentId } from "../authHeaders";
import type {
  ChannelConfig,
  ChannelSchemasResponse,
  SingleChannelConfig,
} from "../types";

function channelBase(agentId: string): string {
  return `/agents/${encodeURIComponent(agentId)}/config/channels`;
}

function qrcodeQuery(params?: Record<string, string>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params ?? {})) {
    if (value) search.set(key, value);
  }
  const query = search.toString();
  return query ? `?${query}` : "";
}

export const channelApi = {
  listChannelTypes: (agentId: string = getSelectedAgentId()) =>
    request<string[]>(`${channelBase(agentId)}/types`),

  listChannelSchemas: (agentId: string = getSelectedAgentId()) =>
    request<ChannelSchemasResponse>(`${channelBase(agentId)}/schemas`),

  listChannels: (agentId: string = getSelectedAgentId()) =>
    request<ChannelConfig>(channelBase(agentId)),

  updateChannels: (
    body: ChannelConfig,
    agentId: string = getSelectedAgentId(),
  ) =>
    request<ChannelConfig>(channelBase(agentId), {
      method: "PUT",
      body: JSON.stringify(body),
    }),

  getChannelConfig: (
    channelName: string,
    agentId: string = getSelectedAgentId(),
  ) =>
    request<SingleChannelConfig>(
      `${channelBase(agentId)}/${encodeURIComponent(channelName)}`,
    ),

  updateChannelConfig: (
    channelName: string,
    body: Record<string, unknown>,
    agentId: string = getSelectedAgentId(),
  ) =>
    request<SingleChannelConfig>(
      `${channelBase(agentId)}/${encodeURIComponent(channelName)}`,
      {
        method: "PUT",
        body: JSON.stringify(body),
      },
    ),

  reapplyChannel: (
    channelName: string,
    agentId: string = getSelectedAgentId(),
  ) =>
    request<{ channel: string; status: string; detail: string }>(
      `${channelBase(agentId)}/${encodeURIComponent(channelName)}/restart`,
      { method: "POST" },
    ),

  getChannelQrcode: (
    channel: string,
    params?: Record<string, string>,
    agentId: string = getSelectedAgentId(),
  ) =>
    request<{ qrcode_img: string; poll_token: string }>(
      `${channelBase(agentId)}/${encodeURIComponent(
        channel,
      )}/qrcode${qrcodeQuery(params)}`,
    ),

  getChannelQrcodeStatus: (
    channel: string,
    token: string,
    params?: Record<string, string>,
    agentId: string = getSelectedAgentId(),
  ) => {
    const search = new URLSearchParams(qrcodeQuery(params).slice(1));
    search.set("token", token);
    return request<{
      status: string;
      credentials: Record<string, string>;
    }>(
      `${channelBase(agentId)}/${encodeURIComponent(
        channel,
      )}/qrcode/status?${search.toString()}`,
    );
  },
};
