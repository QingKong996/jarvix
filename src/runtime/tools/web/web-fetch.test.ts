import type { LookupAddress, LookupAllOptions } from "node:dns";
import { fetch, Response } from "undici";
import { afterEach, expect, test, vi } from "vitest";
import { WEB_FETCH_TOOL } from "../../../protocol/tool.ts";
import type { WebSearchConfig } from "../../../protocol/web-search.ts";
import type { ToolExecutionContext } from "../tool-manager.ts";
import { WebFetchTool } from "./web-fetch.ts";

const lookup = vi.hoisted(() => vi.fn<(
    hostname: string,
    options: LookupAllOptions,
    callback: (error: NodeJS.ErrnoException | null, addresses: LookupAddress[]) => void
) => void>());

vi.mock("node:dns", async (importOriginal) => ({
    ...await importOriginal<typeof import("node:dns")>(),
    lookup
}));

vi.mock("undici", async (importOriginal) => {
    const actual = await importOriginal<typeof import("undici")>();
    return { ...actual, fetch: vi.fn(actual.fetch) };
});

const mockFetch = vi.mocked(fetch);
const directFetchTool = new WebFetchTool(() => ({ fetchProvider: "direct" }));

afterEach(() => {
    mockFetch.mockReset();
    lookup.mockReset();
    vi.unstubAllGlobals();
});

function readPage(url: string, options: { maxChars?: number; signal?: AbortSignal; tool?: WebFetchTool } = {}) {
    const context: ToolExecutionContext = {
        sessionId: "test",
        permission: "full-access",
        workingDirectories: [],
        signal: options.signal ?? new AbortController().signal,
        onOutput: vi.fn()
    };
    return (options.tool ?? directFetchTool).execute({
        type: "toolCall",
        id: "test-fetch",
        name: WEB_FETCH_TOOL,
        arguments: options.maxChars === undefined ? { url } : { url, maxChars: options.maxChars }
    }, context);
}

test("removes web fetch when disabled and rejects calls without a configured provider", async () => {
    const fetchFromProvider = vi.fn<typeof globalThis.fetch>();
    vi.stubGlobal("fetch", fetchFromProvider);
    const apiKeys = { deepseek: "fixture-deepseek-key" };
    let config: WebSearchConfig = { fetchProvider: "deepseek" };
    const tool = new WebFetchTool(() => config);

    expect(tool.getRegisteredTools()).toEqual([]);
    await expect(readPage("https://example.com/", { tool })).resolves.toMatchObject({ isError: true });

    config = { fetchProvider: "deepseek", apiKeys };
    expect(tool.getRegisteredTools()).toMatchObject([{ name: WEB_FETCH_TOOL }]);

    config = { apiKeys };
    expect(tool.getRegisteredTools()).toEqual([]);
    await expect(readPage("https://example.com/", { tool })).resolves.toMatchObject({ isError: true });
    expect(fetchFromProvider).not.toHaveBeenCalled();
    expect(mockFetch).not.toHaveBeenCalled();
});

test("follows relative redirects and returns readable HTML text from the final URL", async () => {
    mockFetch.mockResolvedValueOnce(new Response(null, { status: 302, headers: { location: "/article" } }));
    mockFetch.mockResolvedValueOnce(new Response(
        "<body><script>ignoreScript()</script><img alt='Ignore this image'><p>更新 &amp; notes</p></body>",
        { headers: { "content-type": "text/html; charset=UTF-8" } }
    ));

    expect(directFetchTool.getRegisteredTools()).toMatchObject([{ name: WEB_FETCH_TOOL }]);
    await expect(readPage("https://example.com/start#section")).resolves.toMatchObject({
        content: "URL: https://example.com/article\n\n更新 & notes",
        isError: false
    });
    expect(mockFetch).toHaveBeenNthCalledWith(1, new URL("https://example.com/start"), expect.objectContaining({
        redirect: "manual"
    }));
    expect(mockFetch).toHaveBeenCalledTimes(2);
});

test("blocks redirects to private addresses before sending a request", async () => {
    mockFetch.mockResolvedValueOnce(new Response(null, { status: 302, headers: { location: "http://127.0.0.1/" } }));

    await expect(readPage("https://example.com/start")).resolves.toMatchObject({
        content: "web_fetch can only access public web addresses.",
        isError: true
    });
    expect(mockFetch).toHaveBeenCalledOnce();
});

test("blocks a hostname whose resolver only returns private addresses", async () => {
    lookup.mockImplementation((_hostname, _options, callback) => {
        queueMicrotask(() => callback(null, [{ address: "192.168.1.20", family: 4 }]));
    });

    await expect(readPage("https://internal.example/")).resolves.toMatchObject({
        content: "web_fetch can only access public web addresses.",
        isError: true
    });
    expect(lookup).toHaveBeenCalledWith("internal.example", expect.objectContaining({ all: true }), expect.any(Function));
});

test("truncates the returned page text without splitting a Unicode character", async () => {
    mockFetch.mockResolvedValueOnce(new Response("hi🙂there", { headers: { "content-type": "text/plain" } }));

    await expect(readPage("https://example.com/", { maxChars: 3 })).resolves.toMatchObject({
        content: "URL: https://example.com/\n\nhi\n\n[Page text truncated.]",
        isError: false
    });
});

test("rejects binary and oversized responses", async () => {
    mockFetch.mockResolvedValueOnce(new Response("%PDF-", { headers: { "content-type": "application/pdf" } }));
    mockFetch.mockResolvedValueOnce(new Response("text", { headers: {
        "content-type": "text/plain",
        "content-length": "2097153"
    } }));

    await expect(readPage("https://example.com/file.pdf")).resolves.toMatchObject({
        content: "web_fetch can only read HTML and text responses.",
        isError: true
    });
    await expect(readPage("https://example.com/page")).resolves.toMatchObject({
        content: "web_fetch: response exceeds 2097152 bytes",
        isError: true
    });
});

test("does not send a request when the tool call has already been cancelled", async () => {
    await expect(readPage("https://example.com/", { signal: AbortSignal.abort() })).resolves.toMatchObject({
        content: "web_fetch was cancelled.",
        endReason: "terminated",
        isError: true
    });
    expect(mockFetch).not.toHaveBeenCalled();
});

test("uses the selected DeepSeek Fetch API to return a title and Markdown", async () => {
    const apiKey = "fixture-deepseek-key";
    const fetchFromProvider = vi.fn<typeof globalThis.fetch>().mockResolvedValue(globalThis.Response.json({
        title: "Example article",
        content: "# Heading\n\nArticle body."
    }));
    vi.stubGlobal("fetch", fetchFromProvider);

    const tool = new WebFetchTool(() => ({ fetchProvider: "deepseek", apiKeys: { deepseek: apiKey } }));
    await expect(readPage("https://example.com/article#heading", { tool })).resolves.toMatchObject({
        content: "URL: https://example.com/article\nTitle: Example article\n\n# Heading\n\nArticle body.",
        isError: false
    });
    expect(fetchFromProvider).toHaveBeenCalledWith("https://api.deepseek.com/v1/tools/fetch", expect.objectContaining({
        method: "POST",
        headers: expect.objectContaining({ Authorization: `Bearer ${apiKey}` }),
        body: JSON.stringify({ url: "https://example.com/article" }),
        redirect: "error"
    }));
    expect(mockFetch).not.toHaveBeenCalled();
});

test("reads a page with AnySearch Extract without sending an authorization header", async () => {
    const url = "https://example.com/article";
    const fetchFromProvider = vi.fn<typeof globalThis.fetch>().mockResolvedValue(globalThis.Response.json({
        code: 0,
        data: { url, title: "Example article", content: "Cleaned page text." }
    }));
    vi.stubGlobal("fetch", fetchFromProvider);
    const tool = new WebFetchTool(() => ({ fetchProvider: "anysearch", apiKeys: { anysearch: "" } }));

    expect(tool.getRegisteredTools()).toMatchObject([{ name: WEB_FETCH_TOOL }]);
    await expect(readPage(`${url}#heading`, { tool })).resolves.toMatchObject({
        content: `URL: ${url}\nTitle: Example article\n\nCleaned page text.`,
        isError: false
    });
    expect(fetchFromProvider).toHaveBeenCalledWith("https://api.anysearch.com/v1/extract", expect.objectContaining({
        method: "POST",
        headers: { Accept: "application/json", "Content-Type": "application/json" },
        body: JSON.stringify({ url }),
        redirect: "error"
    }));
    expect(mockFetch).not.toHaveBeenCalled();
});

test("blocks local URLs before calling DeepSeek and does not fall back after a provider error", async () => {
    const fetchFromProvider = vi.fn<typeof globalThis.fetch>().mockResolvedValue(new globalThis.Response(null, { status: 403 }));
    vi.stubGlobal("fetch", fetchFromProvider);
    const tool = new WebFetchTool(() => ({ fetchProvider: "deepseek", apiKeys: { deepseek: "fixture-deepseek-key" } }));

    await expect(readPage("http://localhost/", { tool })).resolves.toMatchObject({
        content: "web_fetch can only access public web addresses.",
        isError: true
    });
    expect(fetchFromProvider).not.toHaveBeenCalled();

    await expect(readPage("https://example.com/", { tool })).resolves.toMatchObject({
        content: "DeepSeek returned HTTP 403.",
        isError: true
    });
    expect(fetchFromProvider).toHaveBeenCalledOnce();
    expect(mockFetch).not.toHaveBeenCalled();
});
