import type {
    DecisionModelTestRequest,
    DecisionModelTestResult,
    JarvixConfig
} from "./config.ts";
import type { JarvixEvent } from "./event.ts";
import type { AgentTeam } from "./agent-team.ts";
import type { JarvixPathCompletionResult } from "./path-completion.ts";
import type { PermissionMode } from "./permission.ts";
import type { JarvixProject } from "./project.ts";
import type {
    JarvixObservationRange,
    JarvixProviderContext
} from "./provider-context.ts";
import type { ModelCatalog, ModelDefinition, ProviderModelSyncRequest } from "./providers.ts";
import type {
    JarvixGoal,
    JarvixSession,
    JarvixSessionContext,
    JarvixSessionSummary,
    SessionMessageSelection
} from "./session.ts";
import type {
    JarvixSkill,
    JarvixSkillListScope
} from "./skill.ts";
import type { UsageAuditQuery, UsageStats } from "./usage.ts";

export const IPC_CHANNELS = {
    request: "jarvix:request",
    requestInject: "jarvix:request:inject",
    requestStop: "jarvix:request:stop",
    pathsComplete: "jarvix:paths:complete",
    pathsResolve: "jarvix:paths:resolve",
    event: "jarvix:event",
    configGet: "jarvix:config:get",
    configSet: "jarvix:config:set",
    skillsList: "jarvix:skills:list",
    skillLoad: "jarvix:skill:load",
    catalogGet: "jarvix:catalog:get",
    providerModelsSync: "jarvix:provider-models:sync",
    decisionModelTest: "jarvix:decision-model:test",
    usageStats: "jarvix:usage:stats",
    projectCreate: "jarvix:project:create",
    projectReorder: "jarvix:project:reorder",
    projectsList: "jarvix:projects:list",
    pickWorkingDirectories: "jarvix:working-directories:pick",
    pickWorkingDirectory: "jarvix:working-directory:pick",
    sessionCreate: "jarvix:session:create",
    sessionFork: "jarvix:session:fork",
    sessionUpdateContext: "jarvix:session:update-context",
    permissionSet: "jarvix:permission:set",
    sessionRename: "jarvix:session:rename",
    sessionAutoName: "jarvix:session:auto-name",
    sessionArchive: "jarvix:session:archive",
    sessionUnarchive: "jarvix:session:unarchive",
    sessionDelete: "jarvix:session:delete",
    sessionGoalSet: "jarvix:session:goal:set",
    sessionGoalClear: "jarvix:session:goal:clear",
    sessionOpen: "jarvix:session:open",
    sessionRelease: "jarvix:session:release",
    sessionProviderContext: "jarvix:session:provider-context",
    agentTeam: "jarvix:agent-team",
    agentSession: "jarvix:agent-team:session",
    sessionsList: "jarvix:sessions:list",
    sessionsListArchived: "jarvix:sessions:list-archived",
    sessionsReorder: "jarvix:sessions:reorder"
} as const;

export type JarvixEventBatch = {
    sessionId: string;
    events: JarvixEvent[];
};

export type JarvixBridge = {
    request(question: string, sessionId: string, promptId?: string): Promise<void | "injected">;
    injectPrompt(
        question: string,
        sessionId: string,
        promptId: string
    ): Promise<boolean>;
    stopRequest(sessionId: string): Promise<void>;
    completePaths(
        query: string,
        context: JarvixSessionContext
    ): Promise<JarvixPathCompletionResult>;
    pathForFile(file: unknown): string;
    resolvePaths(
        paths: readonly string[],
        context: JarvixSessionContext
    ): Promise<JarvixPathCompletionResult>;
    onEvents(listener: (batch: JarvixEventBatch) => void): () => void;
    getConfig(): Promise<JarvixConfig>;
    getModelCatalog(force?: boolean): Promise<ModelCatalog>;
    syncProviderModels(provider: ProviderModelSyncRequest): Promise<ModelDefinition[]>;
    testDecisionModel(request: DecisionModelTestRequest): Promise<DecisionModelTestResult>;
    getUsageStats(query: UsageAuditQuery): Promise<UsageStats>;
    setConfig(config: JarvixConfig): Promise<JarvixConfig>;
    listSkills(
        workingDirectories: readonly string[],
        scope?: JarvixSkillListScope
    ): Promise<JarvixSkill[]>;
    loadSkill(sessionId: string, name: string): Promise<string>;
    createProject(name: string, workingDirectories: string[]): Promise<JarvixProject>;
    reorderProjects(projectIds: string[]): Promise<void>;
    listProjects(): Promise<JarvixProject[]>;
    pickWorkingDirectories(): Promise<string[]>;
    pickWorkingDirectory(): Promise<string | null>;
    createSession(context?: JarvixSessionContext, permission?: PermissionMode): Promise<JarvixSession>;
    forkSession(sessionId: string, selection: SessionMessageSelection): Promise<JarvixSession>;
    updateSessionContext(
        sessionId: string,
        context: JarvixSessionContext
    ): Promise<JarvixSessionContext>;
    setPermission(
        sessionId: string,
        permission: PermissionMode
    ): Promise<PermissionMode>;
    renameSession(sessionId: string, name: string): Promise<string>;
    autoNameSession(sessionId: string, firstPrompt?: string): Promise<string>;
    archiveSession(sessionId: string): Promise<void>;
    unarchiveSession(sessionId: string): Promise<void>;
    deleteSession(sessionId: string): Promise<void>;
    setGoal(sessionId: string, content: string): Promise<JarvixGoal>;
    clearGoal(sessionId: string): Promise<void>;
    openSession(sessionId: string): Promise<JarvixSession | null>;
    getAgentTeam(sessionId: string): Promise<AgentTeam | null>;
    openAgentSession(sessionId: string, agentId: string): Promise<JarvixSession | null>;
    releaseSession(sessionId: string): Promise<boolean>;
    getProviderContext(
        sessionId: string,
        range?: JarvixObservationRange,
        limit?: number
    ): Promise<JarvixProviderContext>;
    listSessions(): Promise<JarvixSessionSummary[]>;
    listArchivedSessions(): Promise<JarvixSessionSummary[]>;
    reorderSessions(sessionIds: string[]): Promise<void>;
};
