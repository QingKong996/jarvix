import type { JarvixConfig } from "../../protocol/config.ts";
import type {
    LlmAdapter,
    LlmAssistantMessage,
    LlmModelInfo,
    LlmStream,
    LlmUsage
} from "../../protocol/llm.ts";
import {
    resolveConfiguredModel,
    type ModelDefinition,
    type ModelSelection,
    type ProviderProtocol
} from "../../protocol/providers.ts";

export type ResolvedLlmTarget = {
    selection: ModelSelection;
    definition: ModelDefinition;
    model: LlmModelInfo;
    apiKey: string | undefined;
    protocol: ProviderProtocol | undefined;
};

/** Resolves the configured provider/model pair and looks up the adapter model info. */
export function resolveLlmTarget(
    llm: LlmAdapter,
    config: JarvixConfig,
    preferred?: ModelSelection
): ResolvedLlmTarget {
    const resolved = resolveConfiguredModel(
        config.providers,
        preferred ?? config.selectedModel
    );
    if (!resolved) {
        throw new Error("No model configured");
    }
    const { selection, model: definition } = resolved;
    const provider = config.providers?.find(
        (item) => item.id === selection.provider
    );
    const model = llm.getModel(selection.provider, selection.id);
    if (!model) {
        throw new Error(`Model not found: ${selection.provider}/${selection.id}`);
    }
    return {
        selection,
        definition,
        model,
        apiKey: provider?.apiKey,
        protocol: provider?.protocol
    };
}

export type TimeoutOutcome<T> =
    | { ok: true; value: T }
    | { ok: false; reason: "aborted" | "timeout" | "error"; error?: unknown };

export async function runWithTimeout<T>(
    signal: AbortSignal | undefined,
    timeoutMs: number,
    run: (signal: AbortSignal) => Promise<T>,
    timeoutMessage = "Operation timed out"
): Promise<TimeoutOutcome<T>> {
    const controller = new AbortController();
    const forwardAbort = (): void => controller.abort();
    if (signal?.aborted) {
        controller.abort();
    } else {
        signal?.addEventListener("abort", forwardAbort, { once: true });
    }
    let timedOut = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
            timedOut = true;
            controller.abort();
            reject(new Error(timeoutMessage));
        }, timeoutMs);
    });

    try {
        return {
            ok: true,
            value: await Promise.race([run(controller.signal), timeout])
        };
    } catch (error) {
        if (signal?.aborted) {
            return { ok: false, reason: "aborted" };
        }
        if (timedOut) {
            return { ok: false, reason: "timeout" };
        }
        return { ok: false, reason: "error", error };
    } finally {
        clearTimeout(timer);
        signal?.removeEventListener("abort", forwardAbort);
    }
}

export type CollectedLlmText = {
    text: string;
    completedText?: string;
    truncated: boolean;
    message?: LlmAssistantMessage;
    usage?: LlmUsage;
    durationMs: number;
    ttftMs?: number;
    generationMs?: number;
    receivedTextChars: number;
};

export async function collectLlmTextStream(
    stream: LlmStream,
    options: {
        signal?: AbortSignal;
        maxLength: number;
        abortedMessage: string;
        streamErrorMessage: string;
    }
): Promise<CollectedLlmText> {
    const startedAt = performance.now();
    let output = "";
    let receivedTextChars = 0;
    let firstTokenAt: number | null = null;
    let completed: LlmAssistantMessage | undefined;
    for await (const event of stream) {
        if (options.signal?.aborted) {
            throw new Error(options.abortedMessage);
        }
        if (event.type === "text.delta") {
            if (firstTokenAt === null) {
                firstTokenAt = performance.now();
            }
            receivedTextChars += event.delta.length;
            output = appendBoundedText(output, event.delta, options.maxLength);
        } else if (event.type === "done") {
            completed = event.message;
        } else if (event.type === "error") {
            throw new Error(event.message.errorMessage ?? options.streamErrorMessage);
        }
    }
    const completedOutput = completed ? completedText(completed, options.maxLength + 1) : undefined;
    const text = output.trim() || completedOutput || "";
    const endedAt = performance.now();
    return {
        text: text.slice(0, options.maxLength).trim(),
        completedText: completedOutput?.slice(0, options.maxLength).trim(),
        truncated: receivedTextChars > options.maxLength || (completedOutput?.length ?? 0) > options.maxLength,
        message: completed,
        usage: completed?.usage,
        durationMs: Math.round(endedAt - startedAt),
        ttftMs: firstTokenAt === null ? undefined : Math.round(firstTokenAt - startedAt),
        generationMs: firstTokenAt === null ? undefined : Math.round(endedAt - firstTokenAt),
        receivedTextChars
    };
}

function appendBoundedText(output: string, delta: string, maxLength: number): string {
    if (output.length >= maxLength) {
        return output;
    }
    const remaining = maxLength - output.length;
    return output + (delta.length <= remaining ? delta : delta.slice(0, remaining));
}

function completedText(
    message: LlmAssistantMessage | undefined,
    maxLength: number
): string {
    let output = "";
    for (const block of message?.content ?? []) {
        if (block.type !== "text") {
            continue;
        }
        output = appendBoundedText(output, block.text, maxLength);
        if (output.length >= maxLength) {
            break;
        }
    }
    return output;
}
