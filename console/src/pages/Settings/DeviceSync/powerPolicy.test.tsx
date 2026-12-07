import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router-dom";

import DeviceSyncPage from "./index";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (
      _key: string,
      fallback?: string | Record<string, unknown>,
      values?: Record<string, unknown>,
    ) => {
      if (typeof fallback === "string") {
        return fallback.replace(/\{\{(\w+)\}\}/g, (_match, name: string) =>
          String(values?.[name] ?? ""),
        );
      }
      if (typeof fallback === "object" && values === undefined) return _key;
      return _key;
    },
  }),
}));

const mockGetStatus = vi.fn();
const mockGetConfig = vi.fn();
const mockTriggerSyncCycle = vi.fn();
const mockGetPowerPolicy = vi.fn();
const mockUpdatePowerPolicy = vi.fn();
const mockListDevices = vi.fn();
const mockGetRecent = vi.fn();
const mockGetConflictPolicy = vi.fn();

vi.mock("../../../api/modules/sync", () => ({
  syncApi: {
    getConfig: () => mockGetConfig(),
    getStatus: () => mockGetStatus(),
    triggerSyncCycle: () => mockTriggerSyncCycle(),
    getPowerPolicy: () => mockGetPowerPolicy(),
    updatePowerPolicy: (policy: unknown) => mockUpdatePowerPolicy(policy),
  },
  devicesApi: {
    listDevices: () => mockListDevices(),
    removeDevice: vi.fn(),
    renameDevice: vi.fn(),
  },
  conflictsApi: {
    getRecent: () => mockGetRecent(),
  },
  conflictPolicyApi: {
    get: () => mockGetConflictPolicy(),
    set: vi.fn(),
  },
  pairingApi: {
    initiate: vi.fn(),
    cancel: vi.fn(),
    status: vi.fn(),
  },
}));

vi.mock("../../../api", () => ({
  default: {
    exportNetworkSecretBackup: vi.fn(),
    renderNetworkSecretBackupQr: vi
      .fn()
      .mockResolvedValue({ svg: "<svg></svg>" }),
  },
}));

const desktopRealtimePolicy = {
  host_profile: "desktop",
  stored_policy: null,
  effective_policy: {
    mode: "realtime",
    periodic_interval_secs: 600,
    background_flush_grace_secs: 0,
    allow_background_runtime: true,
    allow_background_scheduled_sync: true,
  },
};

const desktopBalancedPolicy = {
  host_profile: "desktop",
  stored_policy: { mode: "balanced" },
  effective_policy: {
    mode: "balanced",
    periodic_interval_secs: 600,
    background_flush_grace_secs: 0,
    allow_background_runtime: true,
    allow_background_scheduled_sync: true,
  },
};

const mobilePowerSaverPolicy = {
  host_profile: "mobile-apk",
  stored_policy: { mode: "power_saver" },
  effective_policy: {
    mode: "power_saver",
    periodic_interval_secs: 600,
    background_flush_grace_secs: 60,
    allow_background_runtime: false,
    allow_background_scheduled_sync: false,
  },
};

function renderPage() {
  return render(
    <MemoryRouter initialEntries={["/settings/device-sync"]}>
      <DeviceSyncPage />
    </MemoryRouter>,
  );
}

async function openAdvancedSettings() {
  fireEvent.click(
    await screen.findByRole("button", { name: "Advanced settings" }),
  );
}

describe("DeviceSyncPage power policy", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    window.localStorage.clear();
    mockGetConfig.mockResolvedValue({ enabled: true });
    mockGetStatus.mockResolvedValue({
      enabled: true,
      paired: true,
      peer_count: 1,
    });
    mockListDevices.mockResolvedValue([]);
    mockGetRecent.mockResolvedValue({ conflicts: [], count: 0 });
    mockGetConflictPolicy.mockResolvedValue({ policy: "silent" });
    mockGetPowerPolicy.mockResolvedValue(desktopRealtimePolicy);
  });

  it("renders only power saver and realtime presets on desktop", async () => {
    renderPage();
    await openAdvancedSettings();

    expect(await screen.findByLabelText("Realtime")).toBeChecked();
    expect(screen.getByLabelText("Power Saver")).toBeInTheDocument();
    expect(screen.queryByLabelText("Balanced")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Custom")).not.toBeInTheDocument();
    expect(
      screen.getByText("Keeps devices connected · Runs in background", {
        exact: true,
      }),
    ).toBeInTheDocument();
  });

  it("renders three presets on mobile and defaults to power saver", async () => {
    mockGetPowerPolicy.mockResolvedValue(mobilePowerSaverPolicy);

    renderPage();
    await openAdvancedSettings();

    expect(await screen.findByLabelText("Power Saver")).toBeChecked();
    expect(screen.getByLabelText("Balanced")).toBeInTheDocument();
    expect(screen.getByLabelText("Realtime")).toBeInTheDocument();
    expect(screen.queryByLabelText("Custom")).not.toBeInTheDocument();
    expect(
      screen.getByText(
        "Syncs every 10 minutes · Disconnects from devices after 1 minute idle",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "Syncs every 10 minutes · Keeps devices connected · Allows scheduled background sync",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "Keeps devices connected · Runs in background · Never sleeps",
      ),
    ).toBeInTheDocument();
  });

  it("shows a stored desktop balanced policy as realtime and writes realtime", async () => {
    mockGetPowerPolicy.mockResolvedValue(desktopBalancedPolicy);
    mockUpdatePowerPolicy.mockResolvedValue(desktopRealtimePolicy);

    renderPage();
    await openAdvancedSettings();

    expect(await screen.findByLabelText("Realtime")).toBeChecked();
    expect(screen.queryByLabelText("Balanced")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Save policy" }));

    await waitFor(() => {
      expect(mockUpdatePowerPolicy).toHaveBeenCalledWith({ mode: "realtime" });
    });
  });

  it("saves the selected preset for the host", async () => {
    mockGetPowerPolicy.mockResolvedValue(mobilePowerSaverPolicy);
    mockUpdatePowerPolicy.mockResolvedValue({
      ...mobilePowerSaverPolicy,
      stored_policy: { mode: "balanced" },
      effective_policy: {
        ...mobilePowerSaverPolicy.effective_policy,
        mode: "balanced",
        allow_background_scheduled_sync: true,
      },
    });

    renderPage();
    await openAdvancedSettings();

    fireEvent.click(await screen.findByLabelText("Balanced"));
    fireEvent.click(screen.getByRole("button", { name: "Save policy" }));

    await waitFor(() => {
      expect(mockUpdatePowerPolicy).toHaveBeenCalledWith({ mode: "balanced" });
    });
    expect(await screen.findByLabelText("Balanced")).toBeChecked();
  });
});
