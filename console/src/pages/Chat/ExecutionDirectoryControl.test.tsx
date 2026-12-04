import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { it, expect, vi } from "vitest";
import type { ChatHistory } from "@/api/types";
import type { DeviceDto } from "@/api/modules/sync";
import ExecutionDirectoryControl from "./ExecutionDirectoryControl";
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
const position = { device_id: "local", path: "/old", managed: false };
const localDevice: DeviceDto = {
  device_id: "local",
  public_key: "local-key",
  friendly_name: "mac",
  label: "",
  added_at_ms: 1,
  last_seen_ms: 2,
  is_self: true,
  connectivity_state: "not_connected",
  session_path: null,
  session_rtt_ms: null,
};
const remoteDevice: DeviceDto = {
  ...localDevice,
  device_id: "remote",
  public_key: "remote-key",
  friendly_name: "Studio",
  is_self: false,
  connectivity_state: "connected",
};
const offlineRemoteDevice: DeviceDto = {
  ...remoteDevice,
  connectivity_state: "not_connected",
};
function show(
  history: Partial<ChatHistory>,
  devices: DeviceDto[] = [],
  selected = position,
  onSwitchDevice?: (position: typeof position) => Promise<boolean>,
  onSaved = vi.fn(),
) {
  render(
    <ExecutionDirectoryControl
      chatId="chat"
      devices={devices}
      draft={false}
      history={
        {
          messages: [],
          meta: { execution_directory: selected },
          ...history,
        } as ChatHistory
      }
      position={selected}
      onSaved={onSaved}
      onDraftChange={vi.fn()}
      onSwitchDevice={onSwitchDevice}
    />,
  );
  return screen.getByRole("button", { name: "executionLocation.title" });
}
it.each([
  [{ active_turn: { turn_id: "running" } }, "activeTurn"],
  [{ queue: { entries: [{ input_id: "pending" }] } }, "queuedInput"],
  [{ chat_agent_state: { blockers: ["unresolved_approval"] } }, "approval"],
  [{ chat_agent_state: { blockers: ["archived_project"] } }, "archived"],
])(
  "disables a saved directory change for the reported admission blocker",
  (control, reason) => {
    const button = show({ control: control as ChatHistory["control"] });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute(
      "title",
      "executionLocation.blockers." + reason,
    );
  },
);
it("keeps the directory editable with only background work", () => {
  expect(
    show({
      control: {
        queue: { entries: [] },
        background_work: { items: [{ id: "running" }] },
      } as ChatHistory["control"],
    }),
  ).toBeEnabled();
});

it("shows only the concise Device name on the chip", () => {
  const button = show({}, [localDevice]);

  expect(button).toHaveTextContent("chat.deviceChip.localShort");
  expect(button).not.toHaveTextContent("/old");
  expect(button).toHaveAttribute("title", "chat.deviceChip.localShort");
  expect(button).toHaveAttribute(
    "data-rua-execution-location",
    "chat.deviceChip.localShort · /old",
  );
});

it("keeps the local authority green even when its self connectivity is not reported", () => {
  const button = show({}, [localDevice]);

  expect(button).toHaveClass("is-local");
});

it("uses the authority Device connectivity color for a remote Device", () => {
  const connected = show({}, [remoteDevice], {
    device_id: "remote",
    path: "/old",
    managed: false,
  });
  expect(connected).toHaveTextContent("Studio");
  expect(connected).not.toHaveTextContent("/old");
  expect(connected).toHaveClass("is-connected");
});

it("marks a disconnected remote authority as not connected", () => {
  const offline = show({}, [offlineRemoteDevice], {
    device_id: "remote",
    path: "/old",
    managed: false,
  });
  expect(offline).toHaveClass("is-not-connected");
  expect(offline).not.toHaveClass("is-connected");
});

it("hands off a saved Chat to another authority Device through the same chip", async () => {
  const onSwitchDevice = vi.fn().mockResolvedValue(true);
  const onSaved = vi.fn();
  render(
    <ExecutionDirectoryControl
      chatId="chat"
      devices={[localDevice, remoteDevice]}
      draft={false}
      history={
        {
          messages: [],
          meta: { execution_directory: position },
        } as ChatHistory
      }
      position={position}
      onSaved={onSaved}
      onDraftChange={vi.fn()}
      onSwitchDevice={onSwitchDevice}
    />,
  );

  fireEvent.click(
    screen.getByRole("button", { name: "executionLocation.title" }),
  );
  fireEvent.click(
    screen.getByRole("combobox", { name: "executionLocation.device" }),
  );
  fireEvent.click(screen.getByRole("option", { name: "Studio" }));
  fireEvent.click(screen.getByRole("button", { name: "common.save" }));

  await waitFor(() =>
    expect(onSwitchDevice).toHaveBeenCalledWith({ device_id: "remote" }),
  );
  expect(onSaved).not.toHaveBeenCalled();
});
