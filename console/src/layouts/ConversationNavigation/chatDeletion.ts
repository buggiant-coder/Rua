import { chatActions } from "@/api/modules/chatActions";
import { Modal } from "@/ui";

export type ChatDeleteLabels = {
  deleteTitle: string;
  deleteConfirm: string;
  deleteText: string;
  busyTitle: string;
  busyConfirm: string;
  stopAndDeleteText: string;
  becameBusyTitle: string;
  becameBusyConfirm: string;
  cancelText: string;
};

type DeleteChatArgs = {
  chatId: string;
  busy: boolean;
  labels: ChatDeleteLabels;
};

/**
 * Shared metadata cleanup confirmation for every Chat list surface: the
 * navigation row and the Project drawer only differ in their display and
 * translations, never in delete/force semantics.
 */
export async function confirmAndDeleteChat({
  chatId,
  busy,
  labels,
}: DeleteChatArgs): Promise<boolean> {
  const confirmed = await Modal.confirm({
    title: busy ? labels.busyTitle : labels.deleteTitle,
    content: busy ? labels.busyConfirm : labels.deleteConfirm,
    okText: busy ? labels.stopAndDeleteText : labels.deleteText,
    cancelText: labels.cancelText,
    danger: true,
  });
  if (!confirmed) return false;

  return chatActions.deleteChat(chatId, {
    force: busy,
    confirmForce: () =>
      Modal.confirm({
        title: labels.becameBusyTitle,
        content: labels.becameBusyConfirm,
        okText: labels.stopAndDeleteText,
        cancelText: labels.cancelText,
        danger: true,
      }),
  });
}
