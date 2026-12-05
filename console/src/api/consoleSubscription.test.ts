import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  subscribeConsoleResponse,
  type ConsoleSubscriptionState,
} from "./consoleSubscription";

vi.mock("./consoleTransport", () => ({
  consoleFetch: (path: string, options?: RequestInit) =>
    fetch(`/api${path}`, options),
}));

function stream() {
  let controller!: ReadableStreamDefaultController<Uint8Array>;
  const cancel = vi.fn();
  const response = new Response(
    new ReadableStream<Uint8Array>({
      start(value) {
        controller = value;
      },
      cancel,
    }),
  );
  return {
    response,
    cancel,
    send: (bytes: Uint8Array) => controller.enqueue(bytes),
    close: () => controller.close(),
  };
}

async function drain(response: Response) {
  const reader = response.body!.getReader();
  while (!(await reader.read()).done) {
    // Consume until the logical subscription body ends.
  }
  reader.releaseLock();
}

describe("console subscription recovery", () => {
  const stops: Array<() => void> = [];
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    stops.splice(0).forEach((stop) => stop());
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("exposes connecting/open/reconnecting and reopens once through the shared entry", async () => {
    const first = stream();
    const second = stream();
    const fetcher = vi
      .fn()
      .mockResolvedValueOnce(first.response)
      .mockResolvedValueOnce(second.response);
    vi.stubGlobal("fetch", fetcher);
    const states: ConsoleSubscriptionState[] = [];
    const sub = subscribeConsoleResponse("/activity", drain, {
      onStateChange: (state) => states.push(state),
    });
    stops.push(sub.stop);

    await vi.advanceTimersByTimeAsync(0);
    expect(states).toEqual(["connecting", "open"]);

    first.close();
    await vi.advanceTimersByTimeAsync(0);
    expect(states).toEqual(["connecting", "open", "reconnecting"]);
    expect(fetcher).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(999);
    expect(fetcher).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(fetcher).toHaveBeenCalledTimes(2);
    expect(states).toEqual(["connecting", "open", "reconnecting", "open"]);

    sub.stop();
    expect(states.at(-1)).toBe("stopped");
    await vi.advanceTimersByTimeAsync(30_000);
    expect(fetcher).toHaveBeenCalledTimes(2);
  });

  it("stops the whole retry chain when the lifecycle signal aborts", async () => {
    const lifecycle = new AbortController();
    const fetcher = vi.fn(() => new Promise<Response>(() => {}));
    vi.stubGlobal("fetch", fetcher);
    const states: ConsoleSubscriptionState[] = [];
    const sub = subscribeConsoleResponse("/activity", drain, {
      signal: lifecycle.signal,
      onStateChange: (state) => states.push(state),
    });
    stops.push(sub.stop);

    await vi.advanceTimersByTimeAsync(0);
    expect(fetcher).toHaveBeenCalledTimes(1);
    lifecycle.abort();
    expect(states.at(-1)).toBe("stopped");

    await vi.advanceTimersByTimeAsync(30_000);
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it("uses the request factory for each attach and stops on a terminal error", async () => {
    const source = stream();
    const request = vi.fn(async () => source.response);
    const fetcher = vi.fn();
    vi.stubGlobal("fetch", fetcher);
    const states: ConsoleSubscriptionState[] = [];
    const sub = subscribeConsoleResponse("/ignored-by-request", drain, {
      request,
      onStateChange: (state) => states.push(state),
    });
    stops.push(sub.stop);

    await vi.advanceTimersByTimeAsync(0);
    expect(request).toHaveBeenCalledTimes(1);
    expect(request.mock.calls[0][0]).toBeInstanceOf(AbortSignal);
    expect(fetcher).not.toHaveBeenCalled();
    expect(states.at(-1)).toBe("open");

    source.close();
    await vi.advanceTimersByTimeAsync(0);
    request.mockRejectedValueOnce(
      Object.assign(new Error("authentication context changed"), {
        terminal: true,
      }),
    );
    await vi.advanceTimersByTimeAsync(1000);
    expect(request).toHaveBeenCalledTimes(2);
    expect(states.at(-1)).toBe("stopped");

    await vi.advanceTimersByTimeAsync(30_000);
    expect(request).toHaveBeenCalledTimes(2);
  });
});
