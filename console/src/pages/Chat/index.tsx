import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type SetStateAction,
  type UIEvent,
} from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import ChatHeader from "./ChatHeader";
import ExecutionDirectoryFields from "./ExecutionDirectoryFields";
import { validateExecutionPosition } from "@/api/modules/executionDirectory";
import { ChatConfigurationUpdateButton } from "./ChatConfigurationUpdateButton";
import { androidRuntimeActions } from "@/utils/androidRuntime";
import {
  AlertTriangle,
  FolderPlus,
  ListTodo,
  MessageSquarePlus,
  MessagesSquare,
  Monitor,
  PanelRight,
  PencilLine,
  RefreshCw,
  SlidersHorizontal,
  Wrench,
  ShieldCheck,
  Upload,
  Zap,
} from "lucide-react";
import {
  Btn,
  Modal,
  Radio,
  RadioGroup,
  Spinner,
  Tag,
  TextInput,
  Tooltip,
  toast,
} from "@/ui";
import type { MenuProps } from "@/ui";
import { chatApi } from "@/api/modules/chat";
import { agentsApi } from "@/api/modules/agents";
import { projectsApi } from "@/api/modules/projects";
import { acpApi } from "@/api/modules/acp";
import {
  projectChatsApi,
  type ProjectResourcePolicyView,
} from "@/api/modules/projectChats";
import type { ProjectDescriptor } from "@/api/types/project";
import ProjectSelector from "@/components/ProjectSelector";
import CreateProjectDialog from "@/pages/Projects/CreateProjectDialog";
import {
  clearProjectChatDraftState,
  discardProjectChatLocalState,
  projectChatDraftKey,
  projectChatExecutionAgent,
  rememberProjectChat,
  resolveProjectChatPath,
} from "@/pages/Projects/projectChatNavigation";
import ProjectChatsDrawer from "@/pages/Projects/ProjectChat/ProjectChatsDrawer";
import { ProjectShellDrawer } from "@/pages/Projects/ProjectChat/ProjectShellControls";
import { registerProjectNavigationAgent } from "@/layouts/conversationNavigationAgent";
import { isMobile } from "@/utils/isMobile";
import {
  invalidateConversationNavigation,
  publishConversationMetadata,
  registerNewConversationAction,
  subscribeConversationDeleted,
  subscribeConversationMetadata,
  subscribeConversationNavigation,
} from "@/layouts/conversationNavigationEvents";
import { historyProvesConversationMaterialized } from "./conversationRouteController";
import type { DeviceDto } from "@/api/modules/sync";
import type {
  AgentsRunningConfig,
  ChatHistory,
  ChatRunningConfig,
  ConversationListView,
  ExecutionPosition,
  ModelSlot,
} from "@/api/types";
import ChatSearchResults from "./ChatSearchResults";
import type { ChatSpec, ChatTag } from "@/api/types";
import type { ACPChatStatus } from "@/api/types";
import {
  DEFAULT_CHAT_LIST_SORT,
  type ChatListSort,
} from "@/api/types/chatListSort";
import {
  agentConversationTarget,
  conversationApi,
  type ConversationApiTarget,
} from "@/api/modules/conversation";
import { useAgentStore } from "@/stores/agentStore";
import ChatAgentSelector from "./ChatAgentSelector";
import { useChatAgentSelection } from "./useChatAgentSelection";
import ContentTransitionFrame from "@/layouts/ContentTransitionFrame";
import {
  ChatOptionRow,
  ChatOptionSection,
  ChatOptionsLayout,
  RunningConfigOptions,
} from "@/components/RunningConfigOptions";
import ChatHistoryDrawer from "./ChatHistoryDrawer";
import { nextChatTag } from "./chatTag";
import * as drafts from "./drafts";
import ModelSelector from "./ModelSelector";
import OwnedConversationSurface from "./owned/OwnedConversationSurface";
import { useConversationActivityWake } from "./owned/useConversationActivityWake";
import type { AcpHistoryPreviewPayload } from "./owned/useConversationViewRuntime";
import ACPEnterDialog from "./ACPEnterDialog";
import {
  chatDraftScope,
  clearDraftConversation,
  loadDraftConversationId,
  loadDraftConversationAcp,
  saveDraftConversationAcp,
} from "./conversationLifecycle";
import LlmDebugCaptureControl from "./LlmDebugCaptureControl";
import TaskActivityDrawer from "./tasks/TaskActivityDrawer";
import { exportConversationAsMarkdown } from "./exportConversation";
import {
  readChatBlockPreferences,
  writeChatBlockPreferences,
  type ChatBlockCollapsePreferences,
  type ChatBlockPreferenceKey,
} from "./owned/blockPreferences";
import {
  CHAT_SUBMITTED_EVENT,
  readAuthorityPlacementSnapshot,
  readChatViewTitleCache,
  type ChatSubmittedEventDetail,
} from "./owned/useConversationViewRuntime";
import {
  acpStatusFromConversationControl,
  applyConfirmedAuthorityPlacement,
  chatHistoryAuthorityPlacement,
  chatMetaAuthorityPlacement,
  compareAuthorityEpoch,
  convergeAuthorityPlacementHistory,
  isAuthorityPlacementOutcomeUnknown,
  readChatAuthorityPlacementUnknown,
  rememberChatAuthorityPlacementUnknown,
  removeAcpBindingFromHistory,
  resolveChatPlacement,
  type ChatAuthorityPlacementUnknown,
} from "./chatPlacementState";
import {
  forgetChatId,
  resolveChatEntry,
  openChatDraft,
  saveLastChatId,
} from "./chatNavigation";
import { useConversationLifecycle } from "./useConversationLifecycle";
import { chatPath, resolveStandaloneChatPath } from "./conversationAddress";
import { navigateWithPageTransition } from "../../layouts/pageTransition";
import {
  cancelPreparedChatTransition,
  prepareChatTransition,
} from "./preparedChatTransition";
import { useMultiDeviceFeatureAvailability } from "@/hooks/useMultiDeviceFeatureAvailability";
import "./owned-chat-page.css";

const CHAT_DRAWER_PAGE_SIZE = 10;
type SessionLoadMode = "replace" | "append";

const CHAT_BLOCK_SETTING_ROWS: Array<{
  key: ChatBlockPreferenceKey;
  labelKey: string;
  tooltipKey: string;
  defaultLabel: string;
  defaultTooltip: string;
}> = [
  {
    key: "aggregateExpanded",
    labelKey: "chat.blocks.aggregate",
    tooltipKey: "chat.blocks.aggregateTooltip",
    defaultLabel: "Thinking/tool group",
    defaultTooltip:
      "Controls whether the combined thinking/tool group opens by default.",
  },
  {
    key: "thinkingExpanded",
    labelKey: "chat.blocks.thinking",
    tooltipKey: "chat.blocks.thinkingTooltip",
    defaultLabel: "Reasoning block",
    defaultTooltip:
      "Controls whether individual reasoning blocks open by default.",
  },
  {
    key: "toolExpanded",
    labelKey: "chat.blocks.tool",
    tooltipKey: "chat.blocks.toolTooltip",
    defaultLabel: "Tool block",
    defaultTooltip: "Controls whether individual tool blocks open by default.",
  },
];

function chatTitle(chat: ChatSpec): string {
  return chat.name?.trim() || chat.id;
}

function formatChatDate(raw: string | null | undefined): string {
  if (!raw) return "";
  const date = new Date(raw);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleString();
}

const REMOTE_TARGET_NOTICE_KEY = "rua:remote-target-first-use-notice";
const AUTHORITY_SWITCH_CACHE_NOTICE_DISABLED_KEY =
  "rua:authority-switch-cache-notice-disabled";

type CurrentChatSnapshot = {
  key: string;
  history: ChatHistory | null;
};

function controlAuthorityPlacementDeviceId(
  history: ChatHistory | null,
): string | null | undefined {
  if (!history?.control) return undefined;
  const deviceId = history?.control?.placement?.authority_device_id;
  return typeof deviceId === "string" && deviceId ? deviceId : null;
}

function controlAuthorityPlacementLocked(
  history: ChatHistory | null,
): boolean | undefined {
  const allowed = history?.control?.allowed_controls?.switch_authority;
  return allowed === undefined ? undefined : !allowed;
}

function shouldShowRemoteTargetFirstUseNotice(): boolean {
  try {
    return localStorage.getItem(REMOTE_TARGET_NOTICE_KEY) !== "true";
  } catch {
    return true;
  }
}

function isAuthoritySwitchCacheNoticeDisabled(): boolean {
  try {
    return (
      localStorage.getItem(AUTHORITY_SWITCH_CACHE_NOTICE_DISABLED_KEY) ===
      "true"
    );
  } catch {
    return false;
  }
}

function DeviceSwitchNotice({
  cacheMessage,
  remoteMessage,
  dontRemindLabel,
}: {
  cacheMessage?: string;
  remoteMessage?: string;
  dontRemindLabel: string;
}) {
  const [cacheNoticeDisabled, setCacheNoticeDisabled] = useState(false);

  return (
    <div className="rua-owned-device-switch-notice">
      {remoteMessage && <span>{remoteMessage}</span>}
      {cacheMessage && (
        <span className="rua-owned-device-switch-cache-notice">
          <span>{cacheMessage}</span>
          {!cacheNoticeDisabled && (
            <button
              type="button"
              onClick={() => {
                try {
                  localStorage.setItem(
                    AUTHORITY_SWITCH_CACHE_NOTICE_DISABLED_KEY,
                    "true",
                  );
                } catch {
                  // Preference persistence is best-effort.
                }
                setCacheNoticeDisabled(true);
              }}
            >
              {dontRemindLabel}
            </button>
          )}
        </span>
      )}
    </div>
  );
}

function showDeviceSwitchNotice({
  cacheMessage,
  remoteMessage,
  dontRemindLabel,
}: {
  cacheMessage?: string;
  remoteMessage?: string;
  dontRemindLabel: string;
}) {
  if (!cacheMessage && !remoteMessage) return;
  if (remoteMessage) {
    try {
      localStorage.setItem(REMOTE_TARGET_NOTICE_KEY, "true");
    } catch {
      // Notice persistence is best-effort.
    }
  }
  toast.info(
    <DeviceSwitchNotice
      cacheMessage={cacheMessage}
      remoteMessage={remoteMessage}
      dontRemindLabel={dontRemindLabel}
    />,
    8000,
  );
}

function deviceDisplayName(device: DeviceDto): string {
  return (
    device.label?.trim() || device.friendly_name?.trim() || device.device_id
  );
}

function searchStandaloneChats(query: string, offset: number) {
  return chatApi.searchChats(query, {
    without_project: true,
    view: "user",
    archived: false,
    offset,
  });
}

const OPTION_SECTION_STORAGE_KEY = "rua:chat-option-section-open";

const DEFAULT_OPTION_SECTIONS: Record<string, boolean> = {
  display: false,
  runtime: false,
  compaction: false,
  aggressive: false,
  token: false,
};

function readOptionSectionOpen(): Record<string, boolean> {
  try {
    const raw = window.localStorage.getItem(OPTION_SECTION_STORAGE_KEY);
    if (!raw) return { ...DEFAULT_OPTION_SECTIONS };
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    const result = { ...DEFAULT_OPTION_SECTIONS };
    for (const key of Object.keys(result)) {
      if (typeof parsed[key] === "boolean")
        result[key] = parsed[key] as boolean;
    }
    return result;
  } catch {
    return { ...DEFAULT_OPTION_SECTIONS };
  }
}

function writeOptionSectionOpen(state: Record<string, boolean>) {
  try {
    window.localStorage.setItem(
      OPTION_SECTION_STORAGE_KEY,
      JSON.stringify(state),
    );
  } catch {
    // Section state persistence is best-effort.
  }
}

function ChatBlockPreferenceControl({
  expanded,
  onChange,
}: {
  expanded: boolean;
  onChange: (expanded: boolean) => void;
}) {
  const { t } = useTranslation();
  return (
    <span className="rua-owned-chat-options-segmented">
      <button
        type="button"
        aria-pressed={!expanded}
        className={!expanded ? "is-selected" : undefined}
        onClick={() => onChange(false)}
      >
        {t("chat.blocks.collapsed", { defaultValue: "Collapsed" })}
      </button>
      <button
        type="button"
        aria-pressed={expanded}
        className={expanded ? "is-selected" : undefined}
        onClick={() => onChange(true)}
      >
        {t("chat.blocks.expanded", { defaultValue: "Expanded" })}
      </button>
    </span>
  );
}

export function ChatOptionsModal({
  open,
  chatId,
  selectedAgent,
  target,
  blockPreferences,
  onBlockPreferenceChange,
  onClose,
}: {
  open: boolean;
  chatId?: string;
  selectedAgent: string;
  target?: ConversationApiTarget;
  blockPreferences: ChatBlockCollapsePreferences;
  onBlockPreferenceChange: (
    key: ChatBlockPreferenceKey,
    expanded: boolean,
  ) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<ChatRunningConfig | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [applyingDefaults, setApplyingDefaults] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [openGroups, setOpenGroups] = useState<Record<string, boolean>>(
    readOptionSectionOpen,
  );
  const conversationTarget = useMemo(
    () => target ?? agentConversationTarget(selectedAgent),
    [selectedAgent, target],
  );

  useEffect(() => {
    writeOptionSectionOpen(openGroups);
  }, [openGroups]);

  function toggleGroup(id: string) {
    setOpenGroups((current) => ({ ...current, [id]: !current[id] }));
  }

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    setDraft(null);
    if (!chatId) {
      setLoading(false);
      return;
    }
    conversationApi
      .getRunningConfig(chatId)
      .then((config) => {
        if (cancelled) return;
        setDraft(config);
      })
      .catch((err) => {
        if (cancelled) return;
        const message =
          err instanceof Error ? err.message : t("chat.options.loadFailed");
        setLoadError(message);
        toast.error(message);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [chatId, conversationTarget, open, selectedAgent, t]);

  function setRunningField<K extends keyof ChatRunningConfig>(
    key: K,
    value: ChatRunningConfig[K],
  ) {
    setDraft((current) =>
      current
        ? {
            ...current,
            [key]: value,
          }
        : current,
    );
  }

  function setContextField<
    K extends keyof AgentsRunningConfig["context_compact"],
  >(key: K, value: AgentsRunningConfig["context_compact"][K]) {
    setDraft((current) =>
      current
        ? {
            ...current,
            context_compact: {
              ...current.context_compact,
              [key]: value,
            },
          }
        : current,
    );
  }

  function setToolResultField<
    K extends keyof AgentsRunningConfig["tool_result_compact"],
  >(key: K, value: AgentsRunningConfig["tool_result_compact"][K]) {
    setDraft((current) =>
      current
        ? {
            ...current,
            tool_result_compact: {
              ...current.tool_result_compact,
              [key]: value,
            },
          }
        : current,
    );
  }

  function setThinkingTurnsToKeep(value: number) {
    setDraft((current) =>
      current
        ? {
            ...current,
            context_compact: {
              ...current.context_compact,
              compact_with_thinking_block: value !== 0,
              thinking_turns_to_keep: value,
            },
          }
        : current,
    );
  }

  async function saveOptions() {
    if (!draft || !chatId) return;
    // Chat settings save in one step. The server returns the committed value,
    // which becomes the new local state; there is no preview or second confirm.
    setSaving(true);
    try {
      const updated = await conversationApi.updateRunningConfig(chatId, draft);
      setDraft(updated);
      toast.success(t("chat.options.saveSuccess"));
      onClose();
    } catch (err) {
      const message =
        err instanceof Error ? err.message : t("chat.options.saveFailed");
      toast.error(message);
    } finally {
      setSaving(false);
    }
  }

  async function applyGlobalRunningConfig() {
    if (!chatId) return;
    setApplyingDefaults(true);
    try {
      // Read the current options first so an unavailable configuration is
      // reported before the global defaults overwrite anything.
      await conversationApi.getRunningConfig(chatId);
      const defaults = await agentsApi.getAgentChatRunningDefaults(
        selectedAgent,
      );
      const config = await conversationApi.updateRunningConfig(
        chatId,
        defaults,
      );
      setDraft(config);
      setLoadError(null);
      toast.success(t("chat.options.saveSuccess"));
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : t("chat.options.saveFailed"),
      );
    } finally {
      setApplyingDefaults(false);
    }
  }

  const context = draft?.context_compact;
  const tools = draft?.tool_result_compact;

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={t("chat.options.title", { defaultValue: "Chat options" })}
      width={720}
      className="rua-owned-chat-options-modal"
      footer={
        <>
          <ChatConfigurationUpdateButton
            target={conversationTarget}
            chatId={chatId ?? ""}
            disabled={loading || saving || applyingDefaults}
            onApplied={onClose}
          />
          <Btn
            variant="outline"
            onClick={() => void applyGlobalRunningConfig()}
            loading={applyingDefaults}
            disabled={!chatId || loading || saving || applyingDefaults}
          >
            {t("chat.options.updateConfiguration", {
              defaultValue: "应用全局配置",
            })}
          </Btn>
          <Btn
            variant="outline"
            onClick={onClose}
            disabled={saving || applyingDefaults}
          >
            {t("common.cancel")}
          </Btn>
          <Btn
            onClick={() => void saveOptions()}
            loading={saving}
            disabled={!draft || applyingDefaults}
          >
            {t("common.save")}
          </Btn>
        </>
      }
    >
      <ChatOptionsLayout>
        <ChatOptionSection
          title={t("chat.blocks.menuTitle", {
            defaultValue: "Block display defaults",
          })}
          open={openGroups.display}
          onToggle={() => toggleGroup("display")}
        >
          {CHAT_BLOCK_SETTING_ROWS.map((row) => (
            <ChatOptionRow
              key={row.key}
              label={t(row.labelKey, { defaultValue: row.defaultLabel })}
              tooltip={t(row.tooltipKey, {
                defaultValue: row.defaultTooltip,
              })}
            >
              <ChatBlockPreferenceControl
                expanded={blockPreferences[row.key]}
                onChange={(expanded) =>
                  onBlockPreferenceChange(row.key, expanded)
                }
              />
            </ChatOptionRow>
          ))}
        </ChatOptionSection>

        {loading && (
          <div className="rua-owned-chat-options-loading">
            <Spinner size="sm" />
          </div>
        )}
        {!loading && loadError && (
          <div className="rua-owned-chat-options-error">{loadError}</div>
        )}
        {!loading && draft && context && tools && (
          <RunningConfigOptions
            value={draft}
            openSections={{
              runtime: openGroups.runtime,
              compaction: openGroups.compaction,
              aggressive: openGroups.aggressive,
              token: openGroups.token,
            }}
            onToggleSection={toggleGroup}
            onRunningChange={(key, value) =>
              setRunningField(key, value as never)
            }
            onContextChange={(key, value) =>
              setContextField(key, value as never)
            }
            onToolResultChange={(key, value) =>
              setToolResultField(key, value as never)
            }
            onThinkingTurnsChange={setThinkingTurnsToKeep}
          />
        )}
      </ChatOptionsLayout>
    </Modal>
  );
}

export function AgentChatPage({
  agentId,
  chatId,
  initialHistory = null,
  unmaterialized,
  project: initialProject,
  projects: initialProjects,
}: {
  agentId: string;
  chatId: string;
  initialHistory?: ChatHistory | null;
  unmaterialized?: boolean;
  project?: ProjectDescriptor;
  projects?: ProjectDescriptor[];
}) {
  const { t } = useTranslation();
  const location = useLocation();
  const navigate = useNavigate();
  const projectId = initialProject?.project_id ?? null;
  const draftScope = chatDraftScope(projectId);
  const [projectLifecycle] = useState(initialProject?.lifecycle ?? "active");
  const archived = projectLifecycle === "archived";
  const [projectDrawer, setProjectDrawer] = useState<
    "chats" | "workspace" | null
  >(null);
  const [sessionDrawerPath, setSessionDrawerPath] = useState<string | null>(
    null,
  );
  const sessionDrawerOpen = projectId
    ? projectDrawer === "chats"
    : sessionDrawerPath === location.pathname;
  const closeSessionList = () => {
    setSessionDrawerPath(null);
    setProjectDrawer(null);
  };
  const [projects, setProjects] = useState<ProjectDescriptor[]>(
    initialProjects ?? (initialProject ? [initialProject] : []),
  );
  const [createProjectOpen, setCreateProjectOpen] = useState(false);
  const [resourcePolicy, setResourcePolicy] =
    useState<ProjectResourcePolicyView | null>(null);
  const [resourcePolicyLoading, setResourcePolicyLoading] = useState(false);
  const [resourcePolicyError, setResourcePolicyError] = useState<string | null>(
    null,
  );
  const [compactLayout, setCompactLayout] = useState(
    () => isMobile() || window.innerWidth <= 768,
  );
  useEffect(() => {
    const resize = () =>
      setCompactLayout(isMobile() || window.innerWidth <= 768);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  const navigationHistoryKeyRef = useRef("");
  const renamedChatTitleRef = useRef<{
    key: string;
    title: string;
    previousTitles: string[];
  } | null>(null);

  useEffect(() => {
    if (projectId) return;
    let requestId = 0;
    const loadProjects = () => {
      const currentRequest = ++requestId;
      void projectsApi
        .list("active")
        .then((items) => {
          if (currentRequest === requestId) setProjects(items);
        })
        .catch((error: unknown) => {
          if (currentRequest === requestId)
            toast.error(error instanceof Error ? error.message : String(error));
        });
    };
    loadProjects();
    const unsubscribe = subscribeConversationNavigation((address) => {
      if (!address) loadProjects();
    });
    return () => {
      requestId += 1;
      unsubscribe();
    };
  }, [projectId]);

  useEffect(() => {
    const search = new URLSearchParams(location.search);
    if (search.get("conversations") !== "1") return;
    if (projectId) setProjectDrawer("chats");
    else setSessionDrawerPath(location.pathname);
    search.delete("conversations");
    navigate(
      {
        pathname: location.pathname,
        search: search.toString(),
        hash: location.hash,
      },
      { replace: true },
    );
  }, [location.hash, location.pathname, location.search, navigate, projectId]);

  const selectProject = async (project: ProjectDescriptor) => {
    const path = await resolveProjectChatPath(project.project_id);
    cancelPreparedChatTransition();
    navigateWithPageTransition(navigate, path);
  };
  const [taskDrawerOpen, setTaskDrawerOpen] = useState(false);
  const [sessions, setSessions] = useState<ChatSpec[]>([]);
  const [sessionsLoading, setSessionsLoading] = useState(false);
  const [sessionsLoadingMore, setSessionsLoadingMore] = useState(false);
  const [sessionsTotal, setSessionsTotal] = useState(0);
  const [sessionsPage, setSessionsPage] = useState(1);
  const [sessionSearch, setSessionSearch] = useState("");
  const [sessionsArchived, setSessionsArchived] = useState(false);
  const [sessionsRevision, setSessionsRevision] = useState(0);
  const [pendingArchiveChatIds, setPendingArchiveChatIds] = useState<
    Set<string>
  >(() => new Set());
  const [conversationView, setConversationView] =
    useState<ConversationListView>("user");
  const [collaborationFilters, setCollaborationFilters] = useState({
    sourceChatId: "",
    executor: "",
    status: "",
  });
  const sessionListSearch =
    sessionsArchived || conversationView === "collaboration"
      ? sessionSearch.trim()
      : "";
  const [sessionSort, setSessionSort] = useState<ChatListSort>(
    DEFAULT_CHAT_LIST_SORT,
  );
  const [sessionTagFilter, setSessionTagFilter] = useState<ChatTag | null>(
    null,
  );
  const [currentChatTitle, setCurrentChatTitle] = useState("");
  const [currentChatSnapshot, setCurrentChatSnapshot] =
    useState<CurrentChatSnapshot | null>(
      initialHistory
        ? { key: `chat:${chatId}`, history: initialHistory }
        : null,
    );
  const [blockPreferences, setBlockPreferences] =
    useState<ChatBlockCollapsePreferences>(() => readChatBlockPreferences());
  const { devices: syncDevices } = useMultiDeviceFeatureAvailability();
  const currentDeviceId =
    syncDevices.find((device) => device.is_self)?.device_id ?? null;
  const [authorityPlacementModalOpen, setAuthorityPlacementModalOpen] =
    useState(false);
  const [
    authorityPlacementPendingDeviceId,
    setAuthorityPlacementPendingDeviceId,
  ] = useState<string | null>(null);
  const authorityPlacementSaving = authorityPlacementPendingDeviceId !== null;
  const [authorityPlacementUnknown, setAuthorityPlacementUnknown] =
    useState<ChatAuthorityPlacementUnknown | null>(null);
  const [authorityPlacementRechecking, setAuthorityPlacementRechecking] =
    useState(false);
  const [chatOptionsOpen, setChatOptionsOpen] = useState(false);
  const [contextEditorOpen, setContextEditorOpen] = useState(false);
  const [acpEnterOpen, setACPEnterOpen] = useState(false);
  const [optimisticAcpStatus, setOptimisticAcpStatus] =
    useState<ACPChatStatus | null>(null);
  const optimisticAcpControlBaselineRef = useRef<string | null>(null);
  const [acpHistoryPreview, setAcpHistoryPreview] =
    useState<AcpHistoryPreviewPayload | null>(null);
  const [authorityPlacementDraft, setAuthorityPlacementDraft] =
    useState<ExecutionPosition | null>(null);
  const [committedAuthorityPlacement, setCommittedAuthorityPlacement] =
    useState<ChatSpec["meta"] | null>(null);
  const submittedTitleRef = useRef<Record<string, string>>({});
  const chatTitleHintRef = useRef<Record<string, string>>({});
  const chatHasUserMessagesRef = useRef<Record<string, boolean>>({});
  const sessionsRequestSeqRef = useRef(0);
  const authorityPlacementMutationSeqRef = useRef(0);
  const authorityPlacementMutationInFlightRef = useRef(false);
  const effectiveChatId = chatId;
  const activeChatKey = effectiveChatId ? `chat:${effectiveChatId}` : null;
  const lazy =
    unmaterialized ??
    (Boolean(effectiveChatId) &&
      loadDraftConversationId(draftScope) === effectiveChatId);
  const {
    lazy: conversationLazy,
    lazyRef,
    draftModel: draftChatModel,
    draftPosition,
    setDraftPosition,
    creationStarted,
    setDraftModel,
    statefulOperationAccepted,
    authoritativeHistoryObserved,
  } = useConversationLifecycle({
    scope: draftScope,
    conversationId: effectiveChatId || "",
    unmaterialized: lazy,
    initialPosition:
      initialProject?.execution_default ??
      (currentDeviceId ? { device_id: currentDeviceId } : null),
  });
  useEffect(() => {
    if (!projectId || projectDrawer !== "workspace" || conversationLazy) {
      setResourcePolicy(null);
      setResourcePolicyLoading(false);
      setResourcePolicyError(null);
      return;
    }
    let cancelled = false;
    setResourcePolicyLoading(true);
    setResourcePolicyError(null);
    projectChatsApi
      .getResourcePolicy(effectiveChatId)
      .then((policy) => {
        if (!cancelled) setResourcePolicy(policy);
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        console.error("Failed to load Project Resource Policy:", error);
        setResourcePolicy(null);
        setResourcePolicyError(t("projects.workspace.policyUnavailable"));
      })
      .finally(() => {
        if (!cancelled) setResourcePolicyLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [agentId, conversationLazy, effectiveChatId, projectDrawer, projectId, t]);

  const activeChatKeyRef = useRef(activeChatKey);
  activeChatKeyRef.current = activeChatKey;
  useEffect(() => {
    setAuthorityPlacementModalOpen(false);
    setAuthorityPlacementPendingDeviceId(null);
    setCommittedAuthorityPlacement(null);
    setAuthorityPlacementUnknown(
      readChatAuthorityPlacementUnknown(effectiveChatId),
    );
    setAuthorityPlacementRechecking(false);
    authorityPlacementMutationInFlightRef.current = false;
    return () => {
      authorityPlacementMutationSeqRef.current += 1;
    };
  }, [activeChatKey, effectiveChatId]);
  const currentChatHistory =
    activeChatKey && currentChatSnapshot?.key === activeChatKey
      ? currentChatSnapshot.history
      : null;
  const {
    selectedAgentId: selectedAgent,
    restoreDraftAgent,
    observeHistory,
    fixedExecutor,
    selectorProps,
    submitDisabledReason,
  } = useChatAgentSelection(
    chatId,
    projectId,
    projectId && lazy
      ? projectChatExecutionAgent(projectId, chatId)
      : initialHistory?.agent_id ?? agentId,
    initialHistory,
    lazyRef,
    currentChatHistory,
  );
  const activeChatModel = draftChatModel ?? currentChatHistory?.model ?? null;
  const conversationTarget = useMemo(
    () => (projectId ? { projectId } : agentConversationTarget(selectedAgent)),
    [projectId, selectedAgent],
  );
  useLayoutEffect(
    () =>
      projectId
        ? registerProjectNavigationAgent({
            projectId,
            chatId,
            agentId: selectedAgent,
          })
        : undefined,
    [agentId, chatId, projectId, selectedAgent],
  );
  const setCurrentChatHistory = useCallback(
    (update: SetStateAction<ChatHistory | null>) => {
      if (!activeChatKey) return;
      setCurrentChatSnapshot((current) => {
        if (activeChatKeyRef.current !== activeChatKey) return current;
        const previous =
          current?.key === activeChatKey ? current.history : null;
        const next = typeof update === "function" ? update(previous) : update;
        if (current?.key === activeChatKey && next === previous) {
          return current;
        }
        return { key: activeChatKey, history: next };
      });
    },
    [activeChatKey],
  );
  useEffect(
    () =>
      subscribeConversationMetadata((address, chat, change) => {
        if (change && !change.fields.includes("name")) return;
        if (address.chatId !== effectiveChatId || !activeChatKey) return;
        const title = chat.name?.trim() || "";
        const previousRename = renamedChatTitleRef.current;
        renamedChatTitleRef.current = {
          key: activeChatKey,
          title,
          previousTitles:
            previousRename?.key === activeChatKey
              ? [...previousRename.previousTitles, previousRename.title]
              : [currentChatTitle],
        };
        chatTitleHintRef.current[activeChatKey] = title;
        setCurrentChatTitle(title);
        setCurrentChatHistory((current) =>
          current ? { ...current, title } : current,
        );
      }),
    [activeChatKey, currentChatTitle, effectiveChatId, setCurrentChatHistory],
  );

  useEffect(() => {
    setAcpHistoryPreview(null);
  }, [effectiveChatId, selectedAgent]);

  useEffect(() => {
    if (!projectId && chatId && !conversationLazy) saveLastChatId(chatId);
  }, [chatId, conversationLazy, projectId]);

  const chatPlacement = useMemo(
    () =>
      resolveChatPlacement({
        chatId: effectiveChatId,
        meta: currentChatHistory?.meta,
        currentDeviceId,
        requireAcpStatus: false,
      }),
    [currentChatHistory?.meta, currentDeviceId, effectiveChatId],
  );
  const controlAuthorityPlacement =
    controlAuthorityPlacementDeviceId(currentChatHistory);
  const authorityPlacementDeviceId = conversationLazy
    ? draftPosition?.device_id ?? currentDeviceId
    : controlAuthorityPlacement !== undefined
    ? controlAuthorityPlacement
    : chatPlacement.authorityPlacementDeviceId;
  const authorityPlacementSnapshot = useMemo(
    () => chatHistoryAuthorityPlacement(currentChatHistory),
    [currentChatHistory],
  );
  // An observed Epoch newer than the one known when the receipt was lost is
  // definitive evidence that the takeover landed. It is the only automatic exit
  // from the unknown state; a same-Epoch replica read is not proof of failure.
  useEffect(() => {
    if (!authorityPlacementUnknown?.known) return;
    const observed = authorityPlacementSnapshot;
    if (!observed) return;
    if (observed.deviceId !== authorityPlacementUnknown.targetDeviceId) return;
    if (
      compareAuthorityEpoch(
        observed.authorityEpoch,
        authorityPlacementUnknown.known.authorityEpoch,
      ) !== 1
    ) {
      return;
    }
    setAuthorityPlacementUnknown(null);
    rememberChatAuthorityPlacementUnknown(effectiveChatId, null);
  }, [authorityPlacementSnapshot, authorityPlacementUnknown, effectiveChatId]);

  const startNewChat = () => {
    const draftId = openChatDraft(projectId ?? undefined, activeChatModel);
    if (projectId) rememberProjectChat(projectId, draftId);
    if (draftId === effectiveChatId)
      restoreDraftAgent(useAgentStore.getState().selectedAgent);
    cancelPreparedChatTransition();
    closeSessionList();
    navigateWithPageTransition(navigate, chatPath(draftId));
  };

  useLayoutEffect(() => {
    if (!effectiveChatId) return;
    return registerNewConversationAction(
      { chatId: effectiveChatId },
      startNewChat,
    );
  });

  const titleForActiveChat = useCallback(
    (agentId: string, chatIdForTitle: string | undefined): string => {
      if (!chatIdForTitle) return t("chat.untitled");
      const chatKey = `chat:${chatIdForTitle}`;
      return (
        submittedTitleRef.current[chatKey]?.trim() ||
        chatTitleHintRef.current[chatKey]?.trim() ||
        readChatViewTitleCache(agentId, chatIdForTitle) ||
        ""
      );
    },
    [t],
  );

  useLayoutEffect(() => {
    setOptimisticAcpStatus(null);
    optimisticAcpControlBaselineRef.current = null;
    setCurrentChatTitle(titleForActiveChat(selectedAgent, effectiveChatId));
  }, [effectiveChatId, selectedAgent, titleForActiveChat]);

  const handleConversationHistoryChange = useCallback(
    (history: ChatHistory | null) => {
      const sourceChatKey = activeChatKey;
      const renamed = renamedChatTitleRef.current;
      if (history && renamed?.key === sourceChatKey) {
        if (renamed.previousTitles.includes(history.title?.trim() || ""))
          history = { ...history, title: renamed.title };
        else renamedChatTitleRef.current = null;
      }
      setCurrentChatHistory((current) => {
        const confirmed = current?.meta?.authority_placement;
        if (
          !confirmed ||
          history?.meta?.authority_placement ||
          controlAuthorityPlacementDeviceId(history)
        )
          return convergeAuthorityPlacementHistory(current, history);
        return applyConfirmedAuthorityPlacement(history ?? current, {
          ...history?.meta,
          authority_placement: confirmed,
        });
      });
      if (!sourceChatKey || activeChatKeyRef.current !== sourceChatKey) {
        return;
      }
      if (!effectiveChatId || !history) return;
      // An observed snapshot is not proof of materialization: a draft model,
      // Agent, or device refill re-emits history-shaped state for a Chat that
      // does not exist yet. Only retiring a still-lazy draft confirms it.
      const draftJustMaterialized = authoritativeHistoryObserved(history);
      if (projectId && draftJustMaterialized) {
        clearProjectChatDraftState(projectId, effectiveChatId);
      }
      if (historyProvesConversationMaterialized(history)) {
        observeHistory(history);
        const navigationKey = JSON.stringify([
          sourceChatKey,
          history.agent_id,
          history.title,
          history.status,
        ]);
        if (navigationHistoryKeyRef.current !== navigationKey) {
          navigationHistoryKeyRef.current = navigationKey;
          invalidateConversationNavigation(
            { chatId: effectiveChatId },
            false,
            projectId,
          );
        }
      }

      const submittedTitle = submittedTitleRef.current[sourceChatKey] || "";
      const historyTitle =
        typeof history.title === "string" ? history.title.trim() : "";
      const title = historyTitle || submittedTitle || "";
      chatHasUserMessagesRef.current[sourceChatKey] = Boolean(title);
      setCurrentChatTitle(title);
    },
    [
      activeChatKey,
      authoritativeHistoryObserved,
      observeHistory,
      effectiveChatId,
      projectId,
      setCurrentChatHistory,
    ],
  );

  const handleSubmitAccepted = useCallback(() => {
    if (!effectiveChatId || !conversationLazy) return;
    statefulOperationAccepted();
    if (projectId) clearProjectChatDraftState(projectId, effectiveChatId);
    invalidateConversationNavigation(
      { chatId: effectiveChatId },
      false,
      projectId,
    );
  }, [conversationLazy, effectiveChatId, projectId, statefulOperationAccepted]);

  const applyCommittedChatModel = useCallback(
    (model: ModelSlot) => {
      setCurrentChatHistory((current) =>
        current
          ? { ...current, model }
          : {
              status: "idle",
              messages: [],
              model,
            },
      );
    },
    [setCurrentChatHistory],
  );
  const handleChatModelChange = useCallback(
    (model: ModelSlot) => {
      if (conversationLazy && effectiveChatId) {
        setDraftModel(model);
      }
      applyCommittedChatModel(model);
    },
    [applyCommittedChatModel, conversationLazy, effectiveChatId, setDraftModel],
  );

  useEffect(() => {
    const onSubmitted = (event: Event) => {
      const detail = (event as CustomEvent<ChatSubmittedEventDetail>).detail;
      if (detail?.chatId) {
        clearDraftConversation(draftScope, detail.chatId);
      }
      if (detail?.chatId === effectiveChatId && detail.title.trim()) {
        const chatKey = `chat:${detail.chatId}`;
        if (chatHasUserMessagesRef.current[chatKey]) {
          return;
        }
        const title = detail.title.trim();
        submittedTitleRef.current[chatKey] = title;
        chatHasUserMessagesRef.current[chatKey] = true;
        setCurrentChatTitle(title);
      }
    };
    window.addEventListener(CHAT_SUBMITTED_EVENT, onSubmitted);
    return () => {
      window.removeEventListener(CHAT_SUBMITTED_EVENT, onSubmitted);
    };
  }, [draftScope, effectiveChatId]);

  const loadSessions = useCallback(
    async (page = 1, mode: SessionLoadMode = "replace") => {
      const requestSeq = ++sessionsRequestSeqRef.current;
      if (mode === "append") {
        setSessionsLoadingMore(true);
      } else {
        setSessionsLoading(true);
        setSessionsLoadingMore(false);
      }
      try {
        const offset = (page - 1) * CHAT_DRAWER_PAGE_SIZE;
        const { data, total } = await chatApi.listChats({
          without_project: true,
          offset,
          limit: CHAT_DRAWER_PAGE_SIZE,
          archived: sessionsArchived,
          ...(sessionsArchived
            ? { view: "all" as const }
            : conversationView === "collaboration"
            ? { view: "collaboration" as const }
            : {}),
          ...(!sessionsArchived &&
          conversationView === "collaboration" &&
          collaborationFilters.sourceChatId.trim()
            ? { source_chat_id: collaborationFilters.sourceChatId.trim() }
            : {}),
          ...(!sessionsArchived &&
          conversationView === "collaboration" &&
          collaborationFilters.executor.trim()
            ? { executor: collaborationFilters.executor.trim() }
            : {}),
          ...(!sessionsArchived &&
          conversationView === "collaboration" &&
          collaborationFilters.status
            ? { status: collaborationFilters.status }
            : {}),
          ...(sessionListSearch ? { search: sessionListSearch } : {}),
          ...sessionSort,
          ...(!sessionsArchived &&
          conversationView === "user" &&
          sessionTagFilter
            ? { tag: sessionTagFilter }
            : {}),
        });
        if (requestSeq !== sessionsRequestSeqRef.current) return;
        setSessionsPage(page);
        setSessionsTotal(total);
        setSessions((current) => {
          if (mode === "replace") return data;
          const existing = new Set(current.map((chat) => chat.id));
          return [...current, ...data.filter((chat) => !existing.has(chat.id))];
        });
      } catch (err) {
        if (requestSeq === sessionsRequestSeqRef.current) {
          toast.error(err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (requestSeq === sessionsRequestSeqRef.current) {
          if (mode === "append") {
            setSessionsLoadingMore(false);
          } else {
            setSessionsLoading(false);
            setSessionsLoadingMore(false);
          }
        }
      }
    },
    [
      sessionListSearch,
      sessionsArchived,
      collaborationFilters,
      conversationView,
      sessionSort,
      sessionTagFilter,
    ],
  );

  const chatActivityWake = useConversationActivityWake(
    conversationLazy ? undefined : effectiveChatId,
  );

  const isSessionSearchActive =
    !sessionsArchived &&
    conversationView === "user" &&
    sessionSearch.trim().length > 0;
  const hasMoreSessions = sessions.length < sessionsTotal;

  const loadMoreSessions = useCallback(() => {
    if (
      isSessionSearchActive ||
      sessionsLoading ||
      sessionsLoadingMore ||
      !hasMoreSessions
    ) {
      return;
    }
    void loadSessions(sessionsPage + 1, "append");
  }, [
    hasMoreSessions,
    isSessionSearchActive,
    loadSessions,
    sessionsLoading,
    sessionsLoadingMore,
    sessionsPage,
  ]);

  const handleSessionListScroll = useCallback(
    (event: UIEvent<HTMLDivElement>) => {
      const target = event.currentTarget;
      const remaining =
        target.scrollHeight - target.scrollTop - target.clientHeight;
      if (remaining <= 96) loadMoreSessions();
    },
    [loadMoreSessions],
  );

  useEffect(() => {
    if (sessionDrawerOpen) setSessionSearch("");
  }, [sessionDrawerOpen]);

  useEffect(() => {
    if (!sessionDrawerOpen) return;
    setSessions([]);
    setSessionsTotal(0);
    setSessionsPage(1);
    void loadSessions(1);
    return () => {
      sessionsRequestSeqRef.current += 1;
    };
  }, [loadSessions, sessionDrawerOpen, sessionsRevision]);

  const switchToChat = async (id: string, title?: string) => {
    if (id === effectiveChatId) {
      closeSessionList();
      return;
    }

    const trimmedTitle = title?.trim();

    try {
      const ready = await prepareChatTransition(selectedAgent, id);
      if (!ready) return;
      if (trimmedTitle) {
        chatTitleHintRef.current[`chat:${id}`] = trimmedTitle;
        setCurrentChatTitle(trimmedTitle);
      }
      closeSessionList();
      navigateWithPageTransition(navigate, chatPath(id));
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  };

  const renameChat = async (chat: ChatSpec) => {
    let nextName = chat.name || "";
    const confirmed = await Modal.confirm({
      title: t("chat.renameChat"),
      content: (
        <TextInput
          aria-label={t("chat.renameChatInput")}
          allowClear
          autoFocus
          clearLabel={t("common.clear")}
          defaultValue={nextName}
          onChange={(event) => {
            nextName = event.target.value;
          }}
          onClear={() => {
            nextName = "";
          }}
        />
      ),
      okText: t("common.save"),
      cancelText: t("common.cancel"),
    });
    const trimmed = nextName.trim();
    if (!confirmed || !trimmed || trimmed === (chat.name || "")) return;

    setSessions((items) =>
      items.map((item) =>
        item.id === chat.id ? { ...item, name: trimmed } : item,
      ),
    );
    if (chat.id === effectiveChatId) {
      setCurrentChatTitle(trimmed);
    }
    try {
      const updated = await chatApi.updateChat(chat.id, { name: trimmed });
      const persistedName = updated.name?.trim() || "";
      invalidateConversationNavigation(
        { chatId: chat.id },
        false,
        chat.project_id ?? null,
      );
      setSessions((items) =>
        items.map((item) =>
          item.id === updated.id && item.name === trimmed
            ? { ...item, name: updated.name }
            : item,
        ),
      );
      if (updated.id === effectiveChatId) {
        setCurrentChatTitle((current) =>
          current === trimmed ? persistedName : current,
        );
      }
    } catch (err) {
      setSessions((items) =>
        items.map((item) =>
          item.id === chat.id && item.name === trimmed
            ? { ...item, name: chat.name }
            : item,
        ),
      );
      if (chat.id === effectiveChatId) {
        setCurrentChatTitle((current) =>
          current === trimmed ? chat.name?.trim() || "" : current,
        );
      }
      toast.error(err instanceof Error ? err.message : String(err));
    }
  };

  const togglePinChat = async (chat: ChatSpec) => {
    const optimistic = {
      ...chat,
      pinned: !chat.pinned,
      pin_order: chat.pinned ? 0 : Date.now(),
    };
    setSessions((items) =>
      items.map((item) => (item.id === chat.id ? optimistic : item)),
    );
    try {
      const updated = await chatApi.updateChat(chat.id, {
        pinned: optimistic.pinned,
        pin_order: optimistic.pin_order,
      });
      invalidateConversationNavigation(
        { chatId: chat.id },
        false,
        chat.project_id ?? null,
      );
      setSessions((items) =>
        items.map((item) =>
          item.id === updated.id &&
          item.pinned === optimistic.pinned &&
          item.pin_order === optimistic.pin_order
            ? {
                ...item,
                pinned: updated.pinned,
                pin_order: updated.pin_order,
              }
            : item,
        ),
      );
    } catch (err) {
      setSessions((items) =>
        items.map((item) =>
          item.id === chat.id &&
          item.pinned === optimistic.pinned &&
          item.pin_order === optimistic.pin_order
            ? {
                ...item,
                pinned: chat.pinned,
                pin_order: chat.pin_order,
              }
            : item,
        ),
      );
      toast.error(err instanceof Error ? err.message : String(err));
    }
  };

  const cycleChatTag = async (chat: ChatSpec) => {
    const optimisticTag = nextChatTag(chat.tag);
    setSessions((items) =>
      items.map((item) =>
        item.id === chat.id ? { ...item, tag: optimisticTag } : item,
      ),
    );
    try {
      const updated = await chatApi.updateChat(chat.id, {
        tag: optimisticTag,
      });
      invalidateConversationNavigation(
        { chatId: chat.id },
        false,
        chat.project_id ?? null,
      );
      const leavesCurrentFilter =
        !sessionsArchived &&
        conversationView === "user" &&
        sessionTagFilter !== null &&
        updated.tag !== sessionTagFilter;
      setSessions((items) =>
        leavesCurrentFilter
          ? items.filter((item) => item.id !== updated.id)
          : items.map((item) =>
              item.id === updated.id && item.tag === optimisticTag
                ? { ...item, tag: updated.tag }
                : item,
            ),
      );
      if (leavesCurrentFilter) {
        setSessionsTotal((current) => Math.max(0, current - 1));
      }
    } catch (err) {
      setSessions((items) =>
        items.map((item) =>
          item.id === chat.id && item.tag === optimisticTag
            ? { ...item, tag: chat.tag }
            : item,
        ),
      );
      toast.error(err instanceof Error ? err.message : String(err));
    }
  };

  const changeChatArchive = async (chat: ChatSpec) => {
    if (pendingArchiveChatIds.has(chat.id)) return;
    setPendingArchiveChatIds((current) => new Set(current).add(chat.id));
    try {
      const updated = await chatApi.updateChat(chat.id, {
        archived: !chat.archived,
      });
      publishConversationMetadata(
        { chatId: chat.id },
        updated,
        chat.project_id ?? null,
      );
      setSessionsRevision((revision) => revision + 1);
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    } finally {
      setPendingArchiveChatIds((current) => {
        const next = new Set(current);
        next.delete(chat.id);
        return next;
      });
    }
  };

  const handleChatDeleted = useCallback(
    async (deletedChatId: string, remainingKnownChats: ChatSpec[]) => {
      forgetChatId(deletedChatId);
      clearDraftConversation(draftScope, deletedChatId);
      drafts.clear(`chat:${deletedChatId}`);
      setSessions((items) => items.filter((item) => item.id !== deletedChatId));
      setSessionsTotal((total) => Math.max(0, total - 1));
      if (deletedChatId !== effectiveChatId) return;
      const targetChatId =
        remainingKnownChats.find(
          (chat) => chat.id !== deletedChatId && !chat.archived,
        )?.id ?? resolveChatEntry();
      const ready = await prepareChatTransition(selectedAgent, targetChatId);
      if (ready) {
        navigateWithPageTransition(navigate, chatPath(targetChatId), {
          replace: true,
        });
      }
    },
    [draftScope, effectiveChatId, navigate, selectedAgent],
  );

  const deleteChat = async (chat: ChatSpec) => {
    const name = chatTitle(chat);
    const ok = await Modal.confirm({
      title: t("common.delete"),
      content: t("chat.deleteConfirm", { name }),
      okText: t("common.delete"),
      cancelText: t("common.cancel"),
      danger: true,
    });
    if (!ok) return;
    try {
      await chatApi.deleteChat(chat.id);
      invalidateConversationNavigation(
        { chatId: chat.id },
        false,
        chat.project_id ?? null,
      );
      await handleChatDeleted(chat.id, sessions);
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  };

  const exportCurrentChat = async () => {
    if (!effectiveChatId) return;
    try {
      const result = await exportConversationAsMarkdown(effectiveChatId);
      if (result.saved) {
        toast.success(
          result.folderHint
            ? t("chat.export.successMobile", {
                folder: result.folderHint,
                filename: result.filename,
              })
            : t("chat.export.success"),
        );
      }
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  };

  const handleProjectChatSelect = useCallback(
    (chat: ChatSpec) => {
      if (!projectId) return;
      rememberProjectChat(projectId, chat.id);
      const mobile = compactLayout;
      if (mobile && chat.id === effectiveChatId) {
        setProjectDrawer(null);
        return;
      }
      navigate(chatPath(chat.id), { replace: mobile });
      setProjectDrawer(null);
    },
    [compactLayout, effectiveChatId, navigate, projectId],
  );
  const handleProjectChatUpdated = useCallback(
    (chat: ChatSpec) => {
      if (!projectId) return;
      publishConversationMetadata({ chatId: chat.id }, chat, projectId);
      if (chat.id !== effectiveChatId) return;
      setCurrentChatHistory((current) =>
        current ? { ...current, title: chat.name?.trim() || null } : current,
      );
    },
    [effectiveChatId, projectId, setCurrentChatHistory],
  );
  const handleProjectChatDeleted = useCallback(
    (chat: ChatSpec, remainingKnownChats: ChatSpec[]) => {
      if (!projectId) return;
      invalidateConversationNavigation({ chatId: chat.id }, false, projectId);
      discardProjectChatLocalState(projectId, chat.id);
      if (chat.id !== effectiveChatId) {
        rememberProjectChat(projectId, effectiveChatId);
        return;
      }
      setProjectDrawer(null);
      const nextChat = mostRecentlyActiveChat(
        remainingKnownChats.filter((item) => !item.archived),
      );
      if (nextChat) {
        rememberProjectChat(projectId, nextChat.id);
        navigate(chatPath(nextChat.id), { replace: true });
        return;
      }
      const draftId = openChatDraft(projectId, activeChatModel);
      if (draftId === effectiveChatId)
        restoreDraftAgent(useAgentStore.getState().selectedAgent);
      navigate(chatPath(draftId), { replace: true });
    },
    [activeChatModel, effectiveChatId, navigate, projectId, restoreDraftAgent],
  );

  useEffect(
    () =>
      subscribeConversationDeleted((address, remaining) => {
        if (address.chatId !== effectiveChatId) return false;
        if (projectId) {
          handleProjectChatDeleted(
            { id: address.chatId } as ChatSpec,
            remaining,
          );
          return true;
        }
        void handleChatDeleted(address.chatId, remaining).catch(
          (error: unknown) => {
            toast.error(error instanceof Error ? error.message : String(error));
          },
        );
        return true;
      }),
    [effectiveChatId, handleChatDeleted, handleProjectChatDeleted, projectId],
  );

  const controlAcpStatus = acpStatusFromConversationControl(
    currentChatHistory?.control,
    effectiveChatId,
  );
  const currentAcpStatus =
    optimisticAcpStatus ?? controlAcpStatus ?? chatPlacement.acpStatus;
  const acpControlVersion = JSON.stringify(
    currentChatHistory?.control?.acp ?? null,
  );
  useEffect(() => {
    if (
      optimisticAcpStatus &&
      optimisticAcpControlBaselineRef.current !== acpControlVersion
    ) {
      setOptimisticAcpStatus(null);
      optimisticAcpControlBaselineRef.current = acpControlVersion;
    }
  }, [acpControlVersion, optimisticAcpStatus]);
  const acpStatusUnknown = chatPlacement.acpStatusUnknown;
  const acpActive =
    optimisticAcpStatus !== null
      ? optimisticAcpStatus.active
      : currentAcpStatus?.active === true ||
        currentChatHistory?.control?.acp.active === true;
  const acpStatusBlockReason = acpStatusUnknown
    ? t("chat.acpEnter.statusChecking", {
        defaultValue: "正在确认 ACP 状态…",
      })
    : acpActive
    ? t("chat.acpEnter.alreadyActive", {
        defaultValue: "已在 ACP 模式,先退出再切换",
      })
    : "";
  const authorityPlacementLocked =
    archived ||
    acpActive ||
    (!conversationLazy &&
      (fixedExecutor ||
        Boolean(
          currentChatHistory?.control?.active_turn ??
            currentChatHistory?.active_turn,
        ) ||
        (!currentChatHistory?.control &&
          currentChatHistory?.status === "running") ||
        Boolean(currentChatHistory?.control?.queue?.entries.length) ||
        Boolean(
          (
            currentChatHistory?.control?.chat_agent_state ??
            currentChatHistory?.meta?.chat_agent_state
          )?.blockers.length,
        ))) ||
    (controlAuthorityPlacementLocked(currentChatHistory) ??
      chatPlacement.authorityPlacementLocked);
  const authorityPlacementUnknownReason = t(
    "chat.authorityPlacement.resultUnknown",
    {
      defaultValue:
        "接管结果未知：已暂停发送与设置修改，请重新核对或另选一台设备。",
    },
  );
  const effectiveSubmitDisabledReason = archived
    ? t("projects.chat.archivedSubmitDisabled")
    : authorityPlacementUnknown
    ? authorityPlacementUnknownReason
    : submitDisabledReason;
  const authorityPlacementBlockedReason = archived
    ? t("projects.chat.archivedSubmitDisabled")
    : acpActive
    ? t(
        "chat.authorityPlacement.acpLocked",
        "Exit ACP before changing execution devices.",
      )
    : selectorProps.switchBlockedReason || t("chat.authorityPlacement.busy");
  // A lost takeover receipt pauses this page. The unknown banner keeps an
  // explicit "choose another device" exit, so the modal itself stays reachable.
  const chatSettingsLocked = authorityPlacementUnknown !== null;
  const authorityPlacementMenuLocked =
    authorityPlacementLocked || chatSettingsLocked;
  const authorityPlacementMenuBlockedReason = chatSettingsLocked
    ? authorityPlacementUnknownReason
    : authorityPlacementBlockedReason;
  const authorityPlacementDevices = useMemo(
    () =>
      [...syncDevices].sort((left, right) => {
        if (left.is_self !== right.is_self) return left.is_self ? -1 : 1;
        return deviceDisplayName(left).localeCompare(deviceDisplayName(right));
      }),
    [syncDevices],
  );
  const selectAuthorityPlacement = async (selection: ExecutionPosition) => {
    const { device_id: deviceId } = selection;
    if (!effectiveChatId || authorityPlacementMutationInFlightRef.current) {
      return false;
    }
    if (authorityPlacementLocked) {
      toast.warning(authorityPlacementBlockedReason);
      return false;
    }
    if (deviceId === authorityPlacementDeviceId) return true;
    const showRemoteNotice =
      deviceId !== currentDeviceId && shouldShowRemoteTargetFirstUseNotice();
    const chatIdForUpdate = effectiveChatId;
    const mutationSeq = ++authorityPlacementMutationSeqRef.current;
    authorityPlacementMutationInFlightRef.current = true;
    setAuthorityPlacementPendingDeviceId(deviceId);
    const knownPlacementAtAttempt =
      chatHistoryAuthorityPlacement(currentChatHistory);
    let mutationSubmitted = false;
    try {
      const position =
        selection.path === undefined
          ? selection
          : await validateExecutionPosition(selection);
      if (mutationSeq !== authorityPlacementMutationSeqRef.current) return;
      if (conversationLazy) {
        if (!creationStarted) setDraftPosition(position);
        return !creationStarted;
      }
      mutationSubmitted = true;
      const updated = await chatApi.setAuthorityPlacement(
        chatIdForUpdate,
        position,
      );
      if (mutationSeq !== authorityPlacementMutationSeqRef.current) return;
      const nextMeta = updated.meta ?? {};
      const receiptPlacement = chatMetaAuthorityPlacement(nextMeta);
      if (
        receiptPlacement &&
        knownPlacementAtAttempt &&
        compareAuthorityEpoch(
          receiptPlacement.authorityEpoch,
          knownPlacementAtAttempt.authorityEpoch,
        ) === -1
      ) {
        // The reply arrived but does not confirm the requested takeover: a later
        // placement already won. Keep the newer state and surface the unknown
        // outcome instead of applying a stale receipt.
        const unknownState: ChatAuthorityPlacementUnknown = {
          known: knownPlacementAtAttempt,
          targetDeviceId: deviceId,
        };
        setAuthorityPlacementUnknown(unknownState);
        rememberChatAuthorityPlacementUnknown(chatIdForUpdate, unknownState);
        toast.warning(authorityPlacementUnknownReason);
        return false;
      }
      setCommittedAuthorityPlacement(nextMeta);
      setCurrentChatHistory((current) =>
        applyConfirmedAuthorityPlacement(current, nextMeta),
      );
      setAuthorityPlacementUnknown(null);
      rememberChatAuthorityPlacementUnknown(chatIdForUpdate, null);
      statefulOperationAccepted();
      showDeviceSwitchNotice({
        cacheMessage: isAuthoritySwitchCacheNoticeDisabled()
          ? undefined
          : t(
              "chat.authorityPlacement.cacheInvalidatedNotice",
              "Switching execution devices invalidates the current conversation cache.",
            ),
        remoteMessage: showRemoteNotice
          ? t(
              "chat.authorityPlacement.firstUseNotice",
              "The current execution device must be online to hand off this chat.",
            )
          : undefined,
        dontRemindLabel: t(
          "chat.authorityPlacement.cacheInvalidatedDontRemind",
          "Do not remind me again",
        ),
      });
      return true;
    } catch (error) {
      if (mutationSeq !== authorityPlacementMutationSeqRef.current) return;
      if (isAuthorityPlacementOutcomeUnknown(error, mutationSubmitted)) {
        const unknownState: ChatAuthorityPlacementUnknown = {
          known: knownPlacementAtAttempt,
          targetDeviceId: deviceId,
        };
        setAuthorityPlacementUnknown(unknownState);
        rememberChatAuthorityPlacementUnknown(chatIdForUpdate, unknownState);
        toast.warning(authorityPlacementUnknownReason);
        return false;
      }
      toast.error(
        error instanceof Error
          ? error.message
          : t("chat.authorityPlacement.saveFailed", {
              defaultValue: "Failed to update authority device",
            }),
      );
      return false;
    } finally {
      if (mutationSeq === authorityPlacementMutationSeqRef.current) {
        authorityPlacementMutationInFlightRef.current = false;
        setAuthorityPlacementPendingDeviceId(null);
      }
    }
  };
  const recheckAuthorityPlacement = async () => {
    if (!effectiveChatId || authorityPlacementRechecking) return;
    const chatIdForRecheck = effectiveChatId;
    setAuthorityPlacementRechecking(true);
    try {
      const snapshot = await readAuthorityPlacementSnapshot(chatIdForRecheck);
      if (!snapshot) {
        toast.error(
          t("chat.authorityPlacement.recheckFailed", {
            defaultValue: "无法读取当前接管状态，请稍后重试。",
          }),
        );
        return;
      }
      setCurrentChatHistory((current) =>
        convergeAuthorityPlacementHistory(current, snapshot),
      );
      if (snapshot.meta) setCommittedAuthorityPlacement(snapshot.meta);
      setAuthorityPlacementUnknown(null);
      rememberChatAuthorityPlacementUnknown(chatIdForRecheck, null);
      const placement = chatHistoryAuthorityPlacement(snapshot);
      toast.success(
        placement?.deviceId
          ? t("chat.authorityPlacement.recheckSucceeded", {
              defaultValue: "已核对当前接管结果：{{device}}",
              device: placement.deviceId,
            })
          : t("chat.authorityPlacement.recheckSucceededGeneric", {
              defaultValue: "已核对当前接管结果。",
            }),
      );
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setAuthorityPlacementRechecking(false);
    }
  };
  const openAuthorityPlacementModal = (deviceId?: string) => {
    if (authorityPlacementLocked) {
      toast.warning(authorityPlacementBlockedReason);
      return;
    }
    const target =
      deviceId ||
      authorityPlacementDeviceId ||
      currentDeviceId ||
      authorityPlacementDevices[0]?.device_id;
    setAuthorityPlacementDraft(target ? { device_id: target } : null);
    setAuthorityPlacementModalOpen(true);
  };
  const saveAuthorityPlacementSelection = () => {
    if (!authorityPlacementDraft) return;
    void selectAuthorityPlacement(authorityPlacementDraft);
    setAuthorityPlacementModalOpen(false);
  };
  const authorityPlacementDraftUnchanged =
    authorityPlacementDraft?.device_id === authorityPlacementDeviceId;
  const selectedAuthorityPlacementDevice = authorityPlacementDevices.find(
    (device) => device.device_id === authorityPlacementDeviceId,
  );
  const selectedAuthorityPlacementLabel = authorityPlacementDeviceId
    ? selectedAuthorityPlacementDevice
      ? deviceDisplayName(selectedAuthorityPlacementDevice)
      : authorityPlacementDeviceId
    : t("chat.authorityPlacement.unavailable", {
        defaultValue: "Authority unavailable",
      });
  const setBlockPreference = (
    key: ChatBlockPreferenceKey,
    expanded: boolean,
  ) => {
    setBlockPreferences((current) => {
      const next = { ...current, [key]: expanded };
      writeChatBlockPreferences(next);
      return next;
    });
  };

  const mobileRuntime = androidRuntimeActions();
  const moreMenuItems: MenuProps["items"] = [
    ...(projectId
      ? [
          {
            key: "new-project",
            icon: <FolderPlus size={14} />,
            label: t("projects.newProject"),
            onClick: () => setCreateProjectOpen(true),
          },
        ]
      : []),
    {
      key: "export",
      icon: <Upload />,
      label: t("chat.export.tooltip"),
      disabled: !effectiveChatId,
      onClick: () => void exportCurrentChat(),
    },
    {
      key: "edit-model-context",
      icon: <PencilLine />,
      label: t("chat.contextEditor.menu", { defaultValue: "编辑模型上下文" }),
      disabled: !effectiveChatId || conversationLazy || chatSettingsLocked,
      onClick: () => setContextEditorOpen(true),
    },
    {
      key: "authority-placement",
      icon: <Monitor />,
      label: (
        <Tooltip
          title={
            authorityPlacementMenuLocked
              ? authorityPlacementMenuBlockedReason
              : ""
          }
          placement="left"
        >
          <span className="rua-owned-chat-menu-option">
            <span>
              {t("chat.authorityPlacement.menu", {
                defaultValue: "Execution device",
              })}
            </span>
            <span className="rua-owned-chat-menu-option-status">
              {selectedAuthorityPlacementLabel}
            </span>
          </span>
        </Tooltip>
      ),

      disabled:
        !effectiveChatId ||
        authorityPlacementMenuLocked ||
        authorityPlacementSaving,
      onClick: () => openAuthorityPlacementModal(),
    },
    {
      key: "acp-enter",
      icon: <Zap />,
      label: (
        <Tooltip title={acpStatusBlockReason} placement="left">
          <span>
            {t("chat.acpEnter.menu", {
              defaultValue: "进入 ACP 透传",
            })}
          </span>
        </Tooltip>
      ),

      disabled:
        archived ||
        !effectiveChatId ||
        acpStatusUnknown ||
        authorityPlacementUnknown !== null ||
        acpActive ||
        fixedExecutor,
      onClick: () => setACPEnterOpen(true),
    },
    ...(mobileRuntime
      ? [
          {
            key: "mobile-runtime",
            icon: <Wrench />,
            label: t("common.mobileRuntime"),
            onClick: () => mobileRuntime.openEnvironment(),
          },
          {
            key: "mobile-permissions",
            icon: <ShieldCheck />,
            label: t("common.mobilePermissions"),
            onClick: () => mobileRuntime.openPermissions(),
          },
        ]
      : []),
    { type: "divider" },
    {
      key: "refresh",
      icon: <RefreshCw size={14} aria-hidden="true" />,
      label: t("common.refreshPage", "Refresh page"),
      onClick: () => window.location.reload(),
    },
    {
      key: "chat-options",
      icon: <SlidersHorizontal />,
      label: t("chat.options.menu", {
        defaultValue: "Chat options",
      }),
      disabled: chatSettingsLocked,
      onClick: () => {
        if (chatSettingsLocked) {
          toast.warning(authorityPlacementUnknownReason);
          return;
        }
        setChatOptionsOpen(true);
      },
    },
  ];

  return (
    <div className="rua-owned-chat-page" data-rua-owned-chat-page="true">
      <ChatHeader
        actions={[
          {
            key: "new-chat",
            label: projectId
              ? t("projects.chat.new")
              : t("chat.newChatTooltip"),
            icon: <MessageSquarePlus />,
            disabled: archived,
            onClick: startNewChat,
          },
          {
            key: "conversations",
            label: t("navigation.manageConversations"),
            icon: <MessagesSquare />,
            pressed: sessionDrawerOpen,
            onClick: () => {
              if (projectId) {
                setProjectDrawer((current) =>
                  current === "chats" ? null : "chats",
                );
              } else {
                setSessionDrawerPath(
                  sessionDrawerOpen ? null : location.pathname,
                );
              }
            },
          },
          ...(projectId
            ? [
                {
                  key: "workspace",
                  label: t("projects.workspace.title"),
                  icon: <PanelRight />,
                  pressed: projectDrawer === "workspace",
                  onClick: () =>
                    setProjectDrawer((current) =>
                      current === "workspace" ? null : "workspace",
                    ),
                },
              ]
            : []),
          {
            key: "tasks",
            label: t("chat.tasks.title", { defaultValue: "Task activity" }),
            icon: <ListTodo />,
            disabled: !effectiveChatId,
            onClick: () => setTaskDrawerOpen(true),
          },
        ]}
        moreLabel={projectId ? t("projects.moreActions") : t("common.more")}
        menuItems={moreMenuItems}
        menuFooter={
          effectiveChatId && selectedAgent ? (
            <LlmDebugCaptureControl
              agentId={selectedAgent}
              chatId={effectiveChatId}
            />
          ) : null
        }
      >
        <ChatAgentSelector
          {...selectorProps}
          switchable={
            !archived &&
            authorityPlacementUnknown === null &&
            selectorProps.switchable
          }
          switchBlockedReason={
            archived
              ? t("projects.chat.archivedSubmitDisabled")
              : authorityPlacementUnknown !== null
              ? authorityPlacementUnknownReason
              : selectorProps.switchBlockedReason
          }
        />
        <ProjectSelector
          currentProject={
            initialProject
              ? { ...initialProject, lifecycle: projectLifecycle }
              : null
          }
          projects={projects.map((project) =>
            project.project_id === projectId
              ? { ...project, lifecycle: projectLifecycle }
              : project,
          )}
          onSelect={selectProject}
          onSelectIndependent={
            projectId ? () => navigate(resolveStandaloneChatPath()) : undefined
          }
          onCreate={() => setCreateProjectOpen(true)}
          onOverview={() => navigate("/projects?overview=1")}
        />
        {!projectId && (
          <div className="rua-owned-chat-title">
            {currentChatTitle || t("chat.untitled")}
          </div>
        )}
      </ChatHeader>
      {authorityPlacementUnknown && effectiveChatId && (
        <div className="rua-owned-chat-acp-banner" role="status">
          <span className="rua-owned-chat-acp-banner-icon" aria-hidden="true">
            <AlertTriangle size={13} />
          </span>
          <span className="rua-owned-chat-acp-banner-label">
            {t("chat.authorityPlacement.resultUnknownTitle", {
              defaultValue: "接管结果未知",
            })}
          </span>
          <span className="rua-owned-chat-acp-banner-divider">·</span>
          <span>
            {t("chat.authorityPlacement.resultUnknownDetail", {
              defaultValue: "发送与设置修改已暂停，输入内容仍保留。",
            })}
          </span>
          <span
            style={{
              marginLeft: "auto",
              display: "inline-flex",
              gap: "var(--space-2)",
              flex: "none",
            }}
          >
            <Btn
              size="sm"
              variant="outline"
              loading={authorityPlacementRechecking}
              onClick={() => void recheckAuthorityPlacement()}
            >
              {t("chat.authorityPlacement.recheck", {
                defaultValue: "重新核对",
              })}
            </Btn>
            <Btn
              size="sm"
              variant="outline"
              onClick={() => openAuthorityPlacementModal()}
            >
              {t("chat.authorityPlacement.chooseAnotherDevice", {
                defaultValue: "另选设备",
              })}
            </Btn>
          </span>
        </div>
      )}
      {currentAcpStatus?.active && effectiveChatId && (
        <div className="rua-owned-chat-acp-banner" role="status">
          <span className="rua-owned-chat-acp-banner-icon" aria-hidden="true">
            <Zap size={13} />
          </span>
          <span className="rua-owned-chat-acp-banner-label">ACP</span>
          <span className="rua-owned-chat-acp-banner-divider">·</span>
          <span className="rua-owned-chat-acp-banner-runner">
            {currentAcpStatus.runner}
          </span>
          {currentAcpStatus.cwd && (
            <>
              <span className="rua-owned-chat-acp-banner-divider">·</span>
              <span
                className="rua-owned-chat-acp-banner-cwd"
                title={currentAcpStatus.cwd}
              >
                {currentAcpStatus.cwd}
              </span>
            </>
          )}
          {!fixedExecutor && (
            <button
              type="button"
              className="rua-owned-chat-acp-banner-exit"
              onClick={() => {
                const chatIdForExit = effectiveChatId;
                if (!chatIdForExit) return;
                const exit = projectId
                  ? conversationApi.exitAcp(chatIdForExit)
                  : acpApi.exitChat(
                      chatIdForExit,
                      currentAcpStatus.target_device_id ??
                        authorityPlacementDeviceId,
                    );
                void exit
                  .then(() => {
                    optimisticAcpControlBaselineRef.current = acpControlVersion;
                    setOptimisticAcpStatus({
                      active: false,
                      runner: null,
                      session_id: null,
                      cwd: null,
                      chat_id: chatIdForExit,
                      workspace_dir: currentAcpStatus.workspace_dir ?? "",
                      target_device_id:
                        currentAcpStatus.target_device_id ?? null,
                    });
                    setCurrentChatHistory(removeAcpBindingFromHistory);
                  })
                  .catch((error: unknown) => {
                    toast.error(
                      error instanceof Error ? error.message : String(error),
                    );
                  });
              }}
            >
              {t("chat.acpBanner.exit", "退出 ACP")}
            </button>
          )}
        </div>
      )}
      <div className="rua-owned-chat-stage">
        <ContentTransitionFrame
          transitionKey={activeChatKey ?? selectedAgent}
          className="rua-chat-conversation-transition"
        >
          <OwnedConversationSurface
            onOpenTasks={() => setTaskDrawerOpen(true)}
            key={effectiveChatId ? `chat:${effectiveChatId}` : selectedAgent}
            address={{ chatId: effectiveChatId }}
            executionAgentId={selectedAgent}
            projectId={projectId ?? undefined}
            draftKey={
              projectId
                ? projectChatDraftKey(projectId, effectiveChatId)
                : undefined
            }
            submitDisabled={Boolean(effectiveSubmitDisabledReason)}
            submitDisabledReason={effectiveSubmitDisabledReason}
            unmaterialized={conversationLazy}
            deferInitialAttach={conversationLazy}
            onSubmitAccepted={handleSubmitAccepted}
            onHistoryChange={handleConversationHistoryChange}
            authorityPlacementDeviceId={authorityPlacementDeviceId}
            authorityPlacementUnknown={authorityPlacementUnknown !== null}
            committedAuthorityPlacement={committedAuthorityPlacement}
            draftExecutionPosition={draftPosition}
            currentDeviceId={currentDeviceId}
            activeAcpRunner={
              currentAcpStatus?.active ? currentAcpStatus.runner : null
            }
            acpHistoryPreview={acpHistoryPreview}
            activityWake={chatActivityWake}
            blockPreferences={blockPreferences}
            contextEditorOpen={contextEditorOpen}
            onContextEditorClose={() => setContextEditorOpen(false)}
            chatModel={
              conversationLazy
                ? draftChatModel
                : currentChatHistory === null
                ? undefined
                : currentChatHistory.model ?? null
            }
            composerLeftTools={
              <ModelSelector
                disabled={creationStarted || chatSettingsLocked}
                key={activeChatKey ?? selectedAgent}
                chatId={effectiveChatId}
                chatModel={activeChatModel}
                draftSelection={conversationLazy}
                onChatModelChange={handleChatModelChange}
              />
            }
            executionLocation={{
              devices: authorityPlacementDevices,
              archived,
              disabled: creationStarted,
              loading: authorityPlacementSaving,
              deviceSwitchDisabled: authorityPlacementMenuLocked,
              deviceSwitchBlockedReason: authorityPlacementMenuBlockedReason,
              onDraftChange: setDraftPosition,
              onSwitchDevice: async (position) =>
                (await selectAuthorityPlacement(position)) === true,
            }}
          />
        </ContentTransitionFrame>
        {projectId ? (
          sessionDrawerOpen ? (
            <ProjectChatsDrawer
              projectId={projectId}
              currentChatId={effectiveChatId}
              currentChatRunning={currentChatHistory?.status === "running"}
              readOnly={archived}
              onClose={() => setProjectDrawer(null)}
              onSelectChat={handleProjectChatSelect}
              onChatUpdated={handleProjectChatUpdated}
              onChatDeleted={handleProjectChatDeleted}
            />
          ) : null
        ) : (
          <ChatHistoryDrawer
            projectArchive={{
              archived: sessionsArchived,
              disabled: sessionsLoading,
              onToggle: () => {
                setSessionsArchived((value) => !value);
                setSessionSearch("");
                setSessions([]);
                setSessionsTotal(0);
                setSessionsPage(1);
              },
              onChange: changeChatArchive,
            }}
            open={sessionDrawerOpen}
            onClose={closeSessionList}
            title={t("navigation.manageConversations")}
            currentChatId={effectiveChatId}
            conversationView={conversationView}
            onConversationViewChange={(view) => {
              setConversationView(view);
              setSessionSearch("");
              setSessions([]);
              setSessionsTotal(0);
              setSessionsPage(1);
            }}
            collaborationFilters={collaborationFilters}
            onCollaborationFiltersChange={(filters) => {
              setCollaborationFilters(filters);
              setSessions([]);
              setSessionsTotal(0);
              setSessionsPage(1);
            }}
            chats={sessions}
            loading={sessionsLoading}
            loadingMore={sessionsLoadingMore}
            hasMore={hasMoreSessions}
            searchValue={sessionSearch}
            searchLabel={t("chat.chatListSearchPlaceholder")}
            searchPlaceholder={t("chat.chatListSearchPlaceholder")}
            sort={sessionSort}
            tagFilter={sessionTagFilter}
            sortDisabled={isSessionSearchActive}
            emptyLabel={t("chat.noChats")}
            createLabel={t("chat.createNewChat")}
            createDisabled={
              sessionsArchived || conversationView === "collaboration"
            }
            isActionDisabled={(chat) => pendingArchiveChatIds.has(chat.id)}
            loadMoreLabel={t("chat.loadMoreChats", {
              defaultValue: "Load more",
            })}
            loadingMoreLabel={t("chat.loadingMoreChats", {
              defaultValue: "Loading...",
            })}
            searchContent={
              isSessionSearchActive ? (
                <ChatSearchResults
                  search={searchStandaloneChats}
                  query={sessionSearch}
                  onResultClick={(id) => switchToChat(id)}
                />
              ) : undefined
            }
            onCreate={startNewChat}
            onSearchChange={setSessionSearch}
            onSortChange={setSessionSort}
            onTagFilterChange={setSessionTagFilter}
            onSelect={(chat) => switchToChat(chat.id, chat.name)}
            onRename={renameChat}
            onTogglePin={togglePinChat}
            onCycleTag={cycleChatTag}
            onDelete={deleteChat}
            onLoadMore={loadMoreSessions}
            onScroll={handleSessionListScroll}
            formatDate={formatChatDate}
            titleForChat={chatTitle}
          />
        )}
        {projectId && initialProject && projectDrawer === "workspace" ? (
          <ProjectShellDrawer
            devices={syncDevices}
            project={{ ...initialProject, lifecycle: projectLifecycle }}
            lazy={conversationLazy}
            resourcePolicy={resourcePolicy}
            policyLoading={resourcePolicyLoading}
            policyError={resourcePolicyError}
            onClose={() => setProjectDrawer(null)}
          />
        ) : null}
      </div>
      <CreateProjectDialog
        open={createProjectOpen}
        devices={syncDevices}
        onClose={() => setCreateProjectOpen(false)}
        onCreated={(outcome) => {
          setCreateProjectOpen(false);
          toast.success(t("projects.created"));
          setProjects((current) => [...current, outcome.project]);
          invalidateConversationNavigation();
          void selectProject(outcome.project);
        }}
        onViewDuplicate={(project) => {
          setCreateProjectOpen(false);
          void selectProject(project);
        }}
      />
      <ChatOptionsModal
        open={chatOptionsOpen}
        chatId={effectiveChatId}
        selectedAgent={selectedAgent}
        target={conversationTarget}
        blockPreferences={blockPreferences}
        onBlockPreferenceChange={setBlockPreference}
        onClose={() => setChatOptionsOpen(false)}
      />
      <Modal
        open={authorityPlacementModalOpen}
        onClose={() => setAuthorityPlacementModalOpen(false)}
        title={t("chat.authorityPlacement.title", "Choose authority device")}
        width={520}
        footer={
          <>
            <Btn
              variant="outline"
              onClick={() => setAuthorityPlacementModalOpen(false)}
            >
              {t("common.cancel")}
            </Btn>
            <Btn
              onClick={saveAuthorityPlacementSelection}
              disabled={
                !effectiveChatId ||
                !authorityPlacementDraft ||
                authorityPlacementDraft.path?.trim() === "" ||
                authorityPlacementSaving ||
                authorityPlacementLocked ||
                authorityPlacementDraftUnchanged
              }
            >
              {t("common.save")}
            </Btn>
          </>
        }
      >
        <div className="rua-owned-authority-placement-body">
          <div className="rua-owned-authority-placement-current">
            {t("chat.authorityPlacement.current", {
              defaultValue: "Current selection: {{target}}",
              target: selectedAuthorityPlacementLabel,
            })}
          </div>
          <div className="rua-owned-authority-placement-hint">
            {t(
              "chat.authorityPlacement.hint",
              "Choose the working directory on the target device. Existing files stay on their original devices.",
            )}
          </div>
          <RadioGroup
            value={authorityPlacementDraft?.device_id ?? ""}
            onChange={(device_id) => setAuthorityPlacementDraft({ device_id })}
            className="rua-owned-authority-placement-options"
          >
            <div className="rua-owned-authority-placement-list-label">
              {t("chat.authorityPlacement.deviceList", "Devices")}
            </div>
            {authorityPlacementDevices.length === 0 ? (
              <div className="rua-owned-authority-placement-empty">
                {t("chat.authorityPlacement.noDevices", "No paired devices")}
              </div>
            ) : (
              authorityPlacementDevices.map((device) => (
                <Radio
                  key={device.device_id}
                  value={device.device_id}
                  className="rua-owned-authority-placement-option"
                >
                  <span className="rua-owned-authority-placement-option-content">
                    <span className="rua-owned-authority-placement-option-title">
                      {deviceDisplayName(device)}
                      {device.is_self && (
                        <Tag style={{ marginLeft: 8 }}>
                          {t(
                            "chat.authorityPlacement.thisDevice",
                            "This device",
                          )}
                        </Tag>
                      )}
                    </span>
                    <span className="rua-owned-authority-placement-option-desc">
                      {device.device_id}
                    </span>
                  </span>
                </Radio>
              ))
            )}
          </RadioGroup>
          <ExecutionDirectoryFields
            hideDevice
            devices={authorityPlacementDevices}
            position={authorityPlacementDraft}
            disabled={
              authorityPlacementSaving || authorityPlacementDraftUnchanged
            }
            onChange={setAuthorityPlacementDraft}
            onError={(error) =>
              toast.error(
                error instanceof Error ? error.message : String(error),
              )
            }
          />
        </div>
      </Modal>
      <ACPEnterDialog
        unmaterialized={conversationLazy}
        draftSelection={
          effectiveChatId && conversationLazy
            ? loadDraftConversationAcp(draftScope, effectiveChatId)
            : null
        }
        onDraftSelected={(selection) => {
          if (effectiveChatId)
            saveDraftConversationAcp(draftScope, effectiveChatId, selection);
        }}
        open={acpEnterOpen}
        onClose={() => setACPEnterOpen(false)}
        agentId={selectedAgent}
        chatId={effectiveChatId}
        targetDeviceId={authorityPlacementDeviceId}
        defaultCwd={currentAcpStatus?.workspace_dir}
        onEntered={(status, historyPreview) => {
          optimisticAcpControlBaselineRef.current = acpControlVersion;
          setOptimisticAcpStatus(status);
          if (historyPreview?.trim()) {
            setAcpHistoryPreview({
              id: Date.now(),
              text: historyPreview,
            });
          }
        }}
      />
      <TaskActivityDrawer
        open={taskDrawerOpen}
        backgroundWork={currentChatHistory?.control?.background_work}
        onClose={() => setTaskDrawerOpen(false)}
        agentId={selectedAgent}
        chatId={effectiveChatId}
        currentDeviceId={currentDeviceId}
      />
    </div>
  );
}

export default AgentChatPage;

function mostRecentlyActiveChat(chats: ChatSpec[]): ChatSpec | null {
  return chats.reduce<ChatSpec | null>((latest, chat) => {
    if (!latest) return chat;
    return chatActivityTime(chat) > chatActivityTime(latest) ? chat : latest;
  }, null);
}

function chatActivityTime(chat: ChatSpec): number {
  const value = chat.updated_at || chat.created_at;
  if (!value) return 0;
  const timestamp = new Date(value).getTime();
  return Number.isNaN(timestamp) ? 0 : timestamp;
}
