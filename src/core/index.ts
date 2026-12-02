import { randomUUID } from "node:crypto";
import type { LlmAdapter } from "./llm/index.ts";
import { type JarvixLogger, noopLogger } from "./logger.ts";
import {
    elapsedMs,
    hashText,
    rate as tokensPerSecond
} from "./session/runtime/telemetry.ts";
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
    JarvixSessionSummary,
    SessionMessageSelection
} from "../protocol/session.ts";
import {
    defaultSessionName,
    sessionContextSchema,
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
import { generateSessionNameResult } from "./session/naming.ts";
import type { SkillCatalog } from "./skills/skill-catalog.ts";

export type JarvixOptions = {
    llm: LlmAdapter;
    config?: JarvixConfig;
    contextManagerFactory?: ContextManagerFactory;
    toolManagers?: readonly ToolManager[];
    logger?: JarvixLogger;
    observer?: AgentObserver;
    skillCatalog?: SkillCatalog;
};

export class Jarvix {
    private readonly listeners = new Set<JarvixListener>();
    private config: JarvixConfig;
    private readonly llm: LlmAdapter;
    private readonly sessions: SessionManager;
    private readonly skills: SkillCatalog | null;
    private readonly logger: JarvixLogger;
    private readonly observer: AgentObserver;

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
                emit: (sessionId, event) => this.emit(sessionId, event),
                contextWindow: () => resolveConfiguredModel(
                    this.config.providers,
                    this.config.selectedModel
                )?.model.contextWindow ?? null,
                getWebSearchConfig: () => this.config.webSearch
            }
        );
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
        for (const session of this.sessions.listLoaded()) {
            this.emitContextUsage(session);
        }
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
        const normalizedContext = sessionContextSchema.parse(context);
        if (normalizedContext.projectId && !loadProject(normalizedContext.projectId)) {
            throw new Error(`Project not found: ${normalizedContext.projectId}`);
        }
        const sessionName = name?.trim() || defaultSessionName(this.config.language);
        return this.snapshotSession(
            this.sessions.create(normalizedContext, sessionName, permission)
        );
    }

    loadSession(sessionId: string): JarvixSession | null {
        const session = this.sessions.load(sessionId);
        return session ? this.snapshotSession(session) : null;
    }

    forkSession(sessionId: string, selection: SessionMessageSelection): JarvixSession {
        return this.snapshotSession(this.sessions.fork(sessionId, selection, this.config.language));
    }

    releaseSession(sessionId: string): boolean {
        return this.sessions.releaseIfIdle(sessionId);
    }

    listSessions(): JarvixSessionSummary[] {
        return this.sessions.listSummaries().filter((session) => session.status === "active");
    }

    listArchivedSessions(): JarvixSessionSummary[] {
        return this.sessions.listArchivedSummaries();
    }

    reorderSessions(sessionIds: readonly string[]): void {
        this.sessions.reorder(sessionIds);
    }

    archiveSession(sessionId: string): void {
        this.sessions.updateStatus(sessionId, "archived");
    }

    unarchiveSession(sessionId: string): void {
        this.sessions.updateStatus(sessionId, "active");
    }

    deleteSession(sessionId: string): void {
        this.sessions.delete(sessionId);
    }

    updateSessionContext(
        sessionId: string,
        context: JarvixSessionContext
    ): JarvixSessionContext {
        const normalizedContext = sessionContextSchema.parse(context);
        if (normalizedContext.projectId && !loadProject(normalizedContext.projectId)) {
            throw new Error(`Project not found: ${normalizedContext.projectId}`);
        }
        const updated = this.sessions.updateContext(sessionId, normalizedContext);
        const session = this.sessions.getLoaded(sessionId);
        if (session) {
            this.emitContextUsage(session);
        }
        return updated;
    }

    getPermission(sessionId: string): PermissionMode {
        return this.sessions.require(sessionId).meta.permission;
    }

    getProviderContext(sessionId: string): JarvixProviderContext {
        const session = this.sessions.require(sessionId);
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
        const session = this.sessions.require(sessionId);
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
        const session = this.sessions.require(sessionId);
        return session.setGoal(sessionGoalContentSchema.parse(content));
    }

    clearGoal(sessionId: string): void {
        const session = this.sessions.require(sessionId);
        session.abort();
        session.clearGoal();
    }

    setPermission(sessionId: string, permission: PermissionMode): PermissionMode {
        const updated = this.sessions.updatePermission(sessionId, permission);
        const session = this.sessions.getLoaded(sessionId);
        if (session) {
            this.emitContextUsage(session);
        }
        return updated;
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
        const renamed = this.sessions.rename(sessionId, sessionNameSchema.parse(name));
        this.emit(sessionId, { type: "session.renamed", name: renamed });
        return renamed;
    }

    async autoNameSession(sessionId: string, firstPrompt?: string): Promise<string> {
        const startedAt = performance.now();
        const startedAtMs = Date.now();
        const { currentName, prompt } = this.sessions.namingContext(
            sessionId,
            firstPrompt
        );
        if (!prompt) {
            this.logger.warn("Session auto-naming requires a prompt", {
                sessionId
            });
            throw new Error("The session has no user prompt to name");
        }

        const runId = `run_${randomUUID()}`;
        const turnId = `${runId}:n0`;
        const selectedModel = this.config.selectedModel;
        let turnFinished = false;
        let runFinished = false;
        this.observer.runStarted({
            runId,
            sessionId,
            runType: "naming",
            startedAtMs,
            lastHeartbeatMs: startedAtMs,
            provider: selectedModel?.provider,
            model: selectedModel?.id,
            promptChars: prompt.length,
            promptHash: hashText(prompt)
        });
        this.observer.turnStarted({
            turnId,
            sessionId,
            runId,
            turnKind: "naming",
            turnIndex: 0,
            startedAtMs,
            provider: selectedModel?.provider,
            model: selectedModel?.id,
            messageCount: 1
        });

        try {
            const result = await generateSessionNameResult(
                this.llm,
                this.config,
                prompt
            );
            const endedAtMs = Date.now();
            const durationMs = Math.round(performance.now() - startedAt);
            const usage = result.usage;
            this.observer.turnFinished(turnId, {
                endedAtMs,
                durationMs: result.durationMs,
                outcome: "completed",
                ttftMs: result.ttftMs,
                firstTokenKind: result.ttftMs === undefined ? undefined : "text",
                generationMs: result.generationMs,
                inputTokens: usage?.inputTokens,
                outputTokens: usage?.outputTokens,
                cacheReadTokens: usage?.cacheReadTokens,
                cacheWriteTokens: usage?.cacheWriteTokens,
                reasoningTokens: usage?.reasoningTokens,
                costUsd: usage?.cost,
                tokensPerSecond: tokensPerSecond(usage?.outputTokens, result.generationMs),
                wallTokensPerSecond: tokensPerSecond(usage?.outputTokens, result.durationMs),
                stopReason: result.stopReason,
                responseId: result.responseId,
                responseModel: result.responseModel,
                toolCalls: 0,
                receivedTextChars: result.receivedTextChars
            });
            turnFinished = true;

            const update = this.sessions.renameIfUnchanged(
                sessionId,
                currentName,
                result.name
            );
            if (update.renamed) {
                this.emit(sessionId, { type: "session.renamed", name: update.name });
            }
            this.observer.runFinished(runId, {
                endedAtMs: Date.now(),
                durationMs,
                outcome: "completed",
                provider: selectedModel?.provider,
                model: selectedModel?.id,
                activeDurationMs: durationMs,
                llmTurns: 1,
                toolCalls: 0,
                agentSteps: 0,
                llmDurationMs: result.durationMs,
                ttftMs: result.ttftMs,
                inputTokens: usage?.inputTokens,
                outputTokens: usage?.outputTokens,
                cacheReadTokens: usage?.cacheReadTokens,
                cacheWriteTokens: usage?.cacheWriteTokens,
                reasoningTokens: usage?.reasoningTokens,
                costUsd: usage?.cost,
                tokensPerSecond: tokensPerSecond(usage?.outputTokens, result.generationMs),
                wallTokensPerSecond: tokensPerSecond(usage?.outputTokens, durationMs),
                finalStopReason: result.stopReason,
                toolSequenceJson: "[]"
            });
            runFinished = true;
            this.logger.info("Session auto-naming completed", {
                sessionId,
                runId,
                renamed: update.renamed,
                durationMs: elapsedMs(startedAt)
            });
            return update.name;
        } catch (error) {
            const message = error instanceof Error ? error.message : String(error);
            const failedAtModelResolve = message === "No model configured"
                || message.startsWith("Model not found:");
            const timedOut = /timed out/i.test(message);
            const endedAtMs = Date.now();
            const durationMs = Math.round(performance.now() - startedAt);
            if (!turnFinished) {
                this.observer.turnFinished(turnId, {
                    endedAtMs,
                    durationMs,
                    outcome: "error",
                    toolCalls: 0,
                    errorCode: failedAtModelResolve
                        ? "naming_model_resolve"
                        : timedOut
                            ? "naming_timeout"
                            : "naming_failed",
                    errorMessage: message
                });
                turnFinished = true;
            }
            if (!runFinished) {
                this.observer.runFinished(runId, {
                    endedAtMs,
                    durationMs,
                    outcome: "failed",
                    provider: selectedModel?.provider,
                    model: selectedModel?.id,
                    activeDurationMs: durationMs,
                    errorStage: failedAtModelResolve
                        ? "model_resolve"
                        : timedOut
                            ? "naming_timeout"
                            : "naming",
                    errorCode: failedAtModelResolve
                        ? "naming_model_resolve"
                        : timedOut
                            ? "naming_timeout"
                            : "naming_failed",
                    errorMessage: message,
                    llmTurns: failedAtModelResolve ? 0 : 1,
                    llmDurationMs: failedAtModelResolve ? 0 : durationMs,
                    toolCalls: 0,
                    agentSteps: 0,
                    toolSequenceJson: "[]"
                });
                runFinished = true;
            }
            this.logger.error("Session auto-naming failed", error, {
                sessionId,
                runId,
                durationMs: elapsedMs(startedAt)
            });
            throw error;
        }
    }

    private emit(sessionId: string, event: JarvixEvent): void {
        for (const listener of this.listeners) {
            listener(event, sessionId);
        }
    }

    private snapshotSession(session: Session): JarvixSession {
        const snapshot = session.snapshot();
        const contextUsage = this.contextUsageFor(session);
        return {
            ...snapshot,
            messageIds: snapshot.messages.map(ensureMessageRecordId),
            ...(contextUsage ? { contextUsage } : {})
        };
    }

    private contextUsageFor(session: Session): JarvixContextUsage | undefined {
        const resolved = resolveConfiguredModel(
            this.config.providers,
            this.config.selectedModel
        );
        return resolved
            ? session.contextUsage(
                resolved.model.contextWindow,
                workingDirectoriesFor(session.meta)
            )
            : undefined;
    }

    private emitContextUsage(session: Session): void {
        const usage = this.contextUsageFor(session);
        if (usage) {
            this.emit(session.meta.id, { type: "context.usage", usage });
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
        promptId?: string
    ): Promise<void> {
        const session = this.sessions.require(sessionId);
        await session.request(question, {
            llm: this.llm,
            config: this.config,
            workingDirectories: workingDirectoriesFor(session.meta),
            emit: (event) => this.emit(session.meta.id, event)
        }, promptId);
    }

    injectPrompt(
        question: string,
        sessionId: string,
        promptId: string
    ): boolean {
        const session = this.sessions.require(sessionId);
        return session.injectPrompt(question, promptId);
    }

    stopRequest(sessionId: string): void {
        this.sessions.require(sessionId).stopRequest();
    }

    async shutdown(): Promise<void> {
        await this.sessions.shutdown();
    }

    dispose(): void {
        this.sessions.dispose();
    }
}

function selectedModelLabel(config: JarvixConfig): string | null {
    const selection = config.selectedModel;
    return selection ? `${selection.provider}/${selection.id}` : null;
}
