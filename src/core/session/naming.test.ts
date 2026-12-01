import { expect, test, vi } from "vitest";
import type { LlmAdapter, LlmRequest } from "../llm/index.ts";
import type {
    LlmAssistantMessage,
    LlmModelInfo,
    LlmStreamEvent
} from "../../protocol/llm.ts";
import { providerConfigSchema } from "../../protocol/providers.ts";
import { SESSION_NAME_MAX_LENGTH, sessionNameSchema } from "../../protocol/session.ts";
import { forkSessionName, generateSessionName } from "./naming.ts";

const MODEL: LlmModelInfo = {
    provider: "test",
    id: "test-model",
    name: "Test",
    reasoning: false,
    contextWindow: 1_000,
    maxTokens: 100
};

const CONFIG = {
    providers: [providerConfigSchema.parse({
        id: MODEL.provider,
        name: MODEL.name,
        protocol: "openai-completions",
        baseUrl: "http://localhost:8080/v1",
        models: [{ id: MODEL.id, name: MODEL.name }]
    })],
    selectedModel: { provider: MODEL.provider, id: MODEL.id }
};

function assistantMessage(text: string): LlmAssistantMessage {
    return {
        role: "assistant",
        content: text.length > 0 ? [{ type: "text", text }] : [],
        provider: MODEL.provider,
        model: MODEL.id,
        api: "test",
        usage: {
            inputTokens: 0,
            outputTokens: 0,
            cacheReadTokens: 0,
            cacheWriteTokens: 0,
            totalTokens: 0,
            cost: 0
        },
        stopReason: "stop",
        timestamp: 0
    };
}

function replyLlm(text: string, streamText = text): LlmAdapter {
    return {
        getModel: () => MODEL,
        stream() {
            return (async function* (): AsyncIterable<LlmStreamEvent> {
                if (streamText.length > 0) {
                    yield { type: "text.delta", index: 0, delta: streamText };
                }
                yield { type: "done", message: assistantMessage(text) };
            })();
        }
    };
}

test.each([
    ["a concise English title", '{"title":"Fix the login race"}', "Fix the login race"],
    ["a formatted JSON object", ' \n{\n  "title": " 修复登录竞态 "\n}\n ', "修复登录竞态"],
    ["the maximum title length", JSON.stringify({ title: "x".repeat(SESSION_NAME_MAX_LENGTH) }), "x".repeat(SESSION_NAME_MAX_LENGTH)]
])("accepts %s", async (_label, response, expected) => {
    const name = await generateSessionName(
        replyLlm(response),
        CONFIG,
        "Investigate the login race"
    );

    expect(name).toBe(expected);
});

test("falls back to the completed assistant message when no text was streamed", async () => {
    const name = await generateSessionName(
        replyLlm('{"title":"修复登录竞态"}', ""),
        CONFIG,
        "修复登录竞态"
    );

    expect(name).toBe("修复登录竞态");
});

test("passes the title schema to the adapter", async () => {
    const llm = replyLlm('{"title":"Login race"}');
    const originalStream = llm.stream;
    llm.stream = vi.fn((request: LlmRequest) => originalStream(request));

    await expect(generateSessionName(llm, CONFIG, "Name it")).resolves.toBe("Login race");
    expect(llm.stream).toHaveBeenCalledWith(expect.objectContaining({
        responseSchema: {
            name: "session_name",
            schema: expect.objectContaining({
                type: "object",
                required: ["title"],
                additionalProperties: false,
                properties: { title: { type: "string", minLength: 1, maxLength: SESSION_NAME_MAX_LENGTH } }
            })
        }
    }));
});

test("validates the completed message instead of accepting a valid streamed prefix", async () => {
    const prefix = '{"title":"Login race"}';

    await expect(generateSessionName(replyLlm(`${prefix}\nextra`, prefix), CONFIG, "Name it"))
        .rejects.toThrow("The model returned an invalid session name");
});

test.each([
    ["plain text", "Fix the login race"],
    ["Markdown fences", '```json\n{"title":"Login race"}\n```'],
    ["trailing commentary", '{"title":"Login race"}\nHere is your title'],
    ["trailing commentary after the stream limit", '{"title":"Login race"}' + " ".repeat(5_000) + "extra"],
    ["an extra field", '{"title":"Login race","summary":"Fix it"}'],
    ["a missing title", '{}'],
    ["a non-string title", '{"title":42}'],
    ["a blank title", '{"title":"   "}'],
    ["a multiline title", '{"title":"Login\\nRace"}'],
    ["an overlong title", JSON.stringify({ title: "x".repeat(SESSION_NAME_MAX_LENGTH + 1) })]
])("rejects %s", async (_label, response) => {
    await expect(generateSessionName(replyLlm(response), CONFIG, "Name it"))
        .rejects.toThrow("The model returned an invalid session name");
});

test("rejects output truncated in the completed message even if its prefix is valid JSON", async () => {
    const output = '{"title":"Login race"}' + " ".repeat(5_000) + "extra";

    await expect(generateSessionName(replyLlm(output, ""), CONFIG, "Name it"))
        .rejects.toThrow("The model returned an invalid session name");
});

test("prefixes branch titles without splitting Unicode in a long parent title", () => {
    const parentName = "🐦".repeat(SESSION_NAME_MAX_LENGTH / 2);
    const name = forkSessionName(parentName, "en");

    expect(name).toMatch(/^Branch-🐦+$/u);
    expect(sessionNameSchema.parse(name)).toBe(name);
});

test("keeps the truncated branch title distinct from its parent", () => {
    const parentName = "分支-".repeat(27).slice(0, SESSION_NAME_MAX_LENGTH);
    const name = forkSessionName(parentName);

    expect(name).not.toBe(parentName);
    expect(name.startsWith("分支-分支-")).toBe(true);
});
