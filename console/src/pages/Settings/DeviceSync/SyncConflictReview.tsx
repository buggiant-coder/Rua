import { useCallback, useEffect, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import {
  conflictsApi,
  type PendingConflictEntry,
} from "../../../api/modules/sync";
import { Btn, toast } from "@/ui";

interface VersionHlc {
  wall_ms?: number;
  counter?: number;
  device_id?: number[];
}

type PendingConflictRecord = PendingConflictEntry & {
  domain?: string;
  winner_hlc?: VersionHlc;
};

type VersionChoice = "local" | "remote";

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

function deviceId(hlc: VersionHlc | undefined): string | null {
  const bytes = hlc?.device_id;
  if (!bytes || bytes.length === 0) return null;
  return bytes
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("")
    .toLowerCase();
}

function formatWhen(ms: number | undefined): string {
  if (!ms) return "-";
  return new Date(ms).toLocaleString();
}

function previewText(text: string | undefined): string {
  const normalized = (text ?? "").replace(/\s+/g, " ").trim();
  if (normalized.length <= 220) return normalized;
  return `${normalized.slice(0, 217)}…`;
}

export default function SyncConflictReview({
  deviceNames,
  localDeviceName,
  onCountChange,
  onResolved,
}: {
  /** Maps a device id (hex) to its display name. */
  deviceNames?: Record<string, string>;
  localDeviceName?: string;
  onCountChange?: (count: number) => void;
  onResolved?: () => void | Promise<void>;
}) {
  const { t } = useTranslation();
  const [conflicts, setConflicts] = useState<PendingConflictRecord[]>([]);
  const [loading, setLoading] = useState(true);
  const [index, setIndex] = useState(0);
  const [selected, setSelected] = useState<VersionChoice>("remote");
  const [resolving, setResolving] = useState(false);
  const [batchKeeping, setBatchKeeping] = useState<VersionChoice | null>(null);

  const fetchConflicts = useCallback(async () => {
    try {
      const response = await conflictsApi.getPending();
      setConflicts((response.conflicts ?? []) as PendingConflictRecord[]);
    } catch {
      setConflicts([]);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void fetchConflicts();
  }, [fetchConflicts]);

  useEffect(() => {
    onCountChange?.(loading ? 0 : conflicts.length);
  }, [conflicts.length, loading, onCountChange]);

  useEffect(() => {
    setIndex((current) => Math.min(current, Math.max(conflicts.length - 1, 0)));
  }, [conflicts.length]);

  const current = conflicts[index];

  const chooseText = (
    conflict: PendingConflictRecord,
    choice: VersionChoice,
  ): string =>
    choice === "remote" ? conflict.winner_text : conflict.loser_text;

  const resolveSingle = async () => {
    if (!current || resolving) return;
    setResolving(true);
    try {
      await conflictsApi.resolve(current.id, chooseText(current, selected));
      toast.success(t("deviceSync.conflictResolved", "Conflict resolved"));
      setSelected("remote");
      await fetchConflicts();
      await onResolved?.();
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to resolve conflict",
      );
    } finally {
      setResolving(false);
    }
  };

  const resolveAll = async (choice: VersionChoice) => {
    if (conflicts.length === 0 || batchKeeping) return;
    setBatchKeeping(choice);
    try {
      for (const conflict of conflicts) {
        await conflictsApi.resolve(conflict.id, chooseText(conflict, choice));
      }
      toast.success(
        tr(t, "deviceSync.conflictsResolved", "Resolved {{count}} conflicts", {
          count: conflicts.length,
        }),
      );
      setSelected("remote");
      await fetchConflicts();
      await onResolved?.();
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to resolve conflicts",
      );
    } finally {
      setBatchKeeping(null);
    }
  };

  const objectLabel = (conflict: PendingConflictRecord): string => {
    const domain = conflict.domain
      ? t(`deviceSync.conflictDomain.${conflict.domain}`, conflict.domain)
      : "";
    return domain ? `${domain} · ${conflict.live_path}` : conflict.live_path;
  };

  const versionCard = (
    choice: VersionChoice,
    title: string,
    when: string,
    text: string,
  ) => {
    const isSelected = selected === choice;
    return (
      <button
        type="button"
        aria-pressed={isSelected}
        onClick={() => setSelected(choice)}
        style={{
          textAlign: "left",
          border: `1px solid ${
            isSelected ? "var(--primary)" : "var(--border)"
          }`,
          boxShadow: isSelected ? "0 0 0 1px var(--primary) inset" : "none",
          background: isSelected ? "var(--primary-bg)" : "var(--surface)",
          borderRadius: "var(--radius-md)",
          padding: "10px 12px",
          cursor: "pointer",
          display: "flex",
          flexDirection: "column",
          gap: 3,
          minWidth: 0,
        }}
      >
        <span style={{ fontWeight: 600, fontSize: 13 }}>{title}</span>
        <span style={{ color: "var(--text-muted)", fontSize: 11 }}>{when}</span>
        <span
          style={{
            color: "var(--text-2)",
            fontSize: 12,
            lineHeight: 1.45,
            overflowWrap: "anywhere",
          }}
        >
          {text}
        </span>
      </button>
    );
  };

  if (loading) {
    return (
      <div style={{ color: "var(--text-muted)", fontSize: 13 }}>
        {t("deviceSync.conflictsLoading", "Loading conflicts…")}
      </div>
    );
  }

  if (!current) {
    return (
      <div style={{ color: "var(--text-muted)", fontSize: 13 }}>
        {t("deviceSync.conflictsEmpty", "No conflicts to review.")}
      </div>
    );
  }

  const remoteId = deviceId(current.winner_hlc);
  const remoteName = remoteId ? deviceNames?.[remoteId] : undefined;
  const remoteTitle = remoteName
    ? remoteName
    : remoteId
    ? `${t("deviceSync.conflictUnknownDevice", "未知设备")} · ${remoteId.slice(
        0,
        8,
      )}`
    : t("deviceSync.conflictRemoteVersion", "远程版本");
  const localTitle = localDeviceName
    ? `${localDeviceName} · ${t("deviceSync.thisDevice", "本机")}`
    : t("deviceSync.conflictLocalVersion", "This device");
  const busy = resolving || batchKeeping !== null;

  return (
    <div
      style={{
        border: "1px solid var(--border)",
        borderRadius: "var(--radius-md)",
        padding: "var(--space-3)",
      }}
    >
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "var(--space-3)",
          marginBottom: "var(--space-3)",
        }}
      >
        <span style={{ fontWeight: 600, fontSize: 13, minWidth: 0 }}>
          {objectLabel(current)}
        </span>
        <span style={{ color: "var(--text-muted)", fontSize: 12 }}>
          {`${index + 1} / ${conflicts.length}`}
        </span>
      </div>

      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
          gap: "var(--space-2)",
        }}
      >
        {versionCard(
          "local",
          localTitle,
          formatWhen(current.created_at_ms),
          previewText(current.loser_text),
        )}
        {versionCard(
          "remote",
          remoteTitle,
          formatWhen(current.winner_hlc?.wall_ms ?? current.created_at_ms),
          previewText(current.winner_text),
        )}
      </div>

      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          gap: "var(--space-2)",
          marginTop: "var(--space-3)",
        }}
      >
        <Btn
          size="sm"
          variant="outline"
          disabled={index === 0 || busy}
          onClick={() => setIndex((value) => Math.max(0, value - 1))}
        >
          {t("deviceSync.conflictPrevious", "‹ Previous")}
        </Btn>
        <span style={{ color: "var(--text-muted)", fontSize: 12 }}>
          {`${index + 1} / ${conflicts.length}`}
        </span>
        <Btn
          size="sm"
          variant="outline"
          disabled={index >= conflicts.length - 1 || busy}
          onClick={() =>
            setIndex((value) => Math.min(conflicts.length - 1, value + 1))
          }
        >
          {t("deviceSync.conflictNext", "Next ›")}
        </Btn>
      </div>

      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: "var(--space-2)",
          marginTop: "var(--space-3)",
          paddingTop: "var(--space-3)",
          borderTop: "1px solid var(--border-soft)",
          flexWrap: "wrap",
        }}
      >
        <Btn
          size="sm"
          variant="outline"
          loading={batchKeeping === "remote"}
          disabled={busy}
          onClick={() => void resolveAll("remote")}
        >
          {t("deviceSync.keepAllNewer", "Keep all newer")}
        </Btn>
        <Btn
          size="sm"
          variant="outline"
          loading={batchKeeping === "local"}
          disabled={busy}
          onClick={() => void resolveAll("local")}
        >
          {t("deviceSync.keepAllLocal", "Keep all local")}
        </Btn>
        <Btn
          size="sm"
          loading={resolving}
          disabled={busy}
          onClick={() => void resolveSingle()}
          style={{ marginLeft: "auto" }}
        >
          {t("deviceSync.keepThisVersion", "Keep this version")}
        </Btn>
      </div>
    </div>
  );
}
