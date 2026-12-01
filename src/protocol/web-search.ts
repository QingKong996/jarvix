import { z } from "zod";

export const WEB_SEARCH_PROVIDERS = ["brave", "tavily", "deepseek", "anysearch"] as const;
export const WEB_FETCH_PROVIDERS = ["direct", "deepseek", "anysearch"] as const;
export const MAX_WEB_SEARCH_RESULTS = 10;
export const MAX_WEB_URL_CHARS = 2048;

export type WebSearchProvider = (typeof WEB_SEARCH_PROVIDERS)[number];
export type WebFetchProvider = (typeof WEB_FETCH_PROVIDERS)[number];

export const WEB_SEARCH_PROVIDER_LABELS: Record<WebSearchProvider, string> = {
    brave: "Brave Search",
    tavily: "Tavily",
    deepseek: "DeepSeek",
    anysearch: "AnySearch"
};

export const webSearchResultsSchema = z.object({
    query: z.string(),
    provider: z.enum(WEB_SEARCH_PROVIDERS).nullable(),
    results: z.array(z.object({
        title: z.string(),
        url: z.string(),
        snippet: z.string()
    })).max(MAX_WEB_SEARCH_RESULTS)
});

export type WebSearchResults = z.infer<typeof webSearchResultsSchema>;

export const webSearchApiKeySchema = z.string().trim().min(1).max(1024).regex(
    /^[!-~]+$/u,
    "Expected an API key without whitespace or non-ASCII characters"
);

export const optionalWebSearchApiKeySchema = z.string().trim().pipe(z.union([
    z.literal(""), webSearchApiKeySchema
]));

export function webProviderRequiresApiKey(provider: WebSearchProvider | WebFetchProvider): boolean {
    return provider !== "anysearch" && provider !== "direct";
}

export const webSearchConfigSchema = z.object({
    provider: z.enum(WEB_SEARCH_PROVIDERS).optional(),
    searchProvider: z.enum(WEB_SEARCH_PROVIDERS).optional(),
    fetchProvider: z.enum(WEB_FETCH_PROVIDERS).optional(),
    apiKeys: z.object({
        brave: webSearchApiKeySchema.optional(),
        tavily: webSearchApiKeySchema.optional(),
        deepseek: webSearchApiKeySchema.optional(),
        anysearch: optionalWebSearchApiKeySchema.optional()
    }).strict().optional()
}).strict().transform(({ provider, searchProvider, fetchProvider, apiKeys }) => {
    const search = searchProvider ?? provider;
    const fetch = fetchProvider ?? (searchProvider === undefined && provider === "deepseek" ? "deepseek" : undefined);
    const keys = search === "anysearch" || fetch === "anysearch"
        ? { ...apiKeys, anysearch: apiKeys?.anysearch ?? "" }
        : apiKeys;
    return {
        ...(search !== undefined ? { searchProvider: search } : {}),
        ...(fetch !== undefined ? { fetchProvider: fetch } : {}),
        ...(keys && Object.keys(keys).length > 0 ? { apiKeys: keys } : {})
    };
}).superRefine(({ searchProvider, fetchProvider, apiKeys }, context) => {
    if (searchProvider && webProviderRequiresApiKey(searchProvider) && !apiKeys?.[searchProvider]) {
        context.addIssue({
            code: "custom",
            path: ["searchProvider"],
            message: "The selected web search provider requires an API key"
        });
    }
    if (fetchProvider && fetchProvider !== "direct" && webProviderRequiresApiKey(fetchProvider) && !apiKeys?.[fetchProvider]) {
        context.addIssue({
            code: "custom",
            path: ["fetchProvider"],
            message: "The selected web fetch provider requires an API key"
        });
    }
});

export type WebSearchConfig = z.infer<typeof webSearchConfigSchema>;

export function parseWebUrl(value: string, base?: URL): URL | null {
    if (value.length > MAX_WEB_URL_CHARS) return null;
    const url = URL.parse(value, base?.href);
    if (!url || url.href.length > MAX_WEB_URL_CHARS || url.username || url.password) {
        return null;
    }
    return url.protocol === "http:" || url.protocol === "https:" ? url : null;
}
