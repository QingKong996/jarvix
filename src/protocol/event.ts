import type { LlmStreamEvent, LlmSystemMessage } from "./llm.ts";
import type { ToolCallEndReason, ToolTaskEvent } from "../runtime/tools/types.ts";
import type { ToolCallOutputDelta, ToolCallViewData } from "../runtime/tools/view.ts";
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
  };

export type JarvixEvent = LlmStreamEvent
  | JarvixToolEvent
  | ToolTaskEvent
  | {
    type: "permission.review.start";
    reviewId: string;
    toolCallId: string;
    toolName: string;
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
    type: "prompt.injected";
    promptId: string;
    text: string;
  } | {
    type: "context.usage";
    usage: JarvixContextUsage;
  };

export type JarvixListener = (jarvixEvent: JarvixEvent, sessionId: string) => void;
