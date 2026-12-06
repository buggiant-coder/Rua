import { useEffect, useMemo } from "react";
import {
  releasePresenceLease,
  upsertPresenceLease,
  type PresenceLeaseReason,
} from "@/api/modules/sync";

const DEFAULT_TTL_MS = 120_000;
const RENEW_INTERVAL_MS = 30_000;

let fallbackLeaseSequence = 0;

/** Stable lease id for the Chat's remote execution target across switches. */
export function executionTargetLeaseId(chatId: string, draft: boolean): string {
  return `ui-execution_target-${draft ? "draft" : "chat"}-${chatId}`;
}

function createLeaseId(reason: PresenceLeaseReason): string {
  if (typeof crypto !== "undefined" && "randomUUID" in crypto) {
    return `ui-${reason}-${crypto.randomUUID()}`;
  }
  fallbackLeaseSequence += 1;
  return `ui-${reason}-${Date.now()}-${fallbackLeaseSequence}`;
}

export interface UsePresenceLeaseOptions {
  /** Stable across re-renders; generated once per mounted surface otherwise. */
  leaseId?: string;
  enabled: boolean;
  deviceIds: readonly string[];
  reason: PresenceLeaseReason;
}

/**
 * Holds an idempotent UI Demand Lease while a surface needs remote Device
 * presence. Failing to acquire or renew never blocks the UI.
 */
export function usePresenceLease({
  leaseId,
  enabled,
  deviceIds,
  reason,
}: UsePresenceLeaseOptions): void {
  const stableLeaseId = useMemo(
    () => leaseId ?? createLeaseId(reason),
    [leaseId, reason],
  );
  // Callers commonly pass a fresh array each render; key the effect on the
  // actual device set instead of array identity.
  const deviceKey = useMemo(
    () => [...new Set(deviceIds)].sort().join(","),
    [deviceIds],
  );
  const stableDeviceIds = useMemo(
    () => (deviceKey ? deviceKey.split(",") : []),
    [deviceKey],
  );

  useEffect(() => {
    if (!enabled || stableDeviceIds.length === 0) return;
    let disposed = false;

    const release = () => {
      void releasePresenceLease(stableLeaseId).catch(() => {});
    };
    const acquire = () => {
      if (disposed || document.hidden) return;
      void upsertPresenceLease(stableLeaseId, {
        reason,
        device_ids: stableDeviceIds,
        ttl_ms: DEFAULT_TTL_MS,
      }).catch(() => {});
    };
    const onVisibilityChange = () => {
      if (document.hidden) {
        release();
      } else {
        acquire();
      }
    };

    acquire();
    const timer = window.setInterval(acquire, RENEW_INTERVAL_MS);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      disposed = true;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      release();
    };
  }, [enabled, reason, stableDeviceIds, stableLeaseId]);
}
