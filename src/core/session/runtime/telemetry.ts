import { createHash, randomUUID } from "node:crypto";
import type {
    LlmAdapter,
    LlmAssistantMessage,
    LlmProviderResponse,
    LlmRequest,
    LlmStreamEvent,
    LlmToolCallBlock,
    LlmUsage
} from "../../../protocol/llm.ts";
import type { PermissionMode } from "../../../protocol/permission.ts";
import type {
    AgentFirstTokenKind,
    AgentObserver,
    AgentRunOutcome,
    AgentTurnKind,
    AgentTurnOutcome
} from "../../observability/index.ts";
import type { ToolTelemetryContext } from "./tool-runner.ts";

export type RunFailure = {
    stage: string;
    code: string;
    message: string;
};

type ProviderTelemetry = {
    attempts: number;
    rateLimitResponses: number;
    retryAfterMs: number;
    providerHttpStatus: number | undefined;
    activeAttempt: {
        attemptId: string;
        startedAt: number;
        startedAtMs: number;
    } | null;
};

export type ObservedTurnOptions = {
    llm: LlmAdapter;
    observer: AgentObserver;
    sessionId: string;
    runId: string;
    turnId: string;
    turnKind: AgentTurnKind;
    turnIndex: number;
    request: Omit<LlmRequest, "onProviderRequest" | "onProviderResponse" | "onProviderError">;
    signal: AbortSignal;
    contextTokensBefore?: number;
    contextTokensAfter?: () => number | undefined;
    errorStage: string;
    defaultErrorCode: string;
    noCompletionMessage: string;
    onEvent?: (event: LlmStreamEvent) => void;
    onStreamError?: (message: LlmAssistantMessage) => void;
    validateCompleted?: (message: LlmAssistantMessage) => void;
    recorder?: RunRecorder;
    requestStartedAt?: number;
};

export type ObservedTurnResult = {
    completed: LlmAssistantMessage | undefined;
    outcome: AgentTurnOutcome;
    streamErrorReported: boolean;
    streamErrorMessage: string | undefined;
    providerHttpStatus: number | undefined;
    durationMs: number;
    ttftMs: number | undefined;
    firstTokenKind: AgentFirstTokenKind | undefined;
    generationMs: number | undefined;
    receivedTextChars: number;
    receivedThinkingChars: number;
};

/** Accumulates per-run metrics and bridges start/heartbeat/finish to AgentObserver. */
export class RunRecorder {
    readonly runId = `run_${randomUUID()}`;
    readonly startedAt = performance.now();
    readonly startedAtMs = Date.now();
    provider: string | undefined;
    model: string | undefined;
    contextWindow: number | undefined;
    contextTokensStart: number | undefined;
    reasoningLevel: string | undefined;
    systemPromptHash: string | undefined;
    toolsetHash: string | undefined;
    toolCount: number | undefined;
    llmTurns = 0;
    agentSteps = 0;
    mainTurnIndex = 0;
    compactionTurnIndex = 0;
    toolCalls = 0;
    toolErrors = 0;
    repeatToolCalls = 0;
    permissionRequests = 0;
    permissionWaitMs = 0;
    compactions = 0;
    compactionDurationMs = 0;
    compactionInputTokens: number | null = null;
    compactionOutputTokens: number | null = null;
    llmDurationMs = 0;
    toolDurationMs = 0;
    toolExecutionMs = 0;
    ttftMs: number | null = null;
    inputTokens = 0;
    outputTokens = 0;
    cacheReadTokens = 0;
    cacheWriteTokens = 0;
    reasoningTokens = 0;
    costUsd = 0;
    generationMs = 0;
    usageSeen = false;
    reasoningSeen = false;
    finalStopReason: string | null = null;
    readonly toolNames: string[] = [];
    readonly toolKeys = new Map<string, number>();
    toolStepIndex = 0;
    injectedPrompts = 0;
    submitToFirstTokenMs: number | null = null;
    llmHttpAttempts = 0;
    llmRetries = 0;
    rateLimitResponses = 0;
    retryAfterMs = 0;
    providerHttpStatus: number | undefined;
    maxRoundsHit?: boolean;
    failure: RunFailure | null = null;

    private readonly observer: AgentObserver;
    private readonly sessionId: string;
    private readonly permission: PermissionMode;
    private readonly prompt: string;
    private readonly historyMessagesAtStart: number;
    private readonly maxRounds: number;
    private observed = false;
    private heartbeat: ReturnType<typeof setInterval> | null = null;

    constructor(options: {
        observer: AgentObserver;
        sessionId: string;
        permission: PermissionMode;
        prompt: string;
        historyMessagesAtStart: number;
        maxRounds: number;
        provider?: string;
        model?: string;
    }) {
        this.observer = options.observer;
        this.sessionId = options.sessionId;
        this.permission = options.permission;
        this.prompt = options.prompt;
        this.historyMessagesAtStart = options.historyMessagesAtStart;
        this.maxRounds = options.maxRounds;
        this.provider = options.provider;
        this.model = options.model;
    }

    observeStart(): void {
        if (this.observed) {
            return;
        }
        this.observed = true;
        this.observer.runStarted({
            runId: this.runId,
            sessionId: this.sessionId,
            runType: "prompt",
            startedAtMs: this.startedAtMs,
            lastHeartbeatMs: this.startedAtMs,
            provider: this.provider,
            model: this.model,
            permission: this.permission,
            promptChars: this.prompt.length,
            promptHash: hashText(this.prompt),
            historyMessagesAtStart: this.historyMessagesAtStart,
            contextWindow: this.contextWindow,
            contextTokensStart: this.contextTokensStart,
            maxRounds: this.maxRounds,
            reasoningLevel: this.reasoningLevel,
            systemPromptHash: this.systemPromptHash,
            toolsetHash: this.toolsetHash,
            toolCount: this.toolCount
        });
        this.heartbeat = setInterval(() => {
            this.observer.heartbeat(this.runId, Date.now());
        }, 30_000);
        this.heartbeat.unref?.();
    }

    recordTurn(detail: {
        turnKind: AgentTurnKind;
        turnIndex: number;
        durationMs: number;
        ttftMs?: number;
        firstTokenAt: number | null;
        requestStartedAt?: number;
        generationMs?: number;
        usage?: LlmUsage;
        stopReason?: string;
        outcome: AgentTurnOutcome;
        provider: ProviderTelemetry;
    }): void {
        this.llmDurationMs += detail.durationMs;
        if (
            detail.turnKind === "main"
            && detail.turnIndex === 0
            && this.ttftMs === null
            && detail.ttftMs !== undefined
        ) {
            this.ttftMs = detail.ttftMs;
        }
        if (
            detail.turnKind === "main"
            && detail.turnIndex === 0
            && this.submitToFirstTokenMs === null
            && detail.firstTokenAt !== null
            && detail.requestStartedAt !== undefined
        ) {
            this.submitToFirstTokenMs = Math.max(
                0,
                Math.round(detail.firstTokenAt - detail.requestStartedAt)
            );
        }
        this.llmHttpAttempts += detail.provider.attempts;
        this.llmRetries += Math.max(0, detail.provider.attempts - 1);
        this.rateLimitResponses += detail.provider.rateLimitResponses;
        this.retryAfterMs += detail.provider.retryAfterMs;
        this.providerHttpStatus = detail.provider.providerHttpStatus
            ?? this.providerHttpStatus;
        if (detail.usage) {
            this.usageSeen = true;
            this.inputTokens += detail.usage.inputTokens;
            this.outputTokens += detail.usage.outputTokens;
            this.cacheReadTokens += detail.usage.cacheReadTokens;
            this.cacheWriteTokens += detail.usage.cacheWriteTokens;
            this.costUsd += detail.usage.cost;
            if (detail.usage.reasoningTokens !== undefined) {
                this.reasoningSeen = true;
                this.reasoningTokens += detail.usage.reasoningTokens;
            }
            this.generationMs += detail.usage.outputTokens > 0
                ? detail.generationMs ?? detail.durationMs
                : 0;
            if (detail.turnKind === "main" && detail.outcome === "completed") {
                this.finalStopReason = detail.stopReason ?? this.finalStopReason;
            }
        }
    }

    telemetryForToolCalls(
        turnId: string,
        turnIndex: number,
        toolCalls: readonly LlmToolCallBlock[]
    ): ToolTelemetryContext[] {
        const keys = toolCalls.map(toolDedupeKey);
        const batchCounts = new Map<string, number>();
        for (const key of keys) {
            batchCounts.set(key, (batchCounts.get(key) ?? 0) + 1);
        }
        const totals = new Map<string, number>();
        for (const [key, count] of batchCounts) {
            const total = (this.toolKeys.get(key) ?? 0) + count;
            totals.set(key, total);
            this.toolKeys.set(key, total);
        }

        const seen = new Map<string, number>();
        return toolCalls.map((toolCall, index) => {
            const key = keys[index]!;
            const seenIndex = seen.get(key) ?? 0;
            seen.set(key, seenIndex + 1);
            const repeatIndex = (totals.get(key)! - batchCounts.get(key)!) + seenIndex;
            const repeatGroupSize = totals.get(key)!;
            const stepIndex = this.toolStepIndex;
            this.toolStepIndex += 1;
            this.toolCalls += 1;
            this.toolNames.push(toolCall.name);
            if (repeatIndex > 0) {
                this.repeatToolCalls += 1;
            }
            return {
                runId: this.runId,
                turnId,
                turnIndex,
                stepIndex,
                repeatIndex,
                repeatGroupSize,
                onFinished: (result) => {
                    this.toolDurationMs += result.durationMs;
                    this.toolExecutionMs += result.executionMs;
                    this.permissionRequests += result.permissionRequests;
                    this.permissionWaitMs += result.permissionWaitMs;
                    if (result.outcome === "error") {
                        this.toolErrors += 1;
                    }
                }
            };
        });
    }

    finish(outcome: AgentRunOutcome, contextTokensEnd: number | undefined): void {
        if (this.heartbeat) {
            clearInterval(this.heartbeat);
            this.heartbeat = null;
        }
        this.observeStart();
        const endedAtMs = Date.now();
        const durationMs = Math.round(performance.now() - this.startedAt);
        this.observer.runFinished(this.runId, {
            endedAtMs,
            durationMs,
            outcome,
            provider: this.provider,
            model: this.model,
            activeDurationMs: Math.max(0, durationMs - this.permissionWaitMs),
            errorStage: this.failure?.stage,
            errorCode: this.failure?.code,
            errorMessage: this.failure?.message,
            contextTokensEnd,
            contextUtilizationEnd: ratio(contextTokensEnd, this.contextWindow),
            llmTurns: this.llmTurns,
            toolCalls: this.toolCalls,
            agentSteps: this.agentSteps,
            maxRoundsHit: this.maxRoundsHit,
            injectedPrompts: this.injectedPrompts,
            toolErrors: this.toolErrors,
            repeatToolCalls: this.repeatToolCalls,
            permissionRequests: this.permissionRequests,
            permissionWaitMs: this.permissionWaitMs,
            compactions: this.compactions,
            compactionDurationMs: this.compactionDurationMs,
            compactionInputTokens: this.compactionInputTokens ?? undefined,
            compactionOutputTokens: this.compactionOutputTokens ?? undefined,
            llmDurationMs: this.llmDurationMs,
            toolDurationMs: this.toolDurationMs,
            toolExecutionMs: this.toolExecutionMs,
            unaccountedMs: Math.max(
                0,
                durationMs - this.llmDurationMs - this.toolDurationMs
            ),
            ttftMs: this.ttftMs ?? undefined,
            inputTokens: this.usageSeen ? this.inputTokens : undefined,
            outputTokens: this.usageSeen ? this.outputTokens : undefined,
            cacheReadTokens: this.usageSeen ? this.cacheReadTokens : undefined,
            cacheWriteTokens: this.usageSeen ? this.cacheWriteTokens : undefined,
            reasoningTokens: this.reasoningSeen ? this.reasoningTokens : undefined,
            costUsd: this.usageSeen ? this.costUsd : undefined,
            tokensPerSecond: this.usageSeen
                ? rate(this.outputTokens, this.generationMs)
                : undefined,
            wallTokensPerSecond: this.usageSeen
                ? rate(this.outputTokens, durationMs)
                : undefined,
            finalStopReason: this.finalStopReason ?? undefined,
            toolSequenceJson: JSON.stringify(this.toolNames),
            submitToFirstTokenMs: this.submitToFirstTokenMs ?? undefined,
            llmHttpAttempts: this.llmHttpAttempts,
            llmRetries: this.llmRetries,
            rateLimitResponses: this.rateLimitResponses,
            retryAfterMs: this.retryAfterMs,
            providerHttpStatus: this.providerHttpStatus
        });
    }
}

/** Streams one LLM turn with provider attempt hooks, timing, and observer reporting. */
export async function streamObservedTurn(
    options: ObservedTurnOptions
): Promise<ObservedTurnResult> {
    const streamStartedAt = performance.now();
    const streamStartedAtMs = Date.now();
    options.observer.turnStarted({
        turnId: options.turnId,
        sessionId: options.sessionId,
        runId: options.runId,
        turnKind: options.turnKind,
        turnIndex: options.turnIndex,
        startedAtMs: streamStartedAtMs,
        provider: options.request.model.provider,
        model: options.request.model.id,
        messageCount: options.request.messages.length,
        contextTokensBefore: options.contextTokensBefore
    });

    let completed: LlmAssistantMessage | undefined;
    let streamErrorReported = false;
    let streamErrorMessage: string | undefined;
    let firstTokenAt: number | null = null;
    let firstTokenKind: AgentFirstTokenKind | undefined;
    let receivedTextChars = 0;
    let receivedThinkingChars = 0;
    let turnError: unknown;
    let turnOutcome: AgentTurnOutcome = "error";

    const providerHooks = createProviderHooks({
        observer: options.observer,
        sessionId: options.sessionId,
        runId: options.runId,
        turnId: options.turnId,
        signal: options.signal
    });
    const provider = providerHooks.telemetry;

    try {
        for await (const event of options.llm.stream({
            ...options.request,
            signal: options.signal,
            onProviderRequest: providerHooks.onProviderRequest,
            onProviderResponse: providerHooks.onProviderResponse,
            onProviderError: providerHooks.onProviderError
        })) {
            if (options.signal.aborted) {
                break;
            }
            const tokenKind = firstTokenKindFor(event);
            if (tokenKind && firstTokenAt === null) {
                firstTokenAt = performance.now();
                firstTokenKind = tokenKind;
            }
            if (event.type === "text.delta") {
                receivedTextChars += event.delta.length;
            } else if (event.type === "thinking.delta") {
                receivedThinkingChars += event.delta.length;
            }
            if (event.type === "done") {
                completed = event.message;
            }
            options.onEvent?.(event);
            if (event.type === "error") {
                completed = undefined;
                streamErrorReported = true;
                streamErrorMessage = event.message.errorMessage
                    ?? "Model stream returned an error";
                options.onStreamError?.(event.message);
            }
        }
        if (!options.signal.aborted && !completed && !streamErrorReported) {
            throw new Error(options.noCompletionMessage);
        }
        if (!options.signal.aborted && completed) {
            options.validateCompleted?.(completed);
        }
    } catch (error) {
        turnError = error;
        if (options.recorder) {
            options.recorder.failure ??= failureFor(
                options.signal.aborted ? "aborted" : options.errorStage,
                error,
                provider.providerHttpStatus
            );
        }
        throw error;
    } finally {
        const streamEndedAt = performance.now();
        const durationMs = Math.round(streamEndedAt - streamStartedAt);
        const ttftMs = firstTokenAt === null
            ? undefined
            : Math.round(firstTokenAt - streamStartedAt);
        const generationMs = firstTokenAt === null
            ? undefined
            : Math.round(streamEndedAt - firstTokenAt);
        const usage = completed?.usage;
        const toolCalls = options.turnKind === "main" && completed?.stopReason === "toolUse"
            ? completed.content.filter(
                (block): block is LlmToolCallBlock => block.type === "toolCall"
            )
            : [];
        turnOutcome = options.signal.aborted
            ? "aborted"
            : turnError || !completed
                ? "error"
                : "completed";
        if (turnOutcome === "error" && options.recorder && !options.recorder.failure) {
            options.recorder.failure = {
                stage: options.errorStage,
                code: streamErrorReported
                    ? llmFailureCode(streamErrorMessage, provider.providerHttpStatus)
                    : "llm_no_completion",
                message: streamErrorMessage ?? options.noCompletionMessage
            };
        }
        options.observer.turnFinished(options.turnId, {
            endedAtMs: Date.now(),
            durationMs,
            outcome: turnOutcome,
            ttftMs,
            firstTokenKind,
            generationMs,
            inputTokens: usage?.inputTokens,
            outputTokens: usage?.outputTokens,
            cacheReadTokens: usage?.cacheReadTokens,
            cacheWriteTokens: usage?.cacheWriteTokens,
            reasoningTokens: usage?.reasoningTokens,
            costUsd: usage?.cost,
            tokensPerSecond: usage ? rate(usage.outputTokens, generationMs) : undefined,
            wallTokensPerSecond: usage ? rate(usage.outputTokens, durationMs) : undefined,
            stopReason: completed?.stopReason,
            responseId: completed?.responseId,
            responseModel: completed?.responseModel,
            toolCalls: toolCalls.length,
            contextTokensAfter: options.contextTokensAfter?.(),
            receivedTextChars,
            receivedThinkingChars,
            llmHttpAttempts: provider.attempts,
            llmRetries: Math.max(0, provider.attempts - 1),
            rateLimitResponses: provider.rateLimitResponses,
            retryAfterMs: provider.retryAfterMs,
            providerHttpStatus: provider.providerHttpStatus,
            errorCode: turnOutcome === "error"
                ? options.recorder?.failure?.code ?? options.defaultErrorCode
                : undefined,
            errorMessage: turnOutcome === "error"
                ? streamErrorMessage ?? options.recorder?.failure?.message ?? errorMessage(turnError)
                : undefined
        });
        options.recorder?.recordTurn({
            turnKind: options.turnKind,
            turnIndex: options.turnIndex,
            durationMs,
            ttftMs,
            firstTokenAt,
            requestStartedAt: options.requestStartedAt,
            generationMs,
            usage,
            stopReason: completed?.stopReason,
            outcome: turnOutcome,
            provider
        });
    }

    const streamEndedAt = performance.now();
    return {
        completed,
        outcome: turnOutcome,
        streamErrorReported,
        streamErrorMessage,
        providerHttpStatus: provider.providerHttpStatus,
        durationMs: Math.round(streamEndedAt - streamStartedAt),
        ttftMs: firstTokenAt === null ? undefined : Math.round(firstTokenAt - streamStartedAt),
        firstTokenKind,
        generationMs: firstTokenAt === null ? undefined : Math.round(streamEndedAt - firstTokenAt),
        receivedTextChars,
        receivedThinkingChars
    };
}

export function elapsedMs(startedAt: number): number {
    return Math.round((performance.now() - startedAt) * 10) / 10;
}

export function hashText(value: string): string {
    return createHash("sha256").update(value).digest("hex").slice(0, 16);
}

export function hashToolset(
    tools: readonly {
        name: string;
        description: string;
        parameters: Record<string, unknown>;
    }[]
): string {
    return hashText(stableJson(tools));
}

export function rate(tokens: number | undefined, durationMs: number | undefined): number | undefined {
    if (tokens === undefined || durationMs === undefined || durationMs <= 0) {
        return undefined;
    }
    return Math.round((tokens / (durationMs / 1_000)) * 100) / 100;
}

export function ratio(value: number | undefined, total: number | undefined): number | undefined {
    if (value === undefined || total === undefined || total <= 0) {
        return undefined;
    }
    return Math.round((value / total) * 10_000) / 10_000;
}

export function stableJson(value: unknown): string {
    if (value === null || typeof value !== "object") {
        return JSON.stringify(value) ?? "undefined";
    }
    if (Array.isArray(value)) {
        return `[${value.map(stableJson).join(",")}]`;
    }
    const entries = Object.entries(value as Record<string, unknown>)
        .sort(([left], [right]) => left.localeCompare(right))
        .map(([key, item]) => `${JSON.stringify(key)}:${stableJson(item)}`);
    return `{${entries.join(",")}}`;
}

export function llmFailureCode(
    message: string | undefined,
    httpStatus?: number
): string {
    if (httpStatus === 429) {
        return "llm_rate_limited";
    }
    if (httpStatus === 401 || httpStatus === 403) {
        return "llm_auth";
    }
    if (httpStatus === 408 || httpStatus === 504) {
        return "llm_timeout";
    }
    if (httpStatus !== undefined && httpStatus >= 500) {
        return "llm_provider_error";
    }
    if (!message) {
        return "llm_stream_error";
    }
    if (/rate.?limit|too many requests|quota|usage limit|\b429\b/i.test(message)) {
        return "llm_rate_limited";
    }
    if (/unauthorized|forbidden|invalid api key|authentication|\b401\b|\b403\b/i.test(message)) {
        return "llm_auth";
    }
    if (/context (?:window|length)|too many tokens|maximum.*tokens|prompt is too long/i.test(message)) {
        return "llm_context_overflow";
    }
    if (/timed? ?out|timeout|ETIMEDOUT/i.test(message)) {
        return "llm_timeout";
    }
    if (/ECONN|ENOTFOUND|network|fetch failed|socket hang up/i.test(message)) {
        return "llm_network";
    }
    return "llm_stream_error";
}

export function failureFor(
    stage: string,
    error: unknown,
    httpStatus?: number
): RunFailure {
    const message = errorMessage(error) ?? "Unknown error";
    if (/Failed to persist session|after 2 attempts/.test(message)) {
        return {
            stage: "persistence",
            code: "persistence_failed",
            message
        };
    }
    let code = `${stage}_failed`;
    if (stage === "agent_loop") {
        code = "max_rounds";
    } else if (stage === "model_resolve") {
        code = /not found/i.test(message)
            ? "model_not_found"
            : "model_not_configured";
    } else if (stage === "llm_stream") {
        code = llmFailureCode(message, httpStatus);
    } else if (stage === "compaction") {
        code = "compaction_failed";
    } else if (stage === "persistence") {
        code = "persistence_failed";
    } else if (stage === "aborted") {
        code = "aborted";
    }
    return { stage, code, message };
}

export function errorMessage(error: unknown): string | undefined {
    if (error === undefined || error === null) {
        return undefined;
    }
    return error instanceof Error ? error.message : String(error);
}

function firstTokenKindFor(event: LlmStreamEvent): AgentFirstTokenKind | undefined {
    switch (event.type) {
        case "text.delta":
            return "text";
        case "thinking.delta":
            return "thinking";
        case "toolCall.start":
            return "toolCall";
        default:
            return undefined;
    }
}

function toolDedupeKey(toolCall: LlmToolCallBlock): string {
    return createHash("sha256")
        .update(toolCall.name)
        .update("\0")
        .update(stableJson(toolCall.arguments))
        .digest("hex");
}

function createProviderHooks(options: {
    observer: AgentObserver;
    sessionId: string;
    runId: string;
    turnId: string;
    signal: AbortSignal;
}): {
    telemetry: ProviderTelemetry;
    onProviderRequest: () => void;
    onProviderResponse: (response: LlmProviderResponse) => void;
    onProviderError: (error: unknown) => void;
} {
    const telemetry: ProviderTelemetry = {
        attempts: 0,
        rateLimitResponses: 0,
        retryAfterMs: 0,
        providerHttpStatus: undefined,
        activeAttempt: null
    };
    const finishAttempt = (
        outcome: "response" | "error" | "cancelled",
        detail: { httpStatus?: number; retryAfterMs?: number; errorCode?: string }
    ): void => {
        const attempt = telemetry.activeAttempt;
        if (!attempt) {
            return;
        }
        telemetry.activeAttempt = null;
        options.observer.llmAttemptFinished(attempt.attemptId, {
            endedAtMs: Date.now(),
            durationMs: Math.max(0, Math.round(performance.now() - attempt.startedAt)),
            outcome,
            httpStatus: detail.httpStatus,
            retryAfterMs: detail.retryAfterMs,
            errorCode: detail.errorCode
        });
    };

    return {
        telemetry,
        onProviderRequest: () => {
            const attemptIndex = telemetry.attempts;
            telemetry.attempts += 1;
            const attemptId = `${options.turnId}:a${attemptIndex}`;
            const startedAtMs = Date.now();
            telemetry.activeAttempt = { attemptId, startedAt: performance.now(), startedAtMs };
            options.observer.llmAttemptStarted({
                attemptId,
                sessionId: options.sessionId,
                runId: options.runId,
                turnId: options.turnId,
                attemptIndex,
                startedAtMs
            });
        },
        onProviderResponse: (response) => {
            telemetry.providerHttpStatus = response.status;
            if (response.status === 429) {
                telemetry.rateLimitResponses += 1;
            }
            if (response.retryAfterMs !== undefined) {
                telemetry.retryAfterMs += response.retryAfterMs;
            }
            finishAttempt(response.status >= 400 ? "error" : "response", {
                httpStatus: response.status,
                retryAfterMs: response.retryAfterMs,
                errorCode: response.status >= 400 ? `llm_http_${response.status}` : undefined
            });
        },
        onProviderError: (error) => {
            const cancelled = options.signal.aborted;
            finishAttempt(cancelled ? "cancelled" : "error", {
                errorCode: cancelled ? "llm_cancelled" : llmFailureCode(errorMessage(error))
            });
        }
    };
}
