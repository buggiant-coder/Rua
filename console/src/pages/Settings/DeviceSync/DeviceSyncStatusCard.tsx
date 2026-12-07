import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { Pencil, Plus, RefreshCw } from "lucide-react";

import {
  syncApi,
  devicesApi,
  pairingApi,
  type DeviceGroupInfo,
  type DeviceDto,
  type DeviceSessionPath,
  type MergeDirection,
  type NetworkDisplay,
  type PeerHealthDiagnosticEntry,
  type SyncDiagnosticsResponse,
  type SyncErrorReason,
  type SyncRouteKind,
} from "../../../api/modules/sync";
import { notifyMultiDeviceFeaturesChanged } from "../../../hooks/useMultiDeviceFeatureAvailability";
import { usePresenceLease } from "@/hooks/usePresenceLease";
import { useRouteViewerVisible } from "@/routes/RouteActivity";
import { DeviceConnectivityTag } from "@/components/DeviceConnectivity";
import {
  Btn,
  Loading,
  Modal,
  Radio,
  RadioGroup,
  Tag,
  TextInput,
  toast,
} from "@/ui";

function formatBytes(bytes?: number): string {
  const value = bytes ?? 0;
  if (value < 1024) return `${value} B`;
  if (value < 1024 * 1024)
    return `${(value / 1024).toFixed(value < 10 * 1024 ? 1 : 0)} KB`;
  return `${(value / (1024 * 1024)).toFixed(1)} MB`;
}

function tr(
  t: TFunction,
  key: string,
  defaultValue: string,
  values: Record<string, string | number> = {},
): string {
  let translated = String(t(key, { defaultValue, ...values }));
  if (translated === key) {
    translated = defaultValue;
  }
  for (const [name, value] of Object.entries(values)) {
    translated = translated.split(`{{${name}}}`).join(String(value));
  }
  return translated;
}

function formatAgo(ms: number | undefined, t: TFunction): string {
  if (!ms) return "-";
  const diff = Math.max(0, Date.now() - ms);
  if (diff < 60_000) {
    return tr(t, "deviceSync.agoSeconds", "{{count}}s ago", {
      count: Math.max(1, Math.round(diff / 1000)),
    });
  }
  if (diff < 3_600_000) {
    return tr(t, "deviceSync.agoMinutes", "{{count}}m ago", {
      count: Math.round(diff / 60_000),
    });
  }
  if (diff < 86_400_000) {
    return tr(t, "deviceSync.agoHours", "{{count}}h ago", {
      count: Math.round(diff / 3_600_000),
    });
  }
  return new Date(ms).toLocaleString();
}

function routeLabel(
  route: SyncRouteKind | DeviceSessionPath | undefined,
  t: TFunction,
): string {
  switch (route) {
    case "direct":
      return t("deviceSync.routeDirect", "Direct");
    case "relay":
      return t("deviceSync.routeRelay", "Relay");
    case "mixed":
      return t("deviceSync.routeMixed", "Mixed");
    case "other":
    case "unknown":
    default:
      return t("deviceSync.routeNotMeasured", "Not measured");
  }
}

function totalDirectBytes(
  diagnostics?: SyncDiagnosticsResponse | null,
): number {
  const rolling = diagnostics?.transport.rolling;
  return (rolling?.direct_tx_bytes ?? 0) + (rolling?.direct_rx_bytes ?? 0);
}

function totalRelayBytes(diagnostics?: SyncDiagnosticsResponse | null): number {
  const rolling = diagnostics?.transport.rolling;
  return (rolling?.relay_tx_bytes ?? 0) + (rolling?.relay_rx_bytes ?? 0);
}

function totalInboundEntries(
  diagnostics?: SyncDiagnosticsResponse | null,
): number {
  const counts = diagnostics?.inbox.counts;
  return (
    (counts?.pending ?? 0) +
    (counts?.retryable ?? 0) +
    (counts?.dormant ?? 0) +
    (counts?.applied ?? 0) +
    (counts?.failed ?? 0)
  );
}

function DiagnosticsDetails({
  diagnostics,
  enabled,
}: {
  diagnostics: SyncDiagnosticsResponse | null;
  enabled?: boolean | null;
}) {
  const { t } = useTranslation();
  if (!diagnostics && enabled === false) {
    return (
      <div
        style={{
          border: "1px solid var(--border)",
          borderRadius: "var(--radius-md)",
          padding: "var(--space-3)",
          background: "var(--surface)",
          display: "flex",
          flexDirection: "column",
          gap: 8,
        }}
      >
        <Tag>{t("deviceSync.progressDisabled", "Disabled")}</Tag>
        <div style={{ fontWeight: 700, fontSize: 16 }}>
          {t("deviceSync.progressDisabledTitle", "多设备同步未启用")}
        </div>
        <div style={{ color: "var(--text-2)", fontSize: 13 }}>
          {t(
            "deviceSync.progressDisabledCopy",
            "启用同步后才会开始连接设备、传输和应用变更。",
          )}
        </div>
      </div>
    );
  }
  if (!diagnostics) {
    return (
      <div
        style={{
          border: "1px solid var(--border)",
          borderRadius: "var(--radius-md)",
          padding: "var(--space-3)",
          background: "var(--surface)",
        }}
      >
        <Tag>{t("deviceSync.progressLoading", "Loading sync progress")}</Tag>
      </div>
    );
  }

  const progress = diagnostics.progress;
  const lastCycle = diagnostics.transport.last_cycle;
  const rolling = diagnostics.transport.rolling;
  const direct = totalDirectBytes(diagnostics);
  const relay = totalRelayBytes(diagnostics);
  const total = direct + relay;
  const directRatio = total > 0 ? Math.round((direct / total) * 100) : 0;
  const totalReceived = totalInboundEntries(diagnostics);
  const totalSent = rolling.events_sent ?? 0;
  const applyPending = progress.pending_inbound + progress.retryable_inbound;
  const waitingContent = progress.dormant_inbound;
  const relayStatus =
    diagnostics.peers.total_peers > 0
      ? t("deviceSync.relayReady", "ready")
      : t("deviceSync.relayNoPeers", "no peers");
  const routeTiming = lastCycle?.direct_rtt_ms
    ? tr(t, "deviceSync.directRtt", "{{ms}}ms direct", {
        ms: lastCycle.direct_rtt_ms,
      })
    : lastCycle?.relay_rtt_ms
    ? tr(t, "deviceSync.relayRtt", "{{ms}}ms relay", {
        ms: lastCycle.relay_rtt_ms,
      })
    : t("deviceSync.notMeasuredLower", "not measured");
  const stateMeta = (() => {
    switch (progress.state) {
      case "disabled":
        return {
          color: "default" as const,
          label: t("deviceSync.progressDisabled", "Disabled"),
          title: t("deviceSync.progressDisabledTitle", "多设备同步未启用"),
          copy: t(
            "deviceSync.progressDisabledCopy",
            "启用同步后才会开始连接设备、传输和应用变更。",
          ),
        };
      case "syncing":
        return {
          color: "primary" as const,
          label: t("deviceSync.progressSyncing", "Syncing"),
          title: t("deviceSync.progressSyncingTitle", "正在和设备交换数据"),
          copy: t(
            "deviceSync.progressSyncingCopy",
            "Sync is transferring data. Local apply may continue after transfer completes.",
          ),
        };
      case "not_paired":
        return {
          color: "default" as const,
          label: t("deviceSync.progressNotPaired", "Not paired"),
          title: t(
            "deviceSync.progressNotPairedTitle",
            "No paired devices yet",
          ),
          copy: t(
            "deviceSync.progressNotPairedCopy",
            "Add or join a device before multi-device sync has peers to exchange data with.",
          ),
        };
      case "identity_mismatch":
        return {
          color: "danger" as const,
          label: t("deviceSync.progressIdentityMismatch", "Identity mismatch"),
          title: t(
            "deviceSync.progressIdentityMismatchTitle",
            "Sync identity needs repair",
          ),
          copy: t(
            "deviceSync.progressIdentityMismatchCopy",
            "This device's local identity does not match the bound sync network.",
          ),
        };
      case "up_to_date":
        return {
          color: "success" as const,
          label: t("deviceSync.progressUpToDate", "Up to date"),
          title: t("deviceSync.progressUpToDateTitle", "本设备当前已补全"),
          copy: t(
            "deviceSync.progressUpToDateCopy",
            "本设备当前没有待应用、失败或冲突的同步数据；不表示其他设备已完成本地应用。",
          ),
        };
      case "applying_changes":
        return {
          color: "warning" as const,
          label: t("deviceSync.progressApplying", "Applying changes"),
          title: t("deviceSync.progressApplyingTitle", "还有数据正在本机应用"),
          copy: t(
            "deviceSync.progressApplyingCopy",
            "传输可能已经完成，但本地文件写入和索引刷新还没有全部落地。",
          ),
        };
      case "waiting_for_content":
        return {
          color: "warning" as const,
          label: t("deviceSync.progressWaitingContent", "Waiting for content"),
          title: t(
            "deviceSync.progressWaitingContentTitle",
            "有入站数据正在等待内容",
          ),
          copy: t(
            "deviceSync.progressWaitingContentCopy",
            "本机已看到远端变更索引，但对应内容还没有读到；等其他设备在线补齐后会继续应用。",
          ),
        };
      case "waiting_for_device":
        return {
          color: "warning" as const,
          label: t(
            "deviceSync.progressWaitingDevice",
            "Waiting for another device",
          ),
          title: t(
            "deviceSync.progressWaitingDeviceTitle",
            "本设备当前已补全，正在等待其他设备上线",
          ),
          copy: t(
            "deviceSync.progressWaitingDeviceCopy",
            "本机没有待应用、失败或冲突的数据；最近一次传输未能连接到其他设备，设备上线后会自动继续同步。",
          ),
        };
      case "needs_attention":
      default:
        return {
          color: "danger" as const,
          label: t("deviceSync.progressNeedsAttention", "Needs attention"),
          title: t("deviceSync.progressNeedsAttentionTitle", "同步需要处理"),
          copy: t(
            "deviceSync.progressNeedsAttentionCopy",
            "存在失败的入站数据、冲突或最近失败的同步周期。",
          ),
        };
    }
  })();

  return (
    <div
      style={{
        border: "1px solid var(--border)",
        borderRadius: "var(--radius-md)",
        padding: "var(--space-3)",
        background: "var(--surface)",
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-3)",
      }}
    >
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "flex-start",
          gap: "var(--space-3)",
          flexWrap: "wrap",
        }}
      >
        <div>
          <Tag color={stateMeta.color}>{stateMeta.label}</Tag>
          <div style={{ fontWeight: 700, fontSize: 16, marginTop: 8 }}>
            {stateMeta.title}
          </div>
          <div style={{ color: "var(--text-2)", fontSize: 13, marginTop: 4 }}>
            {stateMeta.copy}
          </div>
        </div>
        <div
          style={{ display: "flex", gap: "var(--space-2)", flexWrap: "wrap" }}
        >
          <Tag>
            {t("deviceSync.lastSync", "Last sync")}:{" "}
            {formatAgo(lastCycle?.completed_at_ms, t)}
          </Tag>
          <Tag>
            {t("deviceSync.homeRelay", "Relay")}: {relayStatus}
          </Tag>
        </div>
      </div>

      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fit, minmax(150px, 1fr))",
          gap: "var(--space-2)",
        }}
      >
        <div
          style={{
            border: "1px solid var(--border)",
            borderRadius: "var(--radius-md)",
            padding: "var(--space-2)",
            background: "var(--surface-2)",
          }}
        >
          <div style={{ color: "var(--text-2)", fontSize: 12 }}>
            {t("deviceSync.cumulativeExchange", "Cumulative exchange")}
          </div>
          <div style={{ fontWeight: 700, marginTop: 4 }}>
            {tr(
              t,
              "deviceSync.cumulativeEventCounts",
              "{{received}} received / {{sent}} sent",
              {
                received: totalReceived,
                sent: totalSent,
              },
            )}
          </div>
          <div style={{ color: "var(--text-2)", fontSize: 12, marginTop: 4 }}>
            {tr(
              t,
              "deviceSync.cumulativeCycleCounts",
              "{{cycles}} sync attempts, {{failures}} failed",
              {
                cycles: rolling.cycles,
                failures: rolling.failures,
              },
            )}
          </div>
        </div>
        <div
          style={{
            border: "1px solid var(--border)",
            borderRadius: "var(--radius-md)",
            padding: "var(--space-2)",
            background: "var(--surface-2)",
          }}
        >
          <div style={{ color: "var(--text-2)", fontSize: 12 }}>
            {t("deviceSync.applyQueue", "Apply queue")}
          </div>
          <div style={{ fontWeight: 700, marginTop: 4 }}>
            {tr(t, "deviceSync.applyPendingCount", "{{count}} pending", {
              count: applyPending,
            })}
          </div>
          <div style={{ color: "var(--text-2)", fontSize: 12, marginTop: 4 }}>
            {tr(
              t,
              "deviceSync.applyWaitingContentCount",
              "{{count}} waiting for content",
              {
                count: waitingContent,
              },
            )}
          </div>
          <div style={{ color: "var(--text-2)", fontSize: 12, marginTop: 4 }}>
            {tr(
              t,
              "deviceSync.applyFailureConflictCounts",
              "{{failed}} failed, {{conflicts}} conflicts",
              {
                failed: progress.failed_inbound,
                conflicts: progress.pending_conflicts,
              },
            )}
          </div>
        </div>
        <div
          style={{
            border: "1px solid var(--border)",
            borderRadius: "var(--radius-md)",
            padding: "var(--space-2)",
            background: "var(--surface-2)",
          }}
        >
          <div style={{ color: "var(--text-2)", fontSize: 12 }}>
            {t("deviceSync.lastRoute", "Last route")}
          </div>
          <div style={{ fontWeight: 700, marginTop: 4 }}>
            {routeLabel(lastCycle?.route, t)}
          </div>
          <div style={{ color: "var(--text-2)", fontSize: 12, marginTop: 4 }}>
            {routeTiming}
          </div>
        </div>
        <div
          style={{
            border: "1px solid var(--border)",
            borderRadius: "var(--radius-md)",
            padding: "var(--space-2)",
            background: "var(--surface-2)",
          }}
        >
          <div style={{ color: "var(--text-2)", fontSize: 12 }}>
            {t("deviceSync.directRatio", "Direct ratio")}
          </div>
          <div style={{ fontWeight: 700, marginTop: 4 }}>{directRatio}%</div>
          <div style={{ color: "var(--text-2)", fontSize: 12, marginTop: 4 }}>
            {tr(
              t,
              "deviceSync.directTotalBytes",
              "{{direct}} direct / {{total}} total",
              {
                direct: formatBytes(direct),
                total: formatBytes(total),
              },
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

export default function DeviceSyncStatusCard({
  group,
  diagnostics,
  onGroupReset,
  onLeft,
  onDeviceChange,
  onDiagnosticsRefresh,
  joinOpen,
  onJoinOpenChange,
  onStartOnboarding,
}: {
  group: DeviceGroupInfo | null;
  diagnostics: SyncDiagnosticsResponse | null;
  onGroupReset: (group: DeviceGroupInfo | null) => void;
  onLeft: () => void;
  onDeviceChange?: () => void;
  onDiagnosticsRefresh?: () => void | Promise<void>;
  joinOpen: boolean;
  onJoinOpenChange: (open: boolean) => void;
  onStartOnboarding: () => void;
}) {
  const { t } = useTranslation();
  const [devices, setDevices] = useState<DeviceDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState("");
  const [addModalOpen, setAddModalOpen] = useState(false);
  const [resetOpen, setResetOpen] = useState(false);
  const [leaveOpen, setLeaveOpen] = useState(false);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [syncError, setSyncError] = useState<string | null>(null);
  const [retryingFailed, setRetryingFailed] = useState(false);

  const [removeTarget, setRemoveTarget] = useState<DeviceDto | null>(null);
  const [removePassword, setRemovePassword] = useState("");
  const [removeError, setRemoveError] = useState("");
  const [removing, setRemoving] = useState(false);

  const routeVisible = useRouteViewerVisible();
  const presenceDeviceIds = useMemo(
    () =>
      devices
        .filter((device) => !device.is_self)
        .map((device) => device.device_id),
    [devices],
  );
  usePresenceLease({
    enabled: routeVisible && group != null,
    deviceIds: presenceDeviceIds,
    reason: "sync_page",
  });

  const fetchDevices = useCallback(async (showLoading = true) => {
    if (showLoading) setLoading(true);
    try {
      const list = await devicesApi.listDevices();
      setDevices(list);
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to load devices",
      );
    } finally {
      if (showLoading) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!group) {
      setDevices([]);
      return;
    }
    void fetchDevices();
    return devicesApi.watchChanges?.(() => void fetchDevices(false));
  }, [fetchDevices, group]);

  const findPeerDiagnostics = (
    device: DeviceDto,
  ): PeerHealthDiagnosticEntry | undefined =>
    diagnostics?.peers.peers.find(
      (peer) =>
        peer.node_id === device.public_key ||
        peer.device_id_hex === device.device_id ||
        peer.device_id_hex === device.device_id.replace(/-/g, ""),
    );

  const lastCycle = diagnostics?.transport.last_cycle;
  const progress = diagnostics?.progress;
  const pendingCount =
    (progress?.pending_inbound ?? 0) + (progress?.retryable_inbound ?? 0);
  const failedCount = progress?.failed_inbound ?? 0;

  const reasonLabels: Record<SyncErrorReason, string> = {
    not_paired: t("sync.notPaired", "No paired devices"),
    no_eligible_peer: t("sync.noEligiblePeer", "No device available right now"),
    peer_unreachable: t("sync.peerUnreachable", "Unable to reach the device"),
    signature_failed: t(
      "sync.signatureFailed",
      "Signature verification failed",
    ),
    decrypt_failed: t("sync.decryptFailed", "Decryption failed"),
    timeout: t("sync.timeout", "Sync timed out"),
    repair_scan_failed: t(
      "sync.repairScanFailed",
      "Local integrity check failed",
    ),
    inbox_drain_failed: t(
      "sync.inboxDrainFailed",
      "Failed to apply synced data",
    ),
  };

  const handleSyncNow = async () => {
    setSyncing(true);
    setSyncError(null);
    try {
      await syncApi.triggerSyncCycle();
      await onDiagnosticsRefresh?.();
      await fetchDevices(false);
    } catch (err: unknown) {
      const reason =
        (err as { reason?: SyncErrorReason }).reason || "peer_unreachable";
      setSyncError(reasonLabels[reason] || reason);
      await onDiagnosticsRefresh?.();
    } finally {
      setSyncing(false);
    }
  };

  const handleRetryFailed = async () => {
    setRetryingFailed(true);
    try {
      const { retried } = await syncApi.retryFailedInbox();
      await onDiagnosticsRefresh?.();
      toast.success(
        tr(
          t,
          "deviceSync.retryFailedSuccess",
          "Retrying {{count}} failed items",
          { count: retried },
        ),
      );
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to retry sync items",
      );
    } finally {
      setRetryingFailed(false);
    }
  };

  const handleStartEdit = (device: DeviceDto) => {
    setEditingId(device.device_id);
    setEditName(device.friendly_name);
  };

  const handleSaveEdit = async (deviceId: string) => {
    if (!editName.trim()) return;
    try {
      await devicesApi.renameDevice(deviceId, editName.trim());
      toast.success(t("devices.renameSuccess", "Device renamed"));
      setEditingId(null);
      fetchDevices();
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to rename device",
      );
    }
  };

  const handleCancelEdit = () => {
    setEditingId(null);
    setEditName("");
  };

  const handleRemove = (device: DeviceDto) => {
    setRemoveTarget(device);
    setRemovePassword("");
    setRemoveError("");
  };

  const closeRemove = () => {
    if (removing) return;
    setRemoveTarget(null);
    setRemovePassword("");
    setRemoveError("");
  };

  const submitRemove = async () => {
    if (!removeTarget || removing) return;
    if (!removePassword) {
      setRemoveError(
        t(
          "devices.removePasswordRequired",
          "Enter the device group password to remove this device",
        ),
      );
      return;
    }
    setRemoving(true);
    setRemoveError("");
    try {
      const result = await devicesApi.removeDevice(
        removeTarget.device_id,
        removePassword,
      );
      notifyMultiDeviceFeaturesChanged();
      toast.success(
        result.rotated_epoch
          ? t(
              "devices.removeRotated",
              "Device removed. Remaining devices will update automatically.",
            )
          : t("devices.removeSuccess", "Device removed"),
      );
      setRemoveTarget(null);
      setRemovePassword("");
      fetchDevices();
      onDeviceChange?.();
    } catch (err) {
      setRemoveError(
        err instanceof Error ? err.message : "Failed to remove device",
      );
    } finally {
      setRemoving(false);
    }
  };

  if (!group) {
    return (
      <>
        <NoDeviceGroupCard onStart={onStartOnboarding} />
        <JoinDeviceModal
          open={joinOpen}
          localGroupName={null}
          onClose={() => {
            onJoinOpenChange(false);
            onDeviceChange?.();
          }}
        />
      </>
    );
  }

  return (
    <section
      aria-label={t("deviceSync.deviceGroup", "Device group")}
      style={{
        border: "1px solid var(--border)",
        borderRadius: "var(--radius-lg)",
        background: "var(--surface)",
        overflow: "hidden",
      }}
    >
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "flex-start",
          gap: "var(--space-3)",
          padding: "var(--space-4) var(--space-4) var(--space-2)",
        }}
      >
        <div style={{ minWidth: 0 }}>
          <div style={{ fontWeight: 600, fontSize: 15 }}>{group.name}</div>
          <div
            style={{
              color: "var(--text-muted)",
              fontSize: 12,
              marginTop: 2,
              fontFamily: "var(--font-mono)",
            }}
          >
            {group.short_network_id}
          </div>
        </div>
        <Btn
          onClick={() => void handleSyncNow()}
          loading={syncing}
          disabled={syncing}
        >
          {syncing
            ? t("deviceSync.syncing", "Syncing")
            : t("deviceSync.syncNow", "Sync now")}
        </Btn>
      </div>

      {syncError && (
        <div
          role="alert"
          style={{
            color: "var(--danger-fg)",
            fontSize: 13,
            padding: "0 var(--space-4) var(--space-2)",
          }}
        >
          {syncError}
        </div>
      )}

      <div style={{ padding: "0 var(--space-4)" }}>
        {devices.length === 0 ? (
          <div
            style={{
              color: "var(--text-muted)",
              fontSize: 13,
              padding: "var(--space-3) 0",
            }}
          >
            {t("devices.empty", "No paired devices")}
          </div>
        ) : (
          <div style={{ opacity: loading ? 0.7 : 1 }}>
            {devices.map((device) => {
              const peer = findPeerDiagnostics(device);
              const lastSynced = peer?.last_success_ms
                ? formatAgo(peer.last_success_ms, t)
                : t("devices.neverSynced", "Never synced");
              return (
                <div
                  key={device.device_id}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: "var(--space-2)",
                    padding: "10px 0",
                    borderTop: "1px solid var(--border-soft)",
                  }}
                >
                  <div style={{ flex: 1, minWidth: 0 }}>
                    {editingId === device.device_id ? (
                      <div
                        style={{
                          display: "flex",
                          gap: "var(--space-2)",
                          flexWrap: "wrap",
                        }}
                      >
                        <TextInput
                          value={editName}
                          onChange={(e) => setEditName(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === "Enter")
                              handleSaveEdit(device.device_id);
                          }}
                          autoFocus
                        />
                        <Btn
                          size="sm"
                          onClick={() => handleSaveEdit(device.device_id)}
                        >
                          {t("common.save", "Save")}
                        </Btn>
                        <Btn size="sm" onClick={handleCancelEdit}>
                          {t("common.cancel", "Cancel")}
                        </Btn>
                      </div>
                    ) : (
                      <>
                        <div style={{ fontWeight: 600 }}>
                          {device.friendly_name || device.device_id.slice(0, 8)}
                          {device.is_self && (
                            <Tag style={{ marginLeft: 8 }}>
                              {t("devices.this_device", "This Device")}
                            </Tag>
                          )}
                          {!device.is_self && (
                            <span style={{ marginLeft: 8, fontWeight: 400 }}>
                              <DeviceConnectivityTag
                                state={device.connectivity_state}
                              />
                            </span>
                          )}
                        </div>
                        <div
                          style={{
                            color: "var(--text-2)",
                            fontSize: 12,
                            marginTop: 3,
                          }}
                        >
                          {device.label || "-"}
                        </div>
                      </>
                    )}
                  </div>
                  <span
                    style={{
                      color: "var(--text-muted)",
                      fontSize: 12,
                      whiteSpace: "nowrap",
                    }}
                  >
                    {lastSynced}
                  </span>
                  <div
                    style={{
                      display: "flex",
                      gap: "var(--space-1)",
                      justifyContent: "flex-end",
                    }}
                  >
                    <Btn
                      size="sm"
                      data-testid={`edit-device-${device.device_id}`}
                      aria-label={t("devices.renameDevice", "Rename device")}
                      icon={<Pencil />}
                      onClick={() => handleStartEdit(device)}
                    />
                    {!device.is_self && (
                      <Btn
                        size="sm"
                        variant="ghost"
                        data-testid={`remove-device-${device.device_id}`}
                        aria-label={t("devices.removeDevice", "Remove device")}
                        onClick={() => handleRemove(device)}
                      >
                        {t("devices.removeShort", "Remove")}
                      </Btn>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: "var(--space-2)",
          padding: "10px var(--space-4)",
          borderTop: "1px solid var(--border-soft)",
          background: "var(--surface-2)",
          flexWrap: "wrap",
        }}
      >
        <span style={{ color: "var(--text-muted)", fontSize: 12 }}>
          {tr(
            t,
            "deviceSync.diagnosticsSummary",
            "Last sync {{time}} · {{pending}} pending · {{failed}} failed",
            {
              time: formatAgo(lastCycle?.completed_at_ms, t),
              pending: pendingCount,
              failed: failedCount,
            },
          )}
        </span>
        <button
          type="button"
          aria-expanded={detailsOpen}
          onClick={() => setDetailsOpen((open) => !open)}
          style={{
            marginLeft: "auto",
            border: 0,
            background: "none",
            color: "var(--text-2)",
            cursor: "pointer",
            fontSize: 12,
            padding: 0,
          }}
        >
          {detailsOpen
            ? t("deviceSync.detailsHide", "Details \u25BE")
            : t("deviceSync.detailsShow", "Details \u25B8")}
        </button>
      </div>

      <div
        hidden={!detailsOpen}
        style={{
          padding: "var(--space-3) var(--space-4)",
          borderTop: "1px solid var(--border-soft)",
          display: "flex",
          flexDirection: "column",
          gap: "var(--space-3)",
        }}
      >
        <DiagnosticsDetails diagnostics={diagnostics} enabled />
        {failedCount > 0 && (
          <div>
            <Btn
              icon={
                <RefreshCw
                  size={14}
                  className={retryingFailed ? "icon-spin" : ""}
                />
              }
              loading={retryingFailed}
              onClick={() => void handleRetryFailed()}
              disabled={retryingFailed || syncing}
            >
              {tr(
                t,
                "deviceSync.retryFailedItems",
                "Retry {{count}} failed items",
                { count: failedCount },
              )}
            </Btn>
          </div>
        )}
      </div>

      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: "var(--space-2)",
          padding: "12px var(--space-4)",
          borderTop: "1px solid var(--border-soft)",
          flexWrap: "wrap",
        }}
      >
        <Btn
          variant="danger"
          aria-label={t("deviceSync.resetDeviceGroup", "Reset device group")}
          onClick={() => setResetOpen(true)}
        >
          {t("deviceSync.resetShort", "Reset")}
        </Btn>
        <Btn
          variant="danger"
          aria-label={t("deviceSync.leaveDeviceGroup", "Leave device group")}
          onClick={() => setLeaveOpen(true)}
        >
          {t("deviceSync.leaveShort", "Leave")}
        </Btn>
        <div
          style={{
            marginLeft: "auto",
            display: "flex",
            gap: "var(--space-2)",
            flexWrap: "wrap",
          }}
        >
          <Btn variant="outline" onClick={() => onJoinOpenChange(true)}>
            {t("deviceSync.joinGroup", "Join a device group")}
          </Btn>
          <Btn icon={<Plus />} onClick={() => setAddModalOpen(true)}>
            {t("deviceSync.addDevice", "Add device")}
          </Btn>
        </div>
      </div>

      <ResetGroupModal
        open={resetOpen}
        onClose={() => setResetOpen(false)}
        onReset={onGroupReset}
      />
      <LeaveGroupModal
        open={leaveOpen}
        onClose={() => setLeaveOpen(false)}
        onLeft={onLeft}
      />
      <AddDeviceModal
        open={addModalOpen}
        onClose={() => {
          setAddModalOpen(false);
          fetchDevices();
        }}
      />
      <JoinDeviceModal
        open={joinOpen}
        localGroupName={group.name}
        onClose={() => {
          onJoinOpenChange(false);
          fetchDevices();
          onDeviceChange?.();
        }}
      />
      <Modal
        open={removeTarget !== null}
        onClose={closeRemove}
        title={t("devices.removeTitle", "Remove Device")}
        footer={
          <>
            <Btn variant="outline" onClick={closeRemove} disabled={removing}>
              {t("common.cancel", "Cancel")}
            </Btn>
            <Btn
              variant="danger"
              loading={removing}
              disabled={!removePassword}
              onClick={() => void submitRemove()}
            >
              {t("common.delete", "Remove")}
            </Btn>
          </>
        }
      >
        <p
          style={{ marginBottom: "var(--space-3)", color: "var(--text-muted)" }}
        >
          {t(
            "devices.removeConfirm",
            "This device will be disconnected immediately and stop syncing. Its local data is preserved.",
          )}
        </p>
        <label>
          {t("deviceSync.groupPassword", "Password")}
          <TextInput
            aria-label={t("devices.removePassword", "Device group password")}
            type="password"
            autoComplete="current-password"
            value={removePassword}
            onChange={(e) => setRemovePassword(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void submitRemove();
            }}
          />
        </label>
        {removeError && (
          <span role="alert" style={{ color: "var(--danger)" }}>
            {removeError}
          </span>
        )}
      </Modal>
    </section>
  );
}

function NoDeviceGroupCard({ onStart }: { onStart: () => void }) {
  const { t } = useTranslation();
  return (
    <section
      aria-label={t("deviceSync.deviceGroup", "Device group")}
      style={{
        border: "1px dashed var(--border)",
        borderRadius: "var(--radius-md)",
        padding: "var(--space-4)",
        background: "var(--surface)",
      }}
    >
      <div style={{ fontWeight: 600, marginBottom: 4 }}>
        {tr(t, "deviceSync.noGroupTitle", "No device group yet")}
      </div>
      <div
        style={{
          color: "var(--text-2)",
          fontSize: 12,
          marginBottom: "var(--space-3)",
        }}
      >
        {tr(
          t,
          "deviceSync.noGroupHint",
          "Create a device group for this device, or join one from another device.",
        )}
      </div>
      <Btn onClick={onStart}>
        {tr(t, "deviceSync.startOnboarding", "Set up device sync")}
      </Btn>
    </section>
  );
}

function ResetGroupModal({
  open,
  onClose,
  onReset,
}: {
  open: boolean;
  onClose: () => void;
  onReset: (group: DeviceGroupInfo | null) => void;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const [password, setPassword] = useState("");
  const [passwordConfirm, setPasswordConfirm] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<DeviceGroupInfo | null>(null);
  const [acknowledged, setAcknowledged] = useState(false);

  const close = () => {
    if (submitting) return;
    onClose();
    setName("");
    setPassword("");
    setPasswordConfirm("");
    setError(null);
    setResult(null);
    setAcknowledged(false);
  };

  const canSubmit =
    name.trim().length > 0 &&
    password.length > 0 &&
    password === passwordConfirm &&
    !submitting;

  const handleReset = async () => {
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    try {
      const response = await syncApi.resetNetwork({
        group_name: name.trim(),
        password,
        password_confirm: passwordConfirm,
      });
      setPassword("");
      setPasswordConfirm("");
      onReset(response.device_group ?? null);
      setResult(response.device_group ?? null);
      toast.success(
        t("deviceSync.resetComplete", "Device group reset; new keys created"),
      );
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Failed to reset device group",
      );
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={close}
      title={t("deviceSync.resetTitle", "Reset device group")}
      footer={
        result ? (
          <Btn
            disabled={!acknowledged}
            onClick={close}
            data-testid="reset-acknowledge"
          >
            {t("deviceSync.resetDone", "I have saved the new password")}
          </Btn>
        ) : (
          <>
            <Btn variant="outline" onClick={close} disabled={submitting}>
              {t("common.cancel", "Cancel")}
            </Btn>
            <Btn
              variant="danger"
              loading={submitting}
              disabled={!canSubmit}
              onClick={() => void handleReset()}
            >
              {t("deviceSync.resetConfirm", "Reset and re-encrypt")}
            </Btn>
          </>
        )
      }
    >
      {result ? (
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: "var(--space-2)",
          }}
        >
          <p style={{ color: "var(--text-muted)" }}>
            {t(
              "deviceSync.resetNewGroupHint",
              "This Device now leads a brand-new group. Conversations, Agents, and memory are unchanged, but every other Device must join again with the new password.",
            )}
          </p>
          <Tag color="success">
            {`${result.name} · ${result.short_network_id}`}
          </Tag>
          <p style={{ color: "var(--danger)", fontWeight: 600 }}>
            {t(
              "deviceSync.resetPasswordNotStored",
              "The new password is not stored anywhere. Save it now; it cannot be recovered.",
            )}
          </p>
          <label style={{ display: "flex", gap: "var(--space-2)" }}>
            <input
              type="checkbox"
              aria-label={t(
                "deviceSync.resetAcknowledge",
                "I have saved the new password",
              )}
              checked={acknowledged}
              onChange={(e) => setAcknowledged(e.target.checked)}
            />
            {t("deviceSync.resetAcknowledge", "I have saved the new password")}
          </label>
        </div>
      ) : (
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: "var(--space-2)",
          }}
        >
          <p style={{ color: "var(--danger)" }}>
            {t(
              "deviceSync.resetWarning",
              "Resetting gives this device a new password and new sync keys. Every other device is removed and must join again; conversations, agents, and memory on this device are kept.",
            )}
          </p>
          <label>
            {t("deviceSync.groupName", "Group name")}
            <TextInput
              aria-label={t("deviceSync.resetGroupName", "New group name")}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </label>
          <label>
            {t("deviceSync.groupPassword", "Password")}
            <TextInput
              aria-label={t("deviceSync.resetPassword", "New group password")}
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
            />
          </label>
          <label>
            {t("deviceSync.groupPasswordConfirm", "Confirm password")}
            <TextInput
              aria-label={t(
                "deviceSync.resetPasswordConfirm",
                "Confirm new password",
              )}
              type="password"
              value={passwordConfirm}
              onChange={(e) => setPasswordConfirm(e.target.value)}
            />
          </label>
          {passwordConfirm.length > 0 && password !== passwordConfirm && (
            <span role="alert" style={{ color: "var(--danger)" }}>
              {t(
                "deviceSync.passwordMismatch",
                "The two passwords do not match",
              )}
            </span>
          )}
          {error && (
            <span role="alert" style={{ color: "var(--danger)" }}>
              {error}
            </span>
          )}
        </div>
      )}
    </Modal>
  );
}

function LeaveGroupModal({
  open,
  onClose,
  onLeft,
}: {
  open: boolean;
  onClose: () => void;
  onLeft: () => void;
}) {
  const { t } = useTranslation();
  const [password, setPassword] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const close = () => {
    if (submitting) return;
    onClose();
    setPassword("");
    setError(null);
  };

  const handleLeave = async () => {
    if (!password || submitting) {
      setError(
        t(
          "deviceSync.leavePasswordRequired",
          "Enter the device group password to leave",
        ),
      );
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      await devicesApi.leaveGroup(password);
      toast.success(
        t(
          "deviceSync.leftGroup",
          "Left the device group; sync is now disabled",
        ),
      );
      onLeft();
      close();
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Failed to leave device group",
      );
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={close}
      title={t("deviceSync.leaveTitle", "Leave device group")}
      footer={
        <>
          <Btn variant="outline" onClick={close} disabled={submitting}>
            {t("common.cancel", "Cancel")}
          </Btn>
          <Btn
            variant="danger"
            loading={submitting}
            disabled={!password}
            onClick={() => void handleLeave()}
          >
            {t("deviceSync.leaveConfirm", "Leave group")}
          </Btn>
        </>
      }
    >
      <p style={{ marginBottom: "var(--space-3)", color: "var(--text-muted)" }}>
        {t(
          "deviceSync.leaveWarning",
          "This device stops syncing and clears its sync keys. Conversations, agents, and memory stay on this device.",
        )}
      </p>
      <label>
        {t("deviceSync.groupPassword", "Password")}
        <TextInput
          aria-label={t("deviceSync.leavePassword", "Device group password")}
          type="password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
        />
      </label>
      {error && (
        <span role="alert" style={{ color: "var(--danger)" }}>
          {error}
        </span>
      )}
    </Modal>
  );
}

function AddDeviceModal({
  open,
  onClose,
}: {
  open: boolean;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [pin, setPin] = useState<string | null>(null);
  const [remainingSecs, setRemainingSecs] = useState(0);
  const [loading, setLoading] = useState(false);
  const [paired, setPaired] = useState(false);
  const [finalizing, setFinalizing] = useState(false);
  const [password, setPassword] = useState("");
  const [requiresPassword, setRequiresPassword] = useState(false);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [mergePrompt, setMergePrompt] = useState<{
    local?: NetworkDisplay | null;
    peer?: NetworkDisplay | null;
  } | null>(null);
  const timerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const pollRef = useRef<ReturnType<typeof setInterval> | null>(null);

  const cleanup = useCallback(() => {
    if (timerRef.current) {
      clearInterval(timerRef.current);
      timerRef.current = null;
    }
    if (pollRef.current) {
      clearInterval(pollRef.current);
      pollRef.current = null;
    }
  }, []);

  const startPairing = useCallback(async (deviceGroupPassword?: string) => {
    setLoading(true);
    setPaired(false);
    setFinalizing(false);
    setStatusError(null);
    setPin(null);
    setMergePrompt(null);
    try {
      const res = await pairingApi.initiate(deviceGroupPassword);
      setPin(res.pin);
      setRemainingSecs(res.expires_in_secs);
    } catch (err: unknown) {
      const e = err as { message?: string };
      setStatusError(e.message || "Failed to start pairing");
      toast.error(e.message || "Failed to start pairing");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (open) {
      setPassword("");
      setStatusError(null);
      Promise.all([syncApi.getStatus(), syncApi.getConfig()])
        .then(([status, config]) => {
          const needsPassword =
            !!config.device_group ||
            status.paired ||
            status.membership?.state === "network_created";
          setRequiresPassword(needsPassword);
          if (!needsPassword) void startPairing();
        })
        .catch(() => {
          setRequiresPassword(false);
          void startPairing();
        });
    } else {
      cleanup();
      setPin(null);
      setPaired(false);
      setFinalizing(false);
      setRemainingSecs(0);
      setPassword("");
      setStatusError(null);
      setMergePrompt(null);
    }
    return cleanup;
  }, [open, startPairing, cleanup]);

  useEffect(() => {
    if (!pin || remainingSecs <= 0) return;

    timerRef.current = setInterval(() => {
      setRemainingSecs((prev) => {
        if (prev <= 1) {
          if (timerRef.current) clearInterval(timerRef.current);
          return 0;
        }
        return prev - 1;
      });
    }, 1000);

    return () => {
      if (timerRef.current) clearInterval(timerRef.current);
    };
  }, [pin]);

  useEffect(() => {
    if (!pin) return;

    pollRef.current = setInterval(async () => {
      try {
        const status = await pairingApi.status();
        setMergePrompt(status.merge ?? null);
        if (status.status === "paired") {
          cleanup();
          setPaired(true);
          setFinalizing(false);
          notifyMultiDeviceFeaturesChanged();
          toast.success(
            t("devices.paired_success", "New device added successfully"),
          );
          setTimeout(() => onClose(), 1500);
        } else if (status.status === "consumed") {
          setFinalizing(true);
          if (timerRef.current) {
            clearInterval(timerRef.current);
            timerRef.current = null;
          }
          setRemainingSecs(0);
        } else if (status.status === "failed" || status.status === "expired") {
          cleanup();
          setFinalizing(false);
          setPin(null);
          if (status.status === "expired") {
            toast.error(
              t("devices.pairing_expired", "PIN expired. Please try again."),
            );
            onClose();
          } else {
            setStatusError(
              status.error ||
                t(
                  "devices.pairing_failed",
                  "Pairing failed. Please try again.",
                ),
            );
          }
        }
      } catch {
        // ignore transient pairing status errors
      }
    }, 2000);

    return () => {
      if (pollRef.current) clearInterval(pollRef.current);
    };
  }, [pin, cleanup, t, onClose]);

  const handleCancel = async () => {
    try {
      await pairingApi.cancel();
    } catch {
      // ignore cancel errors; the modal closes regardless
    }
    cleanup();
    onClose();
  };

  const formatTime = (secs: number) => {
    const m = Math.floor(secs / 60);
    const s = secs % 60;
    return `${m}:${s.toString().padStart(2, "0")}`;
  };

  return (
    <Modal
      open={open}
      onClose={handleCancel}
      footer={
        <>
          <Btn variant="outline" onClick={() => void handleCancel()}>
            {t("common.cancel", "Cancel")}
          </Btn>
          <Btn
            disabled={!paired}
            onClick={() => {
              cleanup();
              onClose();
            }}
          >
            {t("common.done", "Done")}
          </Btn>
        </>
      }
      title={t("devices.add_device", "Add Device")}
      destroyOnClose
      width={420}
    >
      <div style={{ textAlign: "center", padding: "24px 0" }}>
        {paired ? (
          <h3 style={{ color: "var(--success-fg)" }}>
            {t("devices.paired_success", "New device added successfully")}
          </h3>
        ) : finalizing ? (
          <>
            <Loading />
            <h3 style={{ marginTop: 16 }}>
              {t(
                "devices.pairing_finalizing",
                "Device connected. Finishing setup...",
              )}
            </h3>
          </>
        ) : pin ? (
          <>
            <p
              style={{
                marginBottom: 16,
                fontSize: 14,
                color: "var(--text-mute)",
              }}
            >
              {t(
                "devices.show_pin_instruction",
                "Enter this PIN on your new device to pair:",
              )}
            </p>
            {mergePrompt && (
              <div
                style={{
                  marginBottom: 16,
                  padding: "10px 12px",
                  textAlign: "left",
                  background: "var(--surface-2)",
                  borderRadius: "var(--radius-md)",
                  fontSize: 13,
                }}
                data-testid="merge-prompt"
              >
                <div>
                  {mergePrompt.local?.group_name ?? "This device"}
                  {" · "}
                  {mergePrompt.local?.short_network_id ?? ""}
                </div>
                <div>
                  {mergePrompt.peer?.group_name ?? "Other device"}
                  {" · "}
                  {mergePrompt.peer?.short_network_id ?? ""}
                </div>
                <div style={{ marginTop: 6, color: "var(--text-mute)" }}>
                  {t(
                    "devices.merge_choose_on_peer",
                    "Both devices belong to different networks. Choose which group to keep on the other device.",
                  )}
                </div>
              </div>
            )}
            <div
              style={{
                fontFamily: "var(--font-mono)",
                fontSize: 44,
                fontWeight: "bold",
                letterSpacing: "0.08em",
                margin: "16px auto",
                padding: "12px 16px",
                background: "var(--surface-2)",
                borderRadius: "var(--radius-md)",
                display: "flex",
                justifyContent: "center",
                boxSizing: "border-box",
                width: "100%",
                maxWidth: 360,
                lineHeight: 1.1,
              }}
            >
              {pin}
            </div>
            <div style={{ marginTop: 12, fontSize: 16 }}>
              {remainingSecs > 0 ? (
                <span>
                  {t("devices.expires_in", "Expires in")}{" "}
                  {formatTime(remainingSecs)}
                </span>
              ) : (
                <span style={{ color: "var(--danger-fg)" }}>
                  {t("devices.pin_expired", "PIN expired")}
                </span>
              )}
            </div>
          </>
        ) : (
          <div style={{ maxWidth: 320, margin: "0 auto" }}>
            {requiresPassword && (
              <div style={{ textAlign: "left", marginBottom: 16 }}>
                <p
                  style={{
                    marginBottom: 8,
                    fontSize: 14,
                    color: "var(--text-mute)",
                  }}
                >
                  {t(
                    "devices.enter_group_password",
                    "Enter the device group password to authorize this new device.",
                  )}
                </p>
                <input
                  type="password"
                  aria-label={t("deviceSync.groupPassword", "Password")}
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  style={{ width: "100%" }}
                />
              </div>
            )}
            {statusError && (
              <p
                style={{ color: "var(--danger-fg)", marginBottom: 12 }}
                role="alert"
              >
                {statusError}
              </p>
            )}
            <Btn
              loading={loading}
              disabled={requiresPassword && password.length === 0}
              onClick={() =>
                startPairing(requiresPassword ? password : undefined)
              }
            >
              {requiresPassword
                ? t("devices.start_pairing", "Start pairing")
                : t("devices.generate_pin", "Generate PIN")}
            </Btn>
          </div>
        )}
      </div>
    </Modal>
  );
}

type JoinErrorReason =
  | "wrong-pin"
  | "expired"
  | "wrong-password"
  | "needs-direction"
  | "network";

function JoinDeviceModal({
  open,
  onClose,
  localGroupName,
}: {
  open: boolean;
  onClose: () => void;
  localGroupName?: string | null;
}) {
  const { t } = useTranslation();
  const [pin, setPin] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<{
    message: string;
    reason: JoinErrorReason;
  } | null>(null);
  const [paired, setPaired] = useState(false);
  const [mergeLocal, setMergeLocal] = useState<NetworkDisplay | null>(null);
  const [mergePeer, setMergePeer] = useState<NetworkDisplay | null>(null);
  const [direction, setDirection] = useState<MergeDirection>("keep_mine");
  const [mergePassword, setMergePassword] = useState("");
  const [merging, setMerging] = useState(false);

  useEffect(() => {
    if (!open) {
      setPin("");
      setLoading(false);
      setError(null);
      setPaired(false);
      setMergeLocal(null);
      setMergePeer(null);
      setDirection("keep_mine");
      setMergePassword("");
      setMerging(false);
    }
  }, [open]);

  const handlePinChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const value = e.target.value.replace(/\D/g, "").slice(0, 8);
    setPin(value);
    setError(null);
  };

  const handleConnect = async () => {
    if (pin.length !== 8) {
      setError({ message: "PIN must be 8 digits", reason: "wrong-pin" });
      return;
    }

    setLoading(true);
    setError(null);
    try {
      await pairingApi.join(pin);
      setPaired(true);
      notifyMultiDeviceFeaturesChanged();
      toast.success(
        t("join.success", "Successfully paired with existing device"),
      );
      setTimeout(() => onClose(), 1500);
    } catch (err: unknown) {
      const e = err as {
        reason?: JoinErrorReason;
        message?: string;
        local?: NetworkDisplay | null;
        peer?: NetworkDisplay | null;
      };
      const reason: JoinErrorReason = e.reason || "network";
      if (reason === "needs-direction") {
        setMergeLocal(e.local ?? null);
        setMergePeer(e.peer ?? null);
      }
      setError({ message: e.message || "Unknown error", reason });
    } finally {
      setLoading(false);
    }
  };

  const handleMerge = async () => {
    if (pin.length !== 8 || mergePassword.length === 0) return;
    setMerging(true);
    setError(null);
    try {
      await pairingApi.mergeDirection(pin, direction, mergePassword);
      setPaired(true);
      notifyMultiDeviceFeaturesChanged();
      toast.success(t("join.merge_success", "Networks merged successfully"));
      setTimeout(() => onClose(), 1500);
    } catch (err: unknown) {
      const e = err as { reason?: JoinErrorReason; message?: string };
      setError({
        message: e.message || "Failed to merge networks",
        reason: e.reason || "network",
      });
    } finally {
      setMerging(false);
    }
  };

  const describeGroup = (display: NetworkDisplay | null) =>
    display
      ? `${display.group_name} · ${display.short_network_id}`
      : t("join.unknown_group", "Unknown group");

  const errorMessages: Record<JoinErrorReason, string> = {
    "wrong-pin": t(
      "join.error_wrong_pin",
      "Incorrect PIN. Please check and try again.",
    ),
    expired: t(
      "join.error_expired",
      "This PIN has expired. Ask the other device to generate a new one.",
    ),
    "wrong-password": t(
      "join.error_wrong_password",
      "The device group password on the other device is incorrect.",
    ),
    "needs-direction": t(
      "join.error_needs_direction",
      "Both devices already belong to different networks. Choose which network to keep.",
    ),
    network: t(
      "join.error_network",
      "Connection failed. Check your network and try again.",
    ),
  };

  return (
    <Modal
      open={open}
      onClose={() => onClose()}
      footer={null}
      title={t("join.title", "Join My Devices")}
      destroyOnClose
      width={420}
    >
      <div style={{ textAlign: "center", padding: "24px 0" }}>
        {paired ? (
          <h3 style={{ color: "var(--success-fg)" }}>
            {t("join.success", "Successfully paired with existing device")}
          </h3>
        ) : error?.reason === "needs-direction" ? (
          <div style={{ textAlign: "left" }}>
            <p
              style={{
                marginBottom: 16,
                fontSize: 14,
                color: "var(--text-mute)",
              }}
            >
              {t(
                "join.choose_direction",
                "Both devices already belong to different networks. Choose which network to keep.",
              )}
            </p>
            <RadioGroup
              value={direction}
              onChange={(value) => setDirection(value as MergeDirection)}
              disabled={merging}
            >
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: "var(--space-2)",
                  marginBottom: 16,
                }}
              >
                <Radio value="keep_mine">
                  <span style={{ fontWeight: 600 }}>
                    {t(
                      "join.keep_mine",
                      "Merge the other device into my group",
                    )}
                  </span>
                  <br />
                  <span style={{ color: "var(--text-2)", fontSize: 12 }}>
                    {describeGroup(mergeLocal)}
                  </span>
                </Radio>
                <Radio value="join_peer">
                  <span style={{ fontWeight: 600 }}>
                    {t(
                      "join.join_peer",
                      "Merge my group into the other device",
                    )}
                  </span>
                  <br />
                  <span style={{ color: "var(--text-2)", fontSize: 12 }}>
                    {describeGroup(mergePeer)}
                  </span>
                </Radio>
              </div>
            </RadioGroup>
            <label style={{ display: "block", marginBottom: 12 }}>
              {t("join.target_group_password", "Target group password")}
              <input
                type="password"
                aria-label={t(
                  "join.target_group_password",
                  "Target group password",
                )}
                value={mergePassword}
                onChange={(e) => setMergePassword(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void handleMerge();
                }}
                style={{ width: "100%", marginTop: 6 }}
              />
            </label>
            {error && (
              <div
                style={{
                  marginBottom: 12,
                  color: "var(--danger-fg)",
                  fontSize: 13,
                }}
                role="alert"
              >
                {error.message}
              </div>
            )}
            <Btn
              size="lg"
              loading={merging}
              disabled={mergePassword.length === 0}
              onClick={() => void handleMerge()}
              style={{ width: "100%" }}
            >
              {t("join.merge_networks", "Merge networks")}
            </Btn>
          </div>
        ) : (
          <>
            {localGroupName && (
              <div
                role="note"
                data-testid="merge-warning"
                style={{
                  display: "flex",
                  gap: 10,
                  textAlign: "left",
                  border: "1px solid rgba(250, 176, 5, 0.45)",
                  background: "var(--warning-bg)",
                  borderRadius: "var(--radius-md)",
                  padding: 12,
                  marginBottom: 20,
                  fontSize: 12,
                  lineHeight: 1.65,
                  color: "var(--text-2)",
                }}
              >
                <span
                  aria-hidden
                  style={{
                    width: 16,
                    height: 16,
                    borderRadius: "var(--radius-full)",
                    background: "var(--warning-fg)",
                    color: "#3d2b00",
                    fontSize: 11,
                    fontWeight: 700,
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "center",
                    flex: "none",
                    marginTop: 1,
                  }}
                >
                  !
                </span>
                <div>
                  {tr(
                    t,
                    "deviceSync.mergeWarning",
                    'This device is in "{{group}}". Joining merges the two device groups into one, and that group\'s password stops working.',
                    { group: localGroupName },
                  )}
                </div>
              </div>
            )}
            <p
              style={{
                marginBottom: 24,
                fontSize: 14,
                color: "var(--text-mute)",
              }}
            >
              {t(
                "join.instruction",
                "Enter the 8-digit PIN shown on your existing device to pair:",
              )}
            </p>
            <TextInput
              value={pin}
              onChange={handlePinChange}
              placeholder="00000000"
              maxLength={8}
              autoFocus
              style={{
                fontSize: 32,
                textAlign: "center",
                letterSpacing: "0.3em",
                fontFamily: "var(--font-mono)",
                height: 56,
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") handleConnect();
              }}
            />
            {error && (
              <div
                style={{
                  marginTop: 12,
                  color: "var(--danger-fg)",
                  fontSize: 13,
                }}
              >
                {errorMessages[error.reason]}
              </div>
            )}
            <div style={{ marginTop: 24 }}>
              <Btn
                size="lg"
                loading={loading}
                disabled={pin.length !== 8}
                onClick={handleConnect}
                style={{
                  width: "100%",
                  ...(localGroupName
                    ? {
                        color: "#b07b00",
                        borderColor: "rgba(250, 176, 5, 0.55)",
                        background: "var(--warning-bg)",
                      }
                    : {}),
                }}
              >
                {localGroupName
                  ? tr(t, "deviceSync.continueMerge", "Continue merge")
                  : t("join.connect", "Connect")}
              </Btn>
            </div>
          </>
        )}
      </div>
    </Modal>
  );
}
