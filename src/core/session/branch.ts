import type { LlmAssistantMessage, LlmMessage } from "../../protocol/llm.ts";
import type { SessionMessageSelection } from "../../protocol/session.ts";
import { messageRecordId } from "./persistence/records.ts";

export function forkHistoryAt(
    messages: readonly LlmMessage[],
    selection: SessionMessageSelection
): LlmMessage[] {
    const index = messages.findIndex((message) => messageRecordId(message) === selection.messageId);
    const message = messages[index];
    const { blockIndex } = selection;
    if (message?.role === "user" && message.context === undefined && blockIndex === undefined && message.content.trim()) {
        return messages.slice(0, index + 1);
    }
    if (message?.role !== "assistant" || blockIndex === undefined) {
        throw new Error("Selected session message is not available");
    }
    const block = message.content[blockIndex];
    if (block?.type !== "text" || !block.text.trim()) {
        throw new Error("Selected session message is not available");
    }

    const content = message.content.slice(0, blockIndex + 1);
    const hasToolCalls = message.content.some((block) => block.type === "toolCall");
    if (content.length === message.content.length && !hasToolCalls
        && message.stopReason !== "toolUse" && message.stopReason !== "aborted") {
        return messages.slice(0, index + 1);
    }

    const textBlocks = content.flatMap((block) => block.type === "text"
        ? [{ type: "text" as const, text: block.text }]
        : []);
    return [...messages.slice(0, index), textOnlyAssistant(message, textBlocks)];
}

function textOnlyAssistant(
    message: LlmAssistantMessage,
    content: LlmAssistantMessage["content"]
): LlmAssistantMessage {
    return {
        role: "assistant",
        provider: message.provider,
        model: message.model,
        api: message.api,
        content,
        timestamp: message.timestamp,
        stopReason: "stop",
        usage: {
            inputTokens: 0,
            outputTokens: 0,
            cacheReadTokens: 0,
            cacheWriteTokens: 0,
            totalTokens: 0,
            cost: 0
        }
    };
}
