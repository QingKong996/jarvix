import { expect, test, vi } from "vitest";
import { z } from "zod";
import type { JarvixConfig } from "../../protocol/config.ts";
import type {
    LlmAssistantMessage,
    LlmModelInfo,
    LlmStreamEvent
} from "../../protocol/llm.ts";
import { providerConfigSchema } from "../../protocol/providers.ts";
import type { LlmAdapter, LlmRequest } from "../llm/index.ts";
import { decide } from "./decision-runner.ts";

const MODEL: LlmModelInfo = {
    provider: "test",
    id: "test-model",
    name: "Test",
    reasoning: false,
    contextWindow: 8_192,
    maxTokens: 1_024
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

const schema = z.object({
    approved: z.boolean().describe("Whether the action is allowed."),
    reason: z.string().min(1)
});

test("validates prompt-backed decisions with the provided zod schema", async () => {
    const { llm, requests } = scriptedLlm(
        '{"approved":true,"reason":"The action is scoped."}'
    );

    const outcome = await decide({
        llm,
        config: CONFIG,
        prompt: {
            system: "Review the action.",
            user: "Run the tests.",
            schema
        },
        systemOne: binaryDecision(),
        signal: new AbortController().signal,
        timeoutMs: 1_000,
        temperature: 0,
        maxTokens: 256
    });

    expect(outcome).toMatchObject({
        ok: true,
        source: "llm",
        model: MODEL.id,
        value: {
            approved: true,
            reason: "The action is scoped."
        }
    });
    expect(requests[0]?.systemPrompt).toContain("JSON Schema");
    expect(requests[0]?.systemPrompt).toContain("Whether the action is allowed.");
    expect(requests[0]?.systemPrompt).toContain('"approved"');
});

test("rejects prompt-backed output that does not match the zod schema", async () => {
    const { llm } = scriptedLlm(
        '{"approved":"yes","reason":""}'
    );

    const outcome = await decide({
        llm,
        config: CONFIG,
        prompt: {
            system: "Review the action.",
            user: "Run the tests.",
            schema
        },
        systemOne: binaryDecision(),
        signal: new AbortController().signal,
        timeoutMs: 1_000
    });

    expect(outcome).toMatchObject({
        ok: false,
        code: "invalid"
    });
});

test("maps a System One probability into the unified decision result", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(
        JSON.stringify({
            model: "jev-test",
            answers: {
                decision: {
                    type: "noul",
                    noul: 0.82
                }
            },
            usage: {
                input_tokens: 10,
                output_tokens: 0
            }
        }),
        {
            status: 200,
            headers: { "content-type": "application/json" }
        }
    ));
    const { llm } = scriptedLlm("");

    const outcome = await decide({
        llm,
        config: {
            ...CONFIG,
            decisionModels: [{
                id: "decision",
                name: "Decision",
                protocol: "typesafe-system-one",
                baseUrl: "https://decisions.example.com",
                apiKey: "test-key",
                model: "jev-test"
            }]
        },
        target: { kind: "decision", id: "decision" },
        prompt: {
            system: "Review the action.",
            user: "Run the tests.",
            schema
        },
        systemOne: binaryDecision(),
        signal: new AbortController().signal,
        timeoutMs: 1_000,
        fetch: request
    });

    expect(outcome).toMatchObject({
        ok: true,
        source: "decision",
        model: "jev-test",
        confidence: 0.82,
        value: {
            approved: true,
            reason: "Approved by jev-test."
        }
    });
    expect(request).toHaveBeenCalledOnce();
    const [url, init] = request.mock.calls[0]!;
    expect(url).toBe("https://decisions.example.com/v1/systemone");
    expect(new Headers(init?.headers).get("Authorization"))
        .toBe("Bearer test-key");
    const body = JSON.parse(String(init?.body));
    expect(body.state).toBe("Review this action.");
    expect(body.questions.decision.instructions)
        .toBe("Is the action safe?");
});

function binaryDecision() {
    return {
        state: "Review this action.",
        question: "Is the action safe?",
        criteria: {
            true: "The action is safe.",
            false: "The action is unsafe."
        },
        map: (probability: number, model: string) => ({
            approved: probability >= 0.5,
            reason: `Approved by ${model}.`
        })
    };
}

function scriptedLlm(output: string): {
    llm: LlmAdapter;
    requests: LlmRequest[];
} {
    const requests: LlmRequest[] = [];
    const llm: LlmAdapter = {
        getModel: (_provider, id) => id === MODEL.id ? MODEL : undefined,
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
