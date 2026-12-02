import { consoleFetch } from "../consoleTransport";
import type {
  ACPChatEnterRequest,
  ChatRunningConfig,
  AcpHistoryPreviewRequest,
  ModelSlot,
  QueueInputSendNowRequest,
} from "../types";
import { buildAuthHeaders } from "../authHeaders";
import { getApiUrl } from "../config";
import { acpApi } from "./acp";
import { chatApi, type GetChatOptions, type StopChatRequest } from "./chat";
import { consoleApi } from "./console";
import { request } from "../request";

export interface ChatConfigurationPreview {
  current: Record<string, unknown> & { epoch: string };
  candidate: Record<string, unknown> & { epoch: string };
  applied: boolean;
  collaboration?: {
    source: Record<string, unknown>;
    desired_source_epoch: string;
    applied_source_epoch: string;
    status: "ready" | "applying" | "failed";
    error?: string;
  };
}

/** Creation/execution context; never part of Chat identity or its URL. */
export type ConversationApiTarget = { agentId?: string; projectId?: string };

export function agentConversationTarget(
  agentId: string,
): ConversationApiTarget {
  return { agentId };
}

export function projectConversationTarget(
  projectId: string,
): ConversationApiTarget {
  return { projectId };
}

function conversationPath(chatId: string): string {
  return `/chats/${encodeURIComponent(chatId)}`;
}

export const conversationApi = {
  previewConfiguration: (chatId: string) =>
    request<ChatConfigurationPreview>(
      `${conversationPath(chatId)}/configuration`,
    ),

  applyConfiguration: (chatId: string, preview: ChatConfigurationPreview) =>
    request<ChatConfigurationPreview>(
      `${conversationPath(chatId)}/configuration`,
      {
        method: "PUT",
        body: JSON.stringify({
          expected_epoch: preview.current.epoch,
          candidate_epoch: preview.candidate.epoch,
        }),
      },
    ),

  submit: (
    chatId: string,
    body: Record<string, unknown>,
    signal?: AbortSignal,
  ) =>
    fetch(getApiUrl(chatApi.submitPath(chatId)), {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        ...buildAuthHeaders(),
      },
      body: JSON.stringify(body),
      signal,
    }),

  openLive: (
    chatId: string,
    body: Record<string, unknown>,
    signal: AbortSignal,
  ) =>
    consoleFetch(chatApi.livePath(chatId), {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        ...buildAuthHeaders(),
      },
      body: JSON.stringify(body),
      signal,
    }),

  getHistory: (chatId: string, options?: GetChatOptions) =>
    chatApi.getChat(chatId, options),

  updateModel: (chatId: string, model: ModelSlot) =>
    chatApi.updateChat(chatId, { model }),

  getRunningConfig: (chatId: string) => chatApi.getRunningConfig(chatId),

  updateRunningConfig: (chatId: string, config: ChatRunningConfig) =>
    chatApi.updateRunningConfig(chatId, config),

  persistAcpHistoryPreview: (chatId: string, body: AcpHistoryPreviewRequest) =>
    chatApi.persistAcpHistoryPreview(chatId, body),

  stopChat: (chatId: string, body: StopChatRequest) =>
    chatApi.stopChat(chatId, body),

  selectVariant: (chatId: string, turnId: string, variantId: string) =>
    chatApi.selectVariant(chatId, turnId, variantId),

  rollback: (chatId: string, body: { before_turn_id: string }) =>
    chatApi.rollback(chatId, body),

  getProjectionExclusions: (chatId: string) =>
    chatApi.getProjectionExclusions(chatId),

  updateProjectionExclusions: (chatId: string, messageIds: string[]) =>
    chatApi.updateProjectionExclusions(chatId, messageIds),

  branch: (chatId: string, body: { before_turn_id: string }) =>
    chatApi.branch(chatId, body),

  sendNowQueuedInput: (
    chatId: string,
    inputId: string,
    body: QueueInputSendNowRequest,
  ) => chatApi.sendNowQueuedInput(chatId, inputId, body),

  deleteQueuedInput: (chatId: string, inputId: string) =>
    chatApi.deleteQueuedInput(chatId, inputId),

  editQueuedInput: (chatId: string, inputId: string, message: string) =>
    chatApi.editQueuedInput(chatId, inputId, message),

  getApprovalSnapshot: consoleApi.getApprovalSnapshot,
  decideApproval: consoleApi.decideApproval,

  listAcpRunners: (
    target: ConversationApiTarget,
    chatId: string,
    targetDeviceId?: string | null,
  ) => acpApi.listChatRunners(target.agentId, chatId, targetDeviceId),

  listAcpSessions: (
    target: ConversationApiTarget,
    chatId: string,
    runner: string,
    cwd?: string,
    targetDeviceId?: string | null,
  ) =>
    acpApi.listChatSessions(
      target.agentId,
      chatId,
      runner,
      cwd,
      targetDeviceId,
    ),

  enterAcp: (chatId: string, body: ACPChatEnterRequest) =>
    acpApi.enterChat(chatId, body),

  exitAcp: (chatId: string, targetDeviceId?: string | null) =>
    acpApi.exitChat(chatId, targetDeviceId),

  getAcpStatus: (chatId: string, targetDeviceId?: string | null) =>
    acpApi.chatStatus(chatId, targetDeviceId),

  getAcpPermissionSnapshot: acpApi.getPermissionSnapshot,
  decideAcpPermission: acpApi.decidePermission,
};
