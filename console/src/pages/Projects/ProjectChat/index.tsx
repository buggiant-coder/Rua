import type { ChatHistory } from "@/api/types";
import type { ProjectDescriptor } from "@/api/types/project";
import { AgentChatPage } from "../../Chat";
import { projectChatExecutionAgent } from "../projectChatNavigation";

export type ProjectChatInitialData = {
  project: ProjectDescriptor;
  chatId: string;
  projects?: ProjectDescriptor[];
  initialHistory?: ChatHistory | null;
  unmaterialized: boolean;
};

/**
 * Compatibility wrapper for callers that still construct Project Chat route
 * data directly. Both Project and standalone Chats are rendered by the single
 * Chat controller; Project membership only composes its shell.
 */
export default function ProjectChatPage({
  initialData,
}: {
  initialData: ProjectChatInitialData;
}) {
  const { project, chatId, initialHistory, unmaterialized } = initialData;
  return (
    <AgentChatPage
      key={chatId}
      agentId={
        initialHistory?.agent_id ??
        projectChatExecutionAgent(project.project_id, chatId)
      }
      chatId={chatId}
      initialHistory={initialHistory ?? null}
      unmaterialized={unmaterialized}
      project={project}
      projects={initialData.projects}
    />
  );
}
