import { z } from "zod";
import { type JarvixLogger, noopLogger } from "../../core/logger.ts";
import { REASONING_LEVELS, modelDefinitionSchema, type SyncedProviderModel } from "../../protocol/providers.ts";
import { readJsonResponse } from "../../runtime/http/response-body.ts";

const MAX_MODELS_RESPONSE_BYTES = 8 * 1024 * 1024;
const DEFAULT_CONTEXT_WINDOW = modelDefinitionSchema.shape.contextWindow.parse(undefined);
const DEFAULT_OUTPUT_TOKENS = modelDefinitionSchema.shape.maxTokens.parse(undefined);

const requestSchema = z.object({
    baseUrl: z.string().trim().min(1).refine((value) => {
        try {
            return /^https?:$/.test(new URL(value).protocol);
        } catch {
            return false;
        }
    }, "Expected an HTTP URL"),
    apiKey: z.string().trim().optional(),
    env: z.array(z.string().trim().min(1)).default([])
});

const responseSchema = z.object({
    data: z.array(z.unknown())
});

const tokenCount = z.union([z.number(), z.string().trim().regex(/^\d+$/).transform(Number)]);
const contextLimit = tokenCount.pipe(z.number().int().min(2)).optional().catch(undefined);
const outputLimit = tokenCount.pipe(z.number().int().positive()).optional().catch(undefined);
const displayName = z.string().trim().min(1).optional().catch(undefined);
const flag = z.boolean().optional().catch(undefined);
const strings = z.array(z.string()).optional().catch(undefined);
const reasoningLevel = z.enum(REASONING_LEVELS);
const reasoningLevels = z.array(z.union([
    reasoningLevel,
    z.object({ effort: reasoningLevel }).transform(({ effort }) => effort)
]).optional().catch(undefined))
    .transform((levels) => {
        const supported = new Set(levels);
        const normalized = REASONING_LEVELS.filter((level) => supported.has(level));
        return levels.length === 0 || normalized.length > 0 ? normalized : undefined;
    })
    .optional().catch(undefined);
const pricePerMillion = z.union([z.number(), z.string().trim().min(1).transform(Number)])
    .transform((price) => price * 1_000_000)
    .pipe(z.number().nonnegative()).optional().catch(undefined);

const modelEntrySchema = z.object({
    id: z.string().trim().min(1),
    name: displayName,
    display_name: displayName,
    context_window: contextLimit,
    context_length: contextLimit,
    max_model_len: contextLimit,
    max_input_tokens: contextLimit,
    max_output_tokens: outputLimit,
    max_completion_tokens: outputLimit,
    max_tokens: outputLimit,
    limit: z.object({ context: contextLimit, output: outputLimit }).optional().catch(undefined),
    top_provider: z.object({
        context_length: contextLimit,
        max_completion_tokens: outputLimit
    }).optional().catch(undefined),
    reasoning: flag,
    supports_reasoning: flag,
    reasoning_levels: reasoningLevels,
    supported_reasoning_levels: reasoningLevels,
    tool_call: flag,
    supported_parameters: strings,
    modalities: z.object({ input: strings }).optional().catch(undefined),
    architecture: z.object({ input_modalities: strings }).optional().catch(undefined),
    input_modalities: strings,
    pricing: z.object({
        prompt: pricePerMillion,
        completion: pricePerMillion,
        input_cache_read: pricePerMillion,
        input_cache_write: pricePerMillion
    }).optional().catch(undefined)
});

function normalizeModel(entry: z.output<typeof modelEntrySchema>): SyncedProviderModel | undefined {
    const advertisedContext = entry.context_window ?? entry.context_length ?? entry.max_model_len ??
        entry.limit?.context ?? entry.top_provider?.context_length ?? entry.max_input_tokens;
    const contextWindow = advertisedContext ?? DEFAULT_CONTEXT_WINDOW;
    const outputLimits = [
        entry.max_output_tokens,
        entry.max_completion_tokens,
        entry.limit?.output,
        entry.top_provider?.max_completion_tokens,
        entry.max_tokens
    ];
    const advertisedOutput = outputLimits.find((limit) =>
        limit !== undefined && (advertisedContext === undefined || limit < advertisedContext)
    );
    const maxTokens = advertisedOutput !== undefined && advertisedOutput < contextWindow
        ? advertisedOutput
        : Math.min(DEFAULT_OUTPUT_TOKENS, Math.floor(contextWindow / 2));
    const levels = entry.reasoning_levels ?? entry.supported_reasoning_levels;
    const parameters = entry.supported_parameters ?? [];
    const input = (entry.modalities?.input ?? entry.architecture?.input_modalities ?? entry.input_modalities)
        ?.filter((modality) => modality === "text" || modality === "image");
    const pricing = entry.pricing;
    const model = modelDefinitionSchema.safeParse({
        id: entry.id,
        name: entry.display_name ?? entry.name ?? entry.id,
        contextWindow,
        maxTokens,
        reasoning: entry.reasoning ?? entry.supports_reasoning ?? (
            levels?.some((level) => level !== "none") ||
            parameters.includes("reasoning") || parameters.includes("reasoning_effort")
        ),
        reasoningLevels: levels,
        input: input?.length ? input : undefined,
        toolCall: entry.tool_call ?? parameters.includes("tools"),
        cost: pricing && {
            input: pricing.prompt,
            output: pricing.completion,
            cacheRead: pricing.input_cache_read,
            cacheWrite: pricing.input_cache_write
        }
    });
    if (!model.success) return undefined;
    return {
        ...model.data,
        reportedLimits: {
            ...(advertisedContext === undefined ? {} : { contextWindow: advertisedContext }),
            ...(advertisedOutput === undefined ? {} : { maxTokens: advertisedOutput })
        }
    };
}

function modelsUrl(baseUrl: string): string {
    const url = new URL(baseUrl);
    url.pathname = `${url.pathname.replace(/\/+$/, "")}/models`;
    url.hash = "";
    return url.toString();
}

function apiKeyFor(request: z.infer<typeof requestSchema>): string | undefined {
    if (request.apiKey) return request.apiKey;
    return request.env.map((name) => process.env[name]?.trim()).find(Boolean);
}

export async function syncProviderModels(
    payload: unknown,
    requestModels: typeof fetch = fetch,
    logger: JarvixLogger = noopLogger
): Promise<SyncedProviderModel[]> {
    const parsed = requestSchema.safeParse(payload);
    if (!parsed.success) throw new Error("Invalid provider model sync request");

    const apiKey = apiKeyFor(parsed.data);
    const headers: Record<string, string> = { Accept: "application/json" };
    if (apiKey) headers.Authorization = `Bearer ${apiKey}`;

    const response = await requestModels(modelsUrl(parsed.data.baseUrl), {
        headers,
        signal: AbortSignal.timeout(10_000)
    });
    if (!response.ok) throw new Error(`Provider models: HTTP ${response.status}`);

    const body = responseSchema.safeParse(
        await readJsonResponse(response, MAX_MODELS_RESPONSE_BYTES, "Provider models")
    );
    if (!body.success) throw new Error("Provider models: invalid response");

    const models: SyncedProviderModel[] = [];
    const seen = new Set<string>();
    for (const entry of body.data.data) {
        const parsedEntry = modelEntrySchema.safeParse(typeof entry === "string" ? { id: entry } : entry);
        if (!parsedEntry.success || seen.has(parsedEntry.data.id)) continue;
        const model = normalizeModel(parsedEntry.data);
        if (!model) continue;
        seen.add(model.id);
        models.push(model);
    }
    logger.info("Provider models synchronized", {
        modelCount: models.length
    });
    return models;
}
