import { useCallback, useEffect, useRef, useState } from "react";
import { agentsApi } from "../../../api/modules/agents";
import type {
  MCPClientCreateRequest,
  MCPClientInfo,
  MCPClientUpdateRequest,
} from "../../../api/types";
import type { MCPApplication } from "../../../api/types/mcp";
import { useTranslation } from "react-i18next";
import { useAgentStore } from "../../../stores/agentStore";
import { toast } from "@/ui";

export type McpCreateInput = MCPClientCreateRequest["client"];
export type McpUpdateInput = MCPClientUpdateRequest;

/**
 * One Agent-scoped MCP mutation. Single actions and batch actions (JSON import,
 * batch delete) all execute through `mutateMcpClients`, so save and runtime
 * application results are captured the same way.
 */
export type McpMutationOp =
  | { op: "create"; key: string; client: McpCreateInput }
  | { op: "update"; key: string; updates: McpUpdateInput }
  | { op: "toggle"; key: string }
  | { op: "delete"; key: string };

export interface McpMutationOutcome {
  op: McpMutationOp["op"];
  key: string;
  /** Config write succeeded (HTTP success). Runtime application is `application`. */
  saved: boolean;
  application?: MCPApplication;
  error?: unknown;
}

async function sendMcpMutation(
  agentId: string,
  op: McpMutationOp,
): Promise<MCPApplication | undefined> {
  switch (op.op) {
    case "create": {
      const result = await agentsApi.createAgentMCPClient(agentId, {
        client_key: op.key,
        client: op.client,
      });
      return result.application;
    }
    case "update": {
      const result = await agentsApi.updateAgentMCPClient(
        agentId,
        op.key,
        op.updates,
      );
      return result.application;
    }
    case "toggle": {
      const result = await agentsApi.toggleAgentMCPClient(agentId, op.key);
      return result.application;
    }
    case "delete": {
      const result = await agentsApi.deleteAgentMCPClient(agentId, op.key);
      return result.application;
    }
  }
}

function mutationErrorText(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

export function useMCP() {
  const { t } = useTranslation();
  const { selectedAgent } = useAgentStore();
  const [clients, setClients] = useState<MCPClientInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [application, setApplication] = useState<MCPApplication | null>(null);
  const [applying, setApplying] = useState(false);
  const applyingRef = useRef(false);
  const agentRef = useRef(selectedAgent);
  const loadGeneration = useRef(0);
  agentRef.current = selectedAgent;
  useEffect(() => {
    setApplication(null);
  }, [selectedAgent]);

  const loadClients = useCallback(async () => {
    if (!selectedAgent) return;
    const generation = ++loadGeneration.current;
    setLoading(true);
    setLoadError(null);
    try {
      const data = await agentsApi.listAgentMCPClients(selectedAgent);
      if (
        agentRef.current !== selectedAgent ||
        generation !== loadGeneration.current
      )
        return;
      setClients(data);
    } catch (error) {
      if (
        agentRef.current !== selectedAgent ||
        generation !== loadGeneration.current
      )
        return;
      console.error("Failed to load MCP clients:", error);
      const msg = t("mcp.loadError");
      setLoadError(msg);
      toast.error(msg);
    } finally {
      if (
        agentRef.current === selectedAgent &&
        generation === loadGeneration.current
      )
        setLoading(false);
    }
  }, [t, selectedAgent]);

  const recordApplication = useCallback(
    (result: MCPApplication | undefined, agentId: string) => {
      if (agentRef.current !== agentId) return;
      setApplication(result ?? null);
      if (result?.status === "failed") toast.error(t("mcp.applicationFailed"));
    },
    [t],
  );

  const retryApplication = useCallback(async () => {
    if (!selectedAgent || applyingRef.current) return;
    applyingRef.current = true;
    setApplying(true);
    try {
      recordApplication(
        await agentsApi.applyAgentMCP(selectedAgent),
        selectedAgent,
      );
      await loadClients();
    } catch {
      toast.error(t("mcp.reapplyFailed"));
    } finally {
      applyingRef.current = false;
      setApplying(false);
    }
  }, [selectedAgent, recordApplication, loadClients, t]);

  useEffect(() => {
    loadClients();
  }, [loadClients, selectedAgent]);

  /**
   * Single entry point for MCP mutations: runs the ops sequentially against the
   * captured Agent, keeps every save/application result, then refreshes the
   * client list exactly once for the whole batch.
   */
  const mutateMcpClients = useCallback(
    async (ops: McpMutationOp[]): Promise<McpMutationOutcome[]> => {
      const agentId = selectedAgent;
      if (!agentId || ops.length === 0) return [];
      const outcomes: McpMutationOutcome[] = [];
      for (const op of ops) {
        try {
          outcomes.push({
            op: op.op,
            key: op.key,
            saved: true,
            application: await sendMcpMutation(agentId, op),
          });
        } catch (error) {
          outcomes.push({ op: op.op, key: op.key, saved: false, error });
        }
      }
      const withApplication = outcomes.filter((outcome) => outcome.application);
      const failed = withApplication.find(
        (outcome) => outcome.application?.status === "failed",
      );
      if (failed) {
        recordApplication(failed.application, agentId);
      } else if (withApplication.length > 0) {
        recordApplication(
          withApplication[withApplication.length - 1].application,
          agentId,
        );
      }
      await loadClients();
      return outcomes;
    },
    [selectedAgent, recordApplication, loadClients],
  );

  const createClients = useCallback(
    async (entries: Array<{ key: string; client: McpCreateInput }>) => {
      const outcomes = await mutateMcpClients(
        entries.map(({ key, client }) => ({
          op: "create" as const,
          key,
          client,
        })),
      );
      for (const outcome of outcomes) {
        if (!outcome.saved) {
          toast.error(mutationErrorText(outcome.error, t("mcp.createError")));
        } else if (outcome.application?.status !== "failed") {
          toast.success(t("mcp.createSuccess"));
        }
      }
      return outcomes;
    },
    [mutateMcpClients, t],
  );

  const createClient = useCallback(
    async (key: string, clientData: McpCreateInput) => {
      const [outcome] = await createClients([{ key, client: clientData }]);
      return outcome?.saved ?? false;
    },
    [createClients],
  );

  const updateClient = useCallback(
    async (key: string, updates: McpUpdateInput) => {
      const [outcome] = await mutateMcpClients([
        { op: "update", key, updates },
      ]);
      if (!outcome) return false;
      if (!outcome.saved) {
        toast.error(mutationErrorText(outcome.error, t("mcp.updateError")));
        return false;
      }
      if (outcome.application?.status !== "failed")
        toast.success(t("mcp.updateSuccess"));
      return true;
    },
    [mutateMcpClients, t],
  );

  const toggleEnabled = useCallback(
    async (client: MCPClientInfo) => {
      const [outcome] = await mutateMcpClients([
        { op: "toggle", key: client.key },
      ]);
      if (!outcome) return;
      if (!outcome.saved) {
        toast.error(t("mcp.toggleError"));
        return;
      }
      if (outcome.application?.status !== "failed")
        toast.success(
          client.enabled ? t("mcp.disableSuccess") : t("mcp.enableSuccess"),
        );
    },
    [mutateMcpClients, t],
  );

  const deleteClient = useCallback(
    async (client: MCPClientInfo) => {
      const [outcome] = await mutateMcpClients([
        { op: "delete", key: client.key },
      ]);
      if (!outcome) return;
      if (!outcome.saved) {
        toast.error(t("mcp.deleteError"));
        return;
      }
      if (outcome.application?.status !== "failed")
        toast.success(t("mcp.deleteSuccess"));
    },
    [mutateMcpClients, t],
  );

  const deleteClients = useCallback(
    async (keys: string[]) => {
      const outcomes = await mutateMcpClients(
        keys.map((key) => ({ op: "delete" as const, key })),
      );
      const deleted = outcomes.filter((outcome) => outcome.saved).length;
      const failed = outcomes.length - deleted;
      const applyFailed = outcomes.filter(
        (outcome) => outcome.saved && outcome.application?.status === "failed",
      ).length;
      if (failed > 0) {
        toast.warning(t("common.batchDeletePartial", { deleted, failed }));
      } else if (deleted > 0 && applyFailed === 0) {
        toast.success(t("common.batchDeleteSuccess", { count: deleted }));
      }
      return outcomes;
    },
    [mutateMcpClients, t],
  );

  return {
    clients,
    loading,
    loadError,
    loadClients,
    mutateMcpClients,
    createClients,
    createClient,
    updateClient,
    toggleEnabled,
    deleteClient,
    deleteClients,
    application,
    applying,
    retryApplication,
  };
}
