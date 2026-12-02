import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ActiveModelsInfo, ProviderInfo } from "../../../api/types";
import { useProviders, type ProvidersInitialData } from "./useProviders";

const {
  selectedAgentRef,
  listProvidersMock,
  getActiveModelsMock,
  listProviderTemplatesMock,
} = vi.hoisted(() => ({
  selectedAgentRef: { current: "default" as string | null },
  listProvidersMock: vi.fn(),
  getActiveModelsMock: vi.fn(),
  listProviderTemplatesMock: vi.fn(),
}));

vi.mock("../../../api", () => ({
  default: {
    listProviders: listProvidersMock,
    getActiveModels: getActiveModelsMock,
  },
}));

vi.mock("../../../api/modules/provider", () => ({
  providerApi: {
    listProviderTemplates: listProviderTemplatesMock,
  },
}));

vi.mock("../../../stores/agentStore", () => ({
  useAgentStore: () => ({ selectedAgent: selectedAgentRef.current }),
}));

function provider(overrides: Partial<ProviderInfo> = {}): ProviderInfo {
  return {
    id: "dashscope",
    name: "DashScope",
    api_key_prefix: "sk-",
    chat_model: "qwen-plus",
    models: [],
    extra_models: [],
    is_custom: false,
    is_local: false,
    support_model_discovery: true,
    support_connection_check: true,
    freeze_url: false,
    require_api_key: true,
    api_key: "***",
    base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    generate_kwargs: {},
    ...overrides,
  };
}

const activeModels: ActiveModelsInfo = {
  default_llm: {
    provider_id: "dashscope",
    model: "qwen-plus",
  },
};

function initialData(
  overrides: Partial<ProvidersInitialData> = {},
): ProvidersInitialData {
  return {
    providers: [provider()],
    activeModels,
    templates: [],
    ...overrides,
  };
}

describe("useProviders", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    selectedAgentRef.current = "default";
    listProvidersMock.mockResolvedValue([provider()]);
    getActiveModelsMock.mockResolvedValue(activeModels);
    listProviderTemplatesMock.mockResolvedValue([]);
  });

  it("initializes from the loader snapshot without requesting again", () => {
    const { result } = renderHook(() => useProviders(initialData()));

    expect(result.current.loading).toBe(false);
    expect(result.current.providers.map((item) => item.id)).toEqual([
      "dashscope",
    ]);
    expect(result.current.activeModels).toEqual(activeModels);
    expect(result.current.error).toBeNull();
    expect(listProvidersMock).not.toHaveBeenCalled();
    expect(getActiveModelsMock).not.toHaveBeenCalled();
    expect(listProviderTemplatesMock).not.toHaveBeenCalled();
  });

  it("assembles providers, global active models and templates through one refresh", async () => {
    const template = provider({ id: "google", name: "Gemini" });
    const { result } = renderHook(() => useProviders(initialData()));

    listProviderTemplatesMock.mockResolvedValueOnce([template]);

    await act(async () => {
      await result.current.fetchAll();
    });

    expect(listProvidersMock).toHaveBeenCalledTimes(1);
    expect(getActiveModelsMock).toHaveBeenCalledWith({ scope: "global" });
    expect(listProviderTemplatesMock).toHaveBeenCalledTimes(1);
    expect(result.current.providers.map((item) => item.id)).toEqual([
      "dashscope",
    ]);
    expect(result.current.activeModels).toEqual(activeModels);
    expect(result.current.templates.map((item) => item.id)).toEqual(["google"]);
    expect(result.current.error).toBeNull();
  });

  it("surfaces invalid provider responses without replacing current data", async () => {
    const { result } = renderHook(() => useProviders(initialData()));

    listProvidersMock.mockResolvedValueOnce({ providers: [] });

    await act(async () => {
      await result.current.fetchAll();
    });

    expect(result.current.providers.map((item) => item.id)).toEqual([
      "dashscope",
    ]);
    expect(result.current.error).toBe(
      "Unexpected API response. Is VITE_API_BASE_URL configured correctly?",
    );
    expect(result.current.loading).toBe(false);
  });

  it("supports silent refresh without toggling the loading state", async () => {
    const { result } = renderHook(() => useProviders(initialData()));
    const refreshedTemplate = provider({ id: "groq", name: "Groq" });

    listProvidersMock.mockResolvedValueOnce([
      provider({ id: "openrouter", name: "OpenRouter" }),
    ]);
    listProviderTemplatesMock.mockResolvedValueOnce([refreshedTemplate]);

    await act(async () => {
      await result.current.fetchAll(false);
    });

    expect(result.current.loading).toBe(false);
    expect(result.current.providers.map((item) => item.id)).toEqual([
      "openrouter",
    ]);
    expect(result.current.templates.map((item) => item.id)).toEqual(["groq"]);
    expect(getActiveModelsMock).toHaveBeenLastCalledWith({ scope: "global" });
  });

  it("does not reload global provider data when the selected agent changes", async () => {
    const { rerender, result } = renderHook(() => useProviders(initialData()));

    selectedAgentRef.current = "agent-b";
    rerender();

    await waitFor(() => {
      expect(result.current.providers.map((item) => item.id)).toEqual([
        "dashscope",
      ]);
    });
    expect(listProvidersMock).not.toHaveBeenCalled();
    expect(getActiveModelsMock).not.toHaveBeenCalled();
  });
});
