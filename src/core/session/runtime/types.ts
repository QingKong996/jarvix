import type { LlmAdapter } from "../../llm/index.ts";
import type { JarvixConfig } from "../../../protocol/config.ts";
import type { JarvixEvent } from "../../../protocol/event.ts";
import type { AgentMailboxMessage, RequestInterruption } from "../../../protocol/agent-team.ts";
import type { AgentRunOutcome } from "../../observability/index.ts";

export type SessionRuntime = {
    llm: LlmAdapter;
    config: JarvixConfig;
    workingDirectories?: readonly string[];
    mailbox?: {
        pending(): readonly AgentMailboxMessage[];
        acknowledge(messageId: string): void;
    };
    emit(event: JarvixEvent): void;
};

export type SessionRequestOptions = {
    automatic?: boolean;
    promptRecordId?: string;
    recovery?: {
        noticeId: string;
        interruption: RequestInterruption;
    };
};

export type SessionRequestResult = {
    outcome: AgentRunOutcome;
    reason?: string;
};
