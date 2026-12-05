import type {
  ACPChatStatus,
  ChatHistory,
  ConversationControlView,
} from "@/api/types";

export type ChatAcpBinding = {
  deviceId: string | null;
  runner: string | null;
  runnerSessionId: string | null;
  cwd: string | null;
};

export type ChatPlacementLockReason = "acp_active";

export type ChatPlacementState = {
  authorityPlacementDeviceId: string | null;
  acpStatus: ACPChatStatus | null;
  acpActive: boolean;
  acpStatusUnknown: boolean;
  authorityPlacementLocked: boolean;
  lockReason: ChatPlacementLockReason | null;
};

/** The placement a Chat snapshot actually names, with its ordering Epoch. */
export type ChatAuthorityPlacementSnapshot = {
  deviceId: string;
  authorityEpoch: string | null;
};

/**
 * A takeover whose receipt was lost. `known` is the placement understood before
 * the attempt; the target is the Device the unconfirmed takeover selected.
 */
export type ChatAuthorityPlacementUnknown = {
  known: ChatAuthorityPlacementSnapshot | null;
  targetDeviceId: string;
};

const CHAT_AUTHORITY_EPOCH_PATTERN = /^[0-9a-f]{40}$/;
const AUTHORITY_PLACEMENT_UNKNOWN_KEY_PREFIX =
  "rua_authority_placement_unknown_";

/** HLC Epochs serialize as fixed-width, big-endian hex: lexical order is real order. */
export function compareAuthorityEpoch(
  candidate: string | null | undefined,
  current: string | null | undefined,
): number | null {
  if (!candidate || !current) return null;
  if (
    !CHAT_AUTHORITY_EPOCH_PATTERN.test(candidate) ||
    !CHAT_AUTHORITY_EPOCH_PATTERN.test(current)
  ) {
    return null;
  }
  if (candidate === current) return 0;
  return candidate > current ? 1 : -1;
}

export function chatAuthorityPlacementEpochFromMeta(
  meta: Record<string, unknown> | undefined,
): string | null {
  const raw = meta?.authority_placement;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const epoch = (raw as Record<string, unknown>).authority_epoch;
  return typeof epoch === "string" && epoch ? epoch : null;
}

export function chatMetaAuthorityPlacement(
  meta: Record<string, unknown> | null | undefined,
): ChatAuthorityPlacementSnapshot | null {
  const deviceId = chatAuthorityPlacementFromMeta(meta ?? undefined);
  if (!deviceId) return null;
  return {
    deviceId,
    authorityEpoch: chatAuthorityPlacementEpochFromMeta(meta ?? undefined),
  };
}

/**
 * Resolve the newest placement a snapshot carries. The Control View is built by
 * the server's epoch-fenced projection, so it wins over a replica's stale meta.
 */
export function chatHistoryAuthorityPlacement(
  history: ChatHistory | null | undefined,
): ChatAuthorityPlacementSnapshot | null {
  const metaPlacement = chatMetaAuthorityPlacement(history?.meta);
  const metaDeviceId = metaPlacement?.deviceId ?? null;
  const metaEpoch = metaPlacement?.authorityEpoch ?? null;
  const controlDeviceId =
    history?.control?.placement?.authority_device_id ?? null;
  const controlEpoch = history?.control?.placement?.authority_epoch ?? null;
  const controlIsNewer = compareAuthorityEpoch(controlEpoch, metaEpoch) === 1;
  const deviceId = controlIsNewer
    ? controlDeviceId ?? metaDeviceId
    : metaDeviceId ?? controlDeviceId;
  if (!deviceId) return null;
  return {
    deviceId,
    authorityEpoch: controlIsNewer ? controlEpoch : metaEpoch ?? controlEpoch,
  };
}

function httpStatusOf(error: unknown): number | null {
  if (typeof error !== "object" || error === null || !("status" in error)) {
    return null;
  }
  const status = (error as { status?: unknown }).status;
  return typeof status === "number" ? status : null;
}

/**
 * A placement mutation can only be "unknown" after it reached the transport and
 * came back without a definitive answer: a 5xx takeover failure (the target may
 * have committed) or a network drop. Validation and 4xx rejections are definite.
 */
export function isAuthorityPlacementOutcomeUnknown(
  error: unknown,
  mutationSubmitted: boolean,
): boolean {
  if (!mutationSubmitted) return false;
  const status = httpStatusOf(error);
  if (status === null) return true;
  return status >= 500;
}

export function readChatAuthorityPlacementUnknown(
  chatId: string | undefined,
): ChatAuthorityPlacementUnknown | null {
  if (!chatId) return null;
  try {
    const raw = sessionStorage.getItem(
      `${AUTHORITY_PLACEMENT_UNKNOWN_KEY_PREFIX}${chatId}`,
    );
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<ChatAuthorityPlacementUnknown>;
    if (typeof parsed?.targetDeviceId !== "string" || !parsed.targetDeviceId) {
      return null;
    }
    const known = parsed.known;
    return {
      targetDeviceId: parsed.targetDeviceId,
      known:
        known &&
        typeof known === "object" &&
        typeof known.deviceId === "string" &&
        known.deviceId
          ? {
              deviceId: known.deviceId,
              authorityEpoch:
                typeof known.authorityEpoch === "string"
                  ? known.authorityEpoch
                  : null,
            }
          : null,
    };
  } catch {
    return null;
  }
}

export function rememberChatAuthorityPlacementUnknown(
  chatId: string | undefined,
  unknown: ChatAuthorityPlacementUnknown | null,
): void {
  if (!chatId) return;
  const key = `${AUTHORITY_PLACEMENT_UNKNOWN_KEY_PREFIX}${chatId}`;
  try {
    if (!unknown) {
      sessionStorage.removeItem(key);
      return;
    }
    sessionStorage.setItem(key, JSON.stringify(unknown));
  } catch {
    // Session storage is a convenience: the in-memory state is authoritative.
  }
}

export type ResolveChatPlacementInput = {
  chatId: string | undefined;
  meta: Record<string, unknown> | undefined;
  polledAcpStatus?: ACPChatStatus | null;
  currentDeviceId?: string | null;
  workspaceDirFallback?: string;
  requireAcpStatus?: boolean;
};

export function chatAuthorityPlacementFromMeta(
  meta: Record<string, unknown> | undefined,
): string | null {
  const raw = meta?.authority_placement;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const placement = raw as Record<string, unknown>;
  const deviceId = placement.device_id;
  return typeof deviceId === "string" && deviceId ? deviceId : null;
}

export function chatAcpBindingFromMeta(
  meta: Record<string, unknown> | undefined,
): ChatAcpBinding | null {
  const raw = meta?.acp_binding;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const binding = raw as Record<string, unknown>;
  const deviceId = binding.device_id;
  const runner = binding.runner;
  const runnerSessionId = binding.runner_session_id;
  const cwd = binding.cwd;
  return {
    deviceId: typeof deviceId === "string" && deviceId ? deviceId : null,
    runner: typeof runner === "string" && runner ? runner : null,
    runnerSessionId:
      typeof runnerSessionId === "string" && runnerSessionId
        ? runnerSessionId
        : null,
    cwd: typeof cwd === "string" && cwd ? cwd : null,
  };
}

export function acpStatusFromConversationControl(
  control: ConversationControlView | null | undefined,
  chatId: string | undefined,
): ACPChatStatus | null {
  if (!control?.acp.active || !chatId) return null;
  const authorityDeviceId = control.placement.authority_device_id;
  const binding = control.acp.binding;
  if (
    typeof authorityDeviceId !== "string" ||
    !authorityDeviceId ||
    !binding ||
    typeof binding !== "object" ||
    Array.isArray(binding)
  ) {
    return null;
  }
  const values = binding as Record<string, unknown>;
  const bindingDeviceId = values.device_id;
  if (bindingDeviceId !== authorityDeviceId) return null;
  const runner = values.runner;
  const runnerSessionId = values.runner_session_id;
  const cwd = values.cwd;
  return {
    active: true,
    runner: typeof runner === "string" && runner ? runner : null,
    session_id:
      typeof runnerSessionId === "string" && runnerSessionId
        ? runnerSessionId
        : null,
    cwd: typeof cwd === "string" && cwd ? cwd : null,
    chat_id: chatId,
    workspace_dir: typeof cwd === "string" ? cwd : "",
    target_device_id: authorityDeviceId,
  };
}

export function acpStatusMatchesAuthorityPlacement(
  status: ACPChatStatus,
  authorityPlacementDeviceId: string | null,
  currentDeviceId: string | null | undefined,
): boolean {
  const statusTargetDeviceId = status.target_device_id ?? null;
  if (statusTargetDeviceId === authorityPlacementDeviceId) return true;
  return (
    statusTargetDeviceId === null &&
    authorityPlacementDeviceId !== null &&
    authorityPlacementDeviceId === (currentDeviceId ?? null)
  );
}

function acpStatusFromBinding(
  binding: ChatAcpBinding | null,
  chatId: string | undefined,
  workspaceDir: string,
): ACPChatStatus | null {
  if (!binding || !chatId) return null;
  return {
    active: true,
    runner: binding.runner,
    session_id: binding.runnerSessionId,
    cwd: binding.cwd,
    chat_id: chatId,
    workspace_dir: workspaceDir,
    target_device_id: binding.deviceId,
  };
}

export function removeAcpBindingFromHistory(
  history: ChatHistory | null,
): ChatHistory | null {
  if (!history?.meta) return history;
  const meta = { ...history.meta };
  delete meta.acp_binding;
  return { ...history, meta };
}

export function resolveChatPlacement({
  chatId,
  meta,
  polledAcpStatus,
  currentDeviceId,
  workspaceDirFallback = "",
  requireAcpStatus = true,
}: ResolveChatPlacementInput): ChatPlacementState {
  const backendAuthorityPlacementDeviceId =
    chatAuthorityPlacementFromMeta(meta);
  const acpBinding = chatAcpBindingFromMeta(meta);
  const authorityPlacementDeviceId = backendAuthorityPlacementDeviceId;
  const matchingAcpBinding =
    acpBinding?.deviceId === authorityPlacementDeviceId ? acpBinding : null;
  const bindingAcpStatus = acpStatusFromBinding(
    matchingAcpBinding,
    chatId,
    polledAcpStatus?.workspace_dir ?? workspaceDirFallback,
  );
  const matchingPolledAcpStatus =
    chatId &&
    authorityPlacementDeviceId &&
    polledAcpStatus?.chat_id === chatId &&
    acpStatusMatchesAuthorityPlacement(
      polledAcpStatus,
      authorityPlacementDeviceId,
      currentDeviceId,
    )
      ? polledAcpStatus
      : null;

  const acpStatus =
    matchingPolledAcpStatus?.active === true
      ? matchingPolledAcpStatus
      : bindingAcpStatus ?? matchingPolledAcpStatus;
  const acpStatusUnknown = Boolean(
    requireAcpStatus &&
      chatId &&
      authorityPlacementDeviceId &&
      acpStatus === null &&
      !matchingAcpBinding,
  );
  const acpActive = acpStatus?.active === true;
  const lockReason: ChatPlacementLockReason | null = acpActive
    ? "acp_active"
    : null;

  return {
    authorityPlacementDeviceId,
    acpStatus,
    acpActive,
    acpStatusUnknown,
    authorityPlacementLocked: lockReason !== null,
    lockReason,
  };
}

export function applyConfirmedAuthorityPlacement(
  history: ChatHistory | null,
  meta: Record<string, unknown>,
): ChatHistory | null {
  if (!history) return history;
  const rawPlacement = meta.authority_placement;
  if (
    !history.control ||
    !rawPlacement ||
    typeof rawPlacement !== "object" ||
    Array.isArray(rawPlacement)
  ) {
    return { ...history, meta };
  }
  const placement = rawPlacement as Record<string, unknown>;
  const deviceId = placement.device_id;
  if (typeof deviceId !== "string" || !deviceId) {
    return { ...history, meta };
  }
  const authorityEpoch = placement.authority_epoch;
  const confirmedEpoch =
    typeof authorityEpoch === "string" ? authorityEpoch : null;
  const known = chatHistoryAuthorityPlacement(history);
  if (compareAuthorityEpoch(confirmedEpoch, known?.authorityEpoch) === -1) {
    // A late receipt for an older Epoch must never roll back an applied placement.
    return history;
  }
  return {
    ...history,
    meta,
    control: {
      ...history.control,
      authority_device_id: deviceId,
      placement: {
        ...history.control.placement,
        authority_device_id: deviceId,
        authority_epoch:
          confirmedEpoch ?? history.control.placement.authority_epoch,
      },
    },
  };
}

/**
 * Fold an incoming snapshot in without letting a stale replica or late event
 * roll the placement back. Everything except the placement fields is kept from
 * the incoming snapshot; only a known-older placement is replaced by the local
 * one that is already in force.
 */
export function convergeAuthorityPlacementHistory(
  current: ChatHistory | null,
  incoming: ChatHistory | null,
): ChatHistory | null {
  if (!incoming) return incoming;
  const local = chatHistoryAuthorityPlacement(current);
  const next = chatHistoryAuthorityPlacement(incoming);
  if (!local || !next) return incoming;
  if (compareAuthorityEpoch(next.authorityEpoch, local.authorityEpoch) !== -1) {
    return incoming;
  }
  const localRaw = current?.meta?.authority_placement;
  const meta = {
    ...(incoming.meta ?? {}),
    authority_placement:
      localRaw && typeof localRaw === "object" && !Array.isArray(localRaw)
        ? localRaw
        : {
            device_id: local.deviceId,
            authority_epoch: local.authorityEpoch,
          },
  };
  const control = incoming.control
    ? {
        ...incoming.control,
        authority_device_id: local.deviceId,
        placement: {
          ...incoming.control.placement,
          authority_device_id: local.deviceId,
          authority_epoch:
            local.authorityEpoch ?? incoming.control.placement.authority_epoch,
        },
      }
    : incoming.control;
  return { ...incoming, meta, control };
}
