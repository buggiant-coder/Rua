import { useCallback, useEffect, useRef, useState } from "react";

import { chatApi } from "@/api/modules/chat";
import { projectChatsApi } from "@/api/modules/projectChats";
import type { ChatSpec } from "@/api/types";
import { DEFAULT_CHAT_LIST_SORT } from "@/api/types/chatListSort";
import {
  subscribeConversationNavigation,
  subscribeConversationMetadata,
} from "../conversationNavigationEvents";

export type NavigationScope =
  | { kind: "standalone"; id?: undefined }
  | { kind: "project"; id: string };

export const PAGE_SIZE = 20;
const INITIAL_PAGE_SIZE = 5;

export function scopeKey(scope: NavigationScope): string {
  return scope.kind === "project" ? `project:${scope.id}` : "independent";
}

const metadataFields = [
  "name",
  "tag",
  "pinned",
  "pin_order",
  "archived",
  "updated_at",
] as const;
type MetadataField = (typeof metadataFields)[number];
/**
 * Fields the sidebar projects. A row whose signature is unchanged is the same
 * row: keeping the previous object lets React (and memoized rows) skip work
 * instead of re-rendering the whole list on every poll.
 */
const visibleFields = [
  "name",
  "tag",
  "pinned",
  "pin_order",
  "archived",
  "updated_at",
  "created_at",
  "status",
  "project_id",
  "agent_id",
] as const;
/** Collapse bursts of invalidations (metadata + activity + poll) into one read. */
const REFRESH_COALESCE_MS = 120;
type FieldUpdate = {
  token: number;
  pending: boolean;
  value: unknown;
  previous?: FieldUpdate;
};
type MetadataOverlay = {
  chat: ChatSpec;
  fields: Map<MetadataField, FieldUpdate>;
};

function activity(chat: ChatSpec) {
  return Date.parse(chat.updated_at || chat.created_at || "") || 0;
}
function sortChats(chats: ChatSpec[]) {
  return chats.sort(
    (a, b) =>
      Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)) ||
      (a.pinned && b.pinned ? (a.pin_order ?? 0) - (b.pin_order ?? 0) : 0) ||
      activity(b) - activity(a) ||
      a.id.localeCompare(b.id),
  );
}
function rowSignature(chat: ChatSpec): string {
  return JSON.stringify(visibleFields.map((field) => chat[field] ?? null));
}
/**
 * Keep the previous object for every row whose visible fields did not change,
 * so an unchanged refresh produces an identical list with identical rows.
 */
function reuseRows(previous: ChatSpec[], next: ChatSpec[]): ChatSpec[] {
  const byId = new Map(previous.map((chat) => [chat.id, chat]));
  return next.map((chat) => {
    const prior = byId.get(chat.id);
    return prior && rowSignature(prior) === rowSignature(chat) ? prior : chat;
  });
}
function sameRows(a: ChatSpec[], b: ChatSpec[]): boolean {
  return a.length === b.length && a.every((chat, index) => chat === b[index]);
}
function applyOverlay(chat: ChatSpec, overlay?: MetadataOverlay): ChatSpec {
  if (!overlay) return chat;
  return {
    ...chat,
    ...Object.fromEntries(
      [...overlay.fields].map(([key, field]) => [key, field.value]),
    ),
  };
}

export function useConversationGroup(
  scope: NavigationScope,
  expanded: boolean,
) {
  const [chats, setChats] = useState<ChatSpec[]>([]);
  const [hasMore, setHasMore] = useState(false);
  // Pending/acknowledged fields belong to this list projection until a list read catches up.
  const overlays = useRef(new Map<string, MetadataOverlay>());
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const removeChat = useCallback((chatId: string) => {
    overlays.current.delete(chatId);
    setChats((current) => current.filter((chat) => chat.id !== chatId));
  }, []);
  const requestRef = useRef(0);
  const loadedRef = useRef(false);
  const staleRef = useRef(true);
  const loadingRef = useRef(false);
  const offsetRef = useRef(0);
  const { kind, id } = scope;

  const load = useCallback(
    async (append = false) => {
      if (append && loadingRef.current) return;
      const request = ++requestRef.current;
      loadingRef.current = true;
      // A background refresh must not look like a reload: only the first read and
      // an explicit append show a loading state.
      if (append || !loadedRef.current) setLoading(true);
      setError(null);
      const membershipChanged = [...overlays.current.values()].some(
        (overlay) =>
          overlay.fields.has("pinned") || overlay.fields.has("archived"),
      );
      // Pin and archive changes can reorder the loaded prefix. Refresh it before appending.
      const appendPage = append && !membershipChanged;
      const offset = appendPage ? offsetRef.current : 0;
      const params = {
        offset,
        limit: appendPage
          ? PAGE_SIZE
          : Math.max(
              INITIAL_PAGE_SIZE,
              offsetRef.current + (append ? PAGE_SIZE : 0),
            ),
        view: "user" as const,
        archived: false,
        ...DEFAULT_CHAT_LIST_SORT,
      };
      try {
        const incomingPages = new Map<string, ChatSpec>();
        let next = offset;
        let total = 0;
        let pageHasMore = false;
        do {
          const pageParams = {
            ...params,
            offset: next,
            limit: Math.min(200, offset + params.limit - next),
          };
          const page =
            kind === "project"
              ? await projectChatsApi.listChats(id, pageParams)
              : await chatApi.listChats({
                  ...pageParams,
                  without_project: true,
                });
          if (request !== requestRef.current) return;
          for (const chat of page.data) incomingPages.set(chat.id, chat);
          next += page.data.length;
          total = page.total;
          pageHasMore = page.data.length > 0 && next < total;
          if (page.data.length < pageParams.limit) break;
        } while (!appendPage && next < offset + params.limit && pageHasMore);
        const result = { data: [...incomingPages.values()], total };
        const incoming = new Map(result.data.map((chat) => [chat.id, chat]));
        for (const [chatId, overlay] of overlays.current) {
          const fetched = incoming.get(chatId);
          if (!fetched) {
            if (
              !appendPage &&
              ![...overlay.fields.values()].some((field) => field.pending)
            )
              overlays.current.delete(chatId);
            continue;
          }
          for (const [field, update] of overlay.fields) {
            if (
              !update.pending &&
              (Object.is(fetched[field], update.value) ||
                activity(fetched) > activity(overlay.chat))
            )
              overlay.fields.delete(field);
          }
          if (overlay.fields.size === 0) overlays.current.delete(chatId);
        }
        setChats((current) => {
          const merged = new Map(
            (appendPage ? current : []).map((chat) => [chat.id, chat]),
          );
          for (const chat of result.data) merged.set(chat.id, chat);
          for (const [chatId, overlay] of overlays.current) {
            merged.set(
              chatId,
              applyOverlay(
                merged.get(chatId) ??
                  current.find((chat) => chat.id === chatId) ??
                  overlay.chat,
                overlay,
              ),
            );
          }
          const projection = reuseRows(
            current,
            sortChats([...merged.values()].filter((chat) => !chat.archived)),
          );
          // Nothing the sidebar renders changed: keep the previous array so React
          // bails out instead of re-rendering every row.
          return sameRows(current, projection) ? current : projection;
        });
        offsetRef.current = next;
        // Count the server page, not optimistic pin membership, to decide whether more exists.
        setHasMore(pageHasMore);
        loadedRef.current = true;
        staleRef.current = false;
      } catch (cause) {
        if (request !== requestRef.current) return;
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        if (request === requestRef.current) {
          loadingRef.current = false;
          setLoading(false);
        }
      }
    },
    [id, kind],
  );

  useEffect(
    () =>
      subscribeConversationMetadata((_address, chat, change) => {
        const belongsToGroup =
          kind === "project" ? chat.project_id === id : !chat.project_id;
        if (!belongsToGroup) return;
        const previousOverlay = overlays.current.get(chat.id);
        if (!previousOverlay && !chats.some((item) => item.id === chat.id))
          return;
        const overlay = previousOverlay ?? {
          chat,
          fields: new Map<MetadataField, FieldUpdate>(),
        };
        const fields = change
          ? metadataFields.filter((field) => change.fields.includes(field))
          : metadataFields;
        const accepted: MetadataField[] = [];
        for (const field of fields) {
          const previous = overlay.fields.get(field);
          if (
            change &&
            change.phase !== "optimistic" &&
            previous?.token !== change.token
          )
            continue;
          accepted.push(field);
          if (change?.phase === "rollback") {
            if (previous?.previous)
              overlay.fields.set(field, previous.previous);
            else overlay.fields.delete(field);
          } else {
            overlay.fields.set(field, {
              token: change?.token ?? 0,
              pending: change?.phase === "optimistic",
              value: chat[field],
              previous: change?.phase === "optimistic" ? previous : undefined,
            });
          }
        }
        if (
          change?.phase === "commit" &&
          accepted.length > 0 &&
          activity(chat) >= activity(overlay.chat)
        ) {
          overlay.fields.set("updated_at", {
            token: change.token,
            pending: false,
            value: chat.updated_at,
          });
          accepted.push("updated_at");
        }
        const patch = Object.fromEntries(
          accepted.map((field) => [field, chat[field]]),
        );
        overlay.chat = { ...overlay.chat, ...patch };
        if (overlay.fields.size > 0) overlays.current.set(chat.id, overlay);
        else overlays.current.delete(chat.id);
        setChats((current) => {
          const existing = current.find((item) => item.id === chat.id);
          if (!existing && change?.phase !== "rollback") return current;
          const updated = applyOverlay(
            { ...(existing ?? chat), ...patch },
            overlay,
          );
          const remaining = current.filter((item) => item.id !== chat.id);
          return sortChats(
            updated.archived ? remaining : [...remaining, updated],
          );
        });
      }),
    [chats, id, kind],
  );

  useEffect(() => {
    return subscribeConversationNavigation(
      (_address, background, projectId) => {
        if (
          projectId !== undefined &&
          projectId !== (kind === "project" ? id : null)
        )
          return;
        if (background && loadingRef.current) return;
        staleRef.current = true;
        requestRef.current += 1;
        loadingRef.current = false;
        setRevision((value) => value + 1);
      },
    );
  }, [id, kind]);

  useEffect(() => {
    if (!expanded) {
      setLoading(false);
      return;
    }
    if (!staleRef.current) return;
    // The first read must land immediately; refreshes wait out a burst so a
    // metadata change plus its activity boundary produce a single list read.
    const timer =
      loadedRef.current === false
        ? undefined
        : setTimeout(() => {
            if (staleRef.current) void load();
          }, REFRESH_COALESCE_MS);
    if (timer === undefined) void load();
    return () => {
      if (timer !== undefined) clearTimeout(timer);
      requestRef.current += 1;
      if (loadingRef.current) staleRef.current = true;
      loadingRef.current = false;
    };
  }, [expanded, load, revision]);

  return {
    chats,
    removeChat,
    loaded: loadedRef.current,
    loading,
    error,
    hasMore,
    reload: () => void load(),
    loadMore: () => void load(true),
  };
}
