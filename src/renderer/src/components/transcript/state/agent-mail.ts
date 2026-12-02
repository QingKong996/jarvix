import type { LlmUserMessage } from "../../../../../protocol/llm.ts";
import type { CommittedTurn } from "./types.ts";

const MAIL_HEADER_PATTERN = /^Mailbox message from ("(?:[^"\\]|\\.)*") \(([^)]+)\):\r?\n([\s\S]*)$/;

export function parseAgentMailContent(
    raw: string
): { fromName: string; fromId: string; content: string } | null {
    const match = MAIL_HEADER_PATTERN.exec(raw);
    if (!match) {
        return null;
    }
    const [, quotedName, fromId, content] = match;
    if (!quotedName || !fromId || content === undefined) {
        return null;
    }
    try {
        const parsedName = JSON.parse(quotedName);
        if (typeof parsedName === "string") {
            return { fromName: parsedName, fromId, content };
        }
    } catch {
        // Fall through to null when the header name cannot be decoded.
    }
    return null;
}

export function mailTurn(
    id: string,
    message: Pick<LlmUserMessage, "content" | "timestamp">,
    messageId?: string
): CommittedTurn {
    const parsed = parseAgentMailContent(message.content);
    const content = parsed?.content ?? message.content;
    return {
        id,
        messageId,
        role: "mail",
        text: content,
        mail: {
            fromName: parsed?.fromName.trim() ?? "",
            ...(parsed?.fromId ? { fromId: parsed.fromId } : {}),
            content,
            timestamp: message.timestamp
        },
        blocks: [],
        error: null,
        reason: null
    };
}
