import type { AgentTeam } from "../protocol/agent-team.ts";
import type { LlmAdapter } from "./llm/index.ts";
import { type JarvixLogger, noopLogger } from "./logger.ts";
import type { JarvixConfig } from "../protocol/config.ts";
import type { JarvixContextUsage } from "../protocol/context-usage.ts";
import type { JarvixEvent, JarvixListener } from "../protocol/event.ts";
import type { JarvixProject } from "../protocol/project.ts";
import type { JarvixProviderContext } from "../protocol/provider-context.ts";
import type {
    JarvixSkill,
    JarvixSkillListScope
} from "../protocol/skill.ts";
import type {
    JarvixGoal,
    JarvixSession,
    JarvixSessionContext,
    JarvixSessionMeta,
    JarvixSessionSummary,
    SessionMessageSelection
} from "../protocol/session.ts";
import {
    defaultSessionName,
    sessionContextFrom,
    sessionGoalContentSchema,
    sessionNameSchema
} from "../protocol/session.ts";
import { resolveConfiguredModel } from "../protocol/providers.ts";
import {
    DEFAULT_PERMISSION_MODE,
    type PermissionMode
} from "../protocol/permission.ts";
import {
    noopAgentObserver,
    type AgentObserver
} from "./observability/index.ts";
import type { ToolManager } from "../runtime/tools/tool-manager.ts";
import {
    createProject as createStoredProject,
    listProjects as listStoredProjects,
    loadProject,
    reorderProjects as reorderStoredProjects
} from "./project/store.ts";
import { workingDirectoriesFor } from "./session/directories.ts";
import { SessionManager } from "./session/manager.ts";
import { ensureMessageRecordId } from "./session/persistence/records.ts";
import {
    createDefaultContextManager,
    type ContextManagerFactory
} from "./session/runtime/context-manager.ts";
import type { Session } from "./session/runtime/session.ts";
import type { SessionRequestOptions, SessionRuntime } from "./session/runtime/types.ts";
import { observeSessionNaming } from "./session/naming-observation.ts";
import type { SkillCatalog } from "./skills/skill-catalog.ts";
import { AgentTeamCoordinator } from "./agent-team/coordinator.ts";
import { createAgentTeamToolManager } from "./agent-team/tools.ts";

export type JarvixOptions = {
    llm: LlmAdapter;
    config?: JarvixConfig;
    contextManagerFactory?: ContextManagerFactory;
    toolManagers?: readonly ToolManager[];
    logger?: JarvixLogger;
    observer?: AgentObserver;
    skillCatalog?: SkillCatalog;
    agentTeamPath?: string;
};

export class Jarvix {
    private readonly listeners = new Set<JarvixListener>();
    private config: JarvixConfig;
    private readonly llm: LlmAdapter;
    private readonly sessions: SessionManager;
    private readonly skills: SkillCatalog | null;
    private readonly logger: JarvixLogger;
    private readonly observer: AgentObserver;
    private readonly agentTeams: AgentTeamCoordinator | undefined;

    constructor(options: JarvixOptions) {
        this.config = options.config ?? {};
        this.llm = options.llm;
        this.logger = options.logger ?? noopLogger;
        this.observer = options.observer ?? noopAgentObserver;
        this.skills = options.skillCatalog ?? null;
        this.sessions = new SessionManager(
            options.contextManagerFactory ?? ((permission) => (
                createDefaultContextManager(permission, this.skills)
            )),
            options.toolManagers,
            this.logger,
            this.observer,
            {
                emit: (sessionId, event) => this.emitSessionEvent(sessionId, event),
                contextWindow: () => this.contextWindow(),
                getWebSearchConfig: () => this.config.webSearch,
                sessionTools: (meta) => this.agentTeams && createAgentTeamToolManager(this.agentTeams, Boolean(meta.agentParentId))
            }
        );
        if (options.agentTeamPath) {
            this.agentTeams = new AgentTeamCoordinator(options.agentTeamPath, {
                sessions: this.sessions,
                logger: this.logger,
                getConfig: () => this.config,
                run: this.runSessionRequest.bind(this),
                emit: (sessionId, event) => this.emit(sessionId, event)
            });
        }
        this.logger.info("Jarvix runtime initialized", {
            providerCount: this.config.providers?.length ?? 0,
            selectedModel: selectedModelLabel(this.config)
        });
    }

    setConfig(config: JarvixConfig): void {
        this.config = config;
        this.logger.info("Jarvix configuration applied", {
            providerCount: config.providers?.length ?? 0,
            selectedModel: selectedModelLabel(config),
            language: config.language
        });
        this.emitLoadedContextUsage();
    }

    createProject(name: string, workingDirectories: readonly string[]): JarvixProject {
        const project = createStoredProject(name, workingDirectories);
        this.logger.info("Project created", {
            projectId: project.id,
            workingDirectoryCount: project.workingDirectories.length
        });
        return project;
    }

    listProjects(): JarvixProject[] {
        return listStoredProjects();
    }

    reorderProjects(projectIds: readonly string[]): void {
        reorderStoredProjects(projectIds);
        this.logger.info("Projects reordered", { projectCount: projectIds.length });
    }

    createSession(
        context: JarvixSessionContext = {},
        name?: string,
        permission: PermissionMode = DEFAULT_PERMISSION_MODE
    ): JarvixSession {
        const sessionName = name?.trim() || defaultSessionName(this.config.language);
        return this.snapshotSession(
            this.sessions.create(contextForSession(context), sessionName, permission)
        );
    }

    loadSession(sessionId: string): JarvixSession | null {
        const session = this.sessions.load(sessionId);
        return session && !session.meta.agentParentId ? this.snapshotSession(session) : null;
    }

    getAgentTeam(sessionId: string): AgentTeam | null {
        this.requireMainSessionMeta(sessionId);
        return this.agentTeams?.snapshot(sessionId) ?? null;
    }

    openAgentSession(sessionId: string, agentId: string): JarvixSession | null {
        this.requireMainSessionMeta(sessionId);
        const session = this.agentTeams?.openMember(sessionId, agentId);
        return session ? this.snapshotSession(session) : null;
    }

    forkSession(sessionId: string, selection: SessionMessageSelection): JarvixSession {
        const parent = this.requireMainSession(sessionId);
        return this.snapshotSession(this.sessions.fork(parent, selection, this.config.language));
    }

    releaseSession(sessionId: string): boolean {
        return this.agentTeams?.requestId(sessionId) === undefined && this.sessions.releaseIfIdle(sessionId);
    }

    listSessions(): JarvixSessionSummary[] {
        return this.sessions.listSummaries().filter((session) => session.status === "active" && !session.agentParentId)
            .map((session) => {
                const requestId = this.agentTeams?.requestId(session.id);
                return requestId ? { ...session, requestId } : session;
            });
    }

    listArchivedSessions(): JarvixSessionSummary[] {
        return this.sessions.listArchivedSummaries().filter((session) => !session.agentParentId);
    }

    reorderSessions(sessionIds: readonly string[]): void {
        this.sessions.reorder(sessionIds);
    }

    archiveSession(sessionId: string): void | Promise<void> {
        this.requireMainSessionMeta(sessionId);
        if (this.agentTeams) {
            return this.agentTeams.archive(sessionId);
        }
        this.sessions.updateStatus(sessionId, "archived");
    }

    unarchiveSession(sessionId: string): void {
        this.requireMainSessionMeta(sessionId);
        if (this.agentTeams) {
            this.agentTeams.unarchive(sessionId);
            return;
        }
        this.sessions.updateStatus(sessionId, "active");
    }

    deleteSession(sessionId: string): void | Promise<void> {
        this.requireMainSessionMeta(sessionId);
        if (this.agentTeams) {
            return this.agentTeams.delete(sessionId);
        }
        this.sessions.delete(sessionId);
    }

    updateSessionContext(
        sessionId: string,
        context: JarvixSessionContext
    ): JarvixSessionContext {
        this.requireMainSessionMeta(sessionId);
        const meta = this.sessions.updateContext(sessionId, contextForSession(context));
        this.refreshSessionContext(meta);
        return sessionContextFrom(meta);
    }

    getPermission(sessionId: string): PermissionMode {
        return this.requireMainSessionMeta(sessionId).permission;
    }

    getProviderContext(sessionId: string): JarvixProviderContext {
        const session = this.requireMainSession(sessionId);
        return session.providerContext(workingDirectoriesFor(session.meta));
    }

    listSkills(
        workingDirectories: readonly string[] = [],
        scope: JarvixSkillListScope = "all"
    ): JarvixSkill[] {
        return this.skills?.discover(workingDirectories, scope) ?? [];
    }

    loadSkill(sessionId: string, name: string): string {
        if (!this.skills) {
            throw new Error("Skill support is not configured");
        }
        const session = this.requireMainSession(sessionId);
        const workingDirectories = workingDirectoriesFor(session.meta);
        const skill = this.skills.discover(workingDirectories)
            .find((candidate) => candidate.name === name);
        if (!skill) {
            throw new Error(`Skill not found: ${name}`);
        }
        if (!skill.enabled) {
            throw new Error(`Skill is disabled: ${name}`);
        }
        session.loadSkill(skill, this.skills.read(skill));
        this.emitContextUsage(session);
        this.logger.info("Skill loaded into context", {
            sessionId,
            name: skill.name,
            location: skill.location
        });
        return skill.name;
    }

    setGoal(sessionId: string, content: string): JarvixGoal {
        const session = this.requireMainSession(sessionId);
        return session.setGoal(sessionGoalContentSchema.parse(content));
    }

    clearGoal(sessionId: string): void {
        const session = this.requireMainSession(sessionId);
        if (this.agentTeams?.requestId(sessionId)) {
            this.agentTeams.stop(session);
        } else {
            session.abort();
        }
        session.clearGoal();
    }

    setPermission(sessionId: string, permission: PermissionMode): PermissionMode {
        this.requireMainSessionMeta(sessionId);
        const meta = this.sessions.updatePermission(sessionId, permission);
        this.refreshSessionContext(meta);
        return meta.permission;
    }

    async registerToolManager(manager: ToolManager): Promise<void> {
        await this.sessions.registerToolManager(manager);
        this.emitLoadedContextUsage();
    }

    async unregisterToolManager(managerId: string): Promise<boolean> {
        try {
            return await this.sessions.unregisterToolManager(managerId);
        } finally {
            this.emitLoadedContextUsage();
        }
    }

    renameSession(sessionId: string, name: string): string {
        this.requireMainSessionMeta(sessionId);
        const renamed = this.sessions.rename(sessionId, sessionNameSchema.parse(name));
        this.emit(sessionId, { type: "session.renamed", name: renamed });
        return renamed;
    }

    async autoNameSession(sessionId: string, firstPrompt?: string): Promise<string> {
        this.requireMainSessionMeta(sessionId);
        const { currentName, prompt } = this.sessions.namingContext(sessionId, firstPrompt);
        if (!prompt) {
            this.logger.warn("Session auto-naming requires a prompt", { sessionId });
            throw new Error("The session has no user prompt to name");
        }

        return observeSessionNaming({
            sessionId,
            prompt,
            config: this.config,
            llm: this.llm,
            logger: this.logger,
            observer: this.observer
        }, (name) => {
            const update = this.sessions.renameIfUnchanged(sessionId, currentName, name);
            if (update.renamed) {
                this.emit(sessionId, { type: "session.renamed", name: update.name });
            }
            return update;
        });
    }

    private emit(sessionId: string, event: JarvixEvent): void {
        for (const listener of this.listeners) {
            listener(event, sessionId);
        }
    }

    private emitSessionEvent(sessionId: string, event: JarvixEvent): void {
        const parentId = this.sessions.getLoaded(sessionId)?.meta.agentParentId;
        if (!parentId) {
            this.emit(sessionId, event);
        } else if (event.type === "done" || event.type === "agent.mail" ||
            event.type === "system.message" || event.type === "tool.end" || event.type === "goal.updated") {
            this.emit(parentId, { type: "agent.session.changed", agentId: sessionId });
        }
    }

    private requireMainSession(id: string): Session {
        const session = this.sessions.require(id);
        assertMainSession(session.meta);
        return session;
    }

    private requireMainSessionMeta(id: string): JarvixSessionMeta {
        const meta = this.sessions.getMeta(id);
        if (!meta) {
            throw new Error(`Session not found: ${id}`);
        }
        assertMainSession(meta);
        return meta;
    }

    private refreshSessionContext(meta: JarvixSessionMeta): void {
        this.agentTeams?.syncLoadedMembers(meta);
        const session = this.sessions.getLoaded(meta.id);
        if (session) {
            this.emitContextUsage(session);
        }
    }

    private snapshotSession(session: Session): JarvixSession {
        const snapshot = session.snapshot();
        const contextUsage = this.contextUsageFor(session);
        const requestId = this.agentTeams?.requestId(session.meta.id);
        return {
            ...snapshot,
            messageIds: snapshot.messages.map(ensureMessageRecordId),
            ...(contextUsage ? { contextUsage } : {}),
            ...(requestId ? { requestId } : {})
        };
    }

    private contextWindow(): number | null {
        return resolveConfiguredModel(
            this.config.providers,
            this.config.selectedModel
        )?.model.contextWindow ?? null;
    }

    private contextUsageFor(session: Session): JarvixContextUsage | undefined {
        const window = this.contextWindow();
        return window !== null
            ? session.contextUsage(window, workingDirectoriesFor(session.meta))
            : undefined;
    }

    private emitContextUsage(session: Session): void {
        const usage = this.contextUsageFor(session);
        if (usage) {
            this.emitSessionEvent(session.meta.id, { type: "context.usage", usage });
        }
    }

    private emitLoadedContextUsage(): void {
        for (const session of this.sessions.listLoaded()) {
            this.emitContextUsage(session);
        }
    }

    subscribe(listener: JarvixListener): () => void {
        this.listeners.add(listener);
        return () => {
            this.listeners.delete(listener);
        };
    }

    async request(
        question: string,
        sessionId: string,
        promptId?: string,
        submit = false
    ): Promise<void | "injected"> {
        const session = this.requireMainSession(sessionId);
        if (this.agentTeams) {
            return this.agentTeams.request(session, question, promptId, submit);
        }
        await this.runSessionRequest(session, question, this.config, promptId);
    }

    private runSessionRequest(
        session: Session,
        question: string,
        config: JarvixConfig,
        promptId?: string,
        options?: SessionRequestOptions,
        mailbox?: SessionRuntime["mailbox"]
    ) {
        return session.runRequest(question, {
            llm: this.llm,
            config,
            get workingDirectories() { return workingDirectoriesFor(session.meta); },
            mailbox,
            emit: (event) => this.emitSessionEvent(session.meta.id, event)
        }, promptId, options);
    }

    injectPrompt(
        question: string,
        sessionId: string,
        promptId: string
    ): boolean {
        const session = this.requireMainSession(sessionId);
        return this.agentTeams?.injectPrompt(session, question, promptId) ?? session.injectPrompt(question, promptId);
    }

    stopRequest(sessionId: string): void {
        const session = this.requireMainSession(sessionId);
        if (this.agentTeams) {
            this.agentTeams.stop(session);
        } else {
            session.stopRequest();
        }
    }

    async recoverAgentTeams(): Promise<void> {
        this.agentTeams?.recover();
    }

    async shutdown(): Promise<void> {
        try {
            this.agentTeams?.beginShutdown();
        } finally {
            await this.sessions.shutdown();
        }
    }

    dispose(): void {
        this.sessions.dispose();
    }
}

function assertMainSession({ id, agentParentId }: JarvixSessionMeta): void {
    if (agentParentId) {
        throw new Error(`Session is managed by an agent team: ${id}`);
    }
}

function contextForSession(context: JarvixSessionContext): JarvixSessionContext {
    const normalized = sessionContextFrom(context);
    if (normalized.projectId && !loadProject(normalized.projectId)) {
        throw new Error(`Project not found: ${normalized.projectId}`);
    }
    return normalized;
}

function selectedModelLabel(config: JarvixConfig): string | null {
    const selection = config.selectedModel;
    return selection ? `${selection.provider}/${selection.id}` : null;
}
