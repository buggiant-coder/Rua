import { request } from "../request";

export const mcpApi = {
  listStatus: (agentId: string) =>
    request<McpStatusEntry[]>(
      `/agents/${encodeURIComponent(agentId)}/mcp/status`,
    ),
};

export interface McpStatusEntry {
  server_name: string;

  status:
    | "ready"
    | "connecting"
    | "failed"
    | "disabled"
    | "not_connected"
    | "degraded"
    | "stopping";
  last_error: string | null;
  auth?: McpAuthStatus;
}

export interface McpAuthStatus {
  kind: "none" | "oauth2" | "unknown";
  required: boolean;
  authorized: boolean;
  expired: boolean;
  expires_at: number;
  scope: string;
  client_id: string;
  reason?: string | null;
}
