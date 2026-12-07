import { t } from "i18next";

/**
 * Actionable copy for the stable model/run error codes emitted by the server.
 * Unknown codes fall back to the server-provided detail, so the console never
 * hides a message it does not understand.
 */
const ERROR_COPY: Record<string, { key: string; defaultValue: string }> = {
  model_connect_timeout: {
    key: "chat.error.model_connect_timeout",
    defaultValue:
      "Could not reach the model provider (connection timed out). Check your network or the provider endpoint, then retry.",
  },
  model_first_response_timeout: {
    key: "chat.error.model_first_response_timeout",
    defaultValue:
      "The model provider accepted the connection but did not start responding in time. Retry, or try another model.",
  },
  model_stream_idle: {
    key: "chat.error.model_stream_idle",
    defaultValue:
      "The model stopped responding mid-stream. Retry this turn to continue.",
  },
  model_request_timeout: {
    key: "chat.error.model_request_timeout",
    defaultValue:
      "The model request took too long. Retry, or shorten the request and try again.",
  },
  model_retry_budget_exceeded: {
    key: "chat.error.model_retry_budget_exceeded",
    defaultValue:
      "The model kept failing until its retry budget ran out. Retry later, or check the provider configuration.",
  },
  model_acquire_timeout: {
    key: "chat.error.model_acquire_timeout",
    defaultValue:
      "The model is busy right now (queue wait timed out). Wait a moment, then retry.",
  },
  model_probe_timeout: {
    key: "chat.error.model_probe_timeout",
    defaultValue:
      "The model connection check timed out. Verify the provider settings, then retry.",
  },
  provider_http_timeout: {
    key: "chat.error.provider_http_timeout",
    defaultValue: "The model provider reported a timeout. Retry in a moment.",
  },
  agent_run_timeout: {
    key: "chat.error.agent_run_timeout",
    defaultValue:
      "This turn exceeded its time limit. Retry, or split the request into smaller steps.",
  },
};

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object"
    ? (value as Record<string, unknown>)
    : null;
}

function nonEmptyString(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value : null;
}

/**
 * Turn any chat error payload into a single actionable line.
 *
 * The payload may be a raw chat event, a nested response-object error, an
 * `Error`, or a plain string. `code`/`metadata` are never re-derived from the
 * human-readable detail; only the display text is localized.
 */
export function chatErrorText(error: unknown): string | null {
  if (typeof error === "string") return nonEmptyString(error);
  if (error instanceof Error) return nonEmptyString(error.message);

  const payload = asRecord(error);
  const nested = asRecord(payload?.error);
  const candidate =
    payload && nonEmptyString(payload.code)
      ? payload
      : nested && nonEmptyString(nested.code)
      ? nested
      : payload ?? nested;

  const code = nonEmptyString(candidate?.code);
  if (code) {
    const copy = ERROR_COPY[code];
    if (copy) return t(copy.key, { defaultValue: copy.defaultValue });
  }

  return (
    nonEmptyString(candidate?.detail) ??
    nonEmptyString(candidate?.message) ??
    nonEmptyString(payload?.detail)
  );
}
