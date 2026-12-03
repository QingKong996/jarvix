import { randomUUID } from "node:crypto";
import type { JarvixConfig } from "../../protocol/config.ts";
import type { LlmAdapter } from "../llm/index.ts";
import type { JarvixLogger } from "../logger.ts";
import type { AgentObserver } from "../observability/index.ts";
import { generateSessionNameResult } from "./naming.ts";
import { elapsedMs, hashText, rate as tokensPerSecond } from "./runtime/telemetry.ts";

export async function observeSessionNaming(
    input: {
        sessionId: string;
        prompt: string;
        config: JarvixConfig;
        llm: LlmAdapter;
        logger: JarvixLogger;
        observer: AgentObserver;
    },
    applyName: (name: string) => { name: string; renamed: boolean }
): Promise<string> {
    const { sessionId, prompt, config, llm, logger, observer } = input;
    const startedAt = performance.now();
    const startedAtMs = Date.now();
    const runId = `run_${randomUUID()}`;
    const turnId = `${runId}:n0`;
    const provider = config.selectedModel?.provider;
    const model = config.selectedModel?.id;
    const identity = { sessionId, runId, startedAtMs, provider, model };
    observer.runStarted({
        ...identity,
        runType: "naming",
        lastHeartbeatMs: startedAtMs,
        promptChars: prompt.length,
        promptHash: hashText(prompt)
    });
    observer.turnStarted({
        ...identity,
        turnId,
        turnKind: "naming",
        turnIndex: 0,
        messageCount: 1
    });

    let turnFinished = false;
    let runFinished = false;
    try {
        const result = await generateSessionNameResult(llm, config, prompt);
        const endedAtMs = Date.now();
        const durationMs = Math.round(performance.now() - startedAt);
        const usage = result.usage;
        const metrics = {
            ttftMs: result.ttftMs,
            inputTokens: usage?.inputTokens,
            outputTokens: usage?.outputTokens,
            cacheReadTokens: usage?.cacheReadTokens,
            cacheWriteTokens: usage?.cacheWriteTokens,
            reasoningTokens: usage?.reasoningTokens,
            costUsd: usage?.cost,
            tokensPerSecond: tokensPerSecond(usage?.outputTokens, result.generationMs)
        };
        observer.turnFinished(turnId, {
            ...metrics,
            endedAtMs,
            durationMs: result.durationMs,
            outcome: "completed",
            firstTokenKind: result.ttftMs === undefined ? undefined : "text",
            generationMs: result.generationMs,
            wallTokensPerSecond: tokensPerSecond(usage?.outputTokens, result.durationMs),
            stopReason: result.stopReason,
            responseId: result.responseId,
            responseModel: result.responseModel,
            toolCalls: 0,
            receivedTextChars: result.receivedTextChars
        });
        turnFinished = true;

        const update = applyName(result.name);
        observer.runFinished(runId, {
            ...metrics,
            endedAtMs: Date.now(),
            durationMs,
            outcome: "completed",
            provider,
            model,
            activeDurationMs: durationMs,
            llmTurns: 1,
            toolCalls: 0,
            agentSteps: 0,
            llmDurationMs: result.durationMs,
            wallTokensPerSecond: tokensPerSecond(usage?.outputTokens, durationMs),
            finalStopReason: result.stopReason,
            toolSequenceJson: "[]"
        });
        runFinished = true;
        logger.info("Session auto-naming completed", {
            sessionId, runId, renamed: update.renamed, durationMs: elapsedMs(startedAt)
        });
        return update.name;
    } catch (error) {
        const errorMessage = error instanceof Error ? error.message : String(error);
        const failedAtModelResolve = errorMessage === "No model configured"
            || errorMessage.startsWith("Model not found:");
        const timedOut = /timed out/i.test(errorMessage);
        const errorCode = failedAtModelResolve ? "naming_model_resolve" : timedOut ? "naming_timeout" : "naming_failed";
        const endedAtMs = Date.now();
        const durationMs = Math.round(performance.now() - startedAt);
        const failure = { endedAtMs, durationMs, toolCalls: 0, errorCode, errorMessage };
        if (!turnFinished) {
            observer.turnFinished(turnId, { ...failure, outcome: "error" });
        }
        if (!runFinished) {
            observer.runFinished(runId, {
                ...failure,
                outcome: "failed",
                provider,
                model,
                activeDurationMs: durationMs,
                errorStage: failedAtModelResolve ? "model_resolve" : timedOut ? "naming_timeout" : "naming",
                llmTurns: failedAtModelResolve ? 0 : 1,
                llmDurationMs: failedAtModelResolve ? 0 : durationMs,
                agentSteps: 0,
                toolSequenceJson: "[]"
            });
        }
        logger.error("Session auto-naming failed", error, {
            sessionId, runId, durationMs: elapsedMs(startedAt)
        });
        throw error;
    }
}
