import { expect, test, vi } from "vitest";
import type { LlmRequest, LlmStream, LlmStreamEvent } from "../protocol/llm.ts";
import { providerConfigSchema } from "../protocol/providers.ts";
import { createPiAdapter } from "./pi.ts";
import { streamStructuredResponse } from "./structured-response.ts";

const schema = {
    type: "object",
    properties: { title: { type: "string" } },
    required: ["title"],
    additionalProperties: false
};
const responseSchema = { name: "title_result", schema };
const request: LlmRequest = {
    model: { provider: "schema-test", id: "local-chat" },
    messages: [{ role: "user", content: "Hi", timestamp: 1 }],
    systemPrompt: "Name the session.",
    apiKey: "test-key",
    responseSchema
};

function adapterFor(protocol: string, fetch: typeof globalThis.fetch) {
    const provider = providerConfigSchema.parse({
        id: request.model.provider,
        name: "Test",
        protocol,
        baseUrl: "https://example.test/v1",
        models: [{ id: request.model.id, name: "Local Chat" }]
    });
    return createPiAdapter({ providers: () => [provider], fetch });
}

async function collect(stream: LlmStream): Promise<LlmStreamEvent[]> {
    const events: LlmStreamEvent[] = [];
    for await (const event of stream) events.push(event);
    return events;
}

function completionResponse(): Response {
    const fields = { id: "reply", model: "local-chat" };
    return new Response([
        { ...fields, choices: [{ index: 0, delta: { role: "assistant", content: '{"title":"Example"}' }, finish_reason: null }] },
        { ...fields, choices: [{ index: 0, delta: {}, finish_reason: "stop" }] }
    ].map((chunk) => `data: ${JSON.stringify(chunk)}\n\n`).join("") + "data: [DONE]\n\n", {
        headers: { "Content-Type": "text/event-stream" }
    });
}

function errorResponse(status: number, message: string, param: string): Response {
    return Response.json({ error: { message, type: "invalid_request_error", param, code: "unsupported_value" } }, { status });
}

function postedBody(fetch: { mock: { calls: [unknown, RequestInit?][] } }, attempt = 0): Record<string, unknown> {
    return JSON.parse(fetch.mock.calls[attempt]?.[1]?.body as string);
}

test("sends native JSON Schema for Chat Completions without changing the stream", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(completionResponse());
    const events = await collect(adapterFor("openai-completions", fetch).stream(request));

    expect(postedBody(fetch).response_format).toEqual({
        type: "json_schema",
        json_schema: { name: responseSchema.name, strict: true, schema }
    });
    expect(events.at(-1)).toMatchObject({ type: "done", message: { content: [{ type: "text", text: '{"title":"Example"}' }] } });
    expect(fetch).toHaveBeenCalledTimes(1);
});

test("sends native JSON Schema in the Responses text format", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(errorResponse(401, "Invalid credential", ""));
    const events = await collect(adapterFor("openai-responses", fetch).stream(request));

    expect(postedBody(fetch).text).toMatchObject({ format: { type: "json_schema", name: responseSchema.name, strict: true, schema } });
    expect(events.at(-1)?.type).toBe("error");
    expect(fetch).toHaveBeenCalledTimes(1);
});

test("retries an explicit schema rejection once with a prompt and no native format", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>()
        .mockResolvedValueOnce(errorResponse(400, "This model does not support response_format of type json_schema", "response_format"))
        .mockResolvedValueOnce(completionResponse());
    const onProviderResponse = vi.fn();
    const events = await collect(adapterFor("openai-completions", fetch).stream({ ...request, onProviderResponse }));

    expect(fetch).toHaveBeenCalledTimes(2);
    expect(postedBody(fetch, 1)).not.toHaveProperty("response_format");
    const messages = JSON.stringify(postedBody(fetch, 1).messages);
    expect(messages).toContain("Name the session.");
    expect(messages).toContain("JSON Schema");
    expect(messages).toContain("additionalProperties");
    expect(onProviderResponse.mock.calls.map(([response]) => response.status)).toEqual([400, 200]);
    expect(events.filter((event) => event.type === "start")).toHaveLength(1);
    expect(events.some((event) => event.type === "error")).toBe(false);
    expect(events.at(-1)?.type).toBe("done");
});

test("preserves unrelated provider errors without a schema retry", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(errorResponse(400, "Unsupported value for temperature", "temperature"));
    const events = await collect(adapterFor("openai-completions", fetch).stream(request));

    expect(fetch).toHaveBeenCalledTimes(1);
    expect(events.at(-1)).toMatchObject({ type: "error", message: { errorMessage: expect.stringContaining("temperature") } });
});

test("does not retry a second schema rejection", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>()
        .mockResolvedValueOnce(errorResponse(400, "Unsupported response_format of type json_schema", "response_format"))
        .mockResolvedValueOnce(errorResponse(400, "Unsupported response_format of type json_schema", "response_format"));
    const events = await collect(adapterFor("openai-completions", fetch).stream(request));

    expect(fetch).toHaveBeenCalledTimes(2);
    expect(events.at(-1)?.type).toBe("error");
});

test("does not retry when the request is cancelled after a native schema rejection", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(errorResponse(
        400, "Unsupported response_format of type json_schema", "response_format"
    ));
    const controller = new AbortController();
    const events = await collect(adapterFor("openai-completions", fetch).stream({
        ...request,
        signal: controller.signal,
        onProviderResponse: () => controller.abort()
    }));

    expect(fetch).toHaveBeenCalledTimes(1);
    expect(events.at(-1)?.type).toBe("error");
});

test("uses the JSON Schema prompt directly for other protocols", async () => {
    const stream = vi.fn((): LlmStream => ({
        async *[Symbol.asyncIterator]() { yield { type: "start" }; }
    }));

    await collect(streamStructuredResponse(request, responseSchema, "anthropic-messages", stream));

    expect(stream).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
        systemPrompt: expect.stringContaining(JSON.stringify(schema))
    }));
});
