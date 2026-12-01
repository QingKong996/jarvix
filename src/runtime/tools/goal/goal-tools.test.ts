import { expect, test, vi } from "vitest";
import type { LlmToolCallBlock } from "../../../protocol/llm.ts";
import type {
    ToolExecutionContext,
    ToolManagerContext
} from "../tool-manager.ts";
import {
    createGoalToolManager,
    UPDATE_GOAL_TOOL,
    type GoalToolHost
} from "./goal-tools.ts";

const managerContext: ToolManagerContext = {
    sessionId: "session-1",
    permission: () => "auto-review",
    workingDirectories: () => []
};

function call(arguments_: Record<string, unknown>): LlmToolCallBlock {
    return {
        type: "toolCall",
        id: `call-${UPDATE_GOAL_TOOL}`,
        name: UPDATE_GOAL_TOOL,
        arguments: arguments_
    };
}

function context(): ToolExecutionContext {
    return {
        sessionId: managerContext.sessionId,
        permission: "auto-review",
        workingDirectories: [],
        signal: new AbortController().signal,
        onOutput: vi.fn()
    };
}

function createTool(host: GoalToolHost) {
    return createGoalToolManager(host).create(managerContext)[0]!;
}

test("registers update_goal directly when there is a session goal", () => {
    let hasGoal = false;
    const tool = createTool({
        hasGoal: () => hasGoal,
        updateGoal: vi.fn()
    });
    expect(tool.getRegisteredTools?.("auto-review")).toEqual([]);

    hasGoal = true;

    expect(tool.getRegisteredTools?.("auto-review")).toMatchObject([
        {
            name: UPDATE_GOAL_TOOL,
            parameters: {
                properties: {
                    status: { enum: ["in_progress", "paused", "completed"] }
                }
            }
        }
    ]);
});

test.each(["in_progress", "paused", "completed"])("updates goal status to %s", async (status) => {
    const updateGoal = vi.fn();
    const execution = context();
    const result = await createTool({ hasGoal: () => true, updateGoal }).execute(
        call({ status }),
        execution
    );

    expect(updateGoal).toHaveBeenCalledWith({ status });
    expect(execution.onOutput).toHaveBeenCalledWith({
        kind: "generic",
        output: `Goal status: ${status}.`
    });
    expect(result).toMatchObject({ isError: false, data: { status: "completed" } });
});

test("updates goal content alongside its status", async () => {
    const updateGoal = vi.fn();
    const result = await createTool({ hasGoal: () => true, updateGoal }).execute(
        call({ content: "  New goal  ", status: "paused" }),
        context()
    );

    expect(updateGoal).toHaveBeenCalledWith({ content: "New goal", status: "paused" });
    expect(result.isError).toBe(false);
});

test("rejects updates when there is no session goal", async () => {
    const updateGoal = vi.fn();
    const result = await createTool({ hasGoal: () => false, updateGoal }).execute(
        call({ status: "completed" }),
        context()
    );

    expect(updateGoal).not.toHaveBeenCalled();
    expect(result).toMatchObject({
        content: "There is no session goal to update.",
        isError: true
    });
});

test.each([
    {},
    { content: "   " },
    { status: "archived" },
    { status: "completed", summary: "Done" }
])("rejects invalid goal updates: %j", async (arguments_) => {
    const updateGoal = vi.fn();
    const result = await createTool({ hasGoal: () => true, updateGoal }).execute(
        call(arguments_),
        context()
    );

    expect(updateGoal).not.toHaveBeenCalled();
    expect(result.isError).toBe(true);
    expect(result.content).toContain("Invalid arguments for update_goal");
});

test("turns a host persistence error into a tool error", async () => {
    const result = await createTool({
        hasGoal: () => true,
        updateGoal: () => {
            throw new Error("write failed");
        }
    }).execute(call({ status: "completed" }), context());

    expect(result).toMatchObject({
        content: "write failed",
        isError: true
    });
});
