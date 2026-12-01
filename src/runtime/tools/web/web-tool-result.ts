import type { LlmToolCallBlock } from "../../../protocol/llm.ts";
import { createToolCallViewData } from "../../../protocol/tool.ts";
import type { ToolCallEndReason, ToolExecutionResult } from "../types.ts";

const WEB_REQUEST_TIMEOUT_MS = 20_000;

export function webRequestSignal(signal: AbortSignal): AbortSignal {
    return AbortSignal.any([signal, AbortSignal.timeout(WEB_REQUEST_TIMEOUT_MS)]);
}

export function webToolResult(
    call: LlmToolCallBlock,
    content: string,
    status: "completed" | "failed" | "timed_out",
    endReason: ToolCallEndReason = "exited"
): ToolExecutionResult {
    return {
        content,
        data: {
            ...createToolCallViewData(call.name, call.arguments, status),
            output: content
        },
        isError: status !== "completed",
        endReason
    };
}

export function webRequestFailure(
    call: LlmToolCallBlock,
    signal: AbortSignal,
    message: string
): ToolExecutionResult {
    if (!signal.aborted) {
        return webToolResult(call, message, "failed");
    }
    if (signal.reason instanceof DOMException && signal.reason.name === "TimeoutError") {
        return webToolResult(call, `${call.name} timed out.`, "timed_out");
    }
    return webToolResult(call, `${call.name} was cancelled.`, "failed", "terminated");
}

export function truncateWebText(value: string, maxChars: number): string {
    if (value.length <= maxChars) return value;
    return value.slice(0, maxChars).replace(/[\uD800-\uDBFF]$/u, "");
}
