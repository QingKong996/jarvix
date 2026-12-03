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
import type { ModelCatalog, ProviderModelSyncRequest, SyncedProviderModel } from "./providers.ts";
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

export const IPC_EVENT_CHANNEL = "jarvix:event";

export const IPC_METHOD_CHANNELS = {
    minimizeWindow: "jarvix:window:minimize",
    toggleMaximizeWindow: "jarvix:window:toggle-maximize",
    closeWindow: "jarvix:window:close",
    getWindowState: "jarvix:window:state",
    request: "jarvix:request",
    injectPrompt: "jarvix:request:inject",
    stopRequest: "jarvix:request:stop",
    completePaths: "jarvix:paths:complete",
    resolvePaths: "jarvix:paths:resolve",
    getConfig: "jarvix:config:get",
    setConfig: "jarvix:config:set",
    listSkills: "jarvix:skills:list",
    loadSkill: "jarvix:skill:load",
    getModelCatalog: "jarvix:catalog:get",
    syncProviderModels: "jarvix:provider-models:sync",
    testDecisionModel: "jarvix:decision-model:test",
    getUsageStats: "jarvix:usage:stats",
    createProject: "jarvix:project:create",
    reorderProjects: "jarvix:project:reorder",
    listProjects: "jarvix:projects:list",
    pickWorkingDirectories: "jarvix:working-directories:pick",
    pickWorkingDirectory: "jarvix:working-directory:pick",
    createSession: "jarvix:session:create",
    forkSession: "jarvix:session:fork",
    updateSessionContext: "jarvix:session:update-context",
    setPermission: "jarvix:permission:set",
    renameSession: "jarvix:session:rename",
    autoNameSession: "jarvix:session:auto-name",
    archiveSession: "jarvix:session:archive",
    unarchiveSession: "jarvix:session:unarchive",
    deleteSession: "jarvix:session:delete",
    setGoal: "jarvix:session:goal:set",
    clearGoal: "jarvix:session:goal:clear",
    openSession: "jarvix:session:open",
    releaseSession: "jarvix:session:release",
    getProviderContext: "jarvix:session:provider-context",
    getAgentTeam: "jarvix:agent-team",
    openAgentSession: "jarvix:agent-team:session",
    listSessions: "jarvix:sessions:list",
    listArchivedSessions: "jarvix:sessions:list-archived",
    reorderSessions: "jarvix:sessions:reorder"
} as const satisfies Record<keyof Omit<JarvixBridge, "onEvents" | "pathForFile" | "platform">, string>;

export type JarvixEventBatch = {
    sessionId: string;
    events: JarvixEvent[];
};

export type JarvixWindowState = {
    maximized: boolean;
};

export type JarvixBridge = {
    platform: string;
    minimizeWindow(): Promise<void>;
    toggleMaximizeWindow(): Promise<JarvixWindowState>;
    closeWindow(): Promise<void>;
    getWindowState(): Promise<JarvixWindowState>;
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
    syncProviderModels(provider: ProviderModelSyncRequest): Promise<SyncedProviderModel[]>;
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
