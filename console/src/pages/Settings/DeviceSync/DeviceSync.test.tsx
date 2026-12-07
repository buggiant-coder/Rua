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
const mockExportNetworkSecretBackup = vi.fn();
const mockPairingInitiate = vi.fn();
const mockPairingCancel = vi.fn();
const mockPairingStatus = vi.fn();
const mockPairingJoin = vi.fn();
const mockPairingMergeDirection = vi.fn();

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
    mockExportNetworkSecretBackup.mockReset();
    mockPairingInitiate.mockReset();
    mockPairingCancel.mockReset();
    mockPairingStatus.mockReset();
    mockPairingJoin.mockReset();
    mockPairingMergeDirection.mockReset();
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
    mockGetConflictPolicy.mockResolvedValue({ policy: "silent" });
  });

  it("renders all 5 sections when sync enabled", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByRole("switch")).toBeInTheDocument();
    });

    await waitFor(() => {
      expect(screen.getByText("Sync Power Policy")).toBeInTheDocument();
      expect(screen.getByText("Devices")).toBeInTheDocument();
      expect(screen.getByText("Conflict Policy")).toBeInTheDocument();
      expect(screen.getByText("Sync Conflicts")).toBeInTheDocument();
    });
  });

  it("renders sync progress while using Device Session route stats for each Device", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Up to date")).toBeInTheDocument();
      expect(screen.getByText("本设备当前已补全")).toBeInTheDocument();
      expect(screen.queryByText("所有设备已同步完成")).not.toBeInTheDocument();
      expect(screen.getAllByText("Direct").length).toBeGreaterThan(0);
      expect(screen.getByText("Relay")).toBeInTheDocument();
      expect(screen.getByText("Direct ratio")).toBeInTheDocument();
      expect(screen.getByText(/3 received \/ 1 sent/)).toBeInTheDocument();
      expect(
        screen.getByText(/3.0 KB direct \/ 3.0 KB total/),
      ).toBeInTheDocument();
      expect(screen.getByText(/77 ms RTT/)).toBeInTheDocument();
    });
  });

  it("renders applying changes when transfer finished but inbound apply is pending", async () => {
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
      expect(screen.getByText(/3 pending/)).toBeInTheDocument();
      expect(screen.getByText(/0 waiting for content/)).toBeInTheDocument();
      expect(screen.getByText(/0 failed, 0 conflicts/)).toBeInTheDocument();
    });
  });

  it("renders waiting for content separately from pending apply work", async () => {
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
      expect(screen.getByText(/0 pending/)).toBeInTheDocument();
      expect(screen.getByText(/328 waiting for content/)).toBeInTheDocument();
    });
  });

  it("renders needs attention for failed inbound work and conflicts", async () => {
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
        transport: {
          last_cycle: {
            completed_at_ms: Date.now(),
            peer_node_id: "peer-1",
            status: "failure",
            error: "peer unreachable",
            events_received: 0,
            events_sent: 0,
            connect_ms: 0,
            process_ms: 0,
            duration_ms: 30000,
            route: "unknown",
            direct_tx_bytes: 0,
            direct_rx_bytes: 0,
            relay_tx_bytes: 0,
            relay_rx_bytes: 0,
          },
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Needs attention")).toBeInTheDocument();
      expect(screen.getByText(/1 failed, 2 conflicts/)).toBeInTheDocument();
      expect(screen.getByText("Not measured")).toBeInTheDocument();
    });
  });

  it("renders peer unavailability as waiting while the local device is caught up", async () => {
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
        transport: {
          last_cycle: {
            completed_at_ms: Date.now(),
            peer_node_id: "peer-1",
            status: "failure",
            error: "peer unreachable: connection refused",
            failure_kind: "peer_unavailable",
            events_received: 0,
            events_sent: 0,
            connect_ms: 0,
            process_ms: 0,
            duration_ms: 30000,
            route: "unknown",
            direct_tx_bytes: 0,
            direct_rx_bytes: 0,
            relay_tx_bytes: 0,
            relay_rx_bytes: 0,
          },
        },
      }),
    );

    renderPage();

    await waitFor(() => {
      expect(
        screen.getByText("Waiting for another device"),
      ).toBeInTheDocument();
      expect(screen.queryByText("Needs attention")).not.toBeInTheDocument();
      expect(
        screen.getByText(/本设备当前已补全，正在等待其他设备上线/),
      ).toBeInTheDocument();
    });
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
      expect(screen.getByText("Not paired")).toBeInTheDocument();
      expect(screen.queryByText("Needs attention")).not.toBeInTheDocument();
    });
  });

  it("renders mixed route and direct-heavy traffic ratio", async () => {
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
      expect(screen.getAllByText("Mixed").length).toBeGreaterThan(0);
      expect(screen.getByText("25%")).toBeInTheDocument();
      expect(
        screen.getByText(/1.0 KB direct \/ 4.0 KB total/),
      ).toBeInTheDocument();
    });
  });

  it("renders never-synced devices as not measured", async () => {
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
        transport: {
          rolling: {
            cycles: 0,
            failures: 0,
            events_received: 0,
            events_sent: 0,
            direct_tx_bytes: 0,
            direct_rx_bytes: 0,
            relay_tx_bytes: 0,
            relay_rx_bytes: 0,
          },
          last_cycle: undefined,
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
      expect(screen.getAllByText("Not measured").length).toBeGreaterThan(0);
      expect(screen.getByText("Never synced")).toBeInTheDocument();
      expect(
        screen.getByText("actual path not measured yet"),
      ).toBeInTheDocument();
    });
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

  it("renders cached enabled page content without blocking loading masks", () => {
    window.localStorage.setItem("rua.deviceSync.enabled", "true");
    mockGetConfig.mockReturnValue(new Promise(() => {}));
    mockGetStatus.mockReturnValue(new Promise(() => {}));
    mockGetPowerPolicy.mockReturnValue(new Promise(() => {}));
    mockListDevices.mockReturnValue(new Promise(() => {}));
    mockGetRecent.mockReturnValue(new Promise(() => {}));
    mockGetConflictPolicy.mockReturnValue(new Promise(() => {}));

    const { container } = renderPage();

    expect(screen.getByRole("switch")).toBeChecked();
    expect(screen.getByText("Sync Power Policy")).toBeInTheDocument();
    expect(screen.getByText("Devices")).toBeInTheDocument();
    expect(screen.getByText("Conflict Policy")).toBeInTheDocument();
    expect(screen.getByText("Sync Conflicts")).toBeInTheDocument();
    expect(container.querySelector(".rua-loading-mask")).toBeNull();
  });

  it("power policy section renders after sync is enabled", async () => {
    renderPage();

    await waitFor(() => {
      expect(screen.getByText("Sync Power Policy")).toBeInTheDocument();
    });

    expect(await screen.findByText(/mobile-apk/)).toBeInTheDocument();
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
    expect(
      screen.getByText(/a new Content Key is generated/i),
    ).toBeInTheDocument();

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

  it("refresh only reloads devices without touching the sync_page lease", async () => {
    renderPage();

    await waitFor(() =>
      expect(mockUpsertPresenceLease).toHaveBeenCalledTimes(1),
    );
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));

    await waitFor(() => expect(mockListDevices).toHaveBeenCalledTimes(2));
    await act(async () => {
      await Promise.resolve();
    });
    expect(mockUpsertPresenceLease).toHaveBeenCalledTimes(1);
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

  it("asks the user to choose a merge direction when both devices have different networks", async () => {
    const needsDirection = Object.assign(new Error("choose a direction"), {
      reason: "needs-direction",
      local: { group_name: "Home", short_network_id: "aaaa1111" },
      peer: { group_name: "Office", short_network_id: "bbbb2222" },
    });
    mockPairingJoin.mockRejectedValue(needsDirection);
    mockPairingMergeDirection.mockResolvedValue({ device_public_key: "key" });

    renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: "Join a device group" }),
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

  it("conflicts table shows 24h hint", async () => {
    renderPage();

    await waitFor(() => {
      expect(
        screen.getByText("Showing conflicts from the last 24 hours."),
      ).toBeInTheDocument();
    });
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
    mockListDevices
      .mockResolvedValueOnce([selfDevice("This Mac")])
      .mockResolvedValueOnce([selfDevice("Renamed Mac")]);
    mockRenameDevice.mockResolvedValue({ renamed: true });

    renderPage();

    fireEvent.click(await screen.findByTestId("edit-device-self"));
    fireEvent.change(screen.getByDisplayValue("This Mac"), {
      target: { value: "Renamed Mac" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText("Renamed Mac")).toBeInTheDocument();
    expect(mockRenameDevice).toHaveBeenCalledWith("self", "Renamed Mac");
    expect(mockToast.success).toHaveBeenCalledWith("Device renamed");
    expect(mockListDevices).toHaveBeenCalledTimes(2);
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
        expect(screen.getByText(/7f3a2c · 1 device/)).toBeInTheDocument();
      });
    });

    it("renders the group card with both device actions and no password input", async () => {
      renderPage();

      expect(await screen.findByText("Home devices")).toBeInTheDocument();
      expect(screen.getByText(/7f3a2c · 1 device/)).toBeInTheDocument();
      expect(screen.queryByText(/epoch/i)).not.toBeInTheDocument();
      expect(screen.queryByLabelText("Group name")).not.toBeInTheDocument();
      expect(
        document.querySelectorAll('input[type="password"]'),
      ).toHaveLength(0);
      expect(
        screen.getByRole("button", { name: "Join a device group" }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: /add device/i }),
      ).toBeInTheDocument();
    });

    it("warns that joining merges the device group before showing the pairing code", async () => {
      renderPage();

      fireEvent.click(
        await screen.findByRole("button", { name: "Join a device group" }),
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

      fireEvent.click(
        await screen.findByRole("button", { name: "Reset device group" }),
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
      expect(screen.getByText(/aa11bb · /)).toBeInTheDocument();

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

      fireEvent.click(
        await screen.findByRole("button", { name: "Leave device group" }),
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
