import type {
    LlmAssistantMessage,
    LlmContentBlock,
    LlmMessage,
    LlmSystemMessage,
    LlmToolResultMessage
} from "../../../../../protocol/llm.ts";
import {
    toolResultContentText,
    type LlmToolResultContent
} from "../../../../../protocol/llm.ts";
import {
    createToolCallViewData,
    isToolCallViewData,
    type ToolCallEndReason,
    type ToolCallViewData,
    type WebSearchView
} from "../../../../../protocol/tool.ts";
import { webSearchResultsSchema } from "../../../../../protocol/web-search.ts";
import type { AgentIdentity } from "../../../../../protocol/agent-team.ts";
import { agentToolTargetIds, createAgentToolView, type AgentToolView } from "../../../../../protocol/agent-tool.ts";
import { mailTurn } from "./agent-mail.ts";
import type { CommittedBlock, CommittedTurn } from "./types.ts";

type HistoryToolCallLocation = {
    turnIndex: number;
    blockIndex: number;
};

/** Restore persisted messages as committed turns, in file order. */
export function hydrateSession(messages: LlmMessage[], messageIds?: readonly string[]): CommittedTurn[] {
    const turns: CommittedTurn[] = [];
    const toolCalls = new Map<string, HistoryToolCallLocation>();
    for (const [index, message] of messages.entries()) {
        const messageId = messageIds?.[index];
        const id = messageId ? `history:${messageId}` : `history-${index}`;
        if (message.role === "system" && message.context !== undefined) {
            continue;
        }
        if (message.role === "user") {
            if (message.context === "agent-mail") {
                turns.push(mailTurn(id, message, messageId));
                continue;
            }
            if (message.context === "system-reminder") {
                turns.push({
                    id,
                    role: "system",
                    text: systemReminderText(message.content),
                    blocks: [],
                    error: null,
                    reason: null
                });
                continue;
            }
            if (message.context === "compact") {
                turns.push({
                    id,
                    role: "system",
                    text: message.content,
                    blocks: [],
                    error: null,
                    reason: null
                });
                continue;
            }
            turns.push({
                id,
                messageId,
                role: "user",
                text: message.content,
                blocks: [],
                error: null,
                reason: null
            });
            continue;
        }
        if (message.role === "assistant") {
            const turnIndex = turns.length;
            const turn = assistantTurn(id, message, messageId);
            turns.push(turn);
            indexHistoryToolCalls(toolCalls, turnIndex, turn.blocks);
            continue;
        }
        if (message.role === "system") {
            turns.push(systemTurn(id, message, messageId));
            continue;
        }
        applyHistoryToolResult(turns, toolCalls, message);
    }
    restoreAgentToolTargets(turns);
    return turns;
}

function restoreAgentToolTargets(turns: CommittedTurn[]): void {
    const identities = new Map<string, AgentIdentity>();
    const calls: { turn: CommittedTurn; index: number; data: AgentToolView }[] = [];
    const remember = (agent: AgentIdentity): void => {
        if (agent.name.trim()) {
            identities.set(agent.id, { id: agent.id, name: agent.name });
        }
    };

    for (const turn of turns) {
        if (turn.role === "mail" && turn.mail?.fromId && turn.mail.fromName) {
            remember({ id: turn.mail.fromId, name: turn.mail.fromName });
        }
        for (const [index, block] of turn.blocks.entries()) {
            if (block.type !== "tool" || block.data.kind !== "agent.team") {
                continue;
            }
            const { data } = block;
            calls.push({ turn, index, data });
            data.targets?.forEach(remember);
            if (data.name === "spawn" && data.result) {
                remember(data.result);
            } else if (data.name === "list_agents" || data.name === "list_subagents") {
                data.result?.forEach(remember);
            } else if (data.name === "fetch_sharedboard" && data.result?.updatedBy) {
                remember(data.result.updatedBy);
            }
        }
    }

    for (const { turn, index, data } of calls) {
        const missing = agentToolTargetIds(data).flatMap((id) => {
            const agent = identities.get(id);
            return agent && !data.targets?.some((target) => target.id === id && target.name.trim()) ? [agent] : [];
        });
        const block = turn.blocks[index];
        if (missing.length && block?.type === "tool") {
            const targets = [...(data.targets?.filter((target) => target.name.trim()) ?? []), ...missing];
            turn.blocks[index] = { ...block, data: { ...data, targets } };
        }
    }
}

export function assistantTurn(id: string, message: LlmAssistantMessage, messageId?: string): CommittedTurn {
    const processingMs = message.timing
        ? message.timing.durationMs - message.timing.spans.reduce((duration, span) => (
            span.kind === "output" ? duration + span.durationMs : duration
        ), 0)
        : undefined;
    return {
        id,
        messageId,
        role: "assistant",
        text: "",
        blocks: message.content.flatMap(toHistoryBlock),
        error: message.errorMessage ?? null,
        reason: message.stopReason,
        ...(processingMs === undefined ? {} : { processingMs: Math.max(0, processingMs) })
    };
}

function toHistoryBlock(block: LlmContentBlock): CommittedBlock[] {
    switch (block.type) {
        case "text":
            return [{ type: "text", text: block.text }];
        case "thinking":
            return [{ type: "thinking", thinking: block.thinking }];
        case "toolCall":
            return [{
                type: "tool",
                toolCallId: block.id,
                toolName: block.name,
                data: createToolCallViewData(block.name, block.arguments),
                isError: false,
                endReason: null
            }];
    }
}

export function systemTurn(id: string, message: Pick<LlmSystemMessage, "content">, messageId?: string): CommittedTurn {
    return {
        id,
        messageId,
        role: "system",
        text: message.content,
        blocks: [],
        error: null,
        reason: null
    };
}

function indexHistoryToolCalls(
    locations: Map<string, HistoryToolCallLocation>,
    turnIndex: number,
    blocks: CommittedBlock[]
): void {
    const seen = new Set<string>();
    for (const [blockIndex, block] of blocks.entries()) {
        if (block.type !== "tool" || seen.has(block.toolCallId)) {
            continue;
        }
        seen.add(block.toolCallId);
        locations.set(block.toolCallId, { turnIndex, blockIndex });
    }
}

function systemReminderText(content: string): string {
    const match = /^<system-reminder>\n?([\s\S]*?)\n?<\/system-reminder>$/.exec(content);
    return match?.[1] ?? content;
}

function applyHistoryToolResult(
    turns: CommittedTurn[],
    toolCalls: ReadonlyMap<string, HistoryToolCallLocation>,
    { toolCallId, content, details, isError, timing }: LlmToolResultMessage
): void {
    const location = toolCalls.get(toolCallId);
    if (!location) {
        return;
    }
    const turn = turns[location.turnIndex];
    const block = turn?.blocks[location.blockIndex];
    if (!turn || block?.type !== "tool") {
        return;
    }
    const data = restoreToolResult(block.data, content, details, isError);
    const blocks = [...turn.blocks];
    blocks[location.blockIndex] = {
        ...block,
        data,
        isError,
        endReason: historyToolEndReason(data),
        ...(timing ? { durationMs: timing.durationMs } : {})
    };
    turns[location.turnIndex] = { ...turn, blocks };
}

function restoreToolResult(
    data: ToolCallViewData,
    content: LlmToolResultMessage["content"],
    details: unknown,
    isError: boolean
): ToolCallViewData {
    const saved = isToolCallViewData(details) ? details : null;
    if (data.kind === "agent.team") {
        if (saved?.kind === "agent.team" && saved.name === data.name) {
            return saved;
        }
        const restored = createAgentToolView(
            data.name,
            data.arguments,
            saved?.status ?? (isError ? "failed" : "completed"),
            saved?.output || toolResultContentText(content)
        );
        if (restored.name === "wait" && restored.result?.outcome === "timeout") {
            return { ...restored, status: "timed_out" };
        }
        if (restored.name === "wait" && restored.result?.outcome === "cancelled") {
            return { ...restored, status: "failed" };
        }
        return restored;
    }
    if (data.kind === "web.search" && saved?.kind !== "web.search") {
        return restoreWebSearchResult({
            ...data,
            output: saved?.output || toolResultContentText(content),
            status: saved?.status ?? (isError ? "failed" : "completed")
        });
    }
    return saved ? withToolResultImages(saved, content) : {
        ...data,
        output: toolResultContentText(content),
        status: isError ? "failed" : "completed"
    };
}

function restoreWebSearchResult(data: WebSearchView): WebSearchView {
    if (data.status !== "completed") return data;
    try {
        const parsed = webSearchResultsSchema.safeParse(JSON.parse(data.output));
        return parsed.success ? { ...data, ...parsed.data, output: "" } : data;
    } catch {
        return data;
    }
}

function withToolResultImages(
    data: ToolCallViewData,
    content: LlmToolResultMessage["content"]
): ToolCallViewData {
    if (
        data.kind !== "image.view_image" ||
        data.imageUrl.length > 0 ||
        typeof content === "string"
    ) {
        return data;
    }
    const image = content.find(
        (block): block is Extract<LlmToolResultContent, { type: "image" }> =>
            block.type === "image"
    );
    return image
        ? {
            ...data,
            mimeType: image.mimeType,
            imageUrl: `data:${image.mimeType};base64,${image.data}`
        }
        : data;
}

function historyToolEndReason(data: ToolCallViewData): ToolCallEndReason {
    if (data.kind === "agent.team") {
        return data.name === "wait" && data.result?.outcome === "cancelled" ? "terminated" : "exited";
    }
    return data.status === "running" || data.status === "timed_out"
        ? "terminated"
        : "exited";
}
