import type {
  ChatHistory,
  ConversationActiveTurn,
  ConversationControlView,
  Message,
} from "@/api/types";
import { compareAuthorityEpoch } from "../chatPlacementState";
import {
  deviceDeliveryIdFromMessage,
  submissionIdFromMessage,
} from "./conversationLiveActivityViewer";
import { liveRunMessages, liveMessageCoveredByHistory } from "./renderState";
import {
  acceptsDurableHistory,
  reduceConversationProjection,
  type ConversationProjectionInput,
  type ConversationProjectionState,
} from "./conversationProjectionReducer";
import {
  foldConversationStreamEvent,
  initialConversationStreamFold,
  type ConversationStreamEvent,
  type ConversationStreamFold,
} from "./stream";

function messageTurnId(message: Message | null | undefined): string | null {
  return typeof message?.turn_id === "string" && message.turn_id
    ? message.turn_id
    : null;
}

// These fields come from the durable Turn lifecycle, not Message completion.
// Regeneration may reuse a Turn id, so its later start must survive an old terminal.
function durableHistoryEndsActiveTurn(
  history: ChatHistory | null | undefined,
  activeTurn: ConversationActiveTurn | null | undefined,
): boolean {
  if (!activeTurn) return false;
  const startedAt = Date.parse(activeTurn.started_at);
  if (!Number.isFinite(startedAt)) return false;
  return Boolean(
    history?.messages.some((message) => {
      if (messageTurnId(message) !== activeTurn.turn_id) return false;
      if (
        !["completed", "interrupted", "interjected", "failed"].includes(
          String(message.turn_status),
        )
      )
        return false;
      if (typeof message.finished_at !== "string") return false;
      const finishedAt = Date.parse(message.finished_at);
      if (!Number.isFinite(finishedAt)) return false;
      if (finishedAt !== startedAt) return finishedAt > startedAt;
      // Date.parse truncates the sub-millisecond part of Rust RFC3339 timestamps.
      const [finishedFraction, startedFraction] = [
        message.finished_at,
        activeTurn.started_at,
      ].map((time) =>
        (time.match(/\.(\d+)(?:Z|[+-]\d{2}:\d{2})$/i)?.[1] ?? "")
          .padEnd(9, "0")
          .slice(3, 9),
      );
      return finishedFraction >= startedFraction;
    }),
  );
}

function reconcileDurableTerminal(history: ChatHistory): ChatHistory {
  const activeTurn = history.control
    ? history.control.active_turn
    : history.active_turn;
  if (!durableHistoryEndsActiveTurn(history, activeTurn)) return history;
  return {
    ...history,
    status: "idle",
    active_turn: null,
    ...(history.control
      ? { control: { ...history.control, active_turn: null } }
      : {}),
  };
}

export type TurnActivity =
  | { kind: "idle" }
  | {
      kind: "active";
      turnId: string | null;
      userMessageId: string | null;
      responseId: string | null;
    };

export function deriveTurnActivity(
  history: ChatHistory | null | undefined,
  liveActive = false,
): TurnActivity {
  const activeTurn = history?.control
    ? history.control.active_turn
    : history?.active_turn ?? null;
  if (durableHistoryEndsActiveTurn(history, activeTurn))
    return { kind: "idle" };
  if (!activeTurn) {
    return liveActive
      ? {
          kind: "active",
          turnId: null,
          userMessageId: null,
          responseId: null,
        }
      : { kind: "idle" };
  }

  const userMessage =
    history?.messages.find((message) => {
      if (message.role !== "user") return false;
      const turnId = messageTurnId(message);
      if (turnId) return turnId === activeTurn.turn_id;
      return Boolean(
        activeTurn.user_message_id && message.id === activeTurn.user_message_id,
      );
    }) ?? null;

  return {
    kind: "active",
    turnId: typeof activeTurn.turn_id === "string" ? activeTurn.turn_id : null,
    userMessageId:
      typeof activeTurn.user_message_id === "string"
        ? activeTurn.user_message_id
        : typeof userMessage?.id === "string"
        ? userMessage.id
        : null,
    responseId: null,
  };
}

export function controlVersionIsOlder(
  candidateEpoch: string | null,
  candidateRevision: number | undefined,
  currentEpoch: string | null,
  currentRevision: number | undefined,
): boolean {
  return (
    candidateEpoch === currentEpoch &&
    typeof candidateRevision === "number" &&
    typeof currentRevision === "number" &&
    candidateRevision < currentRevision
  );
}

export function reconcileStableConversationHistory(
  current: ChatHistory | null,
  stable: ChatHistory,
): ChatHistory {
  const mergedStable =
    stable.model === undefined && current?.model !== undefined
      ? { ...stable, model: current.model }
      : stable;
  const currentControl = current?.control;
  if (!currentControl) return reconcileDurableTerminal(mergedStable);
  const stableControl = mergedStable.control;
  if (
    stableControl &&
    !controlVersionIsOlder(
      stableControl.placement?.authority_epoch ?? null,
      stableControl.revision,
      currentControl.placement?.authority_epoch ?? null,
      currentControl.revision,
    )
  ) {
    return reconcileDurableTerminal({
      ...mergedStable,
      status: stableControl.active_turn ? "running" : "idle",
      active_turn: stableControl.active_turn ?? null,
    });
  }
  return reconcileDurableTerminal({
    ...mergedStable,
    status: currentControl.active_turn ? "running" : "idle",
    active_turn: currentControl.active_turn ?? null,
    control: currentControl,
  });
}

function streamEventMatchesConversation(
  event: ConversationStreamEvent,
  chatId: string,
): boolean {
  if (!("raw" in event) || !event.raw || typeof event.raw !== "object") {
    return true;
  }
  const raw = event.raw as Record<string, unknown>;
  const address = raw.address;
  if (address && typeof address === "object" && !Array.isArray(address)) {
    const addressRecord = address as Record<string, unknown>;
    return addressRecord.chat_id === chatId;
  }
  if (event.kind === "history_watermark_reached" && event.chatId) {
    return event.chatId === chatId;
  }
  if (event.kind === "history_refresh_required" && event.chatId) {
    return event.chatId === chatId;
  }
  return true;
}

export type ConversationActivityCursor = {
  generation: string;
  sequence: number;
};

function conversationActivityPosition(
  event: ConversationStreamEvent,
): ConversationActivityCursor | null {
  if (!("raw" in event) || !event.raw || typeof event.raw !== "object") {
    return null;
  }
  const raw = event.raw as Record<string, unknown>;
  const generation = raw.activity_generation;
  const sequence = raw.activity_sequence;
  if (
    typeof generation !== "string" ||
    !generation ||
    typeof sequence !== "number" ||
    !Number.isSafeInteger(sequence) ||
    sequence < 1
  ) {
    return null;
  }
  return { generation, sequence };
}

function advanceConversationActivityCursor(
  cursor: ConversationActivityCursor | null,
  event: ConversationStreamEvent,
): {
  cursor: ConversationActivityCursor | null;
  accept: boolean;
} {
  const position = conversationActivityPosition(event);
  if (!position) return { cursor, accept: true };
  if (!cursor || cursor.generation !== position.generation) {
    return { cursor: position, accept: true };
  }
  if (position.sequence <= cursor.sequence) {
    return { cursor, accept: false };
  }
  return { cursor: position, accept: true };
}

function messageStringId(message: Message): string | null {
  return typeof message.id === "string" && message.id ? message.id : null;
}

function rawString(
  raw: Record<string, unknown> | undefined,
  key: string,
): string | null {
  const value = raw?.[key];
  return typeof value === "string" && value ? value : null;
}

function matchingUserMessageIndex(
  messages: Message[],
  activeUser: Message,
): number {
  const activeSubmissionId = submissionIdFromMessage(activeUser);
  if (activeSubmissionId) {
    return messages.findIndex(
      (message) =>
        message.role === "user" &&
        submissionIdFromMessage(message) === activeSubmissionId,
    );
  }
  const activeId = messageStringId(activeUser);
  const activeDeviceDeliveryId = deviceDeliveryIdFromMessage(activeUser);
  const activeTurnId = messageTurnId(activeUser);
  if (activeId) {
    const idIndex = messages.findIndex(
      (message) =>
        message.role === "user" && messageStringId(message) === activeId,
    );
    if (idIndex >= 0) return idIndex;
  }
  if (activeDeviceDeliveryId) {
    return messages.findIndex(
      (message) =>
        message.role === "user" &&
        deviceDeliveryIdFromMessage(message) === activeDeviceDeliveryId,
    );
  }
  if (activeTurnId) {
    return messages.findIndex(
      (message) =>
        message.role === "user" && messageTurnId(message) === activeTurnId,
    );
  }
  return -1;
}

function responseMessagesAfterUser(messages: Message[], userIndex: number) {
  const response: Message[] = [];
  for (let index = userIndex + 1; index < messages.length; index += 1) {
    const message = messages[index];
    if (message.role === "user") break;
    response.push(message);
  }
  return response;
}

export function activeRunCoveredByHistory(
  history: ChatHistory | null,
  activeUser: Message | null,
  fold: ConversationStreamFold,
): boolean {
  const messages = history?.messages || [];
  if (messages.length === 0) return false;

  const responseMessages = (() => {
    if (!activeUser)
      return messages.filter((message) => message.role !== "user");
    const userIndex = matchingUserMessageIndex(messages, activeUser);
    return userIndex >= 0 ? responseMessagesAfterUser(messages, userIndex) : [];
  })();

  if (fold.output.length === 0) return responseMessages.length > 0;
  if (responseMessages.length === 0) return false;
  return liveRunMessages(activeUser, fold)
    .filter((message) => message.role !== "user")
    .every((message) => liveMessageCoveredByHistory(message, responseMessages));
}

/**
 * A live gap that needs the current durable history merged into the view.
 *
 * Local broadcast gaps and remote authority gaps both arrive here. A missing
 * `deliveryId` is a conversation-level gap, never "no gap".
 */
export type ConversationGap = {
  chatId: string | null;
  authorityEpoch: string | null;
  connectionIdentity: string | null;
  deliveryId: string | null;
};

/** Identity captured when the gap was observed; the catch-up must still match it. */
export type GapRecoveryIdentity = {
  chatId: string;
  authorityEpoch: string | null;
  connectionIdentity: string | null;
};

export type GapDiscardReason =
  | "chat_mismatch"
  | "authority_epoch_mismatch"
  | "connection_mismatch";

export type GapRecoveryDecision =
  | { kind: "catch_up"; gap: ConversationGap }
  | { kind: "discard"; reason: GapDiscardReason };

/**
 * The single Gap judgement for every live path. Unknown identity fields are
 * tolerated; a known mismatch is discarded instead of mixing another Chat,
 * authority Epoch or connection into this view.
 */
export function decideGapRecovery(
  gap: ConversationGap,
  identity: GapRecoveryIdentity,
): GapRecoveryDecision {
  if (gap.chatId && gap.chatId !== identity.chatId)
    return { kind: "discard", reason: "chat_mismatch" };
  if (
    gap.authorityEpoch &&
    identity.authorityEpoch &&
    gap.authorityEpoch !== identity.authorityEpoch
  )
    return { kind: "discard", reason: "authority_epoch_mismatch" };
  if (
    gap.connectionIdentity &&
    identity.connectionIdentity &&
    gap.connectionIdentity !== identity.connectionIdentity
  )
    return { kind: "discard", reason: "connection_mismatch" };
  return { kind: "catch_up", gap };
}

/**
 * A catch-up result is stale when its authority Epoch is strictly older than
 * the Epoch observed when the Gap was raised. A newer Epoch is a legitimate
 * takeover and must still land.
 */
export function gapResultIsStale(
  gap: ConversationGap,
  resultEpoch: string | null,
): boolean {
  if (!gap.authorityEpoch || !resultEpoch) return false;
  return compareAuthorityEpoch(resultEpoch, gap.authorityEpoch) === -1;
}

export type CompactionStatus = { active: boolean; message?: string };
type Mutation = Extract<ConversationStreamEvent, { kind: "history_mutated" }>;

export type ActivityUpdate = {
  transitions: (
    | Mutation
    | Extract<ConversationStreamEvent, { kind: "conversation_control" }>
  )[];
  completedDeliveries: string[];
  refreshHistory: boolean;
  hydrationDevices: Set<string>;
  refreshApproval: false | "request" | "turn_terminal";
  /** Set when this update carried a local or remote live Gap. */
  gap?: ConversationGap;
  event?: ConversationStreamEvent;
  fold?: ConversationStreamFold;
  compaction?: CompactionStatus | null;
  replay?: {
    fold: ConversationStreamFold;
    user: Message | null;
    compaction: CompactionStatus | null | undefined;
  };
};

function emptyUpdate(): ActivityUpdate {
  return {
    transitions: [],
    completedDeliveries: [],
    refreshHistory: false,
    hydrationDevices: new Set(),
    refreshApproval: false,
  };
}

/** One scoped view owns acceptance of history, controls and activity. No I/O. */
export class ConversationConvergence {
  readonly viewKey: string;

  constructor(viewKey: string) {
    this.viewKey = viewKey;
  }
  private historyVersion = 0;
  private coverage: ChatHistory["durable_coverage"];
  private control: ConversationControlView | null = null;
  private projection: ConversationProjectionState | null = null;
  private gapDiscard: {
    reason: GapDiscardReason;
    gap: ConversationGap;
  } | null = null;

  /**
   * Accept or discard one local/remote Gap before any catch-up read starts.
   * A discard is retained so callers can surface an observable reason.
   */
  applyGapRecovery(
    gap: ConversationGap,
    identity: GapRecoveryIdentity,
  ): GapRecoveryDecision {
    const decision = decideGapRecovery(gap, identity);
    if (decision.kind === "discard")
      this.gapDiscard = { reason: decision.reason, gap };
    return decision;
  }

  /** Record a catch-up result that arrived for a stale identity. */
  recordGapResultDiscard(reason: GapDiscardReason, gap: ConversationGap): void {
    this.gapDiscard = { reason, gap };
  }

  get lastGapDiscard(): {
    reason: GapDiscardReason;
    gap: ConversationGap;
  } | null {
    return this.gapDiscard;
  }

  beginHistoryRead(): { viewKey: string; version: number } {
    return { viewKey: this.viewKey, version: this.historyVersion };
  }

  acceptHistory(
    ticket: { viewKey: string; version: number },
    history: ChatHistory,
  ): boolean {
    if (
      ticket.viewKey !== this.viewKey ||
      ticket.version !== this.historyVersion ||
      !acceptsDurableHistory(this.coverage ?? null, history.durable_coverage)
    )
      return false;
    this.coverage = history.durable_coverage ?? this.coverage;
    return true;
  }

  invalidateHistory(): void {
    this.historyVersion += 1;
    this.coverage = undefined;
    this.projection = null;
  }

  acceptControl(control: ConversationControlView): boolean {
    if (
      this.control &&
      controlVersionIsOlder(
        control.placement?.authority_epoch ?? null,
        control.revision,
        this.control.placement?.authority_epoch ?? null,
        this.control.revision,
      )
    )
      return false;
    this.control = control;
    return true;
  }

  project(input: ConversationProjectionInput): ConversationProjectionState {
    this.projection = reduceConversationProjection(this.projection, input);
    if (
      acceptsDurableHistory(
        this.coverage ?? null,
        this.projection.durableCoverage ?? undefined,
      )
    ) {
      this.coverage = this.projection.durableCoverage ?? this.coverage;
    }
    return this.projection;
  }

  openActivity(
    chatId: string,
    cursor: ConversationActivityCursor | null,
    connectionIdentity: string | null = null,
  ): ConversationActivity {
    return new ConversationActivity(chatId, cursor, connectionIdentity);
  }
}

/** Subscription-local replay staging; only complete batches advance the visible cursor. */
class ConversationActivity {
  private watermarks = new Set<string>();
  private pending: {
    fold: ConversationStreamFold;
    user: Message | null;
    compaction: CompactionStatus | null | undefined;
    cursor: ConversationActivityCursor | null;
    update: ActivityUpdate;
  } | null = null;

  private readonly chatId: string;
  private readonly connectionIdentity: string | null;
  cursor: ConversationActivityCursor | null;

  constructor(
    chatId: string,
    cursor: ConversationActivityCursor | null,
    connectionIdentity: string | null = null,
  ) {
    this.chatId = chatId;
    this.connectionIdentity = connectionIdentity;
    this.cursor = cursor;
  }

  consume(
    event: ConversationStreamEvent,
    current: {
      fold: ConversationStreamFold;
      user: Message | null;
      hasOverlay: boolean;
      currentDeviceId: string | null | undefined;
    },
  ): ActivityUpdate | null {
    const replay = event.kind === "stream_replay";
    if (replay && !this.pending) {
      const checkpoint = event.events.some(
        (frame) =>
          "raw" in frame &&
          typeof frame.raw === "object" &&
          frame.raw?.activity_checkpoint === true,
      );
      this.pending = {
        fold: checkpoint ? initialConversationStreamFold : current.fold,
        user: null,
        compaction: undefined,
        cursor: checkpoint ? null : this.cursor,
        update: emptyUpdate(),
      };
    }
    const update = this.pending?.update ?? emptyUpdate();
    for (const frame of replay ? event.events : [event]) {
      if (!streamEventMatchesConversation(frame, this.chatId)) continue;
      const activity = advanceConversationActivityCursor(
        this.pending ? this.pending.cursor : this.cursor,
        frame,
      );
      if (this.pending) this.pending.cursor = activity.cursor;
      else this.cursor = activity.cursor;
      if (!activity.accept) continue;
      switch (frame.kind) {
        case "conversation_control":
          update.transitions.push(frame);
          if (!frame.control.active_turn && current.hasOverlay)
            update.refreshHistory = true;
          continue;
        case "history_watermark_reached": {
          const key = `${frame.durableSequence}:${frame.manifestHash}`;
          if (!this.watermarks.has(key)) {
            this.watermarks.add(key);
            update.refreshHistory = true;
            if (
              frame.authorityDeviceId &&
              frame.authorityDeviceId !== current.currentDeviceId
            )
              update.hydrationDevices.add(frame.authorityDeviceId);
          }
          continue;
        }
        case "history_refresh_required":
          update.refreshHistory = true;
          update.gap = {
            chatId: frame.chatId ?? null,
            authorityEpoch: rawString(frame.raw, "authority_epoch"),
            connectionIdentity: this.connectionIdentity,
            deliveryId: null,
          };
          continue;
        case "device_delivery_accepted":
          // A session-level acceptance carries no delivery identity. It is a
          // conversation-level gap: catch up instead of folding it away.
          if (!frame.deviceDeliveryId) {
            update.refreshHistory = true;
            update.gap = {
              chatId: frame.chatId,
              authorityEpoch: null,
              connectionIdentity: this.connectionIdentity,
              deliveryId: null,
            };
          }
          continue;
        case "history_mutated":
          update.transitions.push(frame);
          if (frame.action === "rolled_back") {
            update.refreshHistory = true;
            if (this.pending) {
              this.pending.fold = initialConversationStreamFold;
              this.pending.user = null;
              this.pending.compaction = null;
              update.compaction = null;
              update.refreshApproval = false;
            }
          }
          continue;
        case "parse_error":
          update.refreshHistory = true;
          break;
        case "turn_terminal":
          update.refreshHistory = true;
          update.refreshApproval ||= "turn_terminal";
          if (frame.deviceDeliveryId)
            update.completedDeliveries.push(frame.deviceDeliveryId);
          break;
      }
      if (
        frame.kind === "message_updated" &&
        frame.message.type === "tool_approval_request"
      )
        update.refreshApproval = "request";
      if (frame.kind === "context_compaction") {
        update.compaction =
          frame.status === "started"
            ? { active: true, message: frame.message }
            : null;
      }
      const user = this.pending ? this.pending.user : current.user;
      const fold = this.pending ? this.pending.fold : current.fold;
      const nextFold =
        frame.kind === "user_message"
          ? initialConversationStreamFold
          : foldConversationStreamEvent(
              { ...fold, turnId: fold.turnId ?? messageTurnId(user) },
              frame,
            );
      if (this.pending) {
        this.pending.fold = nextFold;
        if (frame.kind === "user_message") this.pending.user = frame.message;
        if (update.compaction !== undefined)
          this.pending.compaction = update.compaction;
      } else {
        update.event = frame;
        update.fold = nextFold;
      }
    }
    if (replay) {
      if (!event.complete) return null;
      const pending = this.pending!;
      this.cursor = pending.cursor;
      update.replay = {
        fold: pending.fold,
        user: pending.user,
        compaction: pending.compaction,
      };
      this.pending = null;
    }
    return update;
  }
}
