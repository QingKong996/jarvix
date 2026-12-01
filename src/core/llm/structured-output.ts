import { z } from "zod";
import type { LlmAdapter, LlmRequest, LlmResponseSchema } from "../../protocol/llm.ts";
import { collectLlmTextStream, type CollectedLlmText } from "./resolve.ts";

type StructuredOutput<T> = {
    responseSchema: LlmResponseSchema;
    schema: z.ZodType<T>;
};

export function defineStructuredOutput<T>(name: string, schema: z.ZodType<T>): StructuredOutput<T> {
    const { $schema: _dialect, ...jsonSchema } = z.toJSONSchema(schema, { io: "input" });
    return { responseSchema: { name, schema: jsonSchema }, schema };
}

export async function requestStructuredOutput<T>(
    llm: LlmAdapter,
    request: Omit<LlmRequest, "responseSchema">,
    output: StructuredOutput<T>,
    options: Omit<Parameters<typeof collectLlmTextStream>[1], "signal"> & { invalidOutputMessage: string }
): Promise<CollectedLlmText & { value: T }> {
    const collected = await collectLlmTextStream(llm.stream({
        ...request,
        responseSchema: output.responseSchema
    }), { ...options, signal: request.signal });

    if (collected.truncated || collected.message?.stopReason !== "stop") {
        throw new Error(options.invalidOutputMessage);
    }
    let parsed: unknown;
    try {
        parsed = JSON.parse(collected.completedText ?? collected.text);
    } catch {
        throw new Error(options.invalidOutputMessage);
    }
    const result = output.schema.safeParse(parsed);
    if (!result.success) {
        throw new Error(options.invalidOutputMessage);
    }
    return { ...collected, value: result.data };
}
