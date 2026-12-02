import { useState, useCallback } from "react";
import { loadModelsData, type ModelsData } from "./loadModelsData";

export type ProvidersInitialData = ModelsData;

export function useProviders(initialData: ProvidersInitialData) {
  const [providers, setProviders] = useState<ModelsData["providers"]>(
    initialData.providers,
  );
  const [activeModels, setActiveModels] = useState<ModelsData["activeModels"]>(
    initialData.activeModels,
  );
  const [templates, setTemplates] = useState<ModelsData["templates"]>(
    initialData.templates,
  );
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const fetchAll = useCallback(async (showLoading = true) => {
    if (showLoading) {
      setLoading(true);
    }
    setError(null);
    try {
      const data = await loadModelsData();
      setProviders(data.providers);
      setActiveModels(data.activeModels);
      setTemplates(data.templates);
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : "Failed to load provider data";
      console.error("Failed to load providers:", err);
      setError(msg);
    } finally {
      if (showLoading) {
        setLoading(false);
      }
    }
  }, []);

  return {
    providers,
    activeModels,
    templates,
    loading,
    error,
    fetchAll,
  };
}
