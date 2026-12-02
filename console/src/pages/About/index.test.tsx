import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const desktopMock = vi.hoisted(() => ({
  getStatus: vi.fn(),
  getUpdateStatus: vi.fn(),
  checkUpdate: vi.fn(),
  installUpdate: vi.fn(),
  installCli: vi.fn(),
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("@/api/modules/desktopTools", () => ({
  getDesktopInstallStatus: desktopMock.getStatus,
  getDesktopUpdateStatus: desktopMock.getUpdateStatus,
  checkDesktopUpdate: desktopMock.checkUpdate,
  installDesktopUpdate: desktopMock.installUpdate,
  installDesktopCommandLineTool: desktopMock.installCli,
}));

vi.mock("@/ui/Toast", () => ({
  default: {
    success: vi.fn(),
    error: vi.fn(),
  },
}));

import AboutPage from "./index";

const installStatus = {
  platform: "macos",
  cliPath: "/Users/test/.local/bin/rua",
  cliInstalled: false,
  cliConflict: false,
};

describe("AboutPage", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    desktopMock.getStatus.mockResolvedValue(installStatus);
    desktopMock.getUpdateStatus.mockResolvedValue({
      phase: "idle",
      currentVersion: "0.1.0",
      availableVersion: null,
      body: null,
      downloaded: 0,
      total: null,
      error: null,
    });
    desktopMock.checkUpdate.mockResolvedValue({
      phase: "available",
      currentVersion: "0.1.0",
      availableVersion: "0.2.0",
      body: "Release notes",
      downloaded: 0,
      total: null,
      error: null,
    });
    desktopMock.installUpdate.mockResolvedValue(undefined);
    desktopMock.installCli.mockResolvedValue({
      ...installStatus,
      cliInstalled: true,
    });
  });

  it("shows execution-device installation status without legacy migration", async () => {
    render(<AboutPage />);

    expect(await screen.findByText("desktop.cliTitle")).toBeVisible();
    expect(screen.getByText("/Users/test/.local/bin/rua")).toBeVisible();
    expect(screen.queryByText("desktop.legacyTitle")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "desktop.migrate" }),
    ).not.toBeInTheDocument();
  });

  it("installs the packaged command-line tool explicitly", async () => {
    render(<AboutPage />);

    fireEvent.click(
      await screen.findByRole("button", { name: "desktop.installCli" }),
    );

    await waitFor(() => expect(desktopMock.installCli).toHaveBeenCalledOnce());
    expect(
      await screen.findByRole("button", { name: "desktop.installed" }),
    ).toBeDisabled();
  });

  it("checks and installs a signed Desktop update explicitly", async () => {
    render(<AboutPage />);

    fireEvent.click(
      await screen.findByRole("button", {
        name: "desktop.checkForUpdates",
      }),
    );
    await waitFor(() => expect(desktopMock.checkUpdate).toHaveBeenCalledOnce());

    fireEvent.click(
      await screen.findByRole("button", { name: "desktop.installUpdate" }),
    );
    await waitFor(() =>
      expect(desktopMock.installUpdate).toHaveBeenCalledOnce(),
    );
  });

  it("exposes CLI installation and updates in an ordinary browser", async () => {
    render(<AboutPage />);
    expect(
      await screen.findByRole("button", { name: "desktop.installCli" }),
    ).toBeEnabled();
    expect(
      screen.getByRole("button", { name: "desktop.checkForUpdates" }),
    ).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "desktop.installCli" }));
    await waitFor(() => expect(desktopMock.installCli).toHaveBeenCalledOnce());
  });
});
