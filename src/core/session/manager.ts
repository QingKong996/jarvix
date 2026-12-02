import type { JarvixEvent } from "../../protocol/event.ts";
import type { Language } from "../../protocol/config.ts";
import type {
    JarvixSession,
    JarvixSessionContext,
    JarvixSessionSummary,
    JarvixSessionStatus,
    SessionMessageSelection
} from "../../protocol/session.ts";
import { sessionContextFrom } from "../../protocol/session.ts";
import type { PermissionMode } from "../../protocol/permission.ts";
import type { WebSearchConfig } from "../../protocol/web-search.ts";
import { type JarvixLogger, noopLogger } from "../logger.ts";
import {
    noopAgentObserver,
    type AgentObserver
} from "../observability/index.ts";
import {
    createDefaultToolManager,
    createGoalToolManager,
    DEFAULT_TOOL_MANAGER_ID,
    GOAL_TOOL_MANAGER_ID,
    ShellSessionBudget,
    ToolManagerRegistry,
    type ToolManager
} from "../../runtime/tools/index.ts";
import {
    createDefaultContextManager,
    type ContextManagerFactory
} from "./runtime/context-manager.ts";
import { workingDirectoriesFor } from "./directories.ts";
import { forkHistoryAt } from "./branch.ts";
import { forkSessionName } from "./naming.ts";
import { Session } from "./runtime/session.ts";
import {
    createSession,
    deleteSession,
    listArchivedSessionSummaries,
    listSessionSummaries,
    loadSession,
    reorderSessions as reorderStoredSessions,
    readSessionNamingContext,
    updateSessionContext,
    updateSessionName,
    updateSessionNameIfUnchanged,
    updateSessionPermission as updateStoredSessionPermission,
    updateSessionStatus
} from "./persistence/store.ts";
import type { LlmUserMessage } from "../../protocol/llm.ts";
import { AGENT_TEAM_TOOL_MANAGER_ID } from "../agent-team/tools.ts";

export type SessionManagerHooks = {
    emit?: (sessionId: string, event: JarvixEvent) => void;
    contextWindow?: () => number | null;
    getWebSearchConfig?: () => WebSearchConfig | undefined;
    sessionTools?: (meta: JarvixSession["meta"]) => ToolManager | undefined;
};

/** Owns the session instances currently loaded by the app. */
export class SessionManager {
    private readonly sessions = new Map<string, Session>();
    private readonly contextManagerFactory: ContextManagerFactory;
    private readonly toolManagers = new Map<string, ToolManager>();
    private readonly shellSessionBudget = new ShellSessionBudget();
    private readonly logger: JarvixLogger;
    private readonly observer: AgentObserver;
    private readonly hooks: SessionManagerHooks;

    constructor(
        contextManagerFactory: ContextManagerFactory = createDefaultContextManager,
        toolManagers: readonly ToolManager[] = [],
        logger: JarvixLogger = noopLogger,
        observer: AgentObserver = noopAgentObserver,
        hooks: SessionManagerHooks = {}
    ) {
        this.contextManagerFactory = contextManagerFactory;
        this.logger = logger;
        this.observer = observer;
        this.hooks = hooks;
        for (const manager of toolManagers) {
            this.assertToolManagerAvailable(manager.id);
            this.toolManagers.set(manager.id, manager);
        }
    }

    create(
        context: JarvixSessionContext = {},
        name?: string,
        permission?: PermissionMode
    ): Session {
        const session = this.track(createSession(context, name, undefined, permission));
        this.logger.info("Session created", {
            sessionId: session.meta.id,
            permission: session.meta.permission,
            projectId: session.meta.projectId,
            hasWorkingDirectory: session.meta.workingDirectory !== undefined
        });
        return session;
    }

    createAgent(parent: Session, name: string): Session {
        if (parent.meta.agentParentId || parent.meta.status !== "active") {
            throw new Error("Only an active main session can spawn a subagent.");
        }
        const stored = createSession(
            sessionContextFrom(parent.meta),
            name,
            undefined,
            parent.meta.permission,
            { agentParentId: parent.meta.id }
        );
        try {
            return this.track(stored);
        } catch (error) {
            deleteSession(stored.meta.id);
            throw error;
        }
    }

    fork(parentSessionId: string, selection: SessionMessageSelection, language?: Language): Session {
        const parent = this.require(parentSessionId);
        parent.assertCanFork();
        const messages = forkHistoryAt(parent.snapshot().messages, selection);
        const child = this.track(createSession(
            sessionContextFrom(parent.meta),
            forkSessionName(parent.meta.name, language),
            undefined,
            parent.meta.permission,
            { parentSessionId, messages }
        ));
        this.logger.info("Session forked", { sessionId: child.meta.id, parentSessionId });
        return child;
    }

    load(id: string): Session | null {
        const cached = this.sessions.get(id);
        if (cached) {
            this.logger.debug("Returning cached session", { sessionId: id });
            return cached;
        }

        const stored = loadSession(id);
        if (!stored) {
            this.logger.warn("Session could not be loaded", { sessionId: id });
            return null;
        }
        const session = this.track(stored);
        this.logger.info("Session loaded", { sessionId: id });
        return session;
    }

    listSummaries(): JarvixSessionSummary[] {
        return listSessionSummaries();
    }

    listArchivedSummaries(): JarvixSessionSummary[] {
        return listArchivedSessionSummaries();
    }

    reorder(ids: readonly string[]): void {
        const metas = reorderStoredSessions(ids);
        for (const meta of metas) {
            const session = this.sessions.get(meta.id);
            if (session) {
                session.meta.sortOrder = meta.sortOrder;
            }
        }
        this.logger.info("Sessions reordered", { sessionCount: ids.length });
    }

    listLoaded(): readonly Session[] {
        return [...this.sessions.values()];
    }

    namingContext(
        id: string,
        firstPrompt?: string
    ): { currentName: string; prompt: string | undefined } {
        const prompt = firstPrompt?.trim();
        const loaded = this.sessions.get(id);
        if (loaded) {
            return {
                currentName: loaded.meta.name,
                prompt: prompt || loaded.snapshot().messages.find(
                    (message): message is LlmUserMessage => (
                        message.role === "user" &&
                        message.context === undefined
                    )
                )?.content
            };
        }

        const stored = readSessionNamingContext(id);
        if (!stored) {
            throw new Error(`Session not found: ${id}`);
        }
        return {
            currentName: stored.name,
            prompt: prompt || stored.firstPrompt || undefined
        };
    }

    getLoaded(id: string): Session | undefined {
        return this.sessions.get(id);
    }

    syncAgentContext(agent: Session, parent: Session): void {
        const context = sessionContextFrom(parent.meta);
        if (agent.meta.projectId !== context.projectId || agent.meta.workingDirectory !== context.workingDirectory) {
            this.updateContext(agent.meta.id, context);
        }
        if (agent.meta.permission !== parent.meta.permission) {
            this.updatePermission(agent.meta.id, parent.meta.permission);
        }
    }

    releaseIfIdle(id: string): boolean {
        const session = this.sessions.get(id);
        if (!session || !session.release()) {
            this.logger.debug("Session could not be released", { sessionId: id });
            return false;
        }
        this.sessions.delete(id);
        this.logger.info("Session released from memory", { sessionId: id });
        return true;
    }

    updateContext(id: string, context: JarvixSessionContext): JarvixSessionContext {
        const meta = updateSessionContext(id, context);
        const updated = sessionContextFrom(meta);
        const session = this.sessions.get(id);
        if (session) {
            this.applyContext(session, updated);
        }
        this.logger.info("Session context updated", {
            sessionId: id,
            projectId: updated.projectId,
            hasWorkingDirectory: updated.workingDirectory !== undefined
        });
        return updated;
    }

    updatePermission(id: string, permission: PermissionMode): PermissionMode {
        const session = this.sessions.get(id);
        if (session?.meta.permission === permission) {
            return permission;
        }
        const meta = updateStoredSessionPermission(id, permission);
        if (session) {
            session.applyPermission(meta.permission);
        }
        this.logger.info("Session permission updated", {
            sessionId: id,
            permission: meta.permission
        });
        return meta.permission;
    }

    async registerToolManager(manager: ToolManager): Promise<void> {
        this.logger.info("Registering tool manager", {
            toolManagerId: manager.id
        });
        this.assertToolManagerAvailable(manager.id);
        this.toolManagers.set(manager.id, manager);

        const registered: Session[] = [];
        try {
            for (const session of this.sessions.values()) {
                session.registerToolManager(manager);
                registered.push(session);
            }
        } catch (error) {
            this.toolManagers.delete(manager.id);
            await Promise.allSettled(
                registered.map((session) => session.unregisterToolManager(manager.id))
            );
            manager.dispose?.();
            this.logger.error("Failed to register tool manager", error, {
                toolManagerId: manager.id
            });
            throw error;
        }
    }

    async unregisterToolManager(managerId: string): Promise<boolean> {
        const manager = this.toolManagers.get(managerId);
        if (!manager) {
            this.logger.warn("Tool manager is not registered", {
                toolManagerId: managerId
            });
            return false;
        }
        this.toolManagers.delete(managerId);

        const results = await Promise.allSettled(
            [...this.sessions.values()].map(
                (session) => session.unregisterToolManager(managerId)
            )
        );
        manager.dispose?.();

        const failed = results.find(
            (result): result is PromiseRejectedResult => result.status === "rejected"
        );
        if (failed) {
            this.logger.error("Failed to unregister tool manager", failed.reason, {
                toolManagerId: managerId
            });
            throw failed.reason;
        }
        this.logger.info("Tool manager unregistered", {
            toolManagerId: managerId
        });
        return true;
    }

    rename(id: string, name: string): string {
        const meta = updateSessionName(id, name);
        const session = this.sessions.get(id);
        if (session) {
            session.meta.name = meta.name;
        }
        this.logger.info("Session renamed", { sessionId: id });
        return meta.name;
    }

    renameIfUnchanged(
        id: string,
        expectedName: string,
        name: string
    ): { name: string; renamed: boolean } {
        const update = updateSessionNameIfUnchanged(id, expectedName, name);
        if (update.updated) {
            const session = this.sessions.get(id);
            if (session) {
                session.meta.name = update.meta.name;
            }
            this.logger.info("Session auto-renamed", { sessionId: id });
        }
        return { name: update.meta.name, renamed: update.updated };
    }

    updateStatus(id: string, status: JarvixSessionStatus): void {
        const meta = updateSessionStatus(id, status);
        const session = this.sessions.get(id);
        if (session) {
            session.meta.status = meta.status;
            if (meta.archivedAt === undefined) {
                delete session.meta.archivedAt;
            } else {
                session.meta.archivedAt = meta.archivedAt;
            }
        }
        this.logger.info("Session status updated", { sessionId: id, status });
    }

    delete(id: string): void {
        const session = this.sessions.get(id);
        deleteSession(id);
        session?.dispose();
        this.sessions.delete(id);
        this.logger.info("Session deleted", { sessionId: id });
    }

    require(id: string): Session {
        const session = this.load(id);
        if (!session) {
            throw new Error(`Session not found: ${id}`);
        }
        return session;
    }

    async shutdown(): Promise<void> {
        const sessions = [...this.sessions.values()];
        this.logger.info("Shutting down loaded sessions", {
            sessionCount: sessions.length
        });
        const results = await Promise.allSettled(
            sessions.map((session) => session.shutdown())
        );
        this.sessions.clear();
        this.disposeToolManagers();
        const failed = results.find(
            (result): result is PromiseRejectedResult => result.status === "rejected"
        );
        if (failed) {
            this.logger.error("Failed to shut down a session", failed.reason);
            throw failed.reason;
        }
        this.logger.info("Loaded sessions shut down", {
            sessionCount: sessions.length
        });
    }

    async shutdownSession(id: string): Promise<void> {
        const session = this.sessions.get(id);
        if (!session) {
            return;
        }
        try {
            await session.shutdown();
        } finally {
            if (this.sessions.get(id) === session) {
                this.sessions.delete(id);
            }
        }
    }

    dispose(): void {
        for (const session of this.sessions.values()) {
            session.dispose();
        }
        this.sessions.clear();
        this.disposeToolManagers();
    }

    private track(session: JarvixSession): Session {
        const tools = new ToolManagerRegistry({
            sessionId: session.meta.id,
            agentParentId: session.meta.agentParentId,
            permission: () => session.meta.permission,
            workingDirectories: () => workingDirectoriesFor(session.meta)
        });
        let instance: Session;
        try {
            tools.registerManager(createDefaultToolManager({
                sharedBudget: this.shellSessionBudget,
                getWebSearchConfig: this.hooks.getWebSearchConfig
            }));
            for (const manager of this.toolManagers.values()) {
                tools.registerManager(manager);
            }
            const sessionTools = this.hooks.sessionTools?.(session.meta);
            if (sessionTools) {
                tools.registerManager(sessionTools);
            }
            instance = new Session(
                session.meta,
                session.messages,
                tools,
                this.contextManagerFactory,
                this.logger,
                this.observer,
                {
                    emit: this.hooks.emit
                        ? (event) => this.hooks.emit?.(session.meta.id, event)
                        : undefined,
                    contextWindow: this.hooks.contextWindow
                }
            );
            tools.registerManager(createGoalToolManager({
                hasGoal: () => instance.meta.goal !== undefined,
                updateGoal: (update) => instance.updateGoal(update)
            }));
            instance.initializeContext(workingDirectoriesFor(session.meta));
        } catch (error) {
            tools.dispose();
            throw error;
        }
        this.sessions.set(instance.meta.id, instance);
        return instance;
    }

    private disposeToolManagers(): void {
        for (const manager of this.toolManagers.values()) {
            manager.dispose?.();
        }
        this.toolManagers.clear();
    }

    private assertToolManagerAvailable(managerId: string): void {
        if (
            managerId === DEFAULT_TOOL_MANAGER_ID ||
            managerId === GOAL_TOOL_MANAGER_ID ||
            managerId === AGENT_TEAM_TOOL_MANAGER_ID
        ) {
            throw new Error(`Tool manager id is reserved: ${managerId}`);
        }
        if (this.toolManagers.has(managerId)) {
            throw new Error(`Tool manager already registered: ${managerId}`);
        }
    }

    private applyContext(session: Session, context: JarvixSessionContext): void {
        delete session.meta.projectId;
        delete session.meta.workingDirectory;
        Object.assign(session.meta, context);
        session.markContextChanged();
    }
}
