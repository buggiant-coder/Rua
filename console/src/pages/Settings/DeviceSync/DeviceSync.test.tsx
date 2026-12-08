import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { MemoryRouter } from "react-router-dom";
import DeviceSyncPage from "./index";
import type { SyncDiagnosticsResponse } from "../../../api/modules/sync";

const mockMessage = { success: vi.fn(), error: vi.fn() };
vi.mock("../../../hooks/useAppMessage", () => ({
  useAppMessage: () => ({ message: mockMessage }),
}));

const mockToast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock("@/ui", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/ui")>();
  return {
    ...actual,
    toast: mockToast,
  };
});

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string | Record<string, unknown>) => {
      if (typeof fallback === "string") return fallback;
      return key;
    },
  }),
}));

const mockGetStatus = vi.fn();
const mockGetConfig = vi.fn();
const mockGetDiagnostics = vi.fn();
const mockCreateNetwork = vi.fn();
const mockResetNetwork = vi.fn();
const mockLeaveGroup = vi.fn();
const mockEnable = vi.fn();
const mockDisable = vi.fn();
const mockGetPowerPolicy = vi.fn();
const mockUpdatePowerPolicy = vi.fn();
const mockListDevices = vi.fn();
const mockWatchDeviceChanges = vi.fn();
const mockRemoveDevice = vi.fn();
const mockRenameDevice = vi.fn();
const mockGetRecent = vi.fn();
const mockGetPending = vi.fn();
const mockResolveConflict = vi.fn();
const mockTriggerSyncCycle = vi.fn();
const mockRetryFailedInbox = vi.fn();
const mockExportNetworkSecretBackup = vi.fn();
const mockPairingInitiate = vi.fn();
const mockPairingCancel = vi.fn();
const mockPairingStatus = vi.fn();
const mockPairingJoin = vi.fn();
const mockPairingMergeDirection = vi.fn();
const mockPairingRetryFinalization = vi.fn();

const mockGetConflictPolicy = vi.fn();
const mockSetConflictPolicy = vi.fn();
const mockUpsertPresenceLease = vi.fn();
const mockReleasePresenceLease = vi.fn();

vi.mock("../../../api/modules/sync", () => ({
  syncApi: {
    getConfig: () => mockGetConfig(),
    getStatus: () => mockGetStatus(),
    getDiagnostics: () => mockGetDiagnostics(),
    createNetwork: (request: unknown) => mockCreateNetwork(request),
    resetNetwork: (request: unknown) => mockResetNetwork(request),
    enable: () => mockEnable(),
    disable: () => mockDisable(),
    getPowerPolicy: () => mockGetPowerPolicy(),
    updatePowerPolicy: (policy: unknown) => mockUpdatePowerPolicy(policy),
    triggerSyncCycle: () => mockTriggerSyncCycle(),
    retryFailedInbox: () => mockRetryFailedInbox(),
  },
  devicesApi: {
    listDevices: () => mockListDevices(),
    watchChanges: (listener: () => void) => mockWatchDeviceChanges(listener),
    removeDevice: (id: string, password: string) =>
      mockRemoveDevice(id, password),
    renameDevice: (id: string, name: string) => mockRenameDevice(id, name),
    leaveGroup: (password: string) => mockLeaveGroup(password),
  },
  upsertPresenceLease: (leaseId: string, body: unknown) =>
    mockUpsertPresenceLease(leaseId, body),
  releasePresenceLease: (leaseId: string) => mockReleasePresenceLease(leaseId),
  conflictsApi: {
    getRecent: () => mockGetRecent(),
    getPending: () => mockGetPending(),
    resolve: (id: string, chosen: string) => mockResolveConflict(id, chosen),
  },
  conflictPolicyApi: {
    get: () => mockGetConflictPolicy(),
    set: (p: string) => mockSetConflictPolicy(p),
  },
  pairingApi: {
    initiate: (password?: string) => mockPairingInitiate(password),
    cancel: () => mockPairingCancel(),
    status: () => mockPairingStatus(),
    join: (pin: string) => mockPairingJoin(pin),
    mergeDirection: (pin: string, direction: string, password: string) =>
      mockPairingMergeDirection(pin, direction, password),
    retryFinalization: () => mockPairingRetryFinalization(),
  },
}));

vi.mock("../../../api", () => ({
  default: {
    exportNetworkSecretBackup: (p: string) => mockExportNetworkSecretBackup(p),
    renderNetworkSecretBackupQr: vi
      .fn()
      .mockResolvedValue({ svg: "<svg></svg>" }),
  },
}));

function renderPage() {
  return render(
    <MemoryRouter initialEntries={["/settings/device-sync"]}>
      <DeviceSyncPage />
    </MemoryRouter>,
  );
}

async function openGroupMenu() {
  fireEvent.click(
    await screen.findByRole("button", { name: "Device group actions" }),
  );
}

function makeDiagnostics(
  overrides: Partial<SyncDiagnosticsResponse> = {},
): SyncDiagnosticsResponse {
  const now = Date.now();
  const base: SyncDiagnosticsResponse = {
    host_profile: "mobile-apk",
    effective_policy: {
      mode: "power_saver",
      periodic_interval_secs: 600,
      background_flush_grace_secs: 60,
      allow_background_runtime: false,
      allow_background_scheduled_sync: false,
    },
    runtime_state: {
      state: "active",
      pending_grace: false,
      background_grace: { pending: false },
      warm_suspended: false,
    },
    inbox: {
      counts: { pending: 0, retryable: 0, dormant: 0, applied: 3, failed: 0 },
    },
    progress: {
      state: "up_to_date",
      is_caught_up: true,
      pending_inbound: 0,
      retryable_inbound: 0,
      dormant_inbound: 0,
      failed_inbound: 0,
      pending_conflicts: 0,
    },
    transport: {
      last_cycle: {
        completed_at_ms: now,
        peer_node_id: "peer-1",
        status: "success",
        events_received: 3,
        events_sent: 1,
        connect_ms: 20,
        process_ms: 40,
        duration_ms: 60,
        route: "direct",
        direct_tx_bytes: 2048,
        direct_rx_bytes: 1024,
        relay_tx_bytes: 0,
        relay_rx_bytes: 0,
        direct_rtt_ms: 24,
      },
      rolling: {
        cycles: 1,
        failures: 0,
        events_received: 3,
        events_sent: 1,
        direct_tx_bytes: 2048,
        direct_rx_bytes: 1024,
        relay_tx_bytes: 0,
        relay_rx_bytes: 0,
      },
    },
    peers: {
      total_peers: 1,
      selectable_peers: 1,
      peers_in_cooldown: 0,
      peers: [
        {
          node_id: "peer-1",
          device_id_hex: "dev-1",
          last_seen_or_added_ms: now,
          selectable: true,
          consecutive_failures: 0,
          last_success_ms: now,
          sync_timeout_ms: 30000,
          last_route: "direct",
          last_direct_bytes: 3072,
          last_relay_bytes: 0,
          last_rtt_ms: 24,
        },
      ],
    },
  };

  return {
    ...base,
    ...overrides,
    effective_policy: {
      ...base.effective_policy,
      ...overrides.effective_policy,
    },
    runtime_state: {
      ...base.runtime_state,
      ...overrides.runtime_state,
      background_grace: {
        ...base.runtime_state.background_grace,
        ...overrides.runtime_state?.background_grace,
      },
    },
    inbox: {
      ...base.inbox,
      ...overrides.inbox,
      counts: {
        ...base.inbox.counts,
        ...overrides.inbox?.counts,
      },
    },
    progress: {
      ...base.progress,
      ...overrides.progress,
    },
    transport: {
      ...base.transport,
      ...overrides.transport,
      rolling: {
        ...base.transport.rolling,
        ...overrides.transport?.rolling,
      },
    },
    peers: {
      ...base.peers,
      ...overrides.peers,
    },
  };
}

function makePendingConflicts() {
  const now = Date.now();
  return [0, 1, 2].map((i) => ({
    id: `conflict-${i}`,
    live_path: `chats/demo/title-${i}`,
    record_id: `record-${i}`,
    winner_text: `remote version ${i}`,
    loser_text: `local version ${i}`,
    created_at_ms: now - i * 1000,
    domain: "chats",
    winner_hlc: {
      wall_ms: now - i * 1000,
      counter: 0,
      device_id: [0, 0, 0, 0, 0, 1, 2, i],
    },
  }));
}

describe("DeviceSyncPage", () => {
  beforeEach(() => {
    mockGetStatus.mockReset();
    mockGetConfig.mockReset();
    mockGetDiagnostics.mockReset();
    mockCreateNetwork.mockReset();
    mockResetNetwork.mockReset();
    mockLeaveGroup.mockReset();
    mockEnable.mockReset();
    mockDisable.mockReset();
    mockGetPowerPolicy.mockReset();
    mockUpdatePowerPolicy.mockReset();
    mockListDevices.mockReset();
    mockWatchDeviceChanges.mockReset();
    mockRemoveDevice.mockReset();
    mockRenameDevice.mockReset();
    mockGetRecent.mockReset();
    mockGetPending.mockReset();
    mockResolveConflict.mockReset();
    mockTriggerSyncCycle.mockReset();
    mockRetryFailedInbox.mockReset();
    mockExportNetworkSecretBackup.mockReset();
    mockPairingInitiate.mockReset();
    mockPairingCancel.mockReset();
    mockPairingStatus.mockReset();
    mockPairingJoin.mockReset();
    mockPairingMergeDirection.mockReset();
    mockPairingRetryFinalization.mockReset();
    mockPairingRetryFinalization.mockResolvedValue({ state: "finalizing" });
    mockGetConflictPolicy.mockReset();
    mockSetConflictPolicy.mockReset();
    mockUpsertPresenceLease.mockReset().mockResolvedValue({});
    mockReleasePresenceLease
      .mockReset()
      .mockResolvedValue({ released: true, lease_id: "" });
    mockToast.success.mockReset();
    mockToast.error.mockReset();
    window.localStorage.clear();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    mockGetConfig.mockResolvedValue({
      enabled: true,
      device_group: {
        name: "Home devices",
        short_network_id: "7f3a2c",
        active_epoch: 1,
      },
    });
    mockGetStatus.mockResolvedValue({
      enabled: true,
      paired: true,
      peer_count: 2,
    });
    mockGetDiagnostics.mockResolvedValue(makeDiagnostics());
    mockPairingInitiate.mockResolvedValue({
      pin: "12345678",
      expires_in_secs: 300,
    });
    mockPairingStatus.mockResolvedValue({ status: "active" });
    mockPairingCancel.mockResolvedValue({ cancelled: true });
    mockGetPowerPolicy.mockResolvedValue({
      host_profile: "mobile-apk",
      stored_policy: null,
      effective_policy: {
        mode: "power_saver",
        periodic_interval_secs: 600,
        background_flush_grace_secs: 60,
        allow_background_runtime: false,
        allow_background_scheduled_sync: false,
      },
    });
    mockListDevices.mockResolvedValue([
      {
        device_id: "dev-1",
        public_key: "peer-1",
        friendly_name: "Phone",
        label: "android",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: false,
        connectivity_state: "connected",
        session_path: "relay",
        session_rtt_ms: 77,
      },
    ]);
    mockWatchDeviceChanges.mockReturnValue(() => {});
    mockGetRecent.mockResolvedValue({ conflicts: [], count: 0 });
    mockGetPending.mockResolvedValue({ conflicts: [], count: 0 });
    mockResolveConflict.mockResolvedValue(undefined);
    mockTriggerSyncCycle.mockResolvedValue({
      events_received: 0,
      events_sent: 0,
      peer_node_id: "peer-1",
      duration_ms: 10,
      transport_duration_ms: 10,
      local_apply_duration_ms: 0,
      conflicts_detected: 0,
    });
    mockRetryFailedInbox.mockResolvedValue({ retried: 0 });
    mockGetConflictPolicy.mockResolvedValue({ policy: "silent" });
  });

  it("renders the device group card and two collapsed sections", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Home devices")).toBeInTheDocument();
    });

    expect(
      screen.getByRole("button", { name: "Sync now" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Sync & conflicts/ }),
    ).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.getByRole("button", { name: "Advanced settings" }),
    ).toHaveAttribute("aria-expanded", "false");
  });

  it("offers a page refresh from the header more menu", async () => {
    renderPage();

    fireEvent.click(await screen.findByRole("button", { name: "More" }));

    expect(
      await screen.findByRole("menuitem", { name: "Refresh page" }),
    ).toBeInTheDocument();
  });

  it("shows a compact status strip and reveals details on demand", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Up to date")).toBeInTheDocument();
    });
    expect(screen.getByText(/Last sync /)).toBeInTheDocument();
    expect(screen.queryByText("Transfer")).not.toBeVisible();
    expect(screen.getByRole("button", { name: /details/i })).toHaveTextContent(
      "Details ▸",
    );

    fireEvent.click(screen.getByRole("button", { name: /details/i }));

    expect(screen.getByRole("button", { name: /details/i })).toHaveTextContent(
      "Details ▾",
    );
    expect(await screen.findByText("Transfer")).toBeVisible();
    expect(screen.getByText("Queue")).toBeVisible();
    expect(screen.getByText(/3 received \/ 1 sent/)).toBeInTheDocument();
    expect(screen.getByText("Nothing pending")).toBeInTheDocument();
    expect(screen.getByText(/100% direct · 3\.0 KB/)).toBeInTheDocument();
  });

  it("shows pending apply work in details", async () => {
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        inbox: {
          counts: {
            pending: 2,
            retryable: 1,
            dormant: 0,
            applied: 4,
            failed: 0,
          },
        },
        progress: {
          state: "applying_changes",
          is_caught_up: false,
          pending_inbound: 2,
          retryable_inbound: 1,
          dormant_inbound: 0,
          failed_inbound: 0,
          pending_conflicts: 0,
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Applying changes")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: /details/i }));
    expect(screen.getByText("3 pending")).toBeInTheDocument();
  });

  it("shows dormant content as waiting, not pending", async () => {
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        inbox: {
          counts: {
            pending: 0,
            retryable: 0,
            dormant: 328,
            applied: 4,
            failed: 0,
          },
        },
        progress: {
          state: "waiting_for_content",
          is_caught_up: false,
          pending_inbound: 0,
          retryable_inbound: 0,
          dormant_inbound: 328,
          failed_inbound: 0,
          pending_conflicts: 0,
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Waiting for content")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: /details/i }));
    expect(screen.getByText(/328 waiting for content/)).toBeInTheDocument();
    expect(screen.queryByText("Nothing pending")).not.toBeInTheDocument();
  });

  it("shows needs attention with failed and conflicting work", async () => {
    mockGetPending.mockResolvedValue({
      conflicts: makePendingConflicts(),
      count: 3,
    });
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        inbox: {
          counts: {
            pending: 0,
            retryable: 0,
            dormant: 0,
            applied: 4,
            failed: 1,
          },
        },
        progress: {
          state: "needs_attention",
          is_caught_up: false,
          pending_inbound: 0,
          retryable_inbound: 0,
          dormant_inbound: 0,
          failed_inbound: 1,
          pending_conflicts: 2,
          last_cycle_status: "failure",
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(screen.getAllByText("Needs attention").length).toBeGreaterThan(0);
    });
    fireEvent.click(screen.getByRole("button", { name: /details/i }));
    expect(screen.getByText("1 failed · 2 conflicts")).toBeInTheDocument();
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /Sync & conflicts/ }),
      ).toHaveTextContent("3");
    });
  });

  it("treats peer unavailability as waiting when the local device is caught up", async () => {
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        progress: {
          state: "waiting_for_device",
          is_caught_up: true,
          pending_inbound: 0,
          retryable_inbound: 0,
          dormant_inbound: 0,
          failed_inbound: 0,
          pending_conflicts: 0,
          last_cycle_status: "failure",
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(
        screen.getAllByText("Waiting for another device").length,
      ).toBeGreaterThan(0);
    });
    expect(screen.queryByText("Needs attention")).not.toBeInTheDocument();
  });

  it("renders not paired as a neutral setup state", async () => {
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        progress: {
          state: "not_paired",
          is_caught_up: false,
          pending_inbound: 0,
          retryable_inbound: 0,
          dormant_inbound: 0,
          failed_inbound: 0,
          pending_conflicts: 0,
        },
        peers: {
          total_peers: 0,
          selectable_peers: 0,
          peers_in_cooldown: 0,
          peers: [],
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(screen.getAllByText("Not paired").length).toBeGreaterThan(0);
      expect(screen.queryByText("Needs attention")).not.toBeInTheDocument();
    });
  });

  it("renders direct-heavy traffic ratio", async () => {
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        transport: {
          last_cycle: {
            completed_at_ms: Date.now(),
            peer_node_id: "peer-1",
            status: "success",
            events_received: 8,
            events_sent: 5,
            connect_ms: 80,
            process_ms: 240,
            duration_ms: 320,
            route: "mixed",
            direct_tx_bytes: 512,
            direct_rx_bytes: 512,
            relay_tx_bytes: 1536,
            relay_rx_bytes: 1536,
            direct_rtt_ms: 42,
            relay_rtt_ms: 120,
          },
          rolling: {
            cycles: 4,
            failures: 0,
            events_received: 8,
            events_sent: 5,
            direct_tx_bytes: 512,
            direct_rx_bytes: 512,
            relay_tx_bytes: 1536,
            relay_rx_bytes: 1536,
          },
        },
        peers: {
          total_peers: 1,
          selectable_peers: 1,
          peers_in_cooldown: 0,
          peers: [
            {
              node_id: "peer-1",
              device_id_hex: "dev-1",
              last_seen_or_added_ms: Date.now(),
              selectable: true,
              consecutive_failures: 0,
              last_success_ms: Date.now(),
              sync_timeout_ms: 30000,
              last_route: "mixed",
              last_direct_bytes: 1024,
              last_relay_bytes: 3072,
              last_rtt_ms: 42,
            },
          ],
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Up to date")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: /details/i }));
    expect(screen.getByText(/25% direct · 1\.0 KB/)).toBeInTheDocument();
  });

  it("shows never-synced devices with their connectivity state", async () => {
    mockListDevices.mockResolvedValue([
      {
        device_id: "dev-1",
        public_key: "peer-1",
        friendly_name: "Phone",
        label: "android",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: false,
        connectivity_state: "not_connected",
        session_path: null,
        session_rtt_ms: null,
      },
    ]);
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        peers: {
          total_peers: 0,
          selectable_peers: 0,
          peers_in_cooldown: 0,
          peers: [],
        },
      }),
    );

    renderPage();

    expect(await screen.findByText("Never synced")).toBeInTheDocument();
    expect(screen.getByText("Not connected")).toBeInTheDocument();
  });

  it("shows sync enabled from config while runtime status is still loading", async () => {
    let resolveStatus!: (status: {
      enabled: boolean;
      paired: boolean;
      peer_count: number;
    }) => void;
    mockGetStatus.mockReturnValue(
      new Promise((resolve) => {
        resolveStatus = resolve;
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(screen.getByRole("switch")).toBeChecked();
    });
    expect(screen.getByText("Sync Power Policy")).toBeInTheDocument();

    resolveStatus({ enabled: true, paired: true, peer_count: 2 });
  });

  it("hides sections 2-5 when sync disabled (shows overlay)", async () => {
    mockGetConfig.mockResolvedValue({ enabled: false });
    mockGetStatus.mockResolvedValue({
      enabled: false,
      paired: false,
      peer_count: 0,
    });

    renderPage();

    await waitFor(() => {
      expect(screen.getByRole("switch")).toBeInTheDocument();
    });

    await waitFor(() => {
      expect(screen.getByTestId("disabled-overlay")).toBeInTheDocument();
    });

    expect(screen.getByText("Disabled")).toBeInTheDocument();
    expect(screen.queryByText("Sync Power Policy")).not.toBeInTheDocument();
    expect(screen.queryByText("Devices")).not.toBeInTheDocument();
    expect(mockUpsertPresenceLease).not.toHaveBeenCalled();
  });

  it("keeps gated sections hidden until status reports sync enabled", async () => {
    mockGetConfig.mockResolvedValue({ enabled: false });
    mockGetStatus
      .mockResolvedValueOnce({ enabled: false, paired: false, peer_count: 0 })
      .mockResolvedValueOnce({ enabled: false, paired: false, peer_count: 0 })
      .mockResolvedValue({ enabled: true, paired: true, peer_count: 1 });

    renderPage();

    await waitFor(() => {
      expect(screen.getByTestId("disabled-overlay")).toBeInTheDocument();
    });

    await vi.advanceTimersByTimeAsync(3500);

    expect(screen.queryByText("Sync Power Policy")).not.toBeInTheDocument();
  });

  it("keeps the switch on from cached config before config refresh returns", async () => {
    window.localStorage.setItem("rua.deviceSync.enabled", "true");
    mockGetConfig.mockReturnValue(new Promise(() => {}));
    mockGetStatus.mockReturnValue(new Promise(() => {}));

    renderPage();

    expect(screen.getByRole("switch")).toBeChecked();
    expect(screen.queryByTestId("disabled-overlay")).not.toBeInTheDocument();
  });

  it("renders cached enabled content without blocking loading masks", () => {
    window.localStorage.setItem("rua.deviceSync.enabled", "true");
    mockGetConfig.mockReturnValue(new Promise(() => {}));
    mockGetPowerPolicy.mockReturnValue(new Promise(() => {}));
    mockGetConflictPolicy.mockReturnValue(new Promise(() => {}));
    mockGetPending.mockReturnValue(new Promise(() => {}));

    const { container } = renderPage();

    expect(screen.getByRole("switch")).toBeChecked();
    expect(screen.getByText("No device group yet")).toBeInTheDocument();
    expect(container.querySelector(".rua-loading-mask")).toBeNull();
  });

  it("power policy section renders after sync is enabled", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Sync Power Policy")).toBeInTheDocument();
    });

    expect(await screen.findByLabelText("Realtime")).toBeInTheDocument();
  });

  it("devices table renders device list", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Phone")).toBeInTheDocument();
    });

    expect(screen.getByText(/android/)).toBeInTheDocument();
    expect(screen.getByText("Connected")).toBeInTheDocument();
  });

  it("requires the device group password before removing a device", async () => {
    mockRemoveDevice.mockResolvedValue({
      removed: true,
      device_id: "dev-1",
      rotated_epoch: 2,
    });

    renderPage();

    const remove = await screen.findByTestId("remove-device-dev-1");
    fireEvent.click(remove);

    const passwordInput = await screen.findByLabelText("Device group password");
    expect(screen.getByText(/disconnected immediately/i)).toBeInTheDocument();

    // The confirm action stays disabled until a password is entered.
    const confirm = screen.getByRole("button", { name: "Remove" });
    expect(confirm).toBeDisabled();
    fireEvent.click(confirm);
    expect(mockRemoveDevice).not.toHaveBeenCalled();

    fireEvent.change(passwordInput, { target: { value: "correct horse" } });
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));

    await waitFor(() => {
      expect(mockRemoveDevice).toHaveBeenCalledWith("dev-1", "correct horse");
    });
  });

  it("toggles password visibility without losing the typed value", async () => {
    renderPage();

    fireEvent.click(await screen.findByTestId("remove-device-dev-1"));
    const password = await screen.findByLabelText("Device group password");
    expect(password).toHaveAttribute("type", "password");

    fireEvent.change(password, { target: { value: "correct horse" } });

    const toggle = screen.getByRole("button", { name: "Show password" });
    expect(toggle).toHaveAttribute("type", "button");
    expect(toggle).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(toggle);

    const revealed = screen.getByLabelText("Device group password");
    expect(revealed).toHaveAttribute("type", "text");
    expect(revealed).toHaveValue("correct horse");
    expect(revealed).toHaveFocus();
    expect(
      screen.getByRole("button", { name: "Hide password" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(mockRemoveDevice).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Hide password" }));

    const masked = screen.getByLabelText("Device group password");
    expect(masked).toHaveAttribute("type", "password");
    expect(masked).toHaveValue("correct horse");
    expect(
      screen.getByRole("button", { name: "Show password" }),
    ).toHaveAttribute("aria-pressed", "false");
  });

  it("surfaces a wrong device group password without claiming success", async () => {
    mockRemoveDevice.mockRejectedValue(
      new Error("device group password is incorrect"),
    );

    renderPage();

    fireEvent.click(await screen.findByTestId("remove-device-dev-1"));
    fireEvent.change(await screen.findByLabelText("Device group password"), {
      target: { value: "wrong" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));

    await waitFor(() => {
      expect(
        screen.getByText("device group password is incorrect"),
      ).toBeInTheDocument();
    });
    expect(mockToast.success).not.toHaveBeenCalled();
  });

  it("allows renaming the local device without showing remove", async () => {
    mockListDevices.mockResolvedValue([
      {
        device_id: "self",
        public_key: "peer-1",
        friendly_name: "This Mac",
        label: "desktop",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: true,
        connectivity_state: "connected",
      },
    ]);
    mockRenameDevice.mockResolvedValue({ renamed: true });

    renderPage();

    const edit = await screen.findByTestId("edit-device-self");
    expect(screen.queryByTestId("remove-device-self")).not.toBeInTheDocument();
    expect(screen.queryByText("Connected")).not.toBeInTheDocument();

    fireEvent.click(edit);
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(mockRenameDevice).toHaveBeenCalledWith("self", "This Mac");
    });
  });

  it("holds a sync_page lease for every remote device while the page is visible", async () => {
    mockListDevices.mockResolvedValue([
      {
        device_id: "self",
        public_key: "self-key",
        friendly_name: "This Mac",
        label: "desktop",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: true,
        connectivity_state: "connected",
        session_path: null,
        session_rtt_ms: null,
      },
      {
        device_id: "remote-2",
        public_key: "remote-2-key",
        friendly_name: "Tablet",
        label: "android",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: false,
        connectivity_state: "connecting",
        session_path: null,
        session_rtt_ms: null,
      },
      {
        device_id: "remote-1",
        public_key: "remote-1-key",
        friendly_name: "Phone",
        label: "android",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: false,
        connectivity_state: "not_connected",
        session_path: null,
        session_rtt_ms: null,
      },
    ]);

    const { unmount } = renderPage();

    await waitFor(() =>
      expect(mockUpsertPresenceLease).toHaveBeenCalledTimes(1),
    );
    const [leaseId, body] = mockUpsertPresenceLease.mock.calls[0];
    expect(body).toEqual({
      reason: "sync_page",
      device_ids: ["remote-1", "remote-2"],
      ttl_ms: 120000,
    });

    act(() => {
      vi.advanceTimersByTime(30000);
    });
    await waitFor(() =>
      expect(mockUpsertPresenceLease).toHaveBeenCalledTimes(2),
    );
    expect(mockUpsertPresenceLease.mock.calls[1][0]).toBe(leaseId);

    unmount();
    expect(mockReleasePresenceLease).toHaveBeenCalledWith(leaseId);
  });

  it("shows syncing while a manual sync runs and refreshes diagnostics and devices in place", async () => {
    let resolveSync!: (value: unknown) => void;
    mockTriggerSyncCycle.mockReturnValue(
      new Promise((resolve) => {
        resolveSync = resolve;
      }),
    );

    renderPage();
    await screen.findByText("Phone");
    const diagnosticsBefore = mockGetDiagnostics.mock.calls.length;

    fireEvent.click(screen.getByRole("button", { name: "Sync now" }));

    expect(
      await screen.findByRole("button", { name: "Syncing" }),
    ).toBeDisabled();

    await act(async () => {
      resolveSync({});
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(mockGetDiagnostics.mock.calls.length).toBeGreaterThan(
        diagnosticsBefore,
      );
    });
    expect(mockListDevices.mock.calls.length).toBeGreaterThan(1);
    expect(
      await screen.findByRole("button", { name: "Sync now" }),
    ).toBeInTheDocument();
  });

  it("keeps the existing three-state connectivity projection", async () => {
    mockListDevices.mockResolvedValue([
      {
        device_id: "connected",
        public_key: "connected-key",
        friendly_name: "Connected Device",
        label: "android",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: false,
        connectivity_state: "connected",
        session_path: "direct",
        session_rtt_ms: 5,
      },
      {
        device_id: "connecting",
        public_key: "connecting-key",
        friendly_name: "Connecting Device",
        label: "android",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: false,
        connectivity_state: "connecting",
        session_path: null,
        session_rtt_ms: null,
      },
      {
        device_id: "offline",
        public_key: "offline-key",
        friendly_name: "Offline Device",
        label: "android",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: false,
        connectivity_state: "not_connected",
        session_path: null,
        session_rtt_ms: null,
      },
    ]);

    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Connected")).toHaveClass("rua-tag--success");
      expect(screen.getByText("Connecting")).toHaveClass("rua-tag--warning");
      expect(screen.getByText("Not connected")).toHaveClass("rua-tag--default");
    });
  });

  it("devices section has Add Device button", async () => {
    renderPage();

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /add device/i }),
      ).toBeInTheDocument();
    });
  });

  it("requires the device group password before authorizing a new device", async () => {
    renderPage();

    fireEvent.click(await screen.findByRole("button", { name: /add device/i }));

    const password = await screen.findByLabelText("Password");
    expect(mockPairingInitiate).not.toHaveBeenCalled();
    expect(
      screen.getByRole("button", { name: "Start pairing" }),
    ).toBeDisabled();

    fireEvent.change(password, {
      target: { value: "correct horse battery staple" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Start pairing" }));

    expect(await screen.findByText("12345678")).toBeInTheDocument();
    expect(mockPairingInitiate).toHaveBeenCalledWith(
      "correct horse battery staple",
    );
  });

  it("shows finalizing state when pairing PIN is consumed before final commit", async () => {
    mockPairingStatus.mockResolvedValue({ status: "consumed" });

    renderPage();

    fireEvent.click(await screen.findByRole("button", { name: /add device/i }));

    fireEvent.change(await screen.findByLabelText("Password"), {
      target: { value: "correct horse battery staple" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Start pairing" }));

    expect(await screen.findByText("12345678")).toBeInTheDocument();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(2100);
    });

    await waitFor(() => {
      expect(mockPairingStatus).toHaveBeenCalled();
    });

    expect(
      await screen.findByText("Device connected. Finishing setup..."),
    ).toBeInTheDocument();
    expect(screen.queryByText("12345678")).not.toBeInTheDocument();
  });

  it("shows paired-but-initializing-sync while pairing finalization runs", async () => {
    mockGetStatus.mockResolvedValue({
      enabled: true,
      paired: true,
      peer_count: 2,
      pairing_finalization: {
        state: "finalizing",
        last_phase: "capture_full_export",
      },
    });

    renderPage();

    expect(
      await screen.findByText("Paired, initializing sync…"),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sync now" })).toBeDisabled();
    expect(
      screen.queryByRole("button", { name: "Retry initialization" }),
    ).toBeNull();
  });

  it("shows the failed finalization reason and retries sync initialization", async () => {
    mockGetStatus.mockResolvedValue({
      enabled: true,
      paired: true,
      peer_count: 2,
      pairing_finalization: {
        state: "failed",
        last_phase: "capture_full_export",
        last_error: "capture pre-pair Full Export state",
      },
    });

    renderPage();

    expect(
      await screen.findByText("Paired, but sync initialization failed"),
    ).toBeInTheDocument();
    // The banner carries the concrete failure reason plus the retry action.
    expect(
      screen.getByText("capture pre-pair Full Export state"),
    ).toBeInTheDocument();

    // A retry moves the server back to finalizing.
    mockGetStatus.mockResolvedValue({
      enabled: true,
      paired: true,
      peer_count: 2,
      pairing_finalization: { state: "finalizing" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Retry initialization" }),
    );

    await waitFor(() => {
      expect(mockPairingRetryFinalization).toHaveBeenCalledTimes(1);
    });
    expect(
      await screen.findByText("Paired, initializing sync…"),
    ).toBeInTheDocument();
  });

  it("asks the user to choose a merge direction when both devices have different networks", async () => {
    const needsDirection = Object.assign(new Error("choose a direction"), {
      reason: "needs-direction",
      local: { group_name: "Home", short_network_id: "aaaa1111" },
      peer: { group_name: "Office", short_network_id: "bbbb2222" },
    });
    mockPairingJoin.mockRejectedValue(needsDirection);
    mockPairingMergeDirection.mockResolvedValue({ device_public_key: "key" });

    renderPage();

    await openGroupMenu();
    fireEvent.click(
      await screen.findByRole("menuitem", { name: "Join a device group" }),
    );
    fireEvent.change(await screen.findByPlaceholderText("00000000"), {
      target: { value: "12345678" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue merge" }));

    expect(await screen.findByText("Home · aaaa1111")).toBeInTheDocument();
    expect(screen.getByText("Office · bbbb2222")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Target group password"), {
      target: { value: "keep me secret" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Merge networks" }));

    await waitFor(() => {
      expect(mockPairingMergeDirection).toHaveBeenCalledWith(
        "12345678",
        "keep_mine",
        "keep me secret",
      );
    });
  });

  it("keeps sync & conflicts collapsed even when conflicts exist", async () => {
    mockGetPending.mockResolvedValue({
      conflicts: makePendingConflicts(),
      count: 3,
    });
    mockGetDiagnostics.mockResolvedValue(
      makeDiagnostics({
        progress: {
          state: "needs_attention",
          is_caught_up: false,
          pending_inbound: 0,
          retryable_inbound: 0,
          dormant_inbound: 0,
          failed_inbound: 0,
          pending_conflicts: 3,
        },
      }),
    );

    renderPage();

    const section = await screen.findByRole("button", {
      name: /Sync & conflicts/,
    });
    await waitFor(() => expect(section).toHaveTextContent("3"));
    expect(section).toHaveAttribute("aria-expanded", "false");
    expect(await screen.findByText("Keep all newer")).not.toBeVisible();
  });

  it("navigates conflicts one at a time and always offers batch actions", async () => {
    mockGetPending.mockResolvedValue({
      conflicts: makePendingConflicts(),
      count: 3,
    });

    renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: /Sync & conflicts/ }),
    );

    expect((await screen.findAllByText("1 / 3")).length).toBeGreaterThan(0);
    expect(
      screen.getByRole("button", { name: "Keep all newer" }),
    ).toBeVisible();
    expect(
      screen.getByRole("button", { name: "Keep all local" }),
    ).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Next ›" }));
    expect(screen.getAllByText("2 / 3").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "‹ Previous" }));
    expect(screen.getAllByText("1 / 3").length).toBeGreaterThan(0);
  });

  it("keeps the selected version for a single conflict", async () => {
    mockGetPending.mockResolvedValue({
      conflicts: makePendingConflicts(),
      count: 3,
    });

    renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: /Sync & conflicts/ }),
    );
    fireEvent.click(
      await screen.findByRole("button", { name: "Keep this version" }),
    );

    await waitFor(() => {
      expect(mockResolveConflict).toHaveBeenCalledWith(
        "conflict-0",
        "remote version 0",
      );
    });
  });

  it("resolves every conflict with the newer version in one batch", async () => {
    mockGetPending.mockResolvedValue({
      conflicts: makePendingConflicts(),
      count: 3,
    });

    renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: /Sync & conflicts/ }),
    );
    fireEvent.click(
      await screen.findByRole("button", { name: "Keep all newer" }),
    );

    await waitFor(() => {
      expect(mockResolveConflict).toHaveBeenCalledTimes(3);
    });
    expect(mockResolveConflict).toHaveBeenCalledWith(
      "conflict-0",
      "remote version 0",
    );
    expect(mockResolveConflict).toHaveBeenCalledWith(
      "conflict-1",
      "remote version 1",
    );
    expect(mockResolveConflict).toHaveBeenCalledWith(
      "conflict-2",
      "remote version 2",
    );
  });

  it("shows device names instead of ids on conflict cards", async () => {
    const now = Date.now();
    mockListDevices.mockResolvedValue([
      {
        device_id: "0000000000000001",
        public_key: "self-key",
        friendly_name: "MacBook Pro",
        label: "desktop",
        added_at_ms: now,
        last_seen_ms: now,
        is_self: true,
        connectivity_state: "connected",
      },
      {
        device_id: "0000000000000042",
        public_key: "phone-key",
        friendly_name: "iPhone 15",
        label: "android",
        added_at_ms: now,
        last_seen_ms: now,
        is_self: false,
        connectivity_state: "connected",
      },
    ]);
    mockGetPending.mockResolvedValue({
      conflicts: [
        {
          id: "conflict-named",
          live_path: "chats/demo/title",
          record_id: "record-named",
          winner_text: "remote version",
          loser_text: "local version",
          created_at_ms: now,
          domain: "chats",
          winner_hlc: {
            wall_ms: now,
            counter: 0,
            device_id: [0, 0, 0, 0, 0, 0, 0, 0x42],
          },
        },
      ],
      count: 1,
    });

    renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: /Sync & conflicts/ }),
    );

    expect((await screen.findAllByText("iPhone 15")).length).toBeGreaterThan(0);
    expect(await screen.findByText("MacBook Pro · 本机")).toBeInTheDocument();
    expect(screen.queryByText(/未知设备/)).not.toBeInTheDocument();
  });

  it("keeps editing and shows an error when renaming fails", async () => {
    mockListDevices.mockResolvedValue([
      {
        device_id: "self",
        public_key: "peer-1",
        friendly_name: "This Mac",
        label: "desktop",
        added_at_ms: Date.now(),
        last_seen_ms: Date.now(),
        is_self: true,
        connectivity_state: "connected",
      },
    ]);
    mockRenameDevice.mockRejectedValue(new Error("unknown device"));

    renderPage();

    fireEvent.click(await screen.findByTestId("edit-device-self"));
    fireEvent.change(screen.getByDisplayValue("This Mac"), {
      target: { value: "New Name" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(mockRenameDevice).toHaveBeenCalledWith("self", "New Name");
      expect(mockToast.error).toHaveBeenCalledWith("unknown device");
    });
    expect(mockToast.success).not.toHaveBeenCalled();
    expect(screen.getByDisplayValue("New Name")).toBeInTheDocument();
  });

  it("reloads the device list after a successful rename", async () => {
    const selfDevice = (friendlyName: string) => ({
      device_id: "self",
      public_key: "peer-1",
      friendly_name: friendlyName,
      label: "desktop",
      added_at_ms: Date.now(),
      last_seen_ms: Date.now(),
      is_self: true,
      connectivity_state: "connected",
    });
    let storedName = "This Mac";
    mockListDevices.mockImplementation(async () => [selfDevice(storedName)]);
    mockRenameDevice.mockImplementation(async (_id: string, name: string) => {
      storedName = name;
      return { renamed: true };
    });

    renderPage();

    fireEvent.click(await screen.findByTestId("edit-device-self"));
    fireEvent.change(screen.getByDisplayValue("This Mac"), {
      target: { value: "Renamed Mac" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText("Renamed Mac")).toBeInTheDocument();
    expect(mockRenameDevice).toHaveBeenCalledWith("self", "Renamed Mac");
    expect(mockToast.success).toHaveBeenCalledWith("Device renamed");
  });

  describe("Device group onboarding wizard", () => {
    function mockCreatableGroup() {
      let group: {
        name: string;
        short_network_id: string;
        active_epoch: number;
      } | null = null;
      mockGetConfig.mockImplementation(async () => ({
        enabled: true,
        device_group: group,
      }));
      mockCreateNetwork.mockImplementation(async () => {
        group = {
          name: "Home devices",
          short_network_id: "7f3a2c",
          active_epoch: 1,
        };
        return {
          enabled: true,
          created: true,
          namespace_id: "ns-1",
          device_group: group,
        };
      });
    }

    async function findWizard() {
      return within(await screen.findByRole("dialog"));
    }

    function wizard() {
      return within(screen.getByRole("dialog"));
    }

    async function openCreateStep() {
      const w = await findWizard();
      fireEvent.click(w.getByRole("button", { name: "Create a device group" }));
    }

    async function createGroup(password = "correct horse battery staple") {
      await openCreateStep();
      fireEvent.change(wizard().getByLabelText("Group name"), {
        target: { value: "Home devices" },
      });
      fireEvent.change(wizard().getByLabelText("Password"), {
        target: { value: password },
      });
      fireEvent.change(wizard().getByLabelText("Confirm password"), {
        target: { value: password },
      });
      fireEvent.click(
        wizard().getByRole("button", { name: "Create a device group" }),
      );
    }

    it("offers create or join when no device group exists", async () => {
      mockGetConfig.mockResolvedValue({ enabled: true, device_group: null });
      renderPage();

      const w = await findWizard();
      expect(
        w.getByRole("button", { name: "Create a device group" }),
      ).toBeInTheDocument();
      expect(
        w.getByRole("button", { name: "Join a device group" }),
      ).toBeInTheDocument();
      expect(screen.queryByLabelText("Group name")).not.toBeInTheDocument();

      fireEvent.click(w.getByRole("button", { name: "Join a device group" }));
      expect(
        await screen.findByPlaceholderText("00000000"),
      ).toBeInTheDocument();
    });

    it("rejects a weak password before calling the API", async () => {
      mockGetConfig.mockResolvedValue({ enabled: true, device_group: null });
      renderPage();
      await openCreateStep();
      fireEvent.change(wizard().getByLabelText("Group name"), {
        target: { value: "Home devices" },
      });
      fireEvent.change(wizard().getByLabelText("Password"), {
        target: { value: "password" },
      });
      fireEvent.change(wizard().getByLabelText("Confirm password"), {
        target: { value: "password" },
      });

      expect(wizard().getByTestId("password-strength")).toHaveAttribute(
        "data-strength",
        "weak",
      );
      expect(
        wizard().getByRole("button", { name: "Create a device group" }),
      ).toBeDisabled();
      expect(mockCreateNetwork).not.toHaveBeenCalled();
    });

    it("rejects mismatched passwords before calling the API", async () => {
      mockGetConfig.mockResolvedValue({ enabled: true, device_group: null });
      renderPage();
      await openCreateStep();
      fireEvent.change(wizard().getByLabelText("Group name"), {
        target: { value: "Home devices" },
      });
      fireEvent.change(wizard().getByLabelText("Password"), {
        target: { value: "correct horse battery staple" },
      });
      fireEvent.change(wizard().getByLabelText("Confirm password"), {
        target: { value: "correct horse battery stapl" },
      });

      expect(
        await wizard().findByText("The two passwords do not match"),
      ).toBeInTheDocument();
      expect(
        wizard().getByRole("button", { name: "Create a device group" }),
      ).toBeDisabled();
      expect(mockCreateNetwork).not.toHaveBeenCalled();
    });

    it("masks the created password, reveals it on demand, and requires saving it", async () => {
      mockCreatableGroup();
      renderPage();
      await createGroup();
      const w = wizard();

      await waitFor(() => {
        expect(mockCreateNetwork).toHaveBeenCalledWith({
          group_name: "Home devices",
          password: "correct horse battery staple",
          password_confirm: "correct horse battery staple",
        });
      });

      const credential = await w.findByTestId("credential-password");
      expect(credential).toHaveTextContent("••••••••");
      expect(
        w.queryByText("correct horse battery staple"),
      ).not.toBeInTheDocument();
      expect(w.getByText(/If you lose this password/)).toBeInTheDocument();

      const done = w.getByRole("button", { name: "Done" });
      expect(done).toBeDisabled();
      fireEvent.click(w.getByLabelText("I have saved it"));
      expect(done).not.toBeDisabled();

      fireEvent.click(w.getByRole("button", { name: "Show" }));
      expect(w.getByTestId("credential-password")).toHaveTextContent(
        "correct horse battery staple",
      );

      fireEvent.click(w.getByRole("button", { name: "Done" }));
      await waitFor(() => {
        expect(screen.getByText("7f3a2c")).toBeInTheDocument();
      });
    });

    it("toggles the creation password fields between masked and visible", async () => {
      mockGetConfig.mockResolvedValue({ enabled: true, device_group: null });
      renderPage();

      await openCreateStep();
      const password = wizard().getByLabelText("Password");
      expect(password).toHaveAttribute("type", "password");
      expect(wizard().getByLabelText("Confirm password")).toHaveAttribute(
        "type",
        "password",
      );

      fireEvent.change(password, { target: { value: "correct horse" } });
      const toggles = wizard().getAllByRole("button", {
        name: "Show password",
      });
      expect(toggles).toHaveLength(2);
      fireEvent.click(toggles[0]);

      expect(wizard().getByLabelText("Password")).toHaveAttribute(
        "type",
        "text",
      );
      expect(wizard().getByLabelText("Password")).toHaveValue("correct horse");
      expect(wizard().getByLabelText("Confirm password")).toHaveAttribute(
        "type",
        "password",
      );

      fireEvent.click(wizard().getByRole("button", { name: "Hide password" }));
      expect(wizard().getByLabelText("Password")).toHaveAttribute(
        "type",
        "password",
      );
      expect(wizard().getByLabelText("Password")).toHaveValue("correct horse");
    });

    it("renders the group card with both device actions and no password input", async () => {
      renderPage();

      expect(await screen.findByText("Home devices")).toBeInTheDocument();
      expect(screen.getByText("7f3a2c")).toBeInTheDocument();
      expect(screen.queryByText(/epoch/i)).not.toBeInTheDocument();
      expect(screen.queryByLabelText("Group name")).not.toBeInTheDocument();
      expect(document.querySelectorAll('input[type="password"]')).toHaveLength(
        0,
      );
      await openGroupMenu();
      expect(
        screen.getByRole("menuitem", { name: "Join a device group" }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: /add device/i }),
      ).toBeInTheDocument();
    });

    it("warns that joining merges the device group before showing the pairing code", async () => {
      renderPage();

      await openGroupMenu();
      fireEvent.click(
        await screen.findByRole("menuitem", { name: "Join a device group" }),
      );
      const warning = await screen.findByTestId("merge-warning");
      expect(warning).toHaveTextContent("Home devices");
      expect(warning).toHaveTextContent(/merges the two device groups/i);
      expect(
        screen.getByRole("button", { name: "Continue merge" }),
      ).toBeInTheDocument();
      expect(screen.getByPlaceholderText("00000000")).toBeInTheDocument();
    });

    it("resets the group and requires acknowledging the new password", async () => {
      const newPassword = "a brand new group passphrase with several words";
      mockResetNetwork.mockResolvedValue({
        reset: true,
        enabled: true,
        namespace_id: "ns-2",
        active_epoch: 1,
        device_group: {
          name: "New home",
          short_network_id: "aa11bb",
          active_epoch: 1,
        },
      });
      renderPage();

      await openGroupMenu();
      fireEvent.click(
        await screen.findByRole("menuitem", { name: "Reset device group" }),
      );
      fireEvent.change(screen.getByLabelText("New group name"), {
        target: { value: "New home" },
      });
      fireEvent.change(screen.getByLabelText("New group password"), {
        target: { value: newPassword },
      });
      fireEvent.change(screen.getByLabelText("Confirm new password"), {
        target: { value: newPassword },
      });
      fireEvent.click(
        screen.getByRole("button", { name: "Reset and re-encrypt" }),
      );

      await waitFor(() => {
        expect(mockResetNetwork).toHaveBeenCalledWith({
          group_name: "New home",
          password: newPassword,
          password_confirm: newPassword,
        });
      });
      expect(await screen.findByText("New home")).toBeInTheDocument();
      expect(screen.getByText("aa11bb")).toBeInTheDocument();

      const acknowledge = screen.getByTestId("reset-acknowledge");
      expect(acknowledge).toBeDisabled();
      fireEvent.click(screen.getByLabelText("I have saved the new password"));
      expect(acknowledge).not.toBeDisabled();
    });

    it("requires the password before leaving the group", async () => {
      mockLeaveGroup.mockResolvedValue({
        left: true,
        rotated_epoch: 2,
        members_remaining: 1,
      });
      renderPage();

      await openGroupMenu();
      fireEvent.click(
        await screen.findByRole("menuitem", { name: "Leave device group" }),
      );
      expect(
        screen.getByRole("button", { name: "Leave group" }),
      ).toBeDisabled();
      expect(mockLeaveGroup).not.toHaveBeenCalled();

      fireEvent.change(screen.getByLabelText("Device group password"), {
        target: { value: "correct horse battery staple" },
      });
      mockGetConfig.mockResolvedValue({ enabled: false, device_group: null });
      fireEvent.click(screen.getByRole("button", { name: "Leave group" }));

      await waitFor(() => {
        expect(mockLeaveGroup).toHaveBeenCalledWith(
          "correct horse battery staple",
        );
      });
      expect(await screen.findByTestId("disabled-overlay")).toBeInTheDocument();
    });
  });
});
