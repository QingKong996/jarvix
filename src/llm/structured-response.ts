import type { Api, SimpleStreamOptions } from "@earendil-works/pi-ai";
import type { LlmRequest, LlmResponseSchema, LlmStream } from "../protocol/llm.ts";

type PayloadHook = NonNullable<SimpleStreamOptions["onPayload"]>;
type StartStream = (request: LlmRequest, onPayload?: PayloadHook) => LlmStream;

export async function* streamStructuredResponse(
    request: LlmRequest,
    responseSchema: LlmResponseSchema,
    api: Api,
    stream: StartStream
): LlmStream {
    request.signal?.throwIfAborted();
    const onPayload = nativePayloadHook(api, responseSchema);
    if (onPayload) {
        let status: number | undefined;
        const nativeRequest: LlmRequest = {
            ...request,
            onProviderRequest: () => {
                status = undefined;
                request.onProviderRequest?.();
            },
            onProviderResponse: (response) => {
                status = response.status;
                request.onProviderResponse?.(response);
            }
        };
        let forwarded = false;
        let retryWithPrompt = false;
        for await (const event of stream(nativeRequest, onPayload)) {
            if (!forwarded && !request.signal?.aborted && event.type === "error"
                && event.message.stopReason === "error"
                && rejectedResponseSchema(status, event.message.errorMessage)) {
                retryWithPrompt = true;
                break;
            }
            forwarded = true;
            yield event;
        }
        if (!retryWithPrompt) {
            return;
        }
    }

    request.signal?.throwIfAborted();
    yield* stream({
        ...request,
        systemPrompt: [
            request.systemPrompt,
            "Return only one JSON value that matches this JSON Schema, without Markdown or surrounding text:",
            JSON.stringify(responseSchema.schema)
        ].filter(Boolean).join("\n\n")
    });
}

function nativePayloadHook(api: Api, { name, schema }: LlmResponseSchema): PayloadHook | undefined {
    if (schema.type !== "object") {
        return undefined;
    }
    const format = { name, schema, strict: true };
    if (api === "openai-completions") {
        return (payload) => ({ ...record(payload), response_format: { type: "json_schema", json_schema: format } });
    }
    if (api === "openai-responses" || api === "azure-openai-responses") {
        return (payload) => {
            const params = record(payload);
            return { ...params, text: { ...record(params.text), format: { type: "json_schema", ...format } } };
        };
    }
    return undefined;
}

function rejectedResponseSchema(status: number | undefined, message = ""): boolean {
    if (status !== 400 && status !== 422) {
        return false;
    }
    const parameter = /["']param["']\s*:\s*["']([^"']+)["']/i.exec(message)?.[1];
    if (parameter && !/^(?:response_format|text\.format)(?:$|\.|\[)/i.test(parameter)) {
        return false;
    }
    return /\binvalid_json_schema\b/i.test(message) || (
        /\b(?:response_format|text\.format|json_schema)\b/i.test(message)
        && /unsupported|not support|unknown parameter|unrecognized|invalid (?:schema|value|format)|not allowed|not available/i.test(message)
    );
}

function record(value: unknown): Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value)
        ? value as Record<string, unknown>
        : {};
}
