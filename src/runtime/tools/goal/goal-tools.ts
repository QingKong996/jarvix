import { z } from "zod";
import type {
    LlmToolCallBlock,
    LlmToolDefinition
} from "../../../protocol/llm.ts";
import {
    SESSION_GOAL_MAX_LENGTH,
    SESSION_GOAL_STATUSES,
    sessionGoalContentSchema,
    sessionGoalStatusSchema,
    type JarvixGoalUpdate
} from "../../../protocol/session.ts";
import type {
    Tool,
    ToolExecutionContext,
    ToolManager
} from "../tool-manager.ts";
import {
    UPDATE_GOAL_TOOL,
    createGenericToolCallViewData
} from "../../../protocol/tool.ts";
import type { ToolExecutionResult, ToolPolicy } from "../types.ts";

export const GOAL_TOOL_MANAGER_ID = "jarvix.goal";
export { UPDATE_GOAL_TOOL };

const goalUpdateSchema = z.strictObject({
    content: sessionGoalContentSchema.optional(),
    status: sessionGoalStatusSchema.optional()
}).refine(
    (update) => update.content !== undefined || update.status !== undefined,
    "Provide content, status, or both."
);

const TOOL_DEFINITIONS: readonly LlmToolDefinition[] = [
    {
        name: UPDATE_GOAL_TOOL,
        description: [
            "Update the status or content of the current session goal. Provide at least one field.",
            "Pausing or completing stops automatic work on the goal. Include any user-facing summary before calling."
        ].join(" "),
        parameters: {
            type: "object",
            properties: {
                content: {
                    type: "string",
                    minLength: 1,
                    maxLength: SESSION_GOAL_MAX_LENGTH,
                    description: "The complete replacement goal when the user changes or clarifies it. Omit to keep its current content."
                },
                status: {
                    type: "string",
                    enum: [...SESSION_GOAL_STATUSES],
                    description: [
                        "Use in_progress to resume when the user asks, paused when asked to pause or blocked,",
                        "and completed only when the objective has been achieved. Omit to keep the current status."
                    ].join(" ")
                }
            },
            minProperties: 1,
            additionalProperties: false
        }
    }
];

export type GoalToolHost = {
    hasGoal(): boolean;
    updateGoal(update: JarvixGoalUpdate): void;
};

export function createGoalToolManager(host: GoalToolHost): ToolManager {
    return {
        id: GOAL_TOOL_MANAGER_ID,
        create() {
            return [createGoalTool(host)];
        }
    };
}

const GOAL_TOOL_POLICIES: Readonly<Record<string, ToolPolicy>> = {
    [UPDATE_GOAL_TOOL]: { category: "meta", isSafeCall: () => true }
};

function createGoalTool(host: GoalToolHost): Tool {
    return {
        definitions: TOOL_DEFINITIONS,
        policies: GOAL_TOOL_POLICIES,
        getRegisteredTools() {
            return host.hasGoal() ? TOOL_DEFINITIONS : [];
        },
        async execute(call, context) {
            if (call.name === UPDATE_GOAL_TOOL) {
                return updateGoal(call, context, host);
            }
            return toolResult(call, `Unknown goal tool: ${call.name}`, true);
        }
    };
}

function updateGoal(
    call: LlmToolCallBlock,
    context: ToolExecutionContext,
    host: GoalToolHost
): ToolExecutionResult {
    if (!host.hasGoal()) {
        return toolResult(call, "There is no session goal to update.", true);
    }
    const parsed = goalUpdateSchema.safeParse(call.arguments);
    if (!parsed.success) {
        return toolResult(
            call,
            `Invalid arguments for update_goal:\n${z.prettifyError(parsed.error)}`,
            true
        );
    }
    const { status } = parsed.data;
    const output = status === undefined ? "Goal updated." : `Goal status: ${status}.`;
    try {
        host.updateGoal(parsed.data);
        context.onOutput({
            kind: "generic",
            output
        });
        return toolResult(call, output);
    } catch (error) {
        return toolResult(
            call,
            error instanceof Error ? error.message : String(error),
            true
        );
    }
}

function toolResult(
    call: LlmToolCallBlock,
    output: string,
    isError = false
): ToolExecutionResult {
    return {
        content: output,
        data: {
            ...createGenericToolCallViewData(
                call.name,
                call.arguments,
                isError ? "failed" : "completed"
            ),
            output
        },
        isError,
        endReason: "exited"
    };
}
