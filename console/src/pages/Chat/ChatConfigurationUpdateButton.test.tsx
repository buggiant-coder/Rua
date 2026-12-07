import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ChatConfigurationUpdateButton } from "./ChatConfigurationUpdateButton";

const api = vi.hoisted(() => ({
  updateConfiguration: vi.fn(),
}));
vi.mock("@/api/modules/conversation", () => ({ conversationApi: api }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
const target = { scope: "project" as const, projectId: "my-project" };

describe("ChatConfigurationUpdateButton", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.updateConfiguration.mockResolvedValue({ config_revision: 2 });
  });

  it("saves the complete configuration in one operation without a preview step", async () => {
    const onApplied = vi.fn();
    render(
      <ChatConfigurationUpdateButton
        target={target}
        chatId="chat"
        onApplied={onApplied}
      />,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "tools.selectionPolicy.updateChat" }),
    );
    await waitFor(() =>
      expect(api.updateConfiguration).toHaveBeenCalledWith("chat"),
    );
    expect(onApplied).toHaveBeenCalledOnce();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("reports a failed save and leaves recovery to authoritative reload", async () => {
    api.updateConfiguration.mockRejectedValue(new Error("save timed out"));
    const onApplied = vi.fn();
    render(
      <ChatConfigurationUpdateButton
        target={target}
        chatId="chat"
        onApplied={onApplied}
      />,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "tools.selectionPolicy.updateChat" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "save timed out",
    );
    expect(onApplied).not.toHaveBeenCalled();
  });

  it("does not save without a Chat", () => {
    render(<ChatConfigurationUpdateButton target={target} chatId="" />);
    expect(
      screen.getByRole("button", { name: "tools.selectionPolicy.updateChat" }),
    ).toBeDisabled();
    expect(api.updateConfiguration).not.toHaveBeenCalled();
  });
});
