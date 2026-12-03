import type { LlmStreamEvent, LlmSystemMessage, LlmUserMessage } from "./llm.ts";
import type {
    ToolCallEndReason,
    ToolCallOutputDelta,
    ToolCallViewData,
    ToolTaskEvent
} from "./tool.ts";
import type { JarvixContextUsage } from "./context-usage.ts";
import type {
    PermissionReviewOutcome,
    PermissionReviewSource
} from "./permission.ts";
import type { JarvixGoal } from "./session.ts";

type LogLevel = "log" | "info" | "warn" | "error" | "debug";

type JarvixToolEvent =
  | {
    type: "tool.start";
    toolCallId: string;
    toolName: string;
    data: ToolCallViewData;
  } | {
    type: "tool.output";
    toolCallId: string;
    toolName: string;
    data: ToolCallOutputDelta;
  } | {
    type: "tool.end";
    toolCallId: string;
    toolName: string;
    data: ToolCallViewData;
    isError: boolean;
    endReason: ToolCallEndReason;
    durationMs?: number;
  };

export type JarvixEvent = Exclude<LlmStreamEvent, { type: "done" }>
  | (Extract<LlmStreamEvent, { type: "done" }> & { messageId?: string })
  | JarvixToolEvent
  | ToolTaskEvent
  | {
    type: "permission.review.start";
    reviewId: string;
    toolCallId: string;
    toolName: string;
    arguments: Record<string, unknown>;
    model: string;
    source: PermissionReviewSource;
    startedAt: number;
  }
  | {
    type: "permission.review.end";
    reviewId: string;
    toolCallId: string;
    toolName: string;
    outcome: PermissionReviewOutcome;
    reason: string;
    confidence?: number;
    durationMs: number;
    endedAt: number;
  }
  | {
    type: "system.message";
    message: LlmSystemMessage;
    messageId?: string;
  } | {
    type: "agent.mail";
    message: LlmUserMessage;
    messageId: string;
  } | {
    type: "agent.team.changed";
  } | {
    type: "agent.session.changed";
    agentId: string;
  } | {
    type: "request.started";
    requestId: string;
  } | {
    type: "request.finished";
    requestId: string;
    aborted: boolean;
  }
  | {
    type: "log";
    level: LogLevel;
    text: string;
  } | {
    type: "request.error";
    error: string;
  } | {
    type: "session.renamed";
    name: string;
  } | {
    type: "goal.updated";
    goal: JarvixGoal | null;
  } | {
    type: "prompt.committed";
    promptId: string;
    text: string;
    messageId: string;
  } | {
    type: "prompt.injected";
    promptId: string;
    text: string;
    messageId?: string;
  } | {
    type: "context.usage";
    usage: JarvixContextUsage;
  };

export type JarvixListener = (jarvixEvent: JarvixEvent, sessionId: string) => void;
