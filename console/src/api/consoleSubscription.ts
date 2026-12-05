import { consoleFetch } from "./consoleTransport";

/** Observable lifecycle of one logical subscription. Physical socket retries
 * stay inside ConsoleTransport; this tracks the logical attach/backoff loop. */
export type ConsoleSubscriptionState =
  | "connecting"
  | "open"
  | "reconnecting"
  | "stopped";

export type ConsoleSubscriptionOptions = {
  /** Aborts the whole logical subscription, including pending backoff. */
  signal?: AbortSignal;
  /** Domain adapters may supply their own transport request (for example a
   * POST body that is recomputed from a fresh cursor on every attach). */
  request?: (signal: AbortSignal) => Promise<Response>;
  onStateChange?: (state: ConsoleSubscriptionState) => void;
};

export type ConsoleSubscriptionHandle = {
  reconnect: () => void;
  stop: () => void;
};

/** Logical subscription recovery lives beside the physical connection owner.
 * The callback owns domain framing/cursors and must reconcile on each attach. */
export function subscribeConsoleResponse(
  path: string,
  onResponse: (
    response: Response,
    reconnected: boolean,
    signal: AbortSignal,
  ) => Promise<void>,
  options: ConsoleSubscriptionOptions = {},
): ConsoleSubscriptionHandle {
  let stopped = false;
  let attempted = false;
  let delay = 1000;
  let active: AbortController | undefined;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let state: ConsoleSubscriptionState | undefined;

  const setState = (next: ConsoleSubscriptionState) => {
    if (state === next) return;
    state = next;
    options.onStateChange?.(next);
  };

  const stop = () => {
    if (stopped) return;
    stopped = true;
    clearTimeout(retry);
    retry = undefined;
    active?.abort(options.signal?.reason);
    options.signal?.removeEventListener("abort", stop);
    setState("stopped");
  };

  const connect = async () => {
    if (stopped) return;
    const controller = new AbortController();
    active = controller;
    const reconnected = attempted;
    attempted = true;
    setState(reconnected ? "reconnecting" : "connecting");
    let connectedAt: number | undefined;
    let completedNormally = false;
    try {
      const response = options.request
        ? await options.request(controller.signal)
        : await consoleFetch(path, { signal: controller.signal });
      if (stopped || active !== controller || controller.signal.aborted) {
        await response.body?.cancel().catch(() => {});
        return;
      }
      if (!response.ok) {
        await response.body?.cancel();
        throw new Error(
          `Console subscription unavailable (${response.status})`,
        );
      }
      connectedAt = Date.now();
      setState("open");
      await onResponse(response, reconnected, controller.signal);
      completedNormally = true;
    } catch (error) {
      if (error && typeof error === "object" && "terminal" in error) {
        stopped = true;
        options.signal?.removeEventListener("abort", stop);
      }
    } finally {
      controller.abort();
    }
    if (stopped) {
      setState("stopped");
      return;
    }
    if (active !== controller) return;
    // A stream that ends normally is a completed logical attach, not a failed
    // one: reattach at the base delay instead of escalating the failure backoff.
    if (
      completedNormally ||
      (connectedAt !== undefined && Date.now() - connectedAt >= 10000)
    )
      delay = 1000;
    setState("reconnecting");
    retry = setTimeout(() => {
      retry = undefined;
      void connect();
    }, delay);
    delay = Math.min(10000, delay * 2);
  };

  if (options.signal?.aborted) {
    stopped = true;
    setState("stopped");
  } else {
    options.signal?.addEventListener("abort", stop, { once: true });
    void connect();
  }

  return {
    reconnect: () => {
      if (stopped) return;
      clearTimeout(retry);
      retry = undefined;
      active?.abort();
      void connect();
    },
    stop,
  };
}
