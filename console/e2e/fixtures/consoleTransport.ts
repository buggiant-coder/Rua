import type { Page, WebSocketRoute } from "@playwright/test";

export type ConsoleTransport = {
  /** Push one canonical live-stream event to every attached Chat viewer. */
  emitLive(event: unknown): void;
};

export async function mockConsoleTransport(
  page: Page,
): Promise<ConsoleTransport> {
  const liveFrames = new Map<WebSocketRoute, string>();
  await page.routeWebSocket("**/api/console/transport", (socket) => {
    socket.onMessage((message) => {
      const frame = JSON.parse(String(message));
      if (frame.type === "auth")
        socket.send(JSON.stringify({ type: "ready", version: 1 }));
      if (frame.type !== "open") return;
      if (String(frame.path).includes("/console/live"))
        liveFrames.set(socket, String(frame.id));
      const snapshot =
        frame.path.includes("/approvals/") ||
        frame.path.includes("/permissions");
      socket.send(
        JSON.stringify({
          type: "head",
          id: frame.id,
          status: 200,
          content_type: snapshot ? "application/json" : "text/event-stream",
        }),
      );
      if (snapshot) {
        socket.send(
          JSON.stringify({
            type: "data",
            id: frame.id,
            data: Buffer.from('{"pending":[],"resolved":[]}').toString(
              "base64",
            ),
          }),
        );
        socket.send(JSON.stringify({ type: "end", id: frame.id }));
      }
    });
  });
  return {
    emitLive(event: unknown) {
      const data = Buffer.from(`data: ${JSON.stringify(event)}\n\n`).toString(
        "base64",
      );
      for (const [socket, id] of liveFrames) {
        try {
          socket.send(JSON.stringify({ type: "data", id, data }));
        } catch {
          liveFrames.delete(socket);
        }
      }
    },
  };
}
