import { z } from "zod";
import {
    WEB_SEARCH_PROVIDER_LABELS,
    webProviderRequiresApiKey,
    type WebFetchProvider,
    type WebSearchConfig,
    type WebSearchProvider
} from "../../../protocol/web-search.ts";
import type { LlmJsonObject } from "../../../protocol/llm.ts";
import { discardResponseBody, readJsonResponse } from "../../http/response-body.ts";

const MAX_SEARCH_RESPONSE_BYTES = 512 * 1024;
const MAX_FETCH_RESPONSE_BYTES = 2 * 1024 * 1024;
const DEEPSEEK_QUERY_LIMIT = 128;
const DEEPSEEK_TOOLS_URL = "https://api.deepseek.com/v1/tools/";
const ANYSEARCH_API_URL = "https://api.anysearch.com/v1/";

type SearchHit = { title: string; url: string; snippet?: string };
type FetchedPage = { title: string; content: string };

type SearchProviderAdapter = {
    maxQueryChars?: number;
    search(apiKey: string, query: string, limit: number, signal: AbortSignal): Promise<readonly SearchHit[]>;
};

type FetchProviderAdapter = (apiKey: string, url: URL, signal: AbortSignal) => Promise<FetchedPage>;

export type ActiveFetchProvider =
    | { provider: "direct" }
    | { provider: Exclude<WebFetchProvider, "direct">; apiKey: string; fetchPage: FetchProviderAdapter };

const searchHitSchema = z.object({
    title: z.string(),
    url: z.string()
});
const braveResponse = z.object({
    type: z.literal("search").optional(),
    web: z.object({
        results: z.array(searchHitSchema.extend({ description: z.string().optional() }))
    }).optional()
}).refine((response) => response.type === "search" || response.web !== undefined);
const tavilyResponse = z.object({
    results: z.array(searchHitSchema.extend({ content: z.string().optional() }))
});
const deepSeekSearchResponse = z.object({
    results: z.array(searchHitSchema.extend({
        snippet: z.string().optional(),
        summary: z.string().optional()
    }))
});
const fetchedPageSchema = z.object({ title: z.string(), content: z.string() });
const anySearchResponse = z.object({
    code: z.literal(0),
    data: z.object({ results: z.array(searchHitSchema.extend({ snippet: z.string().optional() })) })
});
const anySearchExtractResponse = z.object({ code: z.literal(0), data: fetchedPageSchema });

const searchAdapters: Record<WebSearchProvider, SearchProviderAdapter> = {
    brave: {
        async search(apiKey, query, limit, signal) {
            const url = new URL("https://api.search.brave.com/res/v1/web/search");
            url.search = new URLSearchParams({ q: query, count: String(limit), text_decorations: "false" }).toString();
            const response = await requestProviderJson("brave", url, {
                headers: { Accept: "application/json", "X-Subscription-Token": apiKey },
                signal
            }, braveResponse);
            return (response.web?.results ?? []).map(({ description, ...hit }) => ({ ...hit, snippet: description }));
        }
    },
    tavily: {
        async search(apiKey, query, limit, signal) {
            const response = await requestProviderJson("tavily", "https://api.tavily.com/search", bearerJsonRequest(
                apiKey, { query, max_results: limit }, signal
            ), tavilyResponse);
            return response.results.map(({ content, ...hit }) => ({ ...hit, snippet: content }));
        }
    },
    deepseek: {
        maxQueryChars: DEEPSEEK_QUERY_LIMIT,
        async search(apiKey, query, limit, signal) {
            if (Array.from(query).length > DEEPSEEK_QUERY_LIMIT) {
                throw new WebProviderError(`DeepSeek search queries must be at most ${DEEPSEEK_QUERY_LIMIT} characters.`);
            }
            const response = await requestProviderJson("deepseek", `${DEEPSEEK_TOOLS_URL}search`, bearerJsonRequest(
                apiKey, { query, count: limit, need_content: false }, signal
            ), deepSeekSearchResponse);
            return response.results.map(({ summary, snippet, ...hit }) => ({ ...hit, snippet: summary?.trim() || snippet }));
        }
    },
    anysearch: {
        async search(apiKey, query, limit, signal) {
            const response = await requestProviderJson("anysearch", `${ANYSEARCH_API_URL}search`, bearerJsonRequest(
                apiKey, { query, max_results: limit }, signal
            ), anySearchResponse);
            return response.data.results;
        }
    }
};

const fetchAdapters: Record<Exclude<WebFetchProvider, "direct">, FetchProviderAdapter> = {
    deepseek(apiKey, url, signal) {
        return requestProviderJson("deepseek", `${DEEPSEEK_TOOLS_URL}fetch`, bearerJsonRequest(
            apiKey, { url: url.href }, signal
        ), fetchedPageSchema, MAX_FETCH_RESPONSE_BYTES);
    },
    async anysearch(apiKey, url, signal) {
        const response = await requestProviderJson("anysearch", `${ANYSEARCH_API_URL}extract`, bearerJsonRequest(
            apiKey, { url: url.href }, signal
        ), anySearchExtractResponse, MAX_FETCH_RESPONSE_BYTES);
        return response.data;
    }
};

export class WebProviderError extends Error {}

export function resolveSearchProvider(config: WebSearchConfig | undefined) {
    const provider = config?.searchProvider;
    if (!provider) return null;
    const apiKey = resolveProviderKey(config, provider);
    return apiKey === undefined ? null : { provider, apiKey, adapter: searchAdapters[provider] };
}

export function resolveFetchProvider(config: WebSearchConfig | undefined): ActiveFetchProvider | null {
    const provider = config?.fetchProvider;
    if (!provider) return null;
    if (provider === "direct") return { provider };
    const apiKey = resolveProviderKey(config, provider);
    return apiKey === undefined ? null : { provider, apiKey, fetchPage: fetchAdapters[provider] };
}

function resolveProviderKey(config: WebSearchConfig, provider: WebSearchProvider): string | undefined {
    const apiKey = config.apiKeys?.[provider]?.trim();
    return apiKey || (webProviderRequiresApiKey(provider) ? undefined : "");
}

function bearerJsonRequest(apiKey: string, body: LlmJsonObject, signal: AbortSignal): RequestInit {
    return {
        method: "POST",
        headers: {
            Accept: "application/json",
            ...(apiKey ? { Authorization: `Bearer ${apiKey}` } : {}),
            "Content-Type": "application/json"
        },
        body: JSON.stringify(body),
        signal
    };
}

async function requestProviderJson<Result>(
    provider: WebSearchProvider,
    url: string | URL,
    options: RequestInit,
    schema: z.ZodType<Result>,
    maxBytes = MAX_SEARCH_RESPONSE_BYTES
): Promise<Result> {
    const label = WEB_SEARCH_PROVIDER_LABELS[provider];
    let response: Response;
    try {
        options.signal?.throwIfAborted();
        response = await fetch(url, { ...options, redirect: "error" });
    } catch {
        throw new WebProviderError(`Could not reach ${label}.`);
    }
    if (!response.ok) {
        await discardResponseBody(response);
        throw new WebProviderError(`${label} returned HTTP ${response.status}.`);
    }
    try {
        return schema.parse(await readJsonResponse(response, maxBytes, label));
    } catch {
        throw new WebProviderError(`${label} returned an invalid or oversized response.`);
    }
}
