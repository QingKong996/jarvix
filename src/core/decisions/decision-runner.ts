import {
    TypeSafeClient,
    noul,
    type Logger as TypeSafeLogger
} from "@typesafe-ai/sdk";
import { z } from "zod";
import type {
    DecisionModelConfig,
    DecisionModelSelection,
    JarvixConfig
} from "../../protocol/config.ts";
import {
    DEFAULT_DECISION_MODEL,
    normalizeDecisionModelBaseUrl
} from "../../protocol/config.ts";
import type {
    LlmAssistantMessage,
    LlmReasoningLevel
} from "../../protocol/llm.ts";
import {
    resolveConfiguredModel,
    resolveReasoningLevel,
    type ModelSelection
} from "../../protocol/providers.ts";
import type { LlmAdapter, LlmStream } from "../llm/index.ts";
import type { JarvixLogger } from "../logger.ts";

const DECISION_OUTPUT_MAX_LENGTH = 8_192;
const DECISION_QUESTION_KEY = "decision";

export type DecisionTarget =
    | "session"
    | DecisionModelSelection
    | ModelSelection;

export type PromptDecision<T> = {
    system: string;
    user: string;
    schema: z.ZodType<T>;
};

export type SystemOneDecision<T> = {
    state: string;
    question: string;
    criteria?: {
        true: string;
        false: string;
    };
    map: (probability: number, model: string) => T;
};

export type DecisionInput<T> = {
    llm: LlmAdapter;
    config: JarvixConfig;
    target?: DecisionTarget;
    prompt: PromptDecision<T>;
    systemOne: SystemOneDecision<T>;
    signal: AbortSignal;
    timeoutMs: number;
    logger?: JarvixLogger;
    reasoning?: LlmReasoningLevel;
    temperature?: number;
    maxTokens?: number;
    fetch?: typeof fetch;
};

export type DecisionOutcome<T> =
    | {
        ok: true;
        value: T;
        model: string;
        source: "llm" | "decision";
        confidence?: number;
    }
    | {
        ok: false;
        code: "aborted" | "timeout" | "unavailable" | "invalid" | "failed";
        message: string;
        error?: unknown;
    };

/** Runs one decision through either a System One model or a prompt-backed LLM. */
export async function decide<T>(
    input: DecisionInput<T>
): Promise<DecisionOutcome<T>> {
    if (input.signal.aborted) {
        return {
            ok: false,
            code: "aborted",
            message: "The decision was interrupted."
        };
    }
    if (isDecisionModelTarget(input.target)) {
        return decideWithSystemOne(input, input.target.id);
    }
    return decideWithPrompt(input, input.target);
}

async function decideWithPrompt<T>(
    input: DecisionInput<T>,
    target: DecisionTarget | undefined
): Promise<DecisionOutcome<T>> {
    const preferred = target
        && target !== "session"
        && !isDecisionModelTarget(target)
        ? target
        : input.config.selectedModel;
    const resolved = resolveConfiguredModel(input.config.providers, preferred);
    if (!resolved) {
        return unavailable("No model is configured for the decision.");
    }
    const model = input.llm.getModel(
        resolved.selection.provider,
        resolved.selection.id
    );
    if (!model) {
        return unavailable(
            `Model not found: ${resolved.selection.provider}/${resolved.selection.id}`
        );
    }

    const outcome = await runWithTimeout(
        input.signal,
        input.timeoutMs,
        (signal) => {
            const provider = input.config.providers?.find(
                (item) => item.id === resolved.selection.provider
            );
            const stream = input.llm.stream({
                model,
                systemPrompt: promptWithOutputSchema(input.prompt),
                messages: [{
                    role: "user",
                    content: input.prompt.user,
                    timestamp: Date.now()
                }],
                reasoning: resolveReasoningLevel(
                    resolved.model,
                    input.reasoning
                ),
                temperature: input.temperature,
                maxTokens: input.maxTokens === undefined
                    ? undefined
                    : Math.min(resolved.model.maxTokens, input.maxTokens),
                apiKey: provider?.apiKey,
                tools: [],
                signal
            });
            return readDecisionOutput(stream, signal);
        }
    );
    if (!outcome.ok) {
        if (outcome.reason === "error") {
            input.logger?.warn("Prompt decision request failed", {
                provider: resolved.selection.provider,
                model: resolved.selection.id,
                reason: errorMessage(outcome.error)
            });
        }
        return runFailure(outcome);
    }

    const parsed = parseStructuredOutput(outcome.value, input.prompt.schema);
    if (!parsed.ok) {
        return {
            ok: false,
            code: "invalid",
            message: "The model returned an invalid decision."
        };
    }
    return {
        ok: true,
        value: parsed.value,
        model: model.id,
        source: "llm"
    };
}

async function decideWithSystemOne<T>(
    input: DecisionInput<T>,
    decisionModelId: string
): Promise<DecisionOutcome<T>> {
    const decisionModel = input.config.decisionModels?.find(
        (item) => item.id === decisionModelId
    );
    if (!decisionModel) {
        return unavailable(`Decision model not found: ${decisionModelId}`);
    }
    if (decisionModel.protocol !== "typesafe-system-one") {
        return unavailable(
            `Unsupported decision model protocol: ${decisionModel.protocol}`
        );
    }
    const apiKey = decisionModelApiKey(decisionModel);
    if (!apiKey) {
        return unavailable(
            "No API key is configured for the decision model."
        );
    }
    const model = decisionModel.model?.trim() || DEFAULT_DECISION_MODEL;

    const outcome = await runWithTimeout(
        input.signal,
        input.timeoutMs,
        (signal) => {
            const client = new TypeSafeClient({
                apiKey,
                ...(decisionModel.baseUrl
                    ? {
                        baseURL: normalizeDecisionModelBaseUrl(
                            decisionModel.baseUrl
                        )
                    }
                    : {}),
                defaultModel: model,
                logLevel: "warn",
                ...(input.fetch ? { fetch: input.fetch } : {}),
                ...(input.logger
                    ? { logger: typeSafeLogger(input.logger) }
                    : {})
            });
            return client.systemOne({
                model,
                state: input.systemOne.state,
                questions: {
                    [DECISION_QUESTION_KEY]: noul(
                        input.systemOne.question,
                        input.systemOne.criteria
                    )
                }
            }, { signal });
        }
    );
    if (!outcome.ok) {
        if (outcome.reason === "error") {
            input.logger?.warn("Decision model request failed", {
                decisionModelId,
                reason: errorMessage(outcome.error)
            });
        }
        return runFailure(outcome);
    }

    const probability = outcome.value.answers[DECISION_QUESTION_KEY]?.noul;
    if (typeof probability !== "number" || !Number.isFinite(probability)) {
        return {
            ok: false,
            code: "invalid",
            message: "The decision model returned an invalid decision."
        };
    }
    try {
        return {
            ok: true,
            value: input.systemOne.map(probability, outcome.value.model),
            model: outcome.value.model,
            source: "decision",
            confidence: probability
        };
    } catch (error) {
        return {
            ok: false,
            code: "failed",
            message: "The decision result could not be mapped.",
            error
        };
    }
}

type RunOutcome<T> =
    | { ok: true; value: T }
    | {
        ok: false;
        reason: "aborted" | "timeout" | "error";
        error?: unknown;
    };

async function runWithTimeout<T>(
    signal: AbortSignal,
    timeoutMs: number,
    run: (signal: AbortSignal) => Promise<T>
): Promise<RunOutcome<T>> {
    const controller = new AbortController();
    const forwardAbort = (): void => controller.abort();
    if (signal.aborted) {
        controller.abort();
    } else {
        signal.addEventListener("abort", forwardAbort, { once: true });
    }
    let timedOut = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
            timedOut = true;
            controller.abort();
            reject(new Error("Decision timed out"));
        }, timeoutMs);
    });

    try {
        return {
            ok: true,
            value: await Promise.race([run(controller.signal), timeout])
        };
    } catch (error) {
        if (signal.aborted) {
            return { ok: false, reason: "aborted" };
        }
        if (timedOut) {
            return { ok: false, reason: "timeout" };
        }
        return { ok: false, reason: "error", error };
    } finally {
        clearTimeout(timer);
        signal.removeEventListener("abort", forwardAbort);
    }
}

function promptWithOutputSchema<T>(prompt: PromptDecision<T>): string {
    const schema = z.toJSONSchema(prompt.schema, { io: "output" });
    return [
        prompt.system,
        "",
        "Return only one JSON value that matches this JSON Schema:",
        JSON.stringify(schema, null, 2),
        "Do not include Markdown or any other text."
    ].join("\n");
}

function parseStructuredOutput<T>(
    output: string,
    schema: z.ZodType<T>
): { ok: true; value: T } | { ok: false } {
    const start = output.indexOf("{");
    const end = output.lastIndexOf("}");
    if (start < 0 || end <= start) {
        return { ok: false };
    }
    let parsed: unknown;
    try {
        parsed = JSON.parse(output.slice(start, end + 1));
    } catch {
        return { ok: false };
    }
    const result = schema.safeParse(parsed);
    return result.success
        ? { ok: true, value: result.data }
        : { ok: false };
}

async function readDecisionOutput(
    stream: LlmStream,
    signal: AbortSignal
): Promise<string> {
    let output = "";
    let completed: LlmAssistantMessage | undefined;
    for await (const event of stream) {
        if (signal.aborted) {
            throw new Error("Decision was aborted");
        }
        if (event.type === "text.delta") {
            output = appendBounded(output, event.delta);
        } else if (event.type === "done") {
            completed = event.message;
        } else if (event.type === "error") {
            throw new Error(
                event.message.errorMessage ?? "Decision model stream failed"
            );
        }
    }
    if (output.trim().length > 0) {
        return output.trim();
    }
    return completedText(completed).trim();
}

function appendBounded(output: string, delta: string): string {
    if (output.length >= DECISION_OUTPUT_MAX_LENGTH) {
        return output;
    }
    const remaining = DECISION_OUTPUT_MAX_LENGTH - output.length;
    return output + (
        delta.length <= remaining ? delta : delta.slice(0, remaining)
    );
}

function completedText(message: LlmAssistantMessage | undefined): string {
    let output = "";
    for (const block of message?.content ?? []) {
        if (block.type !== "text") {
            continue;
        }
        output = appendBounded(output, block.text);
        if (output.length >= DECISION_OUTPUT_MAX_LENGTH) {
            break;
        }
    }
    return output;
}

function runFailure<T>(
    outcome: Extract<RunOutcome<T>, { ok: false }>
): DecisionOutcome<T> {
    switch (outcome.reason) {
        case "aborted":
            return {
                ok: false,
                code: "aborted",
                message: "The decision was interrupted."
            };
        case "timeout":
            return {
                ok: false,
                code: "timeout",
                message: "The decision timed out."
            };
        case "error":
            return {
                ok: false,
                code: "failed",
                message: "The decision could not be completed.",
                error: outcome.error
            };
    }
}

function unavailable<T>(message: string): DecisionOutcome<T> {
    return { ok: false, code: "unavailable", message };
}

function isDecisionModelTarget(
    target: DecisionTarget | undefined
): target is DecisionModelSelection {
    return typeof target === "object"
        && target !== null
        && "kind" in target
        && target.kind === "decision";
}

function decisionModelApiKey(config: DecisionModelConfig): string | undefined {
    return config.apiKey?.trim()
        || process.env.TYPESAFE_API_KEY?.trim();
}

function errorMessage(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
}

function typeSafeLogger(logger: JarvixLogger): TypeSafeLogger {
    return {
        debug(message, ...args) {
            logger.debug(message, args.length > 0 ? { args } : undefined);
        },
        info(message, ...args) {
            logger.info(message, args.length > 0 ? { args } : undefined);
        },
        warn(message, ...args) {
            logger.warn(message, args.length > 0 ? { args } : undefined);
        },
        error(message, ...args) {
            logger.error(
                message,
                undefined,
                args.length > 0 ? { args } : undefined
            );
        }
    };
}
