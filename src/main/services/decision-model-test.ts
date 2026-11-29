import { TypeSafeClient, noul } from "@typesafe-ai/sdk";
import { z } from "zod";
import { type JarvixLogger, noopLogger } from "../../core/logger.ts";
import {
    DECISION_MODEL_PROTOCOLS,
    DEFAULT_DECISION_MODEL,
    normalizeDecisionModelBaseUrl,
    type DecisionModelTestResult
} from "../../protocol/config.ts";

export const DECISION_MODEL_TEST_TIMEOUT_MS = 15_000;

const requestSchema = z.object({
    protocol: z.enum(DECISION_MODEL_PROTOCOLS),
    baseUrl: z.url().refine(
        (value) => /^https?:$/.test(new URL(value).protocol),
        "Expected an HTTP URL"
    ).optional(),
    apiKey: z.string().trim().min(1).optional(),
    model: z.string().trim().min(1).optional()
}).strict();

export async function testDecisionModel(
    payload: unknown,
    request: typeof fetch = fetch,
    logger: JarvixLogger = noopLogger
): Promise<DecisionModelTestResult> {
    const parsed = requestSchema.safeParse(payload);
    if (!parsed.success) {
        return failed("Invalid decision model configuration.");
    }
    const config = parsed.data;
    if (config.protocol !== "typesafe-system-one") {
        return failed(`Unsupported decision model protocol: ${config.protocol}`);
    }
    const apiKey = config.apiKey ?? process.env.TYPESAFE_API_KEY?.trim();
    if (!apiKey) {
        return failed("No API key is configured.");
    }
    const model = config.model ?? DEFAULT_DECISION_MODEL;

    try {
        const client = new TypeSafeClient({
            apiKey,
            ...(config.baseUrl
                ? {
                    baseURL: normalizeDecisionModelBaseUrl(config.baseUrl)
                }
                : {}),
            defaultModel: model,
            logLevel: "off",
            retry: { maxRetries: 0 },
            timeout: DECISION_MODEL_TEST_TIMEOUT_MS,
            fetch: request
        });
        const result = await client.systemOne({
            state: "This is a connection test for Jarvix.",
            questions: {
                canAnswer: noul("Can you answer this test question?")
            }
        }, {
            signal: AbortSignal.timeout(DECISION_MODEL_TEST_TIMEOUT_MS)
        });
        const answer = result.answers.canAnswer?.noul;
        if (typeof answer !== "number" || !Number.isFinite(answer)) {
            return failed("The decision model returned an invalid answer.");
        }
        logger.info("Decision model test succeeded", {
            model: result.model
        });
        return { ok: true, model: result.model };
    } catch (error) {
        const reason = safeErrorMessage(error, apiKey);
        logger.warn("Decision model test failed", { reason });
        return failed(reason);
    }
}

function failed(error: string): DecisionModelTestResult {
    return { ok: false, error };
}

function safeErrorMessage(error: unknown, apiKey: string): string {
    const message = error instanceof Error ? error.message : String(error);
    return message.replaceAll(apiKey, "[redacted]").slice(0, 500);
}
