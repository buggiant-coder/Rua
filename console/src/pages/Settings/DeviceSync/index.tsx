import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronRight } from "lucide-react";
import type { ReactNode } from "react";

import {
  syncApi,
  conflictPolicyApi,
  type DeviceGroupInfo,
  type SyncPowerPolicyConfig,
  type SyncPowerPolicyMode,
  type SyncPowerPolicyResponse,
  type SyncDiagnosticsResponse,
  type ConflictPolicy,
} from "../../../api/modules/sync";
import { notifyMultiDeviceFeaturesChanged } from "../../../hooks/useMultiDeviceFeatureAvailability";
import DeviceGroupWizard from "./DeviceGroupWizard";
import DeviceSyncStatusCard from "./DeviceSyncStatusCard";
import SyncConflictReview from "./SyncConflictReview";
import { PageHeader } from "@/components/PageHeader";
import { Page, PageBody } from "@/components/Page";
import {
  Btn,
  Loading,
  Modal,
  NumberInput,
  Radio,
  RadioGroup,
  Tag,
  Toggle,
  toast,
} from "@/ui";

const SYNC_ENABLED_CACHE_KEY = "rua.deviceSync.enabled";

function readCachedSyncEnabled(): boolean | null {
  try {
    const value = window.localStorage.getItem(SYNC_ENABLED_CACHE_KEY);
    if (value === "true") return true;
    if (value === "false") return false;
  } catch {
    // ignore unavailable localStorage
  }
  return null;
}

function writeCachedSyncEnabled(enabled: boolean) {
  try {
    window.localStorage.setItem(SYNC_ENABLED_CACHE_KEY, String(enabled));
  } catch {
    // ignore unavailable localStorage
  }
}

type PowerPolicyForm = Required<SyncPowerPolicyConfig>;

const DEFAULT_CUSTOM_POLICY: PowerPolicyForm = {
  mode: "custom",
  periodic_interval_secs: 600,
  background_flush_grace_secs: 60,
  allow_background_runtime: false,
  allow_background_scheduled_sync: false,
};

function policyResponseToForm(
  response: SyncPowerPolicyResponse,
): PowerPolicyForm {
  const source = response.stored_policy ?? response.effective_policy;
  return {
    mode: source.mode,
    periodic_interval_secs:
      source.periodic_interval_secs ??
      response.effective_policy.periodic_interval_secs,
    background_flush_grace_secs:
      source.background_flush_grace_secs ??
      response.effective_policy.background_flush_grace_secs,
    allow_background_runtime:
      source.allow_background_runtime ??
      response.effective_policy.allow_background_runtime,
    allow_background_scheduled_sync:
      source.allow_background_scheduled_sync ??
      response.effective_policy.allow_background_scheduled_sync,
  };
}

function PowerPolicySection() {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<SyncPowerPolicyResponse | null>(null);
  const [form, setForm] = useState<PowerPolicyForm>(DEFAULT_CUSTOM_POLICY);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  const loadPolicy = useCallback(async () => {
    setLoading(true);
    try {
      const response = await syncApi.getPowerPolicy();
      setPolicy(response);
      setForm(policyResponseToForm(response));
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to load sync power policy",
      );
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadPolicy();
  }, [loadPolicy]);

  const modeLabels: Record<SyncPowerPolicyMode, string> = {
    power_saver: t("deviceSync.powerPolicyPowerSaver", "Power Saver"),
    balanced: t("deviceSync.powerPolicyBalanced", "Balanced"),
    realtime: t("deviceSync.powerPolicyRealtime", "Realtime"),
    custom: t("deviceSync.powerPolicyCustom", "Custom"),
  };

  const modeDescriptions: Record<SyncPowerPolicyMode, string> = {
    power_saver: t(
      "deviceSync.powerPolicyPowerSaverDesc",
      "lower battery use; remote changes may arrive only after reopening the app",
    ),
    balanced: t(
      "deviceSync.powerPolicyBalancedDesc",
      "system-scheduled background sync, not realtime",
    ),
    realtime: t(
      "deviceSync.powerPolicyRealtimeDesc",
      "may increase battery use and heat, and Android background limits can still apply",
    ),
    custom: t(
      "deviceSync.powerPolicyCustomDesc",
      "advanced scheduler controls for this device",
    ),
  };

  const handleModeChange = (mode: SyncPowerPolicyMode) => {
    setForm((current) => ({
      ...current,
      mode,
    }));
  };

  const buildRequest = (): SyncPowerPolicyConfig => {
    if (form.mode !== "custom") {
      return { mode: form.mode };
    }
    return {
      mode: "custom",
      periodic_interval_secs: form.periodic_interval_secs,
      background_flush_grace_secs: form.background_flush_grace_secs,
      allow_background_runtime: form.allow_background_runtime,
      allow_background_scheduled_sync: form.allow_background_scheduled_sync,
    };
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      const response = await syncApi.updatePowerPolicy(buildRequest());
      setPolicy(response);
      setForm(policyResponseToForm(response));
      toast.success(t("deviceSync.powerPolicySaved", "Power policy saved"));
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to save sync power policy",
      );
    } finally {
      setSaving(false);
    }
  };

  const setNumberField =
    (field: "periodic_interval_secs" | "background_flush_grace_secs") =>
    (value: number | null) => {
      const min = field === "periodic_interval_secs" ? 1 : 0;
      setForm((current) => ({
        ...current,
        [field]: Math.max(min, value ?? min),
      }));
    };

  const effective = policy?.effective_policy;

  return (
    <>
      <h3 style={{ margin: "0 0 4px" }}>
        {t("deviceSync.powerPolicyTitle", "Sync Power Policy")}
      </h3>
      <span
        style={{ color: "var(--text-2)", display: "block", marginBottom: 12 }}
      >
        {t(
          "deviceSync.powerPolicyHint",
          "Controls how this device balances sync freshness with battery and background limits.",
        )}
      </span>
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "var(--space-3)",
        }}
      >
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            gap: "var(--space-2)",
            alignItems: "center",
          }}
        >
          <Tag>
            {t("deviceSync.hostProfile", "Host profile")}:{" "}
            {policy?.host_profile ?? "-"}
          </Tag>
          <Tag>
            {t("deviceSync.currentMode", "Current mode")}:{" "}
            {effective ? modeLabels[effective.mode] : "-"}
          </Tag>
          {loading && <Tag>{t("common.loading", "Loading")}</Tag>}
        </div>

        <RadioGroup
          value={form.mode}
          onChange={(value) => handleModeChange(value as SyncPowerPolicyMode)}
          disabled={saving || loading}
        >
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
              gap: "var(--space-2)",
            }}
          >
            {(
              [
                "power_saver",
                "balanced",
                "realtime",
                "custom",
              ] as SyncPowerPolicyMode[]
            ).map((mode) => (
              <Radio key={mode} value={mode} aria-label={modeLabels[mode]}>
                <span style={{ fontWeight: 600 }}>{modeLabels[mode]}</span>
                <br />
                <span style={{ color: "var(--text-2)", fontSize: 12 }}>
                  {modeDescriptions[mode]}
                </span>
              </Radio>
            ))}
          </div>
        </RadioGroup>

        {form.mode === "custom" && (
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
              gap: "var(--space-3)",
            }}
          >
            <label style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <span>
                {t(
                  "deviceSync.periodicIntervalSecs",
                  "Periodic interval seconds",
                )}
              </span>
              <NumberInput
                min={1}
                value={form.periodic_interval_secs}
                onChange={setNumberField("periodic_interval_secs")}
                aria-label={t(
                  "deviceSync.periodicIntervalSecs",
                  "Periodic interval seconds",
                )}
              />
            </label>
            <label style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <span>
                {t(
                  "deviceSync.backgroundFlushGraceSecs",
                  "Background flush grace seconds",
                )}
              </span>
              <NumberInput
                min={0}
                value={form.background_flush_grace_secs}
                onChange={setNumberField("background_flush_grace_secs")}
                aria-label={t(
                  "deviceSync.backgroundFlushGraceSecs",
                  "Background flush grace seconds",
                )}
              />
            </label>
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: "var(--space-2)",
              }}
            >
              <Toggle
                checked={form.allow_background_runtime}
                onChange={(e) =>
                  setForm((current) => ({
                    ...current,
                    allow_background_runtime: e.target.checked,
                  }))
                }
                aria-label={t(
                  "deviceSync.allowBackgroundRuntime",
                  "Allow background runtime",
                )}
              />
              <span>
                {t(
                  "deviceSync.allowBackgroundRuntime",
                  "Allow background runtime",
                )}
              </span>
            </label>
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: "var(--space-2)",
              }}
            >
              <Toggle
                checked={form.allow_background_scheduled_sync}
                onChange={(e) =>
                  setForm((current) => ({
                    ...current,
                    allow_background_scheduled_sync: e.target.checked,
                  }))
                }
                aria-label={t(
                  "deviceSync.allowScheduledBackgroundSync",
                  "Allow scheduled background sync",
                )}
              />
              <span>
                {t(
                  "deviceSync.allowScheduledBackgroundSync",
                  "Allow scheduled background sync",
                )}
              </span>
            </label>
          </div>
        )}

        {effective && (
          <div style={{ color: "var(--text-2)", fontSize: 13 }}>
            <strong style={{ color: "var(--text-1)" }}>
              {t("deviceSync.effectivePolicy", "Effective policy")}
            </strong>
            {" · "}
            {t("deviceSync.effectiveInterval", "Interval: {{seconds}}s", {
              seconds: effective.periodic_interval_secs,
            })}
            {" · "}
            {t("deviceSync.effectiveFlushGrace", "Flush grace: {{seconds}}s", {
              seconds: effective.background_flush_grace_secs,
            })}
            {" · "}
            {t(
              effective.allow_background_runtime
                ? "deviceSync.backgroundRuntimeOn"
                : "deviceSync.backgroundRuntimeOff",
              effective.allow_background_runtime
                ? "Background runtime on"
                : "Background runtime off",
            )}
            {" · "}
            {t(
              effective.allow_background_scheduled_sync
                ? "deviceSync.scheduledSyncOn"
                : "deviceSync.scheduledSyncOff",
              effective.allow_background_scheduled_sync
                ? "Scheduled sync on"
                : "Scheduled sync off",
            )}
          </div>
        )}

        <div>
          <Btn
            onClick={handleSave}
            loading={saving}
            disabled={loading || saving}
          >
            {t("deviceSync.savePowerPolicy", "Save policy")}
          </Btn>
        </div>
      </div>
    </>
  );
}

function ConflictPolicySection() {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<ConflictPolicy>("silent");
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    conflictPolicyApi
      .get()
      .then((res) => setPolicy(res.policy))
      .catch(() => {})
      .finally(() => setLoading(false));
  }, []);

  const handleChange = async (value: ConflictPolicy) => {
    setSaving(true);
    try {
      const res = await conflictPolicyApi.set(value);
      setPolicy(res.policy);
      toast.success(t("sync.policySaved", "Conflict policy saved"));
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to save conflict policy",
      );
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <h3 style={{ margin: "0 0 4px" }}>
        {t("sync.conflictPolicy", "Conflict Policy")}
      </h3>
      <span
        style={{ color: "var(--text-2)", display: "block", marginBottom: 12 }}
      >
        {t(
          "sync.conflictPolicyHint",
          "Choose how conflicts are handled when the same data is modified on multiple devices.",
        )}
      </span>
      <RadioGroup
        value={policy}
        onChange={(value) => handleChange(value as ConflictPolicy)}
        disabled={saving || loading}
      >
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: "var(--space-2)",
          }}
        >
          <Radio value="silent">
            <span style={{ fontWeight: 600 }}>
              {t("sync.policySilent", "Silent")}
            </span>
            <br />
            <span style={{ color: "var(--text-2)", fontSize: 12 }}>
              {t(
                "sync.policySilentDesc",
                "Conflicts are resolved automatically. The most recent change wins.",
              )}
            </span>
          </Radio>
          <Radio value="review">
            <span style={{ fontWeight: 600 }}>
              {t("sync.policyReview", "Review")}
            </span>
            <br />
            <span style={{ color: "var(--text-2)", fontSize: 12 }}>
              {t(
                "sync.policyReviewDesc",
                "Conflicts are held for manual review. You choose which version to keep.",
              )}
            </span>
          </Radio>
        </div>
      </RadioGroup>
    </>
  );
}

function CollapsibleSection({
  title,
  badge,
  children,
}: {
  title: string;
  badge?: number;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  return (
    <section>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
        style={{
          display: "flex",
          alignItems: "center",
          gap: "var(--space-2)",
          width: "100%",
          padding: "10px 2px",
          border: 0,
          borderTop: "1px solid var(--border-soft)",
          background: "none",
          cursor: "pointer",
          fontSize: 13,
          fontWeight: open ? 600 : 500,
          color: open ? "var(--text)" : "var(--text-2)",
          textAlign: "left",
        }}
      >
        {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        <span>{title}</span>
        {badge != null && badge > 0 && (
          <span
            style={{
              fontSize: 11,
              fontWeight: 600,
              color: "var(--danger)",
              background: "var(--danger-bg)",
              borderRadius: "var(--radius-sm)",
              padding: "0 6px",
            }}
          >
            {badge}
          </span>
        )}
      </button>
      <div
        hidden={!open}
        style={{ padding: "var(--space-2) 2px var(--space-3)" }}
      >
        {children}
      </div>
    </section>
  );
}

function SyncStateIndicator({
  diagnostics,
  syncing,
  enabled,
}: {
  diagnostics: SyncDiagnosticsResponse | null;
  syncing: boolean;
  enabled: boolean;
}) {
  const { t } = useTranslation();
  if (!enabled) return null;
  const progress = diagnostics?.progress;
  const pending =
    (progress?.pending_inbound ?? 0) +
    (progress?.retryable_inbound ?? 0) +
    (progress?.failed_inbound ?? 0) +
    (progress?.pending_conflicts ?? 0);

  let color = "var(--success)";
  let label = t("deviceSync.stateUpToDate", "Up to date");
  if (syncing) {
    color = "var(--primary)";
    label = t("deviceSync.stateSyncing", "Syncing…");
  } else if (!progress) {
    color = "var(--text-muted)";
    label = t("deviceSync.stateLoading", "Loading…");
  } else if (progress.state === "identity_mismatch") {
    color = "var(--danger)";
    label = t("deviceSync.stateIdentityMismatch", "Identity mismatch");
  } else if (progress.state === "not_paired") {
    color = "var(--text-muted)";
    label = t("deviceSync.stateNotPaired", "Not paired");
  } else if (pending > 0) {
    color = "var(--warning)";
    label = t("deviceSync.stateNeedsAttention", "Needs attention");
  } else if (progress.state === "waiting_for_device") {
    color = "var(--text-muted)";
    label = t("deviceSync.stateWaitingForDevice", "Waiting for another device");
  } else if (!progress.is_caught_up) {
    color = "var(--warning)";
    label = t("deviceSync.stateApplying", "Applying changes");
  }

  return (
    <span
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: 6,
        fontSize: 12,
        color: "var(--text-2)",
      }}
    >
      <span
        aria-hidden
        style={{
          width: 7,
          height: 7,
          borderRadius: "var(--radius-full)",
          background: color,
        }}
      />
      {label}
    </span>
  );
}

function SyncDisabledState({ onEnable }: { onEnable: () => void }) {
  const { t } = useTranslation();
  return (
    <div
      data-testid="disabled-overlay"
      style={{
        border: "1px solid var(--border)",
        borderRadius: "var(--radius-lg)",
        background: "var(--surface)",
        padding: "48px var(--space-4)",
        display: "flex",
        flexDirection: "column",
        alignItems: "center",
        gap: "var(--space-3)",
        textAlign: "center",
      }}
    >
      <Tag>{t("deviceSync.progressDisabled", "Disabled")}</Tag>
      <div style={{ fontSize: 13, color: "var(--text-2)" }}>
        {t(
          "deviceSync.disabledValue",
          "Sync conversations, Agents, and memory across your devices.",
        )}
      </div>
      <Btn onClick={onEnable}>{t("deviceSync.enableSync", "Enable sync")}</Btn>
    </div>
  );
}

export default function DeviceSyncPage() {
  const { t } = useTranslation();
  const [syncEnabled, setSyncEnabled] = useState<boolean | null>(() =>
    readCachedSyncEnabled(),
  );
  const [configLoaded, setConfigLoaded] = useState(false);
  const [statusRefreshKey, setStatusRefreshKey] = useState(0);
  const [diagnostics, setDiagnostics] =
    useState<SyncDiagnosticsResponse | null>(null);
  const [deviceGroup, setDeviceGroup] = useState<DeviceGroupInfo | null>(null);
  const [deviceGroupLoaded, setDeviceGroupLoaded] = useState(false);
  const [wizardOpen, setWizardOpen] = useState(false);
  const [wizardDismissed, setWizardDismissed] = useState(false);
  const [joinOpen, setJoinOpen] = useState(false);
  const [toggling, setToggling] = useState(false);
  const [loadedConflictCount, setLoadedConflictCount] = useState<number | null>(
    null,
  );

  useEffect(() => {
    let cancelled = false;
    syncApi
      .getConfig()
      .then((config) => {
        if (cancelled) return;
        writeCachedSyncEnabled(config.enabled);
        setSyncEnabled(config.enabled);
        setDeviceGroup(config.device_group ?? null);
      })
      .catch(() => {
        if (cancelled) return;
        setSyncEnabled((previous) => previous ?? false);
        setDeviceGroup(null);
      })
      .finally(() => {
        if (cancelled) return;
        setConfigLoaded(true);
        setDeviceGroupLoaded(true);
      });
    return () => {
      cancelled = true;
    };
  }, [statusRefreshKey]);

  const fetchDiagnostics = useCallback(async () => {
    try {
      setDiagnostics(await syncApi.getDiagnostics());
    } catch {
      setDiagnostics(null);
    }
  }, []);

  useEffect(() => {
    if (syncEnabled !== true) {
      setDiagnostics(null);
      return;
    }
    void fetchDiagnostics();
    const interval = window.setInterval(() => void fetchDiagnostics(), 5000);
    return () => window.clearInterval(interval);
  }, [syncEnabled, statusRefreshKey, fetchDiagnostics]);

  useEffect(() => {
    if (
      syncEnabled === true &&
      deviceGroupLoaded &&
      deviceGroup === null &&
      !wizardDismissed
    ) {
      setWizardOpen(true);
    }
  }, [syncEnabled, deviceGroupLoaded, deviceGroup, wizardDismissed]);

  const applyEnabledState = (enabled: boolean) => {
    writeCachedSyncEnabled(enabled);
    setSyncEnabled(enabled);
    notifyMultiDeviceFeaturesChanged();
    setStatusRefreshKey((key) => key + 1);
  };

  const handleToggle = async (checked: boolean) => {
    const previous = syncEnabled ?? false;
    if (!checked) {
      Modal.confirm({
        title: t("sync.disableTitle", "Disable Sync"),
        content: t(
          "sync.disableConfirm",
          "Disabling sync stops synchronization with other devices. Your local data will be preserved.",
        ),
        okText: t("common.confirm", "Confirm"),
        danger: true,
        cancelText: t("common.cancel", "Cancel"),
        onOk: async () => {
          setToggling(true);
          try {
            await syncApi.disable();
            applyEnabledState(false);
            toast.success(t("sync.disabled", "Sync disabled"));
          } catch (err) {
            writeCachedSyncEnabled(previous);
            setSyncEnabled(previous);
            toast.error(
              err instanceof Error ? err.message : "Failed to disable sync",
            );
          } finally {
            setToggling(false);
          }
        },
      });
      return;
    }

    Modal.confirm({
      title: t("sync.enableTitle", "Enable Sync"),
      content: t(
        "sync.firewallHint",
        "Enabling multi-device sync requires network access. Your system may prompt you to allow incoming connections (firewall permission). Please click Allow to ensure devices can connect directly.",
      ),
      okText: t("common.confirm", "Confirm"),
      cancelText: t("common.cancel", "Cancel"),
      onOk: async () => {
        setToggling(true);
        try {
          await syncApi.enable();
          applyEnabledState(true);
          toast.success(t("sync.enabled", "Sync enabled"));
        } catch (err) {
          writeCachedSyncEnabled(previous);
          setSyncEnabled(previous);
          toast.error(
            err instanceof Error ? err.message : "Failed to enable sync",
          );
        } finally {
          setToggling(false);
        }
      },
    });
  };

  const conflictBadge = Math.max(
    loadedConflictCount ?? 0,
    diagnostics?.progress.pending_conflicts ?? 0,
  );

  return (
    <Page>
      <PageHeader
        current={t("deviceSync.title", "Device Sync")}
        extra={
          <SyncStateIndicator
            diagnostics={diagnostics}
            syncing={false}
            enabled={syncEnabled === true}
          />
        }
      />
      <PageBody>
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: "var(--space-3)",
            width: "100%",
            padding: "var(--space-4)",
          }}
        >
          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: "var(--space-3)",
            }}
          >
            {!configLoaded && syncEnabled === null ? (
              <Loading size="sm" />
            ) : (
              <Toggle
                role="switch"
                aria-label={t("sync.multiDeviceSync", "Multi-device Sync")}
                checked={syncEnabled ?? false}
                onChange={(e) => handleToggle(e.target.checked)}
                disabled={toggling}
              />
            )}
            <span style={{ fontWeight: 600 }}>
              {t("sync.multiDeviceSync", "Multi-device Sync")}
            </span>
          </div>

          {syncEnabled === false ? (
            <SyncDisabledState onEnable={() => void handleToggle(true)} />
          ) : syncEnabled === true ? (
            <>
              <DeviceSyncStatusCard
                group={deviceGroup}
                diagnostics={diagnostics}
                onGroupReset={(group) => {
                  setDeviceGroup(group);
                  notifyMultiDeviceFeaturesChanged();
                }}
                onLeft={() => {
                  notifyMultiDeviceFeaturesChanged();
                  writeCachedSyncEnabled(false);
                  setDeviceGroup(null);
                  setWizardDismissed(false);
                  setSyncEnabled(false);
                  setStatusRefreshKey((key) => key + 1);
                }}
                onDeviceChange={() => setStatusRefreshKey((key) => key + 1)}
                onDiagnosticsRefresh={fetchDiagnostics}
                joinOpen={joinOpen}
                onJoinOpenChange={setJoinOpen}
                onStartOnboarding={() => {
                  setWizardDismissed(false);
                  setWizardOpen(true);
                }}
              />

              <CollapsibleSection
                title={t("deviceSync.syncAndConflicts", "Sync & conflicts")}
                badge={conflictBadge}
              >
                <div
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: "var(--space-4)",
                  }}
                >
                  <ConflictPolicySection />
                  <div>
                    <h3 style={{ margin: "0 0 var(--space-2)" }}>
                      {t("deviceSync.conflicts", "Sync Conflicts")}
                    </h3>
                    <SyncConflictReview
                      onCountChange={setLoadedConflictCount}
                      onResolved={fetchDiagnostics}
                    />
                  </div>
                </div>
              </CollapsibleSection>

              <CollapsibleSection
                title={t("deviceSync.advancedSettings", "Advanced settings")}
              >
                <PowerPolicySection />
              </CollapsibleSection>
            </>
          ) : (
            <Loading />
          )}
        </div>
      </PageBody>
      <DeviceGroupWizard
        open={wizardOpen}
        onClose={() => {
          setWizardOpen(false);
          setWizardDismissed(true);
        }}
        onCreated={(group) => {
          setDeviceGroup(group);
          notifyMultiDeviceFeaturesChanged();
          setStatusRefreshKey((key) => key + 1);
        }}
        onChooseJoin={() => {
          setWizardOpen(false);
          setWizardDismissed(true);
          setJoinOpen(true);
        }}
      />
    </Page>
  );
}
