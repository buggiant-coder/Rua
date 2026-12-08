import { useEffect, useMemo, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import { Btn, Check, Modal, TextInput, toast } from "@/ui";
import { syncApi, type DeviceGroupInfo } from "../../../api/modules/sync";

const MIN_PASSWORD_BITS = 50;
const PASSWORD_MASK = "••••••••";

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

function estimatePasswordBits(password: string): number {
  if (!password) return 0;
  const chars = Array.from(password);
  const unique = new Set(chars).size;
  let charset = 0;
  if (/[a-z]/.test(password)) charset += 26;
  if (/[A-Z]/.test(password)) charset += 26;
  if (/[0-9]/.test(password)) charset += 10;
  if (/[^A-Za-z0-9]/.test(password)) charset += 33;
  const base = chars.length * Math.log2(Math.max(charset, 2));
  let bits = base * (0.5 + (0.5 * unique) / chars.length);
  if (/password|123456|qwerty|letmein|admin|welcome|abc123/i.test(password)) {
    bits -= 20;
  }
  return Math.max(0, bits);
}

type WizardStep = "choose" | "credentials" | "saved";

const tileStyle: React.CSSProperties = {
  display: "flex",
  flexDirection: "column",
  alignItems: "center",
  gap: "var(--space-3)",
  padding: "22px 14px",
  border: "1px solid var(--border)",
  borderRadius: "var(--radius-lg, 10px)",
  background: "var(--surface)",
  color: "var(--text)",
  cursor: "pointer",
  fontFamily: "var(--font-sans)",
  fontSize: "var(--font-md)",
  fontWeight: 600,
  textAlign: "center",
};

const tileIconStyle: React.CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  width: 34,
  height: 34,
  borderRadius: "50%",
  background: "var(--bg-hover, var(--surface-2))",
  color: "var(--text-2)",
  fontSize: 18,
  lineHeight: 1,
};

export default function DeviceGroupWizard({
  open,
  onClose,
  onCreated,
  onChooseJoin,
}: {
  open: boolean;
  onClose: () => void;
  onCreated: (group: DeviceGroupInfo) => void;
  onChooseJoin: () => void;
}) {
  const { t } = useTranslation();
  const [step, setStep] = useState<WizardStep>("choose");
  const [name, setName] = useState("");
  const [password, setPassword] = useState("");
  const [passwordConfirm, setPasswordConfirm] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [createdGroup, setCreatedGroup] = useState<DeviceGroupInfo | null>(
    null,
  );
  const [revealed, setRevealed] = useState(false);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    if (!open) return;
    setStep("choose");
    setName("");
    setPassword("");
    setPasswordConfirm("");
    setSubmitting(false);
    setError(null);
    setCreatedGroup(null);
    setRevealed(false);
    setSaved(false);
  }, [open]);

  const estimatedBits = useMemo(
    () => Math.round(estimatePasswordBits(password)),
    [password],
  );
  const passwordMismatch =
    passwordConfirm.length > 0 && password !== passwordConfirm;
  const passwordTooWeak =
    password.length > 0 && estimatedBits < MIN_PASSWORD_BITS;
  const canSubmit =
    name.trim().length > 0 &&
    password.length > 0 &&
    !passwordMismatch &&
    !passwordTooWeak &&
    !submitting;

  const strengthRatio = Math.max(0, Math.min(1, estimatedBits / 100));
  const strengthColor =
    password.length === 0
      ? "transparent"
      : passwordTooWeak
      ? "var(--danger-fg)"
      : estimatedBits < 75
      ? "var(--warning-fg)"
      : "var(--success-fg)";
  const strengthLevel =
    password.length === 0 ? "empty" : passwordTooWeak ? "weak" : "strong";

  const handleCreate = async () => {
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    try {
      const response = await syncApi.createNetwork({
        group_name: name.trim(),
        password,
        password_confirm: passwordConfirm,
      });
      const group = response.device_group ?? null;
      setCreatedGroup(group);
      if (group) onCreated(group);
      setStep("saved");
      toast.success(t("deviceSync.deviceGroupCreated", "Device group created"));
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Failed to create device group",
      );
    } finally {
      setSubmitting(false);
    }
  };

  const handleCopy = async () => {
    try {
      if (!navigator.clipboard?.writeText) throw new Error("clipboard");
      await navigator.clipboard.writeText(password);
      toast.success(t("deviceSync.copied", "Copied"));
    } catch {
      toast.error(t("deviceSync.copyFailed", "Could not copy password"));
    }
  };

  const handleFinish = () => {
    setPassword("");
    setPasswordConfirm("");
    onClose();
  };

  const title =
    step === "choose"
      ? tr(t, "deviceSync.onboardingTitle", "What should this device do?")
      : step === "credentials"
      ? tr(t, "deviceSync.createGroup", "Create a device group")
      : tr(t, "deviceSync.saveCredentials", "Save your credentials");

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={title}
      width={460}
      footer={
        step === "choose" ? (
          <Btn variant="outline" onClick={onClose}>
            {t("common.cancel", "Cancel")}
          </Btn>
        ) : step === "credentials" ? (
          <>
            <Btn variant="outline" onClick={() => setStep("choose")}>
              {t("common.back", "Back")}
            </Btn>
            <Btn
              loading={submitting}
              disabled={!canSubmit}
              onClick={() => void handleCreate()}
            >
              {tr(t, "deviceSync.createGroup", "Create a device group")}
            </Btn>
          </>
        ) : (
          <Btn disabled={!saved} onClick={handleFinish}>
            {tr(t, "deviceSync.done", "Done")}
          </Btn>
        )
      }
    >
      {step === "choose" && (
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "1fr 1fr",
            gap: "var(--space-3)",
          }}
        >
          <button
            type="button"
            style={tileStyle}
            onClick={() => setStep("credentials")}
          >
            <span aria-hidden style={tileIconStyle}>
              ＋
            </span>
            {tr(t, "deviceSync.createGroup", "Create a device group")}
          </button>
          <button type="button" style={tileStyle} onClick={onChooseJoin}>
            <span aria-hidden style={tileIconStyle}>
              →
            </span>
            {tr(t, "deviceSync.joinGroup", "Join a device group")}
          </button>
        </div>
      )}

      {step === "credentials" && (
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: "var(--space-3)",
          }}
        >
          <label>
            {tr(t, "deviceSync.groupName", "Group name")}
            <TextInput
              aria-label={tr(t, "deviceSync.groupName", "Group name")}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("deviceSync.groupNamePlaceholder", "Home devices")}
            />
          </label>
          <label>
            {tr(t, "deviceSync.groupPassword", "Password")}
            <TextInput
              aria-label={tr(t, "deviceSync.groupPassword", "Password")}
              type="password"
              revealable
              value={password}
              onChange={(e) => setPassword(e.target.value)}
            />
          </label>
          <div
            data-testid="password-strength"
            data-strength={strengthLevel}
            style={{
              height: 4,
              borderRadius: 2,
              background: "var(--surface-2)",
              overflow: "hidden",
              marginTop: -6,
            }}
          >
            <div
              style={{
                height: "100%",
                width: `${Math.round(strengthRatio * 100)}%`,
                background: strengthColor,
                transition: "width 0.2s, background 0.2s",
              }}
            />
          </div>
          <label>
            {tr(t, "deviceSync.groupPasswordConfirm", "Confirm password")}
            <TextInput
              aria-label={tr(
                t,
                "deviceSync.groupPasswordConfirm",
                "Confirm password",
              )}
              type="password"
              revealable
              value={passwordConfirm}
              onChange={(e) => setPasswordConfirm(e.target.value)}
            />
          </label>
          {passwordMismatch && (
            <span role="alert" style={{ color: "var(--danger-fg)" }}>
              {tr(
                t,
                "deviceSync.passwordMismatch",
                "The two passwords do not match",
              )}
            </span>
          )}
          {error && (
            <span role="alert" style={{ color: "var(--danger-fg)" }}>
              {error}
            </span>
          )}
        </div>
      )}

      {step === "saved" && (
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
              flexDirection: "column",
              gap: "var(--space-2)",
              border: "1px solid var(--border)",
              borderRadius: "var(--radius-md)",
              padding: "var(--space-4)",
              background: "var(--surface-2, var(--bg-hover))",
            }}
          >
            <div style={{ fontWeight: 600 }}>
              {createdGroup?.name ?? name.trim()}
            </div>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: "var(--space-2)",
              }}
            >
              <span
                data-testid="credential-password"
                style={{
                  flex: 1,
                  fontFamily: "var(--font-mono)",
                  fontSize: "var(--font-md)",
                  wordBreak: "break-all",
                }}
              >
                {revealed ? password : PASSWORD_MASK}
              </span>
              <Btn
                size="sm"
                variant="ghost"
                onClick={() => setRevealed((value) => !value)}
              >
                {revealed
                  ? tr(t, "deviceSync.hidePassword", "Hide")
                  : tr(t, "deviceSync.revealPassword", "Show")}
              </Btn>
              <Btn
                size="sm"
                variant="outline"
                onClick={() => void handleCopy()}
              >
                {tr(t, "deviceSync.copy", "Copy")}
              </Btn>
            </div>
            <div
              style={{
                color: "var(--danger-fg)",
                fontSize: "var(--font-sm)",
                lineHeight: 1.6,
              }}
            >
              {tr(
                t,
                "deviceSync.passwordLossWarning",
                "If you lose this password you cannot add more devices; you can only reset the device group.",
              )}
            </div>
          </div>
          <Check
            aria-label={tr(t, "deviceSync.credentialSaved", "I have saved it")}
            checked={saved}
            onChange={(e) => setSaved(e.target.checked)}
          >
            {tr(t, "deviceSync.credentialSaved", "I have saved it")}
          </Check>
        </div>
      )}
    </Modal>
  );
}
