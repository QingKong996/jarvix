import { resolve } from "node:path";
import { expect, test } from "vitest";
import type { LlmAdapter, LlmRequest } from "../llm/index.ts";
import type {
    LlmAssistantMessage,
    LlmModelInfo,
    LlmStreamEvent
} from "../../protocol/llm.ts";
import type { JarvixConfig } from "../../protocol/config.ts";
import { providerConfigSchema } from "../../protocol/providers.ts";
import { reviewPermissionRequest } from "./permission-reviewer.ts";

const MODEL: LlmModelInfo = {
    provider: "test",
    id: "test-model",
    name: "Test",
    reasoning: false,
    contextWindow: 1_000,
    maxTokens: 100
};
const CONFIG: JarvixConfig = {
    providers: [providerConfigSchema.parse({
        id: MODEL.provider,
        name: MODEL.name,
        protocol: "openai-completions",
        baseUrl: "http://localhost:8080/v1",
        models: [{ id: MODEL.id, name: MODEL.name }]
    })],
    selectedModel: {
        provider: MODEL.provider,
        id: MODEL.id
    }
};
const directory = resolve("reviewed-directory");

test("uses a fresh request with only the review prompt and environment", async () => {
    const { llm, requests } = scriptedLlm(
        '{"approved":true,"reason":"The directory is specific and task-scoped."}'
    );

    const result = await reviewPermissionRequest({
        llm,
        config: CONFIG,
        request: {
            domains: [{ action: "enable", domain: "api.example.com" }],
            directories: [{ action: "enable", access: "write", path: directory }]
        },
        workingDirectories: [directory],
        signal: new AbortController().signal
    });

    expect(result).toEqual({
        approved: true,
        reason: "The directory is specific and task-scoped."
    });
    expect(requests).toHaveLength(1);
    const request = requests[0]!;
    expect(request.tools).toEqual([]);
    expect(request.messages).toHaveLength(1);
    const message = request.messages[0];
    expect(message?.role).toBe("user");
    if (!message || message.role !== "user") {
        throw new Error("Expected a user permission review message");
    }
    const reviewRequest = JSON.parse(
        message.content.split("\n").slice(1).join("\n")
    );
    expect(reviewRequest).toMatchObject({
        domains: [{ action: "enable", domain: "api.example.com" }],
        directories: [{ action: "enable", access: "write", path: directory }]
    });
    expect(request.systemPrompt).toContain("independent permission reviewer");
    expect(request.systemPrompt).toContain("<environment_context>");
    expect(request.systemPrompt).toContain(process.platform);
    expect(request.systemPrompt).toContain("auto-review");
});

test("denies access when the reviewer returns an invalid decision", async () => {
    const { llm } = scriptedLlm("approve it");

    const result = await reviewPermissionRequest({
        llm,
        config: CONFIG,
        request: {
            domains: [{ action: "enable", domain: "api.example.com" }],
            directories: []
        },
        workingDirectories: [],
        signal: new AbortController().signal
    });

    expect(result.approved).toBe(false);
    expect(result.reason).toContain("invalid decision");
});

test("does not start a review after cancellation", async () => {
    const { llm, requests } = scriptedLlm(
        '{"approved":true,"reason":"Should not be used."}'
    );
    const controller = new AbortController();
    controller.abort();

    const result = await reviewPermissionRequest({
        llm,
        config: CONFIG,
        request: {
            domains: [],
            directories: [{ action: "enable", access: "read", path: directory }]
        },
        workingDirectories: [directory],
        signal: controller.signal
    });

    expect(result.approved).toBe(false);
    expect(requests).toHaveLength(0);
});

function scriptedLlm(output: string): {
    llm: LlmAdapter;
    requests: LlmRequest[];
} {
    const requests: LlmRequest[] = [];
    const llm: LlmAdapter = {
        getModel: () => MODEL,
        stream(request) {
            requests.push({
                ...request,
                messages: [...request.messages]
            });
            const message: LlmAssistantMessage = {
                role: "assistant",
                content: [{ type: "text", text: output }],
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
                timestamp: Date.now()
            };
            return (async function* (): AsyncIterable<LlmStreamEvent> {
                yield { type: "start" };
                yield { type: "done", message };
            })();
        }
    };
    return { llm, requests };
}
