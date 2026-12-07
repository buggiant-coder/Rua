import { useCallback, useEffect, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import {
  syncApi,
  type SyncPowerPolicyMode,
  type SyncPowerPolicyResponse,
  type SyncRuntimeHostProfile,
} from "../../../api/modules/sync";
import { Btn, Radio, RadioGroup, Tag, toast } from "@/ui";

/**
 * Desktop keeps the sync runtime alive no matter which preset is stored, so
 * the balanced preset behaves exactly like realtime there. Expose only the
 * presets that change observable behavior on this host.
 */
function visibleModesForHost(
  hostProfile: SyncRuntimeHostProfile | undefined,
): SyncPowerPolicyMode[] {
  return hostProfile === "mobile-apk"
    ? ["power_saver", "balanced", "realtime"]
    : ["power_saver", "realtime"];
}

/**
 * Map a stored mode onto the preset this host exposes. Desktop balanced is
 * equivalent to realtime, so it is shown as realtime without migrating the
 * stored value until the user saves a preset.
 */
function initialModeForPolicy(
  response: SyncPowerPolicyResponse,
): SyncPowerPolicyMode {
  const modes = visibleModesForHost(response.host_profile);
  const stored = response.stored_policy?.mode ?? response.effective_policy.mode;
  if (modes.includes(stored)) return stored;
  if (response.effective_policy.allow_background_runtime) return "realtime";
  if (
    modes.includes("balanced") &&
    response.effective_policy.allow_background_scheduled_sync
  ) {
    return "balanced";
  }
  return "power_saver";
}

function modeLabel(t: TFunction, mode: SyncPowerPolicyMode): string {
  switch (mode) {
    case "power_saver":
      return t("deviceSync.powerPolicyPowerSaver", "Power Saver");
    case "balanced":
      return t("deviceSync.powerPolicyBalanced", "Balanced");
    default:
      return t("deviceSync.powerPolicyRealtime", "Realtime");
  }
}

function modeDetail(
  t: TFunction,
  mode: SyncPowerPolicyMode,
  mobile: boolean,
): string {
  switch (mode) {
    case "power_saver":
      return t(
        "deviceSync.powerSaverDetail",
        "Syncs every 10 minutes · Disconnects from devices after 1 minute idle",
      );
    case "balanced":
      return t(
        "deviceSync.balancedDetail",
        "Syncs every 10 minutes · Keeps devices connected · Allows scheduled background sync",
      );
    default:
      return mobile
        ? t(
            "deviceSync.realtimeDetailMobile",
            "Keeps devices connected · Runs in background · Never sleeps",
          )
        : t(
            "deviceSync.realtimeDetail",
            "Keeps devices connected · Runs in background",
          );
  }
}

export default function SyncPowerPolicySection() {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<SyncPowerPolicyResponse | null>(null);
  const [mode, setMode] = useState<SyncPowerPolicyMode | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  const loadPolicy = useCallback(async () => {
    setLoading(true);
    try {
      const response = await syncApi.getPowerPolicy();
      setPolicy(response);
      setMode(initialModeForPolicy(response));
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to load sync power policy",
      );
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadPolicy();
  }, [loadPolicy]);

  const handleSave = async () => {
    if (!mode) return;
    setSaving(true);
    try {
      const response = await syncApi.updatePowerPolicy({ mode });
      setPolicy(response);
      setMode(initialModeForPolicy(response));
      toast.success(t("deviceSync.powerPolicySaved", "Power policy saved"));
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to save sync power policy",
      );
    } finally {
      setSaving(false);
    }
  };

  const mobile = policy?.host_profile === "mobile-apk";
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
            {mode ? modeLabel(t, mode) : "-"}
          </Tag>
          {loading && <Tag>{t("common.loading", "Loading")}</Tag>}
        </div>

        {policy && (
          <RadioGroup
            value={mode ?? undefined}
            onChange={(value) => setMode(value as SyncPowerPolicyMode)}
            disabled={saving || loading}
          >
            <div
              style={{
                display: "flex",
                flexDirection: "column",
                gap: "var(--space-2)",
              }}
            >
              {visibleModesForHost(policy.host_profile).map((preset) => (
                <Radio
                  key={preset}
                  value={preset}
                  aria-label={modeLabel(t, preset)}
                >
                  <span style={{ fontWeight: 600 }}>
                    {modeLabel(t, preset)}
                  </span>
                  <br />
                  <span style={{ color: "var(--text-2)", fontSize: 12 }}>
                    {modeDetail(t, preset, mobile)}
                  </span>
                </Radio>
              ))}
            </div>
          </RadioGroup>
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
            disabled={loading || saving || !mode}
          >
            {t("deviceSync.savePowerPolicy", "Save policy")}
          </Btn>
        </div>
      </div>
    </>
  );
}
