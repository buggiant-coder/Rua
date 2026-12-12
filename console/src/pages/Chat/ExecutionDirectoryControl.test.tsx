import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, it, expect, vi } from "vitest";
import type { ChatHistory } from "@/api/types";
import type { DeviceDto } from "@/api/modules/sync";
import { executionDirectoryApi } from "@/api/modules/executionDirectory";
import ExecutionDirectoryControl from "./ExecutionDirectoryControl";

const leaseApi = vi.hoisted(() => ({
  upsert: vi.fn(),
  release: vi.fn(),
}));

vi.mock("@/api/modules/sync", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/api/modules/sync")>();
  return {
    ...actual,
    upsertPresenceLease: leaseApi.upsert,
    releasePresenceLease: leaseApi.release,
  };
});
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

beforeEach(() => {
  leaseApi.upsert.mockReset().mockResolvedValue({});
  leaseApi.release.mockReset().mockResolvedValue({ released: true });
});

it("shows only the concise Device name on the chip", () => {
  const button = show({}, [localDevice]);

  expect(button.querySelector("svg")).toBeNull();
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

it("shows a connecting remote authority as yellow instead of red", () => {
  const connectingRemote = {
    ...remoteDevice,
    connectivity_state: "connecting" as const,
  };
  const button = show({}, [connectingRemote], {
    device_id: "remote",
    path: "/old",
    managed: false,
  });

  expect(button).toHaveClass("is-connecting");
  expect(button).not.toHaveClass("is-not-connected");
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

it("keeps a connected remote chip green while the picker holds a lease and releases it on close", async () => {
  const selected = { device_id: "remote", path: "/old", managed: false };
  const button = show({}, [localDevice, remoteDevice], selected);

  fireEvent.click(button);
  await waitFor(() =>
    expect(leaseApi.upsert).toHaveBeenCalledWith(expect.any(String), {
      reason: "device_picker",
      device_ids: ["remote"],
      ttl_ms: 120000,
    }),
  );
  expect(button).toHaveClass("is-connected");
  expect(button).not.toHaveClass("is-connecting");

  fireEvent.click(screen.getByRole("button", { name: "common.cancel" }));
  await waitFor(() => expect(leaseApi.release).toHaveBeenCalled());
  expect(button).toHaveClass("is-connected");
});

it("keeps a connected remote chip green while the picker dialog is open", async () => {
  const selected = { device_id: "remote", path: "/old", managed: false };
  const button = show({}, [localDevice, remoteDevice], selected);

  fireEvent.click(button);
  expect(await screen.findByRole("dialog")).toBeInTheDocument();
  expect(button).toHaveClass("is-connected");
  expect(button).not.toHaveClass("is-connecting");

  fireEvent.click(screen.getByRole("button", { name: "common.cancel" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(button).toHaveClass("is-connected");
});

it("stays green while saving a new directory on the same Device", async () => {
  let resolveBrowse!: (value: {
    path: string;
    parent_path: string | null;
    roots: unknown[];
    entries: unknown[];
  }) => void;
  const browse = vi.spyOn(executionDirectoryApi, "browse").mockImplementation(
    () =>
      new Promise((resolve) => {
        resolveBrowse = resolve;
      }) as never,
  );
  const update = vi.spyOn(executionDirectoryApi, "update").mockResolvedValue({
    device_id: "remote",
    path: "/new",
    managed: false,
  });
  const onSaved = vi.fn();
  const selected = { device_id: "remote", path: "/old", managed: false };
  const button = show(
    {},
    [localDevice, remoteDevice],
    selected,
    undefined,
    onSaved,
  );

  fireEvent.click(button);
  fireEvent.click(
    screen.getByRole("combobox", { name: "executionLocation.directory" }),
  );
  fireEvent.click(
    screen.getByRole("option", { name: "executionLocation.explicit" }),
  );
  fireEvent.change(
    screen.getByRole("textbox", { name: "executionLocation.path" }),
    { target: { value: "/new" } },
  );
  fireEvent.click(screen.getByRole("button", { name: "common.save" }));

  await waitFor(() => expect(browse).toHaveBeenCalled());
  expect(button).toHaveClass("is-connected");
  expect(button).not.toHaveClass("is-connecting");

  resolveBrowse({ path: "/new", parent_path: "/", roots: [], entries: [] });
  await waitFor(() => expect(onSaved).toHaveBeenCalled());
  expect(button).toHaveClass("is-connected");

  browse.mockRestore();
  update.mockRestore();
});

it("keeps the connected colour while the chip is disabled by a blocker", () => {
  const button = show(
    {
      control: {
        active_turn: { turn_id: "running" },
      } as ChatHistory["control"],
    },
    [localDevice, remoteDevice],
    { device_id: "remote", path: "/old", managed: false },
  );

  expect(button).toBeDisabled();
  expect(button).toHaveClass("is-connected");
  expect(button).not.toHaveClass("is-not-connected");
  expect(button).toHaveAttribute(
    "title",
    "executionLocation.blockers.activeTurn",
  );
});

it("moves the device switch blocked reason into the chip tooltip", () => {
  const selected = { device_id: "remote", path: "/old", managed: false };
  render(
    <ExecutionDirectoryControl
      chatId="chat"
      devices={[localDevice, remoteDevice]}
      draft={false}
      history={
        {
          messages: [],
          meta: { execution_directory: selected },
        } as ChatHistory
      }
      position={selected}
      deviceSwitchBlockedReason="executionLocation.blockers.activeTurn"
      onSaved={vi.fn()}
      onDraftChange={vi.fn()}
    />,
  );
  const button = screen.getByRole("button", {
    name: "executionLocation.title",
  });

  expect(button).toHaveAttribute(
    "title",
    "executionLocation.blockers.activeTurn",
  );
  expect(button).toHaveClass("is-connected");
});

it("keeps a disconnected remote chip clickable and optimistically yellow", async () => {
  const selected = { device_id: "remote", path: "/old", managed: false };
  const button = show({}, [offlineRemoteDevice], selected);

  expect(button).toHaveClass("is-not-connected");
  expect(button).toBeEnabled();

  fireEvent.click(button);
  expect(await screen.findByRole("dialog")).toBeInTheDocument();
  expect(button).toHaveClass("is-connecting");
});

it("keeps the chip connecting while a saved Chat handoff is pending", async () => {
  let resolveSwitch!: (value: boolean) => void;
  const onSwitchDevice = vi.fn(
    () =>
      new Promise<boolean>((resolve) => {
        resolveSwitch = resolve;
      }),
  );
  const selected = { device_id: "local", path: "/old", managed: false };
  render(
    <ExecutionDirectoryControl
      chatId="chat"
      devices={[localDevice, remoteDevice]}
      draft={false}
      history={
        {
          messages: [],
          meta: { execution_directory: selected },
        } as ChatHistory
      }
      position={selected}
      onSaved={vi.fn()}
      onDraftChange={vi.fn()}
      onSwitchDevice={onSwitchDevice}
    />,
  );
  const button = screen.getByRole("button", {
    name: "executionLocation.title",
  });

  fireEvent.click(button);
  fireEvent.click(
    screen.getByRole("combobox", { name: "executionLocation.device" }),
  );
  fireEvent.click(screen.getByRole("option", { name: "Studio" }));
  fireEvent.click(screen.getByRole("button", { name: "common.save" }));

  await waitFor(() => expect(onSwitchDevice).toHaveBeenCalled());
  expect(button).toHaveClass("is-connecting");
  expect(button).not.toHaveClass("is-not-connected");
  expect(button).toHaveTextContent("Studio");

  resolveSwitch(true);
  await waitFor(() => expect(button).not.toHaveClass("is-connecting"));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

it("closes a failed saved Chat handoff onto the retryable red chip", async () => {
  const onSwitchDevice = vi.fn().mockResolvedValue(false);
  const selected = { device_id: "remote", path: "/old", managed: false };
  render(
    <ExecutionDirectoryControl
      chatId="chat"
      devices={[localDevice, offlineRemoteDevice]}
      draft={false}
      history={
        {
          messages: [],
          meta: { execution_directory: selected },
        } as ChatHistory
      }
      position={selected}
      onSaved={vi.fn()}
      onDraftChange={vi.fn()}
      onSwitchDevice={onSwitchDevice}
    />,
  );
  const button = screen.getByRole("button", {
    name: "executionLocation.title",
  });

  fireEvent.click(button);
  fireEvent.click(
    screen.getByRole("combobox", { name: "executionLocation.device" }),
  );
  fireEvent.click(screen.getByRole("option", { name: "mac" }));
  fireEvent.click(screen.getByRole("button", { name: "common.save" }));

  await waitFor(() => expect(onSwitchDevice).toHaveBeenCalled());
  await waitFor(() => expect(button).toHaveClass("is-not-connected"));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(button).toBeEnabled();
});
