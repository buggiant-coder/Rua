import { useCallback, useEffect, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import {
  syncApi,
  type SyncPowerPolicyMode,
  type SyncPowerPolicyResponse,
  type SyncRuntimeHostProfile,
} from "../../../api/modules/sync";
import { Btn, toast } from "@/ui";
import styles from "./SyncPowerPolicySection.module.less";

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

function storedModeForPolicy(
  response: SyncPowerPolicyResponse,
): SyncPowerPolicyMode {
  return response.stored_policy?.mode ?? response.effective_policy.mode;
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
        "Syncs every 10 minutes · Disconnects when idle",
      );
    case "balanced":
      return t(
        "deviceSync.balancedDetail",
        "Syncs every 10 minutes · Keeps devices connected",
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
  const [savedMode, setSavedMode] = useState<SyncPowerPolicyMode | null>(null);
  const [storedMode, setStoredMode] = useState<SyncPowerPolicyMode | null>(
    null,
  );
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  const applyResponse = useCallback((response: SyncPowerPolicyResponse) => {
    const displayed = initialModeForPolicy(response);
    setPolicy(response);
    setMode(displayed);
    setSavedMode(displayed);
    setStoredMode(storedModeForPolicy(response));
  }, []);

  const loadPolicy = useCallback(async () => {
    setLoading(true);
    try {
      applyResponse(await syncApi.getPowerPolicy());
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to load sync power policy",
      );
    } finally {
      setLoading(false);
    }
  }, [applyResponse]);

  useEffect(() => {
    void loadPolicy();
  }, [loadPolicy]);

  const handleSave = async () => {
    if (!mode) return;
    setSaving(true);
    try {
      applyResponse(await syncApi.updatePowerPolicy({ mode }));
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
  const modes = policy ? visibleModesForHost(policy.host_profile) : [];
  const dirty =
    mode !== null &&
    (mode !== savedMode || (storedMode !== null && storedMode !== mode));

  return (
    <>
      <h3 className={styles.title}>
        {t("deviceSync.powerPolicyTitle", "Sync Power Policy")}
      </h3>
      {modes.length > 0 && (
        <div
          className={styles.modeGrid}
          role="radiogroup"
          aria-label={t("deviceSync.powerPolicyTitle", "Sync Power Policy")}
        >
          {modes.map((preset) => {
            const selected = mode === preset;
            return (
              <label
                key={preset}
                className={`${styles.modeOption} ${
                  selected ? styles.modeOptionSelected : ""
                }`.trim()}
              >
                <input
                  className={styles.modeInput}
                  type="radio"
                  name="sync-power-policy"
                  value={preset}
                  checked={selected}
                  onChange={() => setMode(preset)}
                  disabled={saving || loading}
                  aria-label={modeLabel(t, preset)}
                />
                <span className={styles.modeTitle}>{modeLabel(t, preset)}</span>
                <span className={styles.modeDesc}>
                  {modeDetail(t, preset, mobile)}
                </span>
              </label>
            );
          })}
        </div>
      )}
      {dirty && (
        <div className={styles.saveRow}>
          <Btn
            onClick={handleSave}
            loading={saving}
            disabled={loading || saving || !mode}
          >
            {t("deviceSync.savePowerPolicy", "Save policy")}
          </Btn>
        </div>
      )}
    </>
  );
}
