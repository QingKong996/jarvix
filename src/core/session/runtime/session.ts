import type {
    LlmAssistantMessage,
    LlmMessage,
    LlmSystemMessage,
    LlmSystemNotice,
    LlmToolCallBlock,
    LlmUserMessage
} from "../../../protocol/llm.ts";
import type { RequestInterruption } from "../../../protocol/agent-team.ts";
import type { JarvixContextUsage } from "../../../protocol/context-usage.ts";
import type { JarvixEvent } from "../../../protocol/event.ts";
import type { JarvixProviderContext } from "../../../protocol/provider-context.ts";
import type { PermissionMode } from "../../../protocol/permission.ts";
import type {
    JarvixGoal,
    JarvixGoalUpdate,
    JarvixSession,
    JarvixSessionMeta
} from "../../../protocol/session.ts";
import { resolveReasoningLevel, type ProviderProtocol } from "../../../protocol/providers.ts";
import { resolveLlmTarget, type LlmRequest } from "../../llm/index.ts";
import { type JarvixLogger, noopLogger } from "../../logger.ts";
import {
    noopAgentObserver,
    type AgentObserver,
    type AgentRunOutcome
} from "../../observability/index.ts";
import {
    createDefaultTools,
    type ToolExecutor,
    type ToolManager
} from "../../../runtime/tools/index.ts";
import { workingDirectoriesFor } from "../directories.ts";
import {
    clearSessionGoal,
    updateSessionGoal
} from "../persistence/store.ts";
import { assignMessageRecordId, ensureMessageRecordId, messageRecordId } from "../persistence/records.ts";
import { skillContentMessage } from "../../skills/skill-catalog.ts";
import type { JarvixSkill } from "../../../protocol/skill.ts";
import { agentInstructionPathsForToolCall } from "./agent-instructions.ts";
import { AssistantDraft } from "./assistant-draft.ts";
import { AssistantTimingCollector } from "./assistant-timing.ts";
import { compactHistoryIfNeeded } from "./context-compaction.ts";
import {
    CONTEXT_SNAPSHOT_KEYS,
    ContextSnapshotTracker,
    injectContext,
    isPersistedContextInjectionMessage,
    type ContextInjection,
    type ContextSnapshotSource
} from "./context-injection.ts";
import {
    createDefaultContextManager,
    type ContextManager,
    type ContextManagerFactory
} from "./context-manager.ts";
import { estimateContextBreakdown } from "./context-usage.ts";
import {
    PendingMessageQueue,
    type PendingPrompt,
    type PendingSystemMessage
} from "./pending-messages.ts";
import { SessionPersistenceQueue } from "./persistence-queue.ts";
import {
    elapsedMs,
    errorMessage,
    failureFor,
    hashText,
    hashToolset,
    llmFailureCode,
    RunRecorder,
    streamObservedTurn
} from "./telemetry.ts";
import {
    ToolCallRunner,
    type ToolTelemetryContext
} from "./tool-runner.ts";
import {
    createRunToolState,
    mcpToolDefinitionsFingerprint,
    mcpToolSnapshotSource,
    syncRunToolState,
    type RunToolState
} from "./tool-state.ts";
import type { SessionRequestOptions, SessionRequestResult, SessionRuntime } from "./types.ts";

export const MAX_TOOL_ROUNDS = 32;
const SHUTDOWN_TIMEOUT_MS = 10_000;
export type { SessionRuntime } from "./types.ts";

export type SessionHooks = {
    emit?: (event: JarvixEvent) => void;
    contextWindow?: () => number | null;
};

type TurnDecision = "continue" | "complete" | "failed";

type TurnContext = {
    runtime: SessionRuntime;
    signal: AbortSignal;
    contextWindow: number;
    requestStartedAt: number;
    request: Omit<LlmRequest, "messages" | "signal" | "tools">;
    api: ProviderProtocol | undefined;
    run: RunRecorder;
};

/** In-memory state for one conversation. */
export class Session {
    readonly meta: JarvixSessionMeta;
    private readonly history: LlmMessage[];
    private readonly persistence: SessionPersistenceQueue;
    private readonly pendingMessages = new PendingMessageQueue();
    private readonly contextManager: ContextManager;
    private readonly toolRunner: ToolCallRunner;
    private readonly logger: JarvixLogger;
    private readonly observer: AgentObserver;
    private readonly hooks: SessionHooks;
    private readonly idleWaiters = new Set<() => void>();
    private running = false;
    private streamOpen = false;
    private toolUseOpen = false;
    private requestController: AbortController | null = null;
    private lastRuntime: SessionRuntime | null = null;
    private contextWindow: number | null = null;
    private shutdownPromise: Promise<void> | null = null;
    private activeRun: RunRecorder | null = null;
    private toolState: RunToolState | null = null;
    private contextInitialized = false;
    private contextChanged = false;
    private readonly contextSnapshots = new ContextSnapshotTracker();
    private goalContextMessage: LlmSystemMessage | null = null;

    constructor(
        meta: JarvixSessionMeta,
        messages: readonly LlmMessage[] = [],
        tools: ToolExecutor = createDefaultTools(),
        contextManagerFactory: ContextManagerFactory = createDefaultContextManager,
        logger: JarvixLogger = noopLogger,
        observer: AgentObserver = noopAgentObserver,
        hooks: SessionHooks = {}
    ) {
        this.meta = meta;
        this.logger = logger;
        this.observer = observer;
        this.hooks = hooks;
        this.contextManager = contextManagerFactory(() => this.meta.permission);
        this.history = this.contextManager.initializeHistory(messages);
        const persistedContext = this.history.filter(
            isPersistedContextInjectionMessage
        );
        for (const message of persistedContext) {
            if (message.contextKey && message.contextFingerprint) {
                this.contextSnapshots.update(
                    message.contextKey,
                    message.contextFingerprint
                );
            }
        }
        this.goalContextMessage = persistedContext.findLast(
            (message) => message.contextKey === "goal"
        ) ?? null;
        this.persistence = new SessionPersistenceQueue(meta.id);
        this.toolRunner = new ToolCallRunner({
            tools,
            permission: () => this.meta.permission,
            append: (message) => this.append(message),
            queueBackgroundExitNotice: (runtime, sessionId, exitCode, error, unreadCharacters) => {
                this.queueBackgroundExitNotice(
                    runtime,
                    sessionId,
                    exitCode,
                    error,
                    unreadCharacters
                );
            },
            sessionId: meta.id,
            logger,
            observer
        });
    }

    async request(question: string, runtime: SessionRuntime, promptId?: string): Promise<void> {
        await this.runRequest(question, runtime, promptId);
    }

    async runRequest(
        question: string,
        runtime: SessionRuntime,
        promptId?: string,
        options: SessionRequestOptions = {}
    ): Promise<SessionRequestResult> {
        if (this.running) {
            this.logger.warn("Rejected request because the session is busy", {
                sessionId: this.meta.id
            });
            throw new Error(`Session is busy: ${this.meta.id}`);
        }
        const prompt = question.trim();
        if (!options.automatic && prompt.length === 0 && (!this.meta.goal || this.meta.goal.status === "completed")) {
            throw new Error("A request requires a prompt or an unfinished goal");
        }
        const selectedModel = runtime.config.selectedModel;
        const run = new RunRecorder({
            observer: this.observer,
            sessionId: this.meta.id,
            permission: this.meta.permission,
            prompt: question,
            historyMessagesAtStart: this.history.length,
            maxRounds: MAX_TOOL_ROUNDS,
            provider: selectedModel?.provider,
            model: selectedModel?.id
        });
        let outcome: AgentRunOutcome = "failed";
        let stage = "setup";

        this.running = true;
        this.activeRun = run;
        this.lastRuntime = runtime;
        const controller = new AbortController();
        const { signal } = controller;
        this.requestController = controller;
        this.logger.info("Session request started", {
            sessionId: this.meta.id,
            runId: run.runId,
            promptLength: question.length,
            permission: this.meta.permission
        });

        try {
            stage = "setup";
            const workingDirectories = runtime.workingDirectories ?? [];
            this.initializeContext(workingDirectories);
            this.refreshContext(workingDirectories);
            this.contextChanged = false;
            if (!options.automatic && prompt.length === 0 && this.meta.goal?.status === "paused") {
                this.updateGoal({ status: "in_progress" });
            }
            if (prompt.length > 0) {
                stage = "persistence";
                const message: LlmUserMessage = {
                    role: "user",
                    content: question,
                    timestamp: Date.now()
                };
                if (options.promptRecordId) {
                    this.appendOnce(message, options.promptRecordId);
                } else {
                    this.append(message);
                }
                if (promptId !== undefined) {
                    runtime.emit({
                        type: "prompt.committed",
                        promptId,
                        text: question,
                        messageId: ensureMessageRecordId(message)
                    });
                }
            }
            if (options.recovery) {
                this.recordInterruption(options.recovery.noticeId, options.recovery.interruption, true);
            }

            stage = "model_resolve";
            const { selection, definition, model, apiKey, protocol } = resolveLlmTarget(
                runtime.llm,
                runtime.config
            );
            const reasoning = resolveReasoningLevel(
                definition,
                runtime.config.reasoning
            );
            const registeredTools = this.registeredTools();
            this.toolState = createRunToolState(registeredTools);
            run.provider = selection.provider;
            run.model = selection.id;
            run.contextWindow = definition.contextWindow;
            run.reasoningLevel = reasoning;
            run.systemPromptHash = hashText(this.contextManager.systemPrompt);
            run.toolsetHash = hashToolset(registeredTools);
            run.toolCount = registeredTools.length;

            this.contextWindow = definition.contextWindow;
            run.contextTokensStart = this.contextTokens(
                definition.contextWindow,
                workingDirectories
            );
            run.observeStart();
            this.logger.debug("Session request resolved model", {
                sessionId: this.meta.id,
                runId: run.runId,
                provider: selection.provider,
                model: selection.id,
                reasoning: runtime.config.reasoning,
                messageCount: this.history.length
            });

            const turn: TurnContext = {
                runtime,
                signal,
                contextWindow: definition.contextWindow,
                requestStartedAt: run.startedAt,
                api: protocol,
                request: {
                    model,
                    systemPrompt: this.contextManager.systemPrompt,
                    reasoning,
                    apiKey,
                    maxTokens: definition.maxTokens
                },
                run
            };
            stage = "persistence";
            this.flushMailbox(runtime);
            stage = "compaction";
            await this.compactContextIfNeeded(turn);
            this.emitContextUsage(turn);

            for (let round = 0; ;) {
                if (signal.aborted) {
                    outcome = "aborted";
                    break;
                }
                if (round >= MAX_TOOL_ROUNDS) {
                    run.maxRoundsHit = true;
                    stage = "agent_loop";
                    throw new Error(`Tool call limit exceeded (${MAX_TOOL_ROUNDS})`);
                }

                stage = "compaction";
                await this.compactContextIfNeeded(turn);
                if (signal.aborted) {
                    outcome = "aborted";
                    break;
                }
                if (this.contextChanged) {
                    this.refreshContext(runtime.workingDirectories);
                    this.contextChanged = false;
                }
                stage = "persistence";
                this.flushMailbox(runtime);
                stage = "llm_stream";
                const decision = await this.takeTurn(turn);
                if (signal.aborted) {
                    outcome = "aborted";
                    break;
                }
                if (decision === "failed") {
                    outcome = "failed";
                    break;
                }
                stage = "persistence";
                const hasPrompt = this.flushPendingTurnMessages(runtime);
                if (hasPrompt || runtime.mailbox?.pending().length) {
                    round = 0;
                    continue;
                }
                if (decision === "complete") {
                    if (this.meta.goal?.status === "in_progress") {
                        round = 0;
                        continue;
                    }
                    outcome = "completed";
                    break;
                }
                round += 1;
            }
        } catch (error) {
            if (signal.aborted) {
                outcome = "aborted";
            } else {
                outcome = run.maxRoundsHit ? "max_rounds" : "failed";
                run.failure ??= failureFor(stage, error);
                const reason = errorMessage(error) ?? String(error);
                this.logger.error("Session request failed", error, {
                    sessionId: this.meta.id,
                    runId: run.runId,
                    stage,
                    durationMs: elapsedMs(run.startedAt)
                });
                runtime.emit({ type: "request.error", error: reason });
                throw error;
            }
        } finally {
            try {
                this.toolUseOpen = false;
                this.streamOpen = false;
                this.pendingMessages.discardPrompts();
                this.flushPendingSystemMessages(runtime);
                this.toolState = null;
                const contextTokensEnd = run.contextWindow === undefined
                    ? undefined
                    : this.contextTokens(
                        run.contextWindow,
                        runtime.workingDirectories ?? []
                    );
                run.finish(outcome, contextTokensEnd);
            } finally {
                if (this.activeRun === run) {
                    this.activeRun = null;
                }
                this.running = false;
                if (this.requestController === controller) {
                    this.requestController = null;
                }
                this.notifyIdle();
                this.logger.info("Session request finished", {
                    sessionId: this.meta.id,
                    runId: run.runId,
                    durationMs: elapsedMs(run.startedAt),
                    outcome
                });
            }
        }
        return { outcome, reason: run.failure?.message };
    }

    get hasPendingPrompt(): boolean {
        return this.pendingMessages.hasPrompts;
    }

    recordInterruption(id: string, interruption: RequestInterruption, resuming = false): void {
        const description = interruption.source === "user"
            ? "The user interrupted the previous request."
            : "The previous request was interrupted by the system.";
        const lines = [description];
        if (interruption.reason) {
            lines.push(`Reason: ${interruption.reason}`);
        }
        if (resuming) {
            lines.push("Resume from the stored conversation and check the outcome of any action interrupted before its result was recorded.");
        }
        const message: LlmSystemMessage = {
            role: "system",
            content: lines.join("\n"),
            timestamp: Date.now(),
            notice: { kind: "request.interrupted", ...interruption }
        };
        if (this.appendOnce(message, id)) {
            this.emitEvent({ type: "system.message", message, messageId: id });
        }
    }

    abort(): void {
        this.pendingMessages.discardPrompts();
        const runId = this.activeRun?.runId;
        if (this.running) {
            this.logger.info("Aborting session request", {
                sessionId: this.meta.id
            });
        }
        this.requestController?.abort();
        if (this.running) {
            this.observer.event({
                tsMs: Date.now(),
                event: "request.abort_requested",
                sessionId: this.meta.id,
                runId
            });
        }
    }

    stopRequest(): void {
        this.abort();
        if (this.meta.goal?.status === "in_progress") {
            this.updateGoal({ status: "paused" });
        }
    }

    setGoal(content: string): JarvixGoal {
        return this.saveGoal({ content, status: "in_progress" });
    }

    updateGoal(update: JarvixGoalUpdate): JarvixGoal {
        if (!this.meta.goal) {
            throw new Error("There is no session goal to update.");
        }
        return this.saveGoal(update);
    }

    clearGoal(): void {
        clearSessionGoal(this.meta.id);
        delete this.meta.goal;
        this.syncGoalContext("The session goal was cleared.");
        this.emitGoal();
    }

    injectPrompt(question: string, promptId: string): boolean {
        const text = question.trim();
        const id = promptId.trim();
        if (
            !this.running ||
            this.requestController?.signal.aborted ||
            text.length === 0 ||
            id.length === 0
        ) {
            this.logger.debug("Ignored prompt injection", {
                sessionId: this.meta.id,
                promptId
            });
            return false;
        }
        this.pendingMessages.addPrompt(id, text);
        this.logger.debug("Queued injected prompt", {
            sessionId: this.meta.id,
            promptId: id,
            promptLength: text.length
        });
        return true;
    }

    queueStartingPrompt(question: string, promptId: string): void {
        this.pendingMessages.addPrompt(promptId, question.trim());
    }

    applyPermission(permission: PermissionMode): void {
        const previous = this.meta.permission;
        this.meta.permission = permission;
        if (previous === permission) {
            return;
        }
        this.contextChanged = true;
        this.logger.info("Session permission changed", {
            sessionId: this.meta.id,
            previous,
            permission
        });
    }

    markContextChanged(): void {
        this.contextChanged = true;
    }

    registerToolManager(manager: ToolManager): void {
        this.toolRunner.registerToolManager(manager);
    }

    initializeContext(workingDirectories: readonly string[] = []): void {
        if (this.contextInitialized) {
            return;
        }
        const context = this.contextSnapshots.initialize(
            this.contextSources(workingDirectories)
        );
        const persisted: LlmSystemMessage[] = [];
        for (const injection of [...context].reverse()) {
            persisted.unshift(injectContext(this.history, {
                ...injection,
                placement: { at: "start" }
            }));
        }
        for (const message of persisted) {
            this.persistence.enqueue(message);
        }
        this.syncGoalContext();
        this.contextInitialized = true;
    }

    refreshContext(
        workingDirectories: readonly string[] = []
    ): LlmSystemMessage[] {
        this.initializeContext(workingDirectories);
        const changes = this.contextSnapshots.refresh(
            this.contextSources(workingDirectories)
        );
        const messages: LlmSystemMessage[] = [];
        for (const change of changes) {
            messages.push(this.appendContext(change));
        }
        return messages;
    }

    loadSkill(skill: JarvixSkill, body: string): void {
        if (this.running) {
            throw new Error("Stop the active request before loading a skill");
        }
        this.appendContext({
            declaration: `Skill "${skill.name}" was loaded for this session.`,
            content: skillContentMessage(skill, body).content,
            contextKey: `skill:${skill.name}`,
            contextFingerprint: hashText(`${skill.location}\0${body}`)
        });
    }

    async unregisterToolManager(managerId: string): Promise<void> {
        await this.toolRunner.unregisterToolManager(managerId);
    }

    snapshot(): JarvixSession {
        return {
            meta: this.meta,
            messages: this.contextManager.visibleHistory(this.history)
        };
    }

    assertCanFork(): void {
        if (this.meta.status !== "active") {
            throw new Error(`Session is archived: ${this.meta.id}`);
        }
        if (this.running || this.persistence.pendingCount > 0) {
            throw new Error(`Session is busy: ${this.meta.id}`);
        }
    }

    providerContext(workingDirectories: readonly string[] = []): JarvixProviderContext {
        this.initializeContext(workingDirectories);
        const request = this.contextManager.prepareRequest(this.history);
        return {
            ...request,
            breakdown: estimateContextBreakdown({
                ...request,
                tools: this.toolState?.base ?? this.registeredTools()
            })
        };
    }

    contextUsage(
        contextWindow: number,
        workingDirectories: readonly string[] = []
    ): JarvixContextUsage {
        this.initializeContext(workingDirectories);
        return this.contextManager.estimateUsage({
            contextWindow,
            history: this.history,
            tools: this.registeredTools()
        });
    }

    canRelease(): boolean {
        return !this.running
            && !this.streamOpen
            && !this.toolUseOpen
            && this.requestController === null
            && this.pendingMessages.length === 0
            && this.persistence.pendingCount === 0
            && !this.toolRunner.hasActiveWork;
    }

    release(): boolean {
        if (!this.canRelease()) {
            return false;
        }
        this.toolRunner.dispose();
        this.lastRuntime = null;
        return true;
    }

    shutdown(timeoutMs = SHUTDOWN_TIMEOUT_MS): Promise<void> {
        this.shutdownPromise ??= this.shutdownWithinDeadline(timeoutMs);
        return this.shutdownPromise;
    }

    dispose(): void {
        this.abort();
        this.toolRunner.dispose();
    }

    private async takeTurn(turn: TurnContext): Promise<TurnDecision> {
        const { runtime, signal, run } = turn;
        if (signal.aborted) {
            return "failed";
        }

        const turnIndex = run.mainTurnIndex;
        run.mainTurnIndex += 1;
        run.llmTurns += 1;
        run.agentSteps += 1;
        const turnId = `${run.runId}:t${turnIndex}`;
        const streamStartedAt = performance.now();
        const assistantTiming = new AssistantTimingCollector(Date.now());
        const assistantDraft = new AssistantDraft();
        let receivedDone = false;
        this.syncToolState();
        const toolState = this.toolState;
        const requestContext = this.contextManager.prepareRequest(this.history);
        const messages = requestContext.messages;
        if (toolState) {
            for (const change of toolState.changes) {
                messages.push(change);
            }
        }
        const workingDirectories = runtime.workingDirectories ?? [];

        this.streamOpen = true;
        let turnResult;
        try {
            turnResult = await streamObservedTurn({
                llm: runtime.llm,
                observer: this.observer,
                sessionId: this.meta.id,
                runId: run.runId,
                turnId,
                turnKind: "main",
                turnIndex,
                request: {
                    ...turn.request,
                    systemPrompt: requestContext.systemPrompt,
                    tools: toolState?.base ?? this.registeredTools(),
                    messages
                },
                signal,
                contextTokensBefore: this.contextTokens(
                    turn.contextWindow,
                    workingDirectories
                ),
                contextTokensAfter: () => this.contextTokens(
                    turn.contextWindow,
                    workingDirectories
                ),
                errorStage: "llm_stream",
                defaultErrorCode: "llm_turn_failed",
                noCompletionMessage: "Model response ended without a completion event",
                requestStartedAt: turn.requestStartedAt,
                recorder: run,
                onEvent: (event) => {
                    assistantTiming.observe(event);
                    if (event.type === "done") {
                        receivedDone = true;
                        event.message.timing = assistantTiming.finish();
                        runtime.emit({ ...event, messageId: ensureMessageRecordId(event.message) });
                        try {
                            this.append(event.message);
                        } catch (error) {
                            run.failure ??= failureFor("persistence", error);
                            throw error;
                        }
                        this.toolUseOpen = event.message.stopReason === "toolUse";
                    } else {
                        assistantDraft.observe(event);
                        runtime.emit(event);
                    }
                },
                onStreamError: (message: LlmAssistantMessage) => {
                    this.logger.warn("Model stream returned an error", {
                        sessionId: this.meta.id,
                        runId: run.runId,
                        turnId,
                        provider: message.provider,
                        model: message.model,
                        error: message.errorMessage
                    });
                }
            });
        } finally {
            this.streamOpen = false;
            if (signal.aborted && !receivedDone) {
                this.saveInterruptedAssistant(turn, turnId, assistantDraft, assistantTiming);
            }
            this.emitContextUsage(turn);
        }

        if (signal.aborted) {
            return "failed";
        }
        const completed = turnResult.completed;
        if (!completed) {
            run.failure ??= {
                stage: "llm_stream",
                code: turnResult.streamErrorReported
                    ? llmFailureCode(
                        turnResult.streamErrorMessage,
                        turnResult.providerHttpStatus
                    )
                    : "llm_no_completion",
                message: turnResult.streamErrorMessage
                    ?? "Model response ended without a completion event"
            };
            return "failed";
        }
        if (completed.stopReason === "aborted" || completed.stopReason === "error") {
            run.failure ??= {
                stage: "llm_stream",
                code: completed.stopReason === "aborted" ? "llm_interrupted" : "llm_turn_failed",
                message: completed.errorMessage || (completed.stopReason === "aborted" ? "" : "Model returned an error")
            };
            return "failed";
        }

        const toolCalls = completed.stopReason === "toolUse"
            ? completed.content.filter(
                (block): block is LlmToolCallBlock => block.type === "toolCall"
            )
            : [];
        this.logger.debug("Model response received", {
            sessionId: this.meta.id,
            runId: run.runId,
            turnId,
            provider: completed.provider,
            model: completed.model,
            stopReason: completed.stopReason,
            toolCallCount: toolCalls.length,
            inputTokens: completed.usage.inputTokens,
            outputTokens: completed.usage.outputTokens,
            cacheReadTokens: completed.usage.cacheReadTokens,
            durationMs: elapsedMs(streamStartedAt)
        });
        if (toolCalls.length === 0) {
            this.toolUseOpen = false;
            return "complete";
        }
        const initialGoalStatus = this.meta.goal?.status;
        const toolTelemetry = run.telemetryForToolCalls(
            turnId,
            turnIndex,
            toolCalls
        );
        try {
            for (const [index, toolCall] of toolCalls.entries()) {
                if (signal.aborted) {
                    for (let remaining = index; remaining < toolCalls.length; remaining += 1) {
                        this.toolRunner.cancel(
                            toolCalls[remaining]!,
                            runtime,
                            toolTelemetry[remaining]
                        );
                    }
                    break;
                }
                await this.executeToolCall(
                    toolCall,
                    runtime,
                    signal,
                    toolTelemetry[index]
                );
                this.syncToolState();
                this.emitContextUsage(turn);
            }
        } finally {
            this.toolUseOpen = false;
        }
        if (signal.aborted) {
            return "failed";
        }
        this.appendAgentInstructionsForToolCalls(toolCalls, runtime);
        const status = this.meta.goal?.status;
        return status !== initialGoalStatus && (status === "paused" || status === "completed")
            ? "complete"
            : "continue";
    }

    private saveInterruptedAssistant(
        { runtime, request, api, run }: TurnContext,
        turnId: string,
        draft: AssistantDraft,
        collector: AssistantTimingCollector
    ): void {
        const content = draft.content();
        if (content.length === 0) {
            return;
        }
        const timing = collector.finish();
        const message: LlmAssistantMessage = {
            role: "assistant",
            content,
            provider: request.model.provider,
            model: request.model.id,
            api: api ?? "",
            usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
            stopReason: "aborted",
            timestamp: timing.startedAt,
            timing
        };
        try {
            this.append(message);
        } catch (error) {
            run.failure ??= failureFor("persistence", error);
            this.logger.error("Failed to save interrupted assistant message", error, { sessionId: this.meta.id, turnId });
            return;
        }
        runtime.emit({ type: "done", message, messageId: ensureMessageRecordId(message) });
    }

    private async compactContextIfNeeded(turn: TurnContext): Promise<void> {
        const workingDirectories = turn.runtime.workingDirectories ?? [];
        await compactHistoryIfNeeded({
            sessionId: this.meta.id,
            history: this.history,
            contextWindow: turn.contextWindow,
            thresholdPercent: turn.runtime.config.contextCompactionThresholdPercent,
            llm: turn.runtime.llm,
            observer: this.observer,
            logger: this.logger,
            requestBase: turn.request,
            signal: turn.signal,
            recorder: turn.run,
            estimateTokens: () => this.contextUsage(
                turn.contextWindow,
                workingDirectories
            ).estimatedTokens,
            setStreamOpen: (open) => {
                this.streamOpen = open;
            },
            onCompacted: (message, selected) => {
                const goalContext = this.goalContextMessage;
                this.persistence.enqueueCompaction(message, selected);
                if (goalContext && selected.includes(goalContext)) {
                    this.goalContextMessage = this.appendContext({
                        content: goalContext.content,
                        contextKey: goalContext.contextKey,
                        contextFingerprint: goalContext.contextFingerprint
                    });
                }
                this.emitContextUsage(turn);
            }
        });
    }

    private contextSources(
        workingDirectories: readonly string[]
    ): readonly ContextSnapshotSource[] {
        const parentId = this.meta.agentParentId;
        return [
            ...(this.contextManager.contextSources?.(workingDirectories) ?? []),
            mcpToolSnapshotSource(this.mcpSnapshotTools()),
            ...(parentId ? [{
                key: CONTEXT_SNAPSHOT_KEYS.agentTeam,
                fingerprint: parentId,
                initial: {
                    declaration: `You are a subagent of the main agent (${parentId}).`,
                    content: "Follow your assignment from the mailbox. Use send_message to report results to the main agent and change_status to report task progress. Send the result before reporting task completion."
                }
            }] : [])
        ];
    }

    private contextTokens(
        contextWindow: number,
        workingDirectories: readonly string[]
    ): number | undefined {
        try {
            return this.contextUsage(
                contextWindow,
                workingDirectories
            ).estimatedTokens;
        } catch (error) {
            this.logger.debug("Context usage estimate failed", {
                sessionId: this.meta.id,
                reason: errorMessage(error)
            });
            return undefined;
        }
    }

    private async shutdownWithinDeadline(timeoutMs: number): Promise<void> {
        this.logger.info("Session shutdown started", {
            sessionId: this.meta.id,
            timeoutMs
        });
        let timer: ReturnType<typeof setTimeout> | undefined;
        const deadline = new Promise<false>((resolvePromise) => {
            timer = setTimeout(() => resolvePromise(false), timeoutMs);
        });
        try {
            const completed = await Promise.race([
                this.shutdownInternal().then(() => true as const),
                deadline
            ]);
            if (completed) {
                this.logger.info("Session shutdown finished", {
                    sessionId: this.meta.id
                });
                return;
            }
            this.logger.warn("Session shutdown timed out", {
                sessionId: this.meta.id,
                timeoutMs
            });
            this.toolRunner.dispose();
            this.lastRuntime = null;
        } finally {
            clearTimeout(timer);
        }
    }

    private async shutdownInternal(): Promise<void> {
        this.abort();
        await this.waitForIdle();
        try {
            const events = await this.toolRunner.stop();
            for (const event of events) {
                this.emitEvent(event);
            }
        } finally {
            this.toolRunner.dispose();
            this.lastRuntime = null;
        }
    }

    private waitForIdle(): Promise<void> {
        if (!this.running) {
            return Promise.resolve();
        }
        return new Promise((resolvePromise) => {
            this.idleWaiters.add(resolvePromise);
        });
    }

    private notifyIdle(): void {
        for (const resolvePromise of this.idleWaiters) {
            resolvePromise();
        }
        this.idleWaiters.clear();
    }

    private async executeToolCall(
        toolCall: LlmToolCallBlock,
        runtime: SessionRuntime,
        signal: AbortSignal,
        telemetry?: ToolTelemetryContext
    ): Promise<void> {
        await this.toolRunner.execute(toolCall, runtime, signal, telemetry);
    }

    private registeredTools() {
        return this.toolRunner.registeredTools(this.meta.permission);
    }

    private mcpSnapshotTools() {
        return this.toolRunner.contextSnapshotTools();
    }

    private syncToolState(): void {
        const state = this.toolState;
        if (!state) {
            return;
        }
        const current = this.registeredTools();
        if (syncRunToolState(state, current)) {
            this.contextSnapshots.update(
                CONTEXT_SNAPSHOT_KEYS.mcp,
                mcpToolDefinitionsFingerprint(this.mcpSnapshotTools())
            );
            this.logger.debug("Tool declarations changed", {
                sessionId: this.meta.id,
                runId: this.activeRun?.runId,
                toolCount: state.current.length,
                changeCount: state.changes.length
            });
        }
    }

    private appendAgentInstructionsForToolCalls(
        toolCalls: readonly LlmToolCallBlock[],
        runtime: SessionRuntime
    ): void {
        const workingDirectories = runtime.workingDirectories ?? [];
        if (workingDirectories.length === 0) {
            return;
        }
        const paths = toolCalls.flatMap(
            (toolCall) => agentInstructionPathsForToolCall(toolCall, workingDirectories)
        );
        if (paths.length === 0) {
            return;
        }
        const sources = this.contextManager.discoverAgentInstructions?.(
            paths,
            workingDirectories
        ) ?? [];
        if (sources.length === 0) {
            return;
        }

        const agentSource = this.contextManager.contextSource?.(
            CONTEXT_SNAPSHOT_KEYS.agents,
            workingDirectories
        );
        if (!agentSource) {
            return;
        }
        const changes = this.contextSnapshots.refresh([agentSource]);
        if (changes.length === 0) {
            return;
        }
        for (const change of changes) {
            this.appendContext(change);
        }
        this.emitContextUsageFor(runtime, this.contextWindow);
        this.logger.info("Loaded AGENTS.md instructions", {
            sessionId: this.meta.id,
            paths: sources.map((source) => source.path)
        });
    }

    private emitEvent(event: JarvixEvent): void {
        (this.lastRuntime?.emit ?? this.hooks.emit)?.(event);
    }

    private emitContextUsage(turn: TurnContext): void {
        this.emitContextUsageFor(turn.runtime, turn.contextWindow);
    }

    private emitContextUsageFor(
        runtime: SessionRuntime,
        contextWindow: number | null
    ): void {
        if (contextWindow === null) {
            return;
        }
        runtime.emit({
            type: "context.usage",
            usage: this.contextUsage(contextWindow, runtime.workingDirectories)
        });
    }

    private emitGoal(): void {
        this.emitEvent({
            type: "goal.updated",
            goal: this.meta.goal ?? null
        });
        const window = this.hooks.contextWindow?.() ?? this.contextWindow;
        if (window === null) {
            return;
        }
        const workingDirectories = this.lastRuntime?.workingDirectories
            ?? workingDirectoriesFor(this.meta);
        this.emitEvent({
            type: "context.usage",
            usage: this.contextUsage(window, workingDirectories)
        });
    }

    private queueBackgroundExitNotice(
        runtime: SessionRuntime,
        sessionId: string,
        exitCode: number | null,
        error: string | null,
        unreadCharacters: number
    ): void {
        this.logger.info("Background shell task exited", {
            sessionId: this.meta.id,
            taskId: sessionId,
            exitCode,
            hasError: error !== null,
            unreadCharacters
        });
        const notice: LlmSystemNotice = {
            kind: "background.task_exit",
            sessionId,
            exitCode,
            errorMessage: error,
            unreadCharacters
        };
        const message: LlmSystemMessage = {
            role: "system",
            content: [
                `Background shell task ${sessionId} exited with code ${exitCode ?? "unknown"}.`,
                error ? `Error: ${error}` : null,
                `${unreadCharacters} characters of output are still buffered and unread.`,
                `Use write_stdin with sessionId ${sessionId} and an empty command to retrieve the buffer before continuing.`
            ].filter((line): line is string => line !== null).join("\n"),
            timestamp: Date.now(),
            notice
        };
        this.pendingMessages.addSystemMessage(message);
        this.flushPendingSystemMessages(runtime);
    }

    private flushPendingTurnMessages(runtime: SessionRuntime): boolean {
        return this.pendingMessages.flush({
            insertPrompt: (pending) => this.insertPrompt(pending, runtime),
            insertSystem: (pending) => this.insertSystemMessage(pending, runtime)
        });
    }

    private flushMailbox(runtime: SessionRuntime): void {
        const mailbox = runtime.mailbox;
        if (!mailbox) {
            return;
        }
        for (const mail of mailbox.pending()) {
            const message: LlmUserMessage = {
                role: "user",
                context: "agent-mail",
                content: `Mailbox message from ${JSON.stringify(mail.from.name)} (${mail.from.id}):\n${mail.content}`,
                timestamp: mail.sentAt
            };
            const inserted = this.appendOnce(message, mail.id);
            mailbox.acknowledge(mail.id);
            if (inserted) {
                runtime.emit({ type: "agent.mail", message, messageId: mail.id });
            }
        }
    }

    private insertPrompt(pending: PendingPrompt, runtime: SessionRuntime): void {
        this.refreshContext(runtime.workingDirectories ?? []);
        const message: LlmUserMessage = {
            role: "user",
            content: pending.text,
            timestamp: Date.now()
        };
        this.append(message);
        if (this.activeRun) {
            this.activeRun.injectedPrompts += 1;
        }
        this.emitContextUsageFor(runtime, this.contextWindow);
        runtime.emit({
            type: "prompt.injected",
            promptId: pending.id,
            text: pending.text,
            messageId: ensureMessageRecordId(message)
        });
    }

    private insertSystemMessage(
        pending: PendingSystemMessage,
        runtime: SessionRuntime
    ): void {
        try {
            this.append(pending.message);
        } catch (error) {
            const reason = errorMessage(error) ?? String(error);
            this.logger.error("Failed to persist a pending system message", error, {
                sessionId: this.meta.id
            });
            runtime.emit({
                type: "request.error",
                error: `Failed to persist system message: ${reason}`
            });
            return;
        }
        this.emitContextUsageFor(runtime, this.contextWindow);
        runtime.emit({ type: "system.message", message: pending.message });
    }

    private flushPendingSystemMessages(runtime: SessionRuntime): void {
        this.pendingMessages.flushSystemMessages({
            insertPrompt: (pending) => this.insertPrompt(pending, runtime),
            insertSystem: (pending) => this.insertSystemMessage(pending, runtime)
        }, this.streamOpen || this.toolUseOpen);
    }

    private appendContext(
        injection: ContextInjection
    ): LlmSystemMessage {
        const message = injectContext(this.history, injection);
        this.persistence.enqueue(message);
        return message;
    }

    private saveGoal(update: JarvixGoalUpdate): JarvixGoal {
        const previous = this.meta.goal;
        const goal = updateSessionGoal(this.meta.id, update);
        this.meta.goal = goal;
        this.syncGoalContext(!previous
            ? "An active goal was set for this session."
            : previous.content !== goal.content
                ? "The session goal was replaced. Only the latest goal applies."
                : undefined);
        this.emitGoal();
        return goal;
    }

    private syncGoalContext(declaration?: string): void {
        const goal = this.meta.goal;
        if (!goal && !this.goalContextMessage) {
            return;
        }
        const fingerprint = hashText(goal ? `${goal.status}\0${goal.content}` : "cleared");
        if (this.goalContextMessage?.contextFingerprint === fingerprint) {
            return;
        }
        this.goalContextMessage = this.appendContext({
            declaration: declaration ?? "The current session goal state supersedes any earlier goal state.",
            content: goal ? goalContextContent(goal) : "No goal is active.",
            contextKey: "goal",
            contextFingerprint: fingerprint
        });
    }

    /** Update memory first, then flush the pending write queue in order. */
    private append(message: LlmMessage): void {
        this.history.push(message);
        this.persistence.enqueue(message);
    }

    private appendOnce(message: LlmMessage, id: string): boolean {
        this.persistence.flush();
        if (this.history.some((entry) => messageRecordId(entry) === id)) {
            return false;
        }
        assignMessageRecordId(message, id);
        this.append(message);
        return true;
    }
}

function goalContextContent(goal: JarvixGoal): string {
    const description = goal.status === "in_progress"
        ? [
            "The session goal is in progress. Continue working rather than stopping after an interim response.",
            'When the goal is achieved, call update_goal with status "completed".',
            'If a required decision or external change blocks progress, call update_goal with status "paused".'
        ].join("\n")
        : goal.status === "paused"
            ? "The session goal is paused. Do not resume it unless the user asks."
            : "The session goal is completed and no longer active.";
    return [
        description,
        "<goal>",
        goal.content,
        "</goal>"
    ].join("\n");
}
