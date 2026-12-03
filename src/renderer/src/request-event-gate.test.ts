import { expect, test } from "vitest";
import type { JarvixEvent } from "../../protocol/event.ts";
import { RequestEventGate } from "./request-event-gate.ts";

const events: JarvixEvent[] = [
    { type: "text.delta", index: 0, delta: "late text" },
    {
        type: "tool.end",
        toolCallId: "call-1",
        toolName: "exec_command",
        data: {
            kind: "shell.exec_command",
            command: "echo hi",
            output: "hi\n",
            status: "completed"
        },
        isError: false,
        endReason: "exited"
    }
];

test("drops ordinary events after a stop but keeps tool results", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");

    expect(gate.filter("session-1", events)).toEqual([events[1]]);
});

test("keeps a persisted assistant completion while stopping", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");
    const completion: JarvixEvent = {
        type: "done",
        messageId: "saved-interrupted-reply",
        message: {
            role: "assistant",
            content: [{ type: "text", text: "partial" }],
            provider: "test",
            model: "test",
            api: "test",
            usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
            stopReason: "aborted",
            timestamp: 1
        }
    };

    expect(gate.filter("session-1", [events[0]!, completion])).toEqual([completion]);
});

test("keeps background task activity and completion notices after a stop", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");
    const task = {
        id: "task-1",
        kind: "shell" as const,
        command: "long task",
        cwd: "/tmp",
        output: "output\n",
        status: "running" as const,
        exitCode: null,
        error: null,
        unreadCharacters: 0,
        truncatedCharacters: 0
    };
    const backgroundEvents: JarvixEvent[] = [
        { type: "backgroundTask.start", task },
        {
            type: "backgroundTask.output",
            taskId: task.id,
            output: "more\n",
            truncatedCharacters: 0
        },
        {
            type: "backgroundTask.end",
            task: {
                ...task,
                status: "completed",
                exitCode: 0
            }
        },
        {
            type: "system.message",
            message: {
                role: "system",
                content: "Background task exited.",
                timestamp: 1,
                notice: {
                    kind: "background.task_exit",
                    sessionId: task.id,
                    exitCode: 0,
                    errorMessage: null,
                    unreadCharacters: 7
                }
            }
        },
        { type: "text.delta", index: 0, delta: "late text" }
    ];

    expect(gate.filter("session-1", backgroundEvents)).toEqual(
        backgroundEvents.slice(0, -1)
    );
});

test("keeps a session rename after a stop", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");

    expect(gate.filter("session-1", [{
        type: "session.renamed",
        name: "Renamed"
    }])).toEqual([{ type: "session.renamed", name: "Renamed" }]);
});

test("keeps permission review lifecycle events after a stop", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");
    const reviewEvents: JarvixEvent[] = [{
        type: "permission.review.start",
        reviewId: "review-1",
        toolCallId: "call-1",
        toolName: "exec_command",
        arguments: { command: "npm test" },
        model: "Test / Test",
        source: "llm",
        startedAt: 1
    }, {
        type: "permission.review.end",
        reviewId: "review-1",
        toolCallId: "call-1",
        toolName: "exec_command",
        outcome: "denied",
        reason: "Unsafe command.",
        durationMs: 10,
        endedAt: 11
    }];

    expect(gate.filter("session-1", reviewEvents)).toEqual(reviewEvents);
});

test("waits for the next request start before forwarding ordinary events", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");
    gate.resume("session-1");

    expect(gate.filter("session-1", events)).toEqual([events[1]]);
    expect(gate.filter("session-1", [
        { type: "start" },
        { type: "text.delta", index: 0, delta: "new" }
    ])).toEqual([
        { type: "start" },
        { type: "text.delta", index: 0, delta: "new" }
    ]);
    expect(gate.filter("session-1", events)).toEqual(events);
});

test("forwards terminal failures before the next request emits a start", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");
    gate.resume("session-1");
    const terminal: JarvixEvent[] = [
        {
            type: "error",
            message: {
                role: "assistant",
                content: [],
                provider: "test",
                model: "test",
                api: "test",
                usage: {
                    inputTokens: 0,
                    outputTokens: 0,
                    cacheReadTokens: 0,
                    cacheWriteTokens: 0,
                    totalTokens: 0,
                    cost: 0
                },
                stopReason: "error",
                timestamp: 1,
                errorMessage: "provider failed"
            }
        },
        { type: "request.error", error: "request failed" }
    ];

    expect(gate.filter("session-1", terminal)).toEqual(terminal);
});

test("does not gate a session without a paused request", () => {
    const gate = new RequestEventGate();

    expect(gate.filter("session-1", events)).toEqual(events);
});

test("stops filtering when a stop request fails", () => {
    const gate = new RequestEventGate();
    gate.pause("session-1");
    gate.cancelPause("session-1");

    expect(gate.filter("session-1", events)).toEqual(events);
});
