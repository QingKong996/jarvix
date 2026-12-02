import type {
    LlmAssistantMessage,
    LlmMessage,
    LlmSystemMessage,
    LlmUserMessage
} from "../../../../../protocol/llm.ts";
import type { JarvixEvent } from "../../../../../protocol/event.ts";
import { appendToolOutput } from "../../../../../protocol/tool.ts";
import { mailTurn } from "./agent-mail.ts";
import { assistantTurn, hydrateSession, systemTurn } from "./history.ts";
import { updateToolBlock } from "./tool-blocks.ts";
import type {
    LiveBlock,
    TranscriptState
} from "./types.ts";

export type TranscriptAction =
    | {
        type: "turn.send";
        userId: string;
        assistantId: string;
        text: string;
    } | {
        type: "turn.inject";
        userId: string;
        text: string;
    } | {
        type: "turn.discard";
        userId: string;
    } | {
        type: "turn.finish";
    } | {
        type: "events.batch";
        events: JarvixEvent[];
    } | {
        type: "turn.stop";
    } | {
        type: "request.error";
        error: string;
    } | {
        type: "session.loaded";
        messages: LlmMessage[];
        messageIds?: readonly string[];
    };

export const initialTranscriptState: TranscriptState = {
    committed: [],
    live: null,
    injected: []
};

/** Single write path for user actions and events relayed from main. */
export function transcriptReducer(state: TranscriptState, action: TranscriptAction): TranscriptState {
    switch (action.type) {
        case "turn.send":
            return {
                committed: [
                    ...state.committed,
                    {
                        id: action.userId,
                        role: "user",
                        text: action.text,
                        blocks: [],
                        error: null,
                        reason: null
                    }
                ],
                live: { id: action.assistantId, blocks: [] },
                injected: [],
                stoppedTurnId: undefined
            };
        case "turn.inject":
            return {
                ...state,
                injected: [...state.injected, {
                    id: action.userId,
                    role: "user",
                    text: action.text,
                    blocks: [],
                    error: null,
                    reason: null
                }]
            };
        case "turn.discard":
            return {
                ...state,
                injected: state.injected.filter((turn) => turn.id !== action.userId)
            };
        case "turn.finish":
            return state.injected.length === 0
                ? state
                : { ...state, injected: [] };
        case "turn.stop":
            return stopLive(state);
        case "request.error":
            return commitLive(state, action.error);
        case "events.batch":
            return action.events.reduce(applyEvent, state);
        case "session.loaded":
            return {
                committed: hydrateSession(action.messages, action.messageIds),
                live: null,
                injected: []
            };
    }
}

function applyEvent(state: TranscriptState, event: JarvixEvent): TranscriptState {
    switch (event.type) {
        case "text.start":
            return upsertLiveBlock(state, event.index, "text", "");
        case "text.delta":
            return upsertLiveBlock(state, event.index, "text", event.delta);
        case "thinking.start":
            return upsertLiveBlock(state, event.index, "thinking", "");
        case "thinking.delta":
            return upsertLiveBlock(state, event.index, "thinking", event.delta);
        case "done":
            return commitMessage(state, event.message, event.messageId);
        case "error":
            return commitMessage(state, event.message);
        case "request.error":
            return commitLive(state, event.error);
        case "start":
            return state.live ? state : {
                ...state,
                live: { id: `stream-${state.committed.length}`, blocks: [] },
                stoppedTurnId: undefined
            };
        case "text.end":
        case "thinking.end":
        case "toolCall.start":
        case "toolCall.delta":
        case "toolCall.end":
        case "backgroundTask.start":
        case "backgroundTask.output":
        case "backgroundTask.end":
        case "backgroundTask.consume":
        case "backgroundTask.discard":
        case "log":
        case "session.renamed":
        case "goal.updated":
        case "context.usage":
        case "request.started":
        case "request.finished":
        case "agent.team.changed":
        case "agent.session.changed":
        case "permission.review.start":
        case "permission.review.end":
            return state;
        case "prompt.committed":
        case "prompt.injected":
            return commitUserPrompt(state, event.promptId, event.text, event.messageId);
        case "tool.start":
            return updateToolBlock(state, event.toolCallId, (block) => ({
                ...block,
                data: event.data,
                isError: false,
                endReason: null
            }));
        case "tool.output":
            return updateToolBlock(state, event.toolCallId, (block) => block.endReason
                ? block
                : {
                    ...block,
                    data: appendToolOutput(block.data, event.data)
                });
        case "tool.end":
            return updateToolBlock(state, event.toolCallId, (block) => ({
                ...block,
                data: event.data,
                isError: event.isError,
                endReason: event.endReason,
                ...(event.durationMs === undefined ? {} : { durationMs: event.durationMs })
            }));
        case "system.message":
            return appendSystemMessage(state, event.message, event.messageId);
        case "agent.mail":
            return appendMailMessage(state, event.message, event.messageId);
    }
}

function appendSystemMessage(
    state: TranscriptState,
    message: Pick<LlmSystemMessage, "timestamp" | "content">,
    messageId?: string
): TranscriptState {
    if (messageId && state.committed.some((turn) => turn.messageId === messageId)) {
        return state;
    }
    const id = `system-${message.timestamp}-${state.committed.length}`;
    return {
        ...state,
        committed: [...state.committed, systemTurn(id, message, messageId)]
    };
}

function appendMailMessage(
    state: TranscriptState,
    message: Pick<LlmUserMessage, "timestamp" | "content">,
    messageId?: string
): TranscriptState {
    if (messageId && state.committed.some((turn) => turn.messageId === messageId)) {
        return state;
    }
    const id = `mail-${message.timestamp}-${state.committed.length}`;
    return {
        ...state,
        committed: [...state.committed, mailTurn(id, message, messageId)]
    };
}

function commitUserPrompt(
    state: TranscriptState,
    promptId: string,
    text: string,
    messageId?: string
): TranscriptState {
    const injected = state.injected.some((turn) => turn.id === promptId)
        ? state.injected.filter((turn) => turn.id !== promptId)
        : state.injected;
    const existing = state.committed.find((turn) => turn.id === promptId || (
        messageId !== undefined && turn.messageId === messageId
    ));
    if (existing) {
        const committed = messageId !== undefined && existing.messageId !== messageId
            ? state.committed.map((turn) => turn === existing ? { ...turn, messageId } : turn)
            : state.committed;
        return committed === state.committed && injected === state.injected
            ? state
            : { ...state, committed, injected };
    }
    return {
        ...state,
        committed: [...state.committed, {
            id: promptId,
            messageId,
            role: "user",
            text,
            blocks: [],
            error: null,
            reason: null
        }],
        injected
    };
}

function upsertLiveBlock(
    state: TranscriptState,
    index: number,
    kind: LiveBlock["kind"],
    delta: string
): TranscriptState {
    const live = state.live;
    if (!live) {
        return state;
    }
    const position = live.blocks.findIndex((block) => block.index === index);
    const existing = position === -1 ? null : live.blocks[position] ?? null;
    const blocks = existing
        ? live.blocks.map((block, at) => at === position ? { index, kind, text: block.text + delta } : block)
        : [...live.blocks, { index, kind, text: delta }];
    blocks.sort((left, right) => left.index - right.index);
    return { ...state, live: { ...live, blocks } };
}

function commitMessage(
    state: TranscriptState,
    message: LlmAssistantMessage,
    messageId?: string
): TranscriptState {
    const live = state.live;
    if (!live) {
        if (!messageId || state.committed.some((turn) => turn.messageId === messageId)) {
            return state;
        }
        if (state.stoppedTurnId) {
            const turnId = state.stoppedTurnId;
            const committed = state.committed.map((turn) => turn.id === turnId
                ? assistantTurn(turnId, message, messageId)
                : turn);
            return { ...state, committed, stoppedTurnId: undefined };
        }
    }
    return {
        committed: [...state.committed, assistantTurn(live?.id ?? `history:${messageId}`, message, messageId)],
        live: null,
        injected: state.injected,
        stoppedTurnId: undefined
    };
}

function commitLive(state: TranscriptState, error: string): TranscriptState {
    const live = state.live;
    if (!live) {
        const last = state.committed.at(-1);
        if (last?.role === "assistant" && last.error === error) {
            return state.injected.length === 0 ? state : { ...state, injected: [] };
        }
        return {
            committed: [...state.committed, {
                id: `request-error-${state.committed.length}`,
                role: "assistant",
                text: "",
                blocks: [],
                error,
                reason: null
            }],
            live: null,
            injected: []
        };
    }
    return {
        committed: [...state.committed, {
            id: live.id,
            role: "assistant",
            text: "",
            blocks: live.blocks.map((block) => block.kind === "text"
                ? { type: "text", text: block.text }
                : { type: "thinking", thinking: block.text }),
            error,
            reason: null
        }],
        live: null,
        injected: []
    };
}

function stopLive(state: TranscriptState): TranscriptState {
    const live = state.live;
    if (!live) {
        return state.injected.length === 0 ? state : { ...state, injected: [] };
    }
    if (live.blocks.length === 0) {
        return { ...state, live: null, injected: [] };
    }
    return {
        committed: [...state.committed, {
            id: live.id,
            role: "assistant",
            text: "",
            blocks: live.blocks.map((block) => block.kind === "text"
                ? { type: "text", text: block.text }
                : { type: "thinking", thinking: block.text }),
            error: null,
            reason: "aborted"
        }],
        live: null,
        injected: [],
        stoppedTurnId: live.id
    };
}
