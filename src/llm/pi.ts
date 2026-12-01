import type {
    Api,
    AssistantMessage,
    AssistantMessageEvent,
    Context,
    FetchFunction,
    ImageContent,
    JsonObject,
    JsonValue,
    Message,
    Model,
    Models,
    SimpleStreamOptions,
    TextContent,
    ThinkingContent,
    Tool,
    ToolCall,
    Usage
} from "@earendil-works/pi-ai";
import { builtinModels } from "@earendil-works/pi-ai/providers/all";
import type { ProviderConfig } from "../protocol/providers.ts";
import { configuredModels } from "./providers.ts";
import { streamStructuredResponse } from "./structured-response.ts";
import type {
    LlmAdapter,
    LlmAssistantMessage,
    LlmContentBlock,
    LlmMessage,
    LlmModelInfo,
    LlmRequest,
    LlmStreamEvent,
    LlmToolResultContent,
    LlmToolCallBlock,
    LlmUsage
} from "../protocol/llm.ts";

export type PiAdapterOptions = {
    /** Model collection to talk to. Defaults to every built-in pi provider. */
    models?: Models;
    providers?: () => readonly ProviderConfig[] | undefined;
    fetch?: FetchFunction;
};

/** Exposes pi-ai through the unified [`LlmAdapter`] contract. */
export function createPiAdapter(options: PiAdapterOptions = {}): LlmAdapter {
    const models = options.models ?? builtinModels();
    let previous: readonly ProviderConfig[] | undefined;
    let configured: Models | undefined;
    function collection(provider: string): Models {
        const providers = options.providers?.();
        if (providers !== previous) {
            configured = providers ? configuredModels(providers) : undefined;
            previous = providers;
        }
        return providers?.some((item) => item.id === provider) ? configured! : models;
    }

    return {
        getModel(provider, id) {
            const model = collection(provider).getModel(provider, id);
            return model ? toModelInfo(model) : undefined;
        },

        stream(request) {
            const activeModels = collection(request.model.provider);
            const model = activeModels.getModel(request.model.provider, request.model.id);
            if (!model) {
                throw new Error(`Unknown model: ${request.model.provider}/${request.model.id}`);
            }

            const stream = (input: LlmRequest, onPayload?: SimpleStreamOptions["onPayload"]) => toLlmStream(
                activeModels.streamSimple(model, toPiContext(input), {
                    apiKey: input.apiKey,
                    // pi-ai's simple contract has no explicit "none" effort.
                    reasoning: input.reasoning === "none" ? undefined : input.reasoning,
                    temperature: input.temperature,
                    maxTokens: input.maxTokens,
                    signal: input.signal,
                    onPayload,
                    fetch: instrumentedFetch(input, options.fetch)
                })
            );
            return request.responseSchema
                ? streamStructuredResponse(request, request.responseSchema, model.api, stream)
                : stream(request);
        }
    };
}

function instrumentedFetch(
    request: LlmRequest,
    fetch?: FetchFunction
): FetchFunction | undefined {
    if (
        !request.onProviderRequest
        && !request.onProviderResponse
        && !request.onProviderError
    ) {
        return fetch;
    }
    const fallback = fetch ?? globalThis.fetch;
    return async (input, init) => {
        notify(request.onProviderRequest);
        let response: Response;
        try {
            response = await fallback(input, init);
        } catch (error) {
            notify(() => request.onProviderError?.(error));
            throw error;
        }
        notify(() => request.onProviderResponse?.({
            status: response.status,
            retryAfterMs: retryAfterMs(response.headers)
        }));
        return response;
    };
}

function notify(callback: (() => void) | undefined): void {
    try {
        callback?.();
    } catch {
        // Observability callbacks must never affect provider requests.
    }
}

function retryAfterMs(headers: Headers): number | undefined {
    const milliseconds = Number.parseFloat(headers.get("retry-after-ms") ?? "");
    if (Number.isFinite(milliseconds) && milliseconds >= 0) {
        return Math.round(milliseconds);
    }
    const seconds = Number.parseFloat(headers.get("retry-after") ?? "");
    if (Number.isFinite(seconds) && seconds >= 0) {
        return Math.round(seconds * 1_000);
    }
    const date = Date.parse(headers.get("retry-after") ?? "");
    if (!Number.isNaN(date)) {
        return Math.max(0, date - Date.now());
    }
    return undefined;
}

function toModelInfo(model: Model<Api>): LlmModelInfo {
    return {
        provider: model.provider,
        id: model.id,
        name: model.name,
        reasoning: model.reasoning,
        contextWindow: model.contextWindow,
        maxTokens: model.maxTokens
    };
}

function toPiContext(request: LlmRequest): Context {
    return {
        systemPrompt: request.systemPrompt,
        messages: request.messages.map(toPiMessage),
        tools: request.tools?.map(toPiTool)
    };
}

function toPiTool(tool: {
    name: string;
    description: string;
    parameters: Record<string, unknown>;
}): Tool {
    return {
        name: tool.name,
        description: tool.description,
        parameters: tool.parameters
    };
}

function toPiMessage(message: LlmMessage): Message {
    if (message.role === "user") {
        return {
            role: "user",
            content: message.content,
            timestamp: message.timestamp
        };
    }
    if (message.role === "toolResult") {
        return {
            role: "toolResult",
            toolCallId: message.toolCallId,
            toolName: message.toolName,
            content: toPiToolResultContent(message.content),
            details: message.details as JsonValue | undefined,
            isError: message.isError,
            timestamp: message.timestamp
        };
    }
    if (message.role === "system") {
        return {
            role: "system",
            content: message.content,
            timestamp: message.timestamp,
            ...(message.toolsAdded?.length
                ? { toolsAdded: message.toolsAdded.map(toPiTool) }
                : {}),
            ...(message.toolsRemoved?.length
                ? { toolsRemoved: message.toolsRemoved }
                : {})
        };
    }

    return {
        role: "assistant",
        content: message.content.map(toPiContentBlock),
        api: message.api,
        provider: message.provider,
        model: message.model,
        usage: toPiUsage(message.usage),
        stopReason: message.stopReason,
        timestamp: message.timestamp,
        responseId: message.responseId,
        responseModel: message.responseModel,
        errorMessage: message.errorMessage
    };
}

function toPiToolResultContent(
    content: string | LlmToolResultContent[]
): (TextContent | ImageContent)[] {
    if (typeof content === "string") {
        return [{ type: "text", text: content }];
    }
    return content.map((block) => block.type === "image"
        ? {
            type: "image",
            data: block.data,
            mimeType: block.mimeType
        }
        : {
            type: "text",
            text: block.text
        });
}

function toPiContentBlock(block: LlmContentBlock): TextContent | ThinkingContent | ToolCall {
    switch (block.type) {
        case "text":
            return { type: "text", text: block.text, textSignature: block.signature };
        case "thinking":
            return {
                type: "thinking",
                thinking: block.thinking,
                thinkingSignature: block.signature,
                redacted: block.redacted
            };
        case "toolCall":
            return {
                type: "toolCall",
                id: block.id,
                name: block.name,
                arguments: block.arguments as JsonObject,
                thoughtSignature: block.signature,
                argumentsError: block.argumentsError
            };
    }
}

function toPiUsage(usage: LlmUsage): Usage {
    return {
        input: usage.inputTokens,
        output: usage.outputTokens,
        cacheRead: usage.cacheReadTokens,
        cacheWrite: usage.cacheWriteTokens,
        reasoning: usage.reasoningTokens,
        totalTokens: usage.totalTokens,
        cost: {
            input: 0,
            output: 0,
            cacheRead: 0,
            cacheWrite: 0,
            total: usage.cost
        }
    };
}

function toLlmAssistantMessage(message: AssistantMessage): LlmAssistantMessage {
    return {
        role: "assistant",
        content: message.content.map(toLlmContentBlock),
        provider: message.provider,
        model: message.model,
        api: message.api,
        usage: toLlmUsage(message.usage),
        stopReason: message.stopReason,
        timestamp: message.timestamp,
        responseId: message.responseId,
        responseModel: message.responseModel,
        errorMessage: message.errorMessage
    };
}

function toLlmContentBlock(block: TextContent | ThinkingContent | ToolCall): LlmContentBlock {
    switch (block.type) {
        case "text":
            return { type: "text", text: block.text, signature: block.textSignature };
        case "thinking":
            return {
                type: "thinking",
                thinking: block.thinking,
                signature: block.thinkingSignature,
                redacted: block.redacted
            };
        case "toolCall":
            return {
                type: "toolCall",
                id: block.id,
                name: block.name,
                arguments: block.arguments,
                signature: block.thoughtSignature,
                argumentsError: block.argumentsError
            };
    }
}

function toLlmToolCall(toolCall: ToolCall): LlmToolCallBlock {
    return {
        type: "toolCall",
        id: toolCall.id,
        name: toolCall.name,
        arguments: toolCall.arguments,
        signature: toolCall.thoughtSignature,
        argumentsError: toolCall.argumentsError
    };
}

function toLlmUsage(usage: Usage): LlmUsage {
    return {
        inputTokens: usage.input,
        outputTokens: usage.output,
        cacheReadTokens: usage.cacheRead,
        cacheWriteTokens: usage.cacheWrite,
        reasoningTokens: usage.reasoning,
        totalTokens: usage.totalTokens,
        cost: usage.cost.total
    };
}

async function* toLlmStream(stream: AsyncIterable<AssistantMessageEvent>): AsyncIterable<LlmStreamEvent> {
    for await (const event of stream) {
        yield toLlmStreamEvent(event);
    }
}

function toLlmStreamEvent(event: AssistantMessageEvent): LlmStreamEvent {
    switch (event.type) {
        case "start":
            return { type: "start" };
        case "text_start":
            return { type: "text.start", index: event.contentIndex };
        case "text_delta":
            return { type: "text.delta", index: event.contentIndex, delta: event.delta };
        case "text_end":
            return { type: "text.end", index: event.contentIndex, text: event.content };
        case "thinking_start":
            return { type: "thinking.start", index: event.contentIndex };
        case "thinking_delta":
            return { type: "thinking.delta", index: event.contentIndex, delta: event.delta };
        case "thinking_end":
            return { type: "thinking.end", index: event.contentIndex, text: event.content };
        case "toolcall_start":
            return { type: "toolCall.start", index: event.contentIndex };
        case "toolcall_delta":
            return { type: "toolCall.delta", index: event.contentIndex, delta: event.delta };
        case "toolcall_end":
            return { type: "toolCall.end", index: event.contentIndex, toolCall: toLlmToolCall(event.toolCall) };
        case "done":
            return { type: "done", message: toLlmAssistantMessage(event.message) };
        case "error":
            return { type: "error", message: toLlmAssistantMessage(event.error) };
    }
}
