import api from "../../../api";
import { providerApi } from "../../../api/modules/provider";
import type { ActiveModelsInfo, ProviderInfo } from "../../../api/types";

export interface ModelsData {
  providers: ProviderInfo[];
  activeModels: ActiveModelsInfo | null;
  templates: ProviderInfo[];
}

/**
 * Single data assembly for the Models page. Route loader and refresh both
 * call this so first load and pull-to-refresh observe the same snapshot.
 */
export async function loadModelsData(): Promise<ModelsData> {
  const [providers, activeModels, templates] = await Promise.all([
    api.listProviders(),
    api.getActiveModels({ scope: "global" }),
    providerApi.listProviderTemplates(),
  ]);
  if (!Array.isArray(providers)) {
    throw new Error(
      "Unexpected API response. Is VITE_API_BASE_URL configured correctly?",
    );
  }
  return {
    providers,
    activeModels: activeModels ?? null,
    templates: Array.isArray(templates) ? templates : [],
  };
}
