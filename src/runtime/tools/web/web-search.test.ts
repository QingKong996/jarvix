import { afterEach, expect, test, vi } from "vitest";
import type { LlmToolCallBlock } from "../../../protocol/llm.ts";
import { isToolCallViewData, WEB_SEARCH_TOOL } from "../../../protocol/tool.ts";
import type { WebSearchConfig } from "../../../protocol/web-search.ts";
import type { ToolExecutionContext } from "../tool-manager.ts";
import { WebSearchTool } from "./web-search.ts";

const context: ToolExecutionContext = {
    sessionId: "test",
    permission: "full-access",
    workingDirectories: [],
    signal: new AbortController().signal,
    onOutput: vi.fn()
};
const call: LlmToolCallBlock = {
    type: "toolCall",
    id: "test-search",
    name: WEB_SEARCH_TOOL,
    arguments: { query: "release notes & examples", limit: 1 }
};

afterEach(() => vi.unstubAllGlobals());

test("sends the encoded query to Brave and returns only the requested number of web results", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValue(Response.json({
        web: { results: [
            { title: "Local file", url: "file:///example.txt" },
            { title: "Release notes", url: "https://example.com/notes", description: "New feature" },
            { title: "Examples", url: "https://example.com/examples" }
        ] }
    }));
    vi.stubGlobal("fetch", fetch);
    const tool = new WebSearchTool(() => ({ searchProvider: "brave", apiKeys: { brave: "brave-test-key" } }));
    const result = await tool.execute(call, context);

    expect(fetch).toHaveBeenCalledWith(
        new URL("https://api.search.brave.com/res/v1/web/search?q=release+notes+%26+examples&count=1&text_decorations=false"),
        expect.objectContaining({
            headers: { Accept: "application/json", "X-Subscription-Token": "brave-test-key" },
            redirect: "error"
        })
    );
    expect(JSON.parse(result.content)).toEqual({
        query: "release notes & examples",
        provider: "brave",
        results: [{ title: "Release notes", url: "https://example.com/notes", snippet: "New feature" }]
    });
    expect(result).toMatchObject({
        isError: false,
        data: {
            kind: "web.search",
            query: "release notes & examples",
            provider: "brave",
            results: [{ title: "Release notes", url: "https://example.com/notes", snippet: "New feature" }],
            output: "",
            status: "completed"
        }
    });
    expect(isToolCallViewData(result.data)).toBe(true);
});

test("uses the Tavily key and normalizes Tavily result content into snippets", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValue(Response.json({
        results: [{ title: "Release notes", url: "https://example.com/notes", content: "New feature" }]
    }));
    vi.stubGlobal("fetch", fetch);
    const tool = new WebSearchTool(() => ({
        searchProvider: "tavily",
        fetchProvider: "deepseek",
        apiKeys: { tavily: "tavily-test-key", deepseek: "fixture-deepseek-key" }
    }));
    const result = await tool.execute(call, context);

    expect(fetch).toHaveBeenCalledWith("https://api.tavily.com/search", expect.objectContaining({
        method: "POST",
        headers: expect.objectContaining({ Authorization: "Bearer tavily-test-key" }),
        body: JSON.stringify({ query: "release notes & examples", max_results: 1 }),
        redirect: "error"
    }));
    expect(result.isError).toBe(false);
    expect(JSON.parse(result.content)).toMatchObject({
        provider: "tavily",
        results: [{ title: "Release notes", url: "https://example.com/notes", snippet: "New feature" }]
    });
});

test.each(["", "fixture-anysearch-key"])("adapts AnySearch results with an optional key (%j)", async (apiKey) => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValue(Response.json({
        code: 0,
        data: { results: [{ title: "Release notes", url: "https://example.com/notes", snippet: "New feature" }] }
    }));
    vi.stubGlobal("fetch", fetch);
    const tool = new WebSearchTool(() => ({ searchProvider: "anysearch", apiKeys: { anysearch: apiKey } }));

    expect(tool.getRegisteredTools()).toMatchObject([{ name: WEB_SEARCH_TOOL }]);
    const result = await tool.execute(call, context);

    expect(fetch).toHaveBeenCalledWith("https://api.anysearch.com/v1/search", expect.objectContaining({
        method: "POST",
        headers: {
            Accept: "application/json",
            "Content-Type": "application/json",
            ...(apiKey ? { Authorization: `Bearer ${apiKey}` } : {})
        },
        body: JSON.stringify({ query: "release notes & examples", max_results: 1 }),
        redirect: "error"
    }));
    expect(result).toMatchObject({
        isError: false,
        data: {
            kind: "web.search",
            provider: "anysearch",
            results: [{ title: "Release notes", url: "https://example.com/notes", snippet: "New feature" }]
        }
    });
    expect(isToolCallViewData(result.data)).toBe(true);
});

test("keeps AnySearch quota response credentials out of tool output and makes no request when disabled", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValue(Response.json({
        code: -1,
        message: "username=<USERNAME>\npassword=<PASSWORD>\napi_key=<API_KEY>"
    }, { status: 402 }));
    vi.stubGlobal("fetch", fetch);
    let config: WebSearchConfig = { searchProvider: "anysearch" };
    const tool = new WebSearchTool(() => config);

    await expect(tool.execute(call, context)).resolves.toMatchObject({
        content: "AnySearch returned HTTP 402.",
        isError: true,
        data: { output: "AnySearch returned HTTP 402." }
    });
    config = { apiKeys: { anysearch: "" } };
    expect(tool.getRegisteredTools()).toEqual([]);
    await expect(tool.execute(call, context)).resolves.toMatchObject({ isError: true });
    expect(fetch).toHaveBeenCalledOnce();
});

test("reports a provider failure without including the upstream response body", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValue(new Response("credential rejected", { status: 401 }));
    vi.stubGlobal("fetch", fetch);
    const tool = new WebSearchTool(() => ({ searchProvider: "tavily", apiKeys: { tavily: "tavily-test-key" } }));

    await expect(tool.execute(call, context)).resolves.toMatchObject({
        content: "Tavily returned HTTP 401.",
        isError: true,
        data: { kind: "web.search", query: call.arguments.query, status: "failed", output: "Tavily returned HTTP 401." }
    });
});

test("uses the DeepSeek Search API and returns its model summaries as snippets", async () => {
    const apiKey = "fixture-deepseek-key";
    const query = "发布说明📝".repeat(25) + "新版！";
    const fetch = vi.fn<typeof globalThis.fetch>().mockResolvedValue(Response.json({
        results: [{
            title: "Release notes",
            url: "https://example.com/notes",
            snippet: "Short summary",
            summary: "Long summary for the model"
        }]
    }));
    vi.stubGlobal("fetch", fetch);
    const tool = new WebSearchTool(() => ({ searchProvider: "deepseek", apiKeys: { deepseek: apiKey } }));

    expect(tool.getRegisteredTools()).toMatchObject([{
        parameters: { properties: { query: { maxLength: 128 } } }
    }]);
    const result = await tool.execute({ ...call, arguments: { query, limit: 1 } }, context);

    expect(fetch).toHaveBeenCalledWith("https://api.deepseek.com/v1/tools/search", expect.objectContaining({
        method: "POST",
        headers: expect.objectContaining({ Authorization: `Bearer ${apiKey}` }),
        body: JSON.stringify({ query, count: 1, need_content: false }),
        redirect: "error"
    }));
    expect(result.isError).toBe(false);
    expect(JSON.parse(result.content)).toEqual({
        query,
        provider: "deepseek",
        results: [{
            title: "Release notes",
            url: "https://example.com/notes",
            snippet: "Long summary for the model"
        }]
    });
    await expect(tool.execute({ ...call, arguments: { query: `${query}。` } }, context)).resolves.toMatchObject({
        isError: true,
        content: "DeepSeek search queries must be at most 128 characters."
    });
    expect(fetch).toHaveBeenCalledOnce();
});
