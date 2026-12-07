import { beforeAll, describe, expect, it } from "vitest";
import i18n from "@/i18n";
import { chatErrorText } from "./chatErrorText";

beforeAll(async () => {
  await i18n.changeLanguage("en");
});

describe("chatErrorText", () => {
  it("maps a known model code to actionable copy", () => {
    const text = chatErrorText({
      type: "error",
      code: "model_connect_timeout",
      detail: "model error: model call deadline exceeded",
      metadata: { provider_id: "provider-x", model_id: "model-y" },
    });
    expect(text).toContain("connection timed out");
    expect(text).not.toContain("deadline exceeded");
  });

  it("maps queue exhaustion to a back-off hint", () => {
    expect(chatErrorText({ code: "model_acquire_timeout" })).toContain("busy");
  });

  it("falls back to the server detail for unknown codes", () => {
    expect(
      chatErrorText({ code: "some_future_code", detail: "provider said no" }),
    ).toBe("provider said no");
  });

  it("reads nested response-object errors", () => {
    expect(chatErrorText({ error: { code: "agent_run_timeout" } })).toContain(
      "time limit",
    );
  });

  it("returns plain strings unchanged", () => {
    expect(chatErrorText("  boom ")).toBe("  boom ");
  });
});
