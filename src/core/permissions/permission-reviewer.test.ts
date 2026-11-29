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
import { reviewToolCall } from "./permission-reviewer.ts";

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

    const result = await reviewToolCall({
        llm,
        config: CONFIG,
        toolName: "exec_command",
        arguments: {
            command: "npm test",
            cwd: directory
        },
        workingDirectories: [directory],
        signal: new AbortController().signal
    });

    expect(result).toMatchObject({
        approved: true,
        reason: "The directory is specific and task-scoped.",
        outcome: "approved",
        model: MODEL.id,
        source: "llm"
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
        tool: "exec_command",
        arguments: {
            command: "npm test",
            cwd: directory
        }
    });
    expect(request.systemPrompt).toContain("independent action reviewer");
    expect(request.systemPrompt).toContain("<environment_context>");
    expect(request.systemPrompt).toContain(process.platform);
    expect(request.systemPrompt).toContain("auto-review");
    expect(request.systemPrompt).toContain("JSON Schema");
    expect(request.systemPrompt).toContain('"approved"');
});

test("denies access when the reviewer returns an invalid decision", async () => {
    const { llm } = scriptedLlm("approve it");

    const result = await reviewToolCall({
        llm,
        config: CONFIG,
        toolName: "apply_patch",
        arguments: { patch: "*** Begin Patch\n*** End Patch" },
        workingDirectories: [],
        signal: new AbortController().signal
    });

    expect(result.approved).toBe(false);
    expect(result.outcome).toBe("failed");
    expect(result.reason).toContain("invalid decision");
});

test("uses the configured permission review model instead of the session model", async () => {
    const reviewModel: LlmModelInfo = {
        ...MODEL,
        id: "review-model",
        name: "Review"
    };
    const provider = providerConfigSchema.parse({
        id: MODEL.provider,
        name: MODEL.name,
        protocol: "openai-completions",
        baseUrl: "http://localhost:8080/v1",
        models: [
            { id: MODEL.id, name: MODEL.name },
            { id: reviewModel.id, name: reviewModel.name }
        ]
    });
    const { llm, requests } = scriptedLlm(
        '{"approved":true,"reason":"Reviewed by the configured model."}',
        [MODEL, reviewModel]
    );

    const result = await reviewToolCall({
        llm,
        config: {
            providers: [provider],
            selectedModel: { provider: MODEL.provider, id: MODEL.id },
            permissionReviewModel: {
                provider: MODEL.provider,
                id: reviewModel.id
            }
        },
        toolName: "exec_command",
        arguments: { command: "npm test", cwd: directory },
        workingDirectories: [directory],
        signal: new AbortController().signal
    });

    expect(result.approved).toBe(true);
    expect(requests[0]?.model.id).toBe(reviewModel.id);
});

test("denies the selected decision-model review when no API key is configured", async () => {
    const original = process.env.TYPESAFE_API_KEY;
    delete process.env.TYPESAFE_API_KEY;
    try {
        const { llm, requests } = scriptedLlm(
            '{"approved":true,"reason":"Should not be used."}'
        );

        const result = await reviewToolCall({
            llm,
            config: {
                ...CONFIG,
                decisionModels: [
                    {
                        id: "unused",
                        name: "Unused",
                        protocol: "typesafe-system-one"
                    },
                    {
                        id: "selected",
                        name: "Selected",
                        protocol: "typesafe-system-one"
                    }
                ],
                permissionReviewModel: {
                    kind: "decision",
                    id: "selected"
                }
            },
            toolName: "exec_command",
            arguments: { command: "npm test", cwd: directory },
            workingDirectories: [directory],
            signal: new AbortController().signal
        });

        expect(result.approved).toBe(false);
        expect(result.outcome).toBe("failed");
        expect(result.reason).toContain("API key");
        expect(requests).toHaveLength(0);
    } finally {
        if (original === undefined) {
            delete process.env.TYPESAFE_API_KEY;
        } else {
            process.env.TYPESAFE_API_KEY = original;
        }
    }
});

test("does not start a review after cancellation", async () => {
    const { llm, requests } = scriptedLlm(
        '{"approved":true,"reason":"Should not be used."}'
    );
    const controller = new AbortController();
    controller.abort();

    const result = await reviewToolCall({
        llm,
        config: CONFIG,
        toolName: "exec_command",
        arguments: { command: "npm test", cwd: directory },
        workingDirectories: [directory],
        signal: controller.signal
    });

    expect(result.approved).toBe(false);
    expect(requests).toHaveLength(0);
});

function scriptedLlm(
    output: string,
    models: readonly LlmModelInfo[] = [MODEL]
): {
    llm: LlmAdapter;
    requests: LlmRequest[];
} {
    const requests: LlmRequest[] = [];
    const llm: LlmAdapter = {
        getModel: (_provider, id) => models.find((model) => model.id === id),
        stream(request) {
            requests.push({
                ...request,
                messages: [...request.messages]
            });
            const message: LlmAssistantMessage = {
                role: "assistant",
                content: [{ type: "text", text: output }],
                provider: request.model.provider,
                model: request.model.id,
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
