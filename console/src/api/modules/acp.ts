import { request } from "../request";
import type {
  ACPChatEnterRequest,
  ACPChatEnterResponse,
  ACPChatExitResponse,
  ACPChatSessionEntry,
  ACPChatStatus,
  ACPRunnerInfo,
  ACPRunnerCheckResult,
  ACPRunnerInstallResult,
  ACPRunnerInstallTask,
  ACPRunnerCreateRequest,
  ACPRunnerUpdateRequest,
  ACPPermissionRequest,
  ACPPermissionSnapshot,
} from "../types";

export const acpApi = {
  listRunners: (agentId: string) =>
    request<ACPRunnerInfo[]>(`/agents/${encodeURIComponent(agentId)}/acp`),

  getRunner: (agentId: string, runnerKey: string) =>
    request<ACPRunnerInfo>(
      `/agents/${encodeURIComponent(agentId)}/acp/${encodeURIComponent(
        runnerKey,
      )}`,
    ),

  checkRunner: (agentId: string, runnerKey: string) =>
    request<ACPRunnerCheckResult>(
      `/agents/${encodeURIComponent(agentId)}/acp/${encodeURIComponent(
        runnerKey,
      )}/check`,
    ),

  installRunner: (agentId: string, runnerKey: string) =>
    request<ACPRunnerInstallResult>(
      `/agents/${encodeURIComponent(agentId)}/acp/${encodeURIComponent(
        runnerKey,
      )}/install`,
      { method: "POST" },
    ),

  startRunnerInstall: (agentId: string, runnerKey: string) =>
    request<ACPRunnerInstallTask>(
      `/agents/${encodeURIComponent(agentId)}/acp/${encodeURIComponent(
        runnerKey,
      )}/install/start`,
      { method: "POST" },
    ),

  getRunnerInstallTask: (agentId: string, taskId: string) =>
    request<ACPRunnerInstallTask>(
      `/agents/${encodeURIComponent(
        agentId,
      )}/acp/install-tasks/${encodeURIComponent(taskId)}`,
    ),

  createRunner: (agentId: string, body: ACPRunnerCreateRequest) =>
    request<ACPRunnerInfo>(`/agents/${encodeURIComponent(agentId)}/acp`, {
      method: "POST",
      body: JSON.stringify(body),
    }),

  updateRunner: (
    agentId: string,
    runnerKey: string,
    body: ACPRunnerUpdateRequest,
  ) =>
    request<ACPRunnerInfo>(
      `/agents/${encodeURIComponent(agentId)}/acp/${encodeURIComponent(
        runnerKey,
      )}`,
      {
        method: "PUT",
        body: JSON.stringify(body),
      },
    ),

  toggleRunner: (agentId: string, runnerKey: string) =>
    request<ACPRunnerInfo>(
      `/agents/${encodeURIComponent(agentId)}/acp/${encodeURIComponent(
        runnerKey,
      )}/toggle`,
      {
        method: "PATCH",
      },
    ),

  deleteRunner: (agentId: string, runnerKey: string) =>
    request<{ message: string }>(
      `/agents/${encodeURIComponent(agentId)}/acp/${encodeURIComponent(
        runnerKey,
      )}`,
      {
        method: "DELETE",
      },
    ),

  listChatRunners: (
    agentId: string | undefined,
    chatId: string,
    targetDeviceId?: string | null,
  ) => {
    const params = new URLSearchParams();
    if (agentId) params.set("agent_id", agentId);
    if (targetDeviceId) params.set("target_device_id", targetDeviceId);
    const query = params.toString();
    return request<ACPRunnerInfo[]>(
      `/chats/${encodeURIComponent(chatId)}/acp/runners${
        query ? `?${query}` : ""
      }`,
    );
  },

  listChatSessions: (
    agentId: string | undefined,
    chatId: string,
    runner: string,
    cwd?: string,
    targetDeviceId?: string | null,
  ) => {
    const params = new URLSearchParams({ runner });
    if (cwd && cwd.trim()) params.set("cwd", cwd.trim());
    if (agentId) params.set("agent_id", agentId);
    if (targetDeviceId) params.set("target_device_id", targetDeviceId);
    return request<ACPChatSessionEntry[]>(
      `/chats/${encodeURIComponent(chatId)}/acp/sessions?${params.toString()}`,
    );
  },

  enterChat: (
    _agentId: string | undefined,
    chatId: string,
    body: ACPChatEnterRequest,
  ) =>
    request<ACPChatEnterResponse>(
      `/chats/${encodeURIComponent(chatId)}/acp/enter`,
      { method: "POST", body: JSON.stringify(body) },
    ),

  exitChat: (
    _agentId: string | undefined,
    chatId: string,
    targetDeviceId?: string | null,
  ) => {
    const params = new URLSearchParams();
    if (targetDeviceId) params.set("target_device_id", targetDeviceId);
    const query = params.toString();
    return request<ACPChatExitResponse>(
      `/chats/${encodeURIComponent(chatId)}/acp/exit${
        query ? `?${query}` : ""
      }`,
      { method: "POST" },
    );
  },

  chatStatus: (
    _agentId: string | undefined,
    chatId: string,
    targetDeviceId?: string | null,
  ) => {
    const params = new URLSearchParams();
    if (targetDeviceId) params.set("target_device_id", targetDeviceId);
    const query = params.toString();
    return request<ACPChatStatus>(
      `/chats/${encodeURIComponent(chatId)}/acp/status${
        query ? `?${query}` : ""
      }`,
    );
  },

  getPermissionSnapshot: (chatId: string) =>
    request<ACPPermissionSnapshot>(
      `/chats/${encodeURIComponent(chatId)}/acp/permissions`,
    ),

  decidePermission: (chatId: string, requestId: string, optionId: string) =>
    request<ACPPermissionRequest>(
      `/chats/${encodeURIComponent(
        chatId,
      )}/acp/permissions/${encodeURIComponent(requestId)}/decide`,
      {
        method: "POST",
        body: JSON.stringify({ option_id: optionId }),
      },
    ),
};
