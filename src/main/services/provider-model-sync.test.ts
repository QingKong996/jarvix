import { expect, test, vi } from "vitest";
import { syncProviderModels } from "./provider-model-sync.ts";

test("fetches unique OpenAI-compatible model ids with bearer authentication", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({
        data: [{ id: "alpha" }, { id: "beta" }, { id: "alpha" }, { invalid: true }]
    })));

    const models = await syncProviderModels({
        baseUrl: "https://example.com/v1/",
        apiKey: "secret",
        env: []
    }, request);

    expect(request).toHaveBeenCalledOnce();
    const [url, init] = request.mock.calls[0]!;
    expect(url).toBe("https://example.com/v1/models");
    expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer secret");
    expect(models.map((model) => model.id)).toEqual(["alpha", "beta"]);
});

test("imports model names, token limits, and capabilities from provider metadata", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({
        data: [{
            id: "reasoning-model",
            display_name: "Reasoning Model",
            context_window: 262_144,
            max_output_tokens: 32_768,
            tool_call: true,
            supported_reasoning_levels: [{ effort: "high" }, { effort: "low" }, { effort: "unknown" }],
            modalities: { input: ["text", "image", "video"] }
        }]
    })));

    expect(await syncProviderModels({ baseUrl: "https://example.com/v1" }, request)).toMatchObject([{
        id: "reasoning-model",
        name: "Reasoning Model",
        contextWindow: 262_144,
        maxTokens: 32_768,
        reportedLimits: { contextWindow: 262_144, maxTokens: 32_768 },
        reasoning: true,
        reasoningLevels: ["low", "high"],
        input: ["text", "image"],
        toolCall: true
    }]);
});

test("imports model limits and per-token pricing from an OpenRouter-style list", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({
        data: [{
            id: "router/chat",
            name: "Chat",
            context_length: 128_000,
            top_provider: { max_completion_tokens: 16_384 },
            architecture: { input_modalities: ["text", "image"] },
            supported_parameters: ["reasoning", "tools"],
            pricing: { prompt: "0.000002", completion: "0.000008", input_cache_read: "0.0000005" }
        }]
    })));

    expect(await syncProviderModels({ baseUrl: "https://example.com/v1" }, request)).toMatchObject([{
        id: "router/chat",
        name: "Chat",
        contextWindow: 128_000,
        maxTokens: 16_384,
        reasoning: true,
        input: ["text", "image"],
        toolCall: true,
        cost: { input: 2, output: 8, cacheRead: 0.5, cacheWrite: 0 }
    }]);
});

test("keeps ID-only models and ignores malformed or incompatible metadata", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({
        data: [
            "bare-id",
            { id: "local", context_length: "unknown", max_model_len: "16000", max_tokens: -1 },
            { id: "short", limit: { context: 1024, output: 1024 }, reasoning: "unknown" }
        ]
    })));

    const models = await syncProviderModels({ baseUrl: "https://example.com/v1" }, request);
    expect(models).toMatchObject([
        { id: "bare-id", name: "bare-id", contextWindow: 32_768, maxTokens: 4_096 },
        { id: "local", name: "local", contextWindow: 16_000, maxTokens: 4_096 },
        { id: "short", name: "short", contextWindow: 1_024, maxTokens: 512, reasoning: false }
    ]);
    expect(models.map(({ reportedLimits }) => reportedLimits)).toEqual([
        {},
        { contextWindow: 16_000 },
        { contextWindow: 1_024 }
    ]);
});

test("returns an empty list for an empty response and rejects HTTP failures", async () => {
    const empty = vi.fn<typeof fetch>().mockResolvedValue(new Response(JSON.stringify({ data: [] })));
    expect(await syncProviderModels({ baseUrl: "https://example.com/v1" }, empty)).toEqual([]);

    const failed = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 401 }));
    await expect(syncProviderModels({ baseUrl: "https://example.com/v1" }, failed)).rejects.toThrow("HTTP 401");
});

test("rejects an oversized provider model list", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(new ReadableStream<Uint8Array>({
        start(controller) {
            controller.enqueue(new Uint8Array(8 * 1024 * 1024 + 1));
            controller.close();
        }
    })));

    await expect(syncProviderModels({ baseUrl: "https://example.com/v1" }, request)).rejects.toThrow(
        "Provider models: response exceeds"
    );
});
