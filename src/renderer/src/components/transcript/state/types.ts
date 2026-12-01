import type {
    ToolCallEndReason,
    ToolCallViewData
} from "../../../../../protocol/tool.ts";

export type CommittedBlock =
    | {
        type: "text";
        text: string;
    } | {
        type: "thinking";
        thinking: string;
    } | {
        type: "tool";
        toolCallId: string;
        toolName: string;
        data: ToolCallViewData;
        isError: boolean;
        endReason: ToolCallEndReason | null;
        durationMs?: number;
    };

/** Immutable history entry. Only `done` commits an assistant turn here. */
export type CommittedTurn = {
    id: string;
    messageId?: string;
    role: "user" | "assistant" | "system";
    text: string;
    blocks: CommittedBlock[];
    error: string | null;
    reason: string | null;
    processingMs?: number;
};

/** Streaming state for the single in-flight assistant turn. */
export type LiveBlock = {
    index: number;
    kind: "text" | "thinking";
    text: string;
};

export type LiveTurn = {
    id: string;
    blocks: LiveBlock[];
};

export type TranscriptState = {
    committed: CommittedTurn[];
    live: LiveTurn | null;
    injected: CommittedTurn[];
    stoppedTurnId?: string;
};
