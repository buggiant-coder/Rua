import { request } from "../request";
import { chatApi, type ChatListParams } from "./chat";

export type ProjectChatListParams = Omit<
  ChatListParams,
  "project_id" | "without_project"
>;

export type ProjectWorkspaceProfile =
  | "read-only"
  | "resource-write"
  | "danger-full-access";

export type ProjectResourcePolicyView = {
  policy: {
    profile: ProjectWorkspaceProfile;
    source: "project_default" | "agent_security";
    cwd: string;
    writable_roots: string[];
    dedicated_operations_root_confined: boolean;
    tool_guard_enabled: boolean;
    approval_mode: string;
  } | null;
  pending_approval_count: number;
  chat_rule_count: number;
  agent_rule_count: number;
};

/**
 * Project-only behaviour: membership filters, archive clearing, and the
 * Project resource policy. Chat metadata/deletion are addressed solely by Chat
 * id through `chatActions`/`chatApi`.
 */
export const projectChatsApi = {
  clearArchive: (projectId: string, params: ProjectChatListParams) =>
    request<{
      deleted: string[];
      skipped: Array<{ chat_id: string; reason: string }>;
    }>(
      `/projects/${encodeURIComponent(
        projectId,
      )}/chats/delete-archived?${new URLSearchParams(
        Object.entries(params)
          .filter(([, value]) => value !== undefined)
          .map(([key, value]) => [key, String(value)]),
      )}`,
      {
        method: "POST",
      },
    ),

  listChats: (projectId: string, params?: ProjectChatListParams) =>
    chatApi.listChats({ ...params, project_id: projectId }),

  searchChats: (projectId: string, query: string, offset = 0, limit = 50) =>
    chatApi.searchChats(query, {
      project_id: projectId,
      view: "user",
      archived: false,
      offset,
      limit,
    }),

  getResourcePolicy: (chatId: string) =>
    request<ProjectResourcePolicyView>(
      `/chats/${encodeURIComponent(chatId)}/resource-policy`,
    ),
};
