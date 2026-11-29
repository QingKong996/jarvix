import type { JarvixConfig } from "./config.ts";
import type { JarvixEvent } from "./event.ts";
import type { JarvixPathCompletionResult } from "./path-completion.ts";
import type { PermissionMode } from "./permission.ts";
import type { JarvixProject } from "./project.ts";
import type { JarvixProviderContext } from "./provider-context.ts";
import type { ModelCatalog, ModelDefinition, ProviderModelSyncRequest } from "./providers.ts";
import type { SandboxActivity } from "./sandbox-activity.ts";
import type {
    JarvixGoal,
    JarvixSession,
    JarvixSessionContext,
    JarvixSessionSummary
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
    usageStats: "jarvix:usage:stats",
    projectCreate: "jarvix:project:create",
    projectsList: "jarvix:projects:list",
    pickWorkingDirectories: "jarvix:working-directories:pick",
    pickWorkingDirectory: "jarvix:working-directory:pick",
    sessionCreate: "jarvix:session:create",
    sessionUpdateContext: "jarvix:session:update-context",
    permissionSet: "jarvix:permission:set",
    permissionRespond: "jarvix:permission:respond",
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
    sessionsList: "jarvix:sessions:list",
    sessionsListArchived: "jarvix:sessions:list-archived",
    sandboxStatus: "jarvix:sandbox:status",
    sandboxInstall: "jarvix:sandbox:install",
    sandboxDismiss: "jarvix:sandbox:dismiss",
    sandboxSetupRequired: "jarvix:sandbox:setup-required",
    sandboxActivity: "jarvix:sandbox:activity",
    sandboxActivityGet: "jarvix:sandbox:activity:get"
} as const;

export type JarvixEventBatch = {
    sessionId: string;
    events: JarvixEvent[];
};

export type SandboxStatus = {
    ready: boolean;
    warnings: string[];
};

export type SandboxInstallOutcome =
    | { status: "installed" }
    | { status: "cancelled" }
    | { status: "failed"; errors: string[] };

export type JarvixBridge = {
    request(question: string, sessionId: string, sandboxPaths?: readonly string[]): Promise<void>;
    injectPrompt(
        question: string,
        sessionId: string,
        promptId: string,
        sandboxPaths?: readonly string[]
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
    getUsageStats(query: UsageAuditQuery): Promise<UsageStats>;
    setConfig(config: JarvixConfig): Promise<JarvixConfig>;
    listSkills(
        workingDirectories: readonly string[],
        scope?: JarvixSkillListScope
    ): Promise<JarvixSkill[]>;
    loadSkill(sessionId: string, name: string): Promise<string>;
    createProject(name: string, workingDirectories: string[]): Promise<JarvixProject>;
    listProjects(): Promise<JarvixProject[]>;
    pickWorkingDirectories(): Promise<string[]>;
    pickWorkingDirectory(): Promise<string | null>;
    createSession(context?: JarvixSessionContext, permission?: PermissionMode): Promise<JarvixSession>;
    updateSessionContext(
        sessionId: string,
        context: JarvixSessionContext
    ): Promise<JarvixSessionContext>;
    setPermission(
        sessionId: string,
        permission: PermissionMode
    ): Promise<PermissionMode>;
    respondPermission(
        sessionId: string,
        requestId: string,
        approved: boolean
    ): Promise<boolean>;
    renameSession(sessionId: string, name: string): Promise<string>;
    autoNameSession(sessionId: string, firstPrompt?: string): Promise<string>;
    archiveSession(sessionId: string): Promise<void>;
    unarchiveSession(sessionId: string): Promise<void>;
    deleteSession(sessionId: string): Promise<void>;
    setGoal(sessionId: string, content: string): Promise<JarvixGoal>;
    clearGoal(sessionId: string): Promise<void>;
    openSession(sessionId: string): Promise<JarvixSession | null>;
    releaseSession(sessionId: string): Promise<boolean>;
    getProviderContext(sessionId: string): Promise<JarvixProviderContext>;
    listSessions(): Promise<JarvixSessionSummary[]>;
    listArchivedSessions(): Promise<JarvixSessionSummary[]>;
    getSandboxStatus(): Promise<SandboxStatus>;
    getSandboxActivity(): Promise<SandboxActivity>;
    installSandbox(): Promise<SandboxInstallOutcome>;
    dismissSandboxSetup(): Promise<void>;
    onSandboxSetupRequired(listener: () => void): () => void;
    onSandboxActivity(listener: (activity: SandboxActivity) => void): () => void;
};
