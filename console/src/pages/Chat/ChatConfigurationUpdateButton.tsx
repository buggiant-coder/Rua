import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  conversationApi,
  type ConversationApiTarget,
} from "@/api/modules/conversation";
import { Btn } from "@/ui";

/**
 * Saves the complete Chat configuration in one operation. The server assigns the
 * next revision, so there is no preview fingerprint and no second confirmation.
 * When the result is unknown the caller reloads authoritative state through
 * `onApplied`; the button never renders a local optimistic value.
 */
export function ChatConfigurationUpdateButton({
  target,
  chatId,
  disabled = false,
  onApplied,
}: {
  target: ConversationApiTarget;
  chatId: string;
  disabled?: boolean;
  onApplied?: () => void;
}) {
  const { t } = useTranslation();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const address = JSON.stringify([target, chatId]);
  const addressRef = useRef(address);
  addressRef.current = address;
  useEffect(() => {
    setError(null);
    setSaving(false);
  }, [address]);

  async function save() {
    const requestedAddress = address;
    setSaving(true);
    setError(null);
    try {
      await conversationApi.updateConfiguration(chatId);
      if (addressRef.current !== requestedAddress) return;
      onApplied?.();
    } catch (reason) {
      if (addressRef.current === requestedAddress)
        setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (addressRef.current === requestedAddress) setSaving(false);
    }
  }

  return (
    <>
      <Btn
        variant="outline"
        disabled={disabled || !chatId}
        loading={saving}
        onClick={() => void save()}
      >
        {t("tools.selectionPolicy.updateChat")}
      </Btn>
      {error && <span role="alert">{error}</span>}
    </>
  );
}
