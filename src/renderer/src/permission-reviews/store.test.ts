import { expect, test } from "vitest";
import type { JarvixEvent } from "../../../protocol/event.ts";
import {
    reducePermissionReviews,
    summarizePermissionReviews
} from "./store.ts";

test("tracks running and completed permission reviews", () => {
    const events: JarvixEvent[] = [{
        type: "permission.review.start",
        reviewId: "review-1",
        toolCallId: "call-1",
        toolName: "exec_command",
        arguments: { command: "npm test" },
        model: "Jev / jev-latest",
        source: "decision",
        startedAt: 1_000
    }, {
        type: "permission.review.end",
        reviewId: "review-1",
        toolCallId: "call-1",
        toolName: "exec_command",
        outcome: "approved",
        reason: "The command is scoped to the working directory.",
        confidence: 0.86,
        durationMs: 240,
        endedAt: 1_240
    }];

    const reviewing = reducePermissionReviews([], [events[0]!]);
    expect(reviewing[0]).toMatchObject({
        id: "review-1",
        outcome: "reviewing",
        arguments: { command: "npm test" },
        model: "Jev / jev-latest",
        source: "decision"
    });
    expect(summarizePermissionReviews(reviewing)).toMatchObject({
        total: 1,
        reviewing: 1,
        approved: 0
    });

    const completed = reducePermissionReviews(reviewing, [events[1]!]);
    expect(completed[0]).toMatchObject({
        outcome: "approved",
        reason: "The command is scoped to the working directory.",
        confidence: 0.86,
        durationMs: 240
    });
    expect(summarizePermissionReviews(completed)).toMatchObject({
        total: 1,
        reviewing: 0,
        approved: 1,
        approvalRate: 1,
        averageDurationMs: 240
    });
});

test("creates a completed entry when only the result event is available", () => {
    const reviews = reducePermissionReviews([], [{
        type: "permission.review.end",
        reviewId: "review-2",
        toolCallId: "call-2",
        toolName: "apply_patch",
        outcome: "failed",
        reason: "The decision model timed out.",
        durationMs: 20_000,
        endedAt: 25_000
    }]);

    expect(reviews[0]).toMatchObject({
        id: "review-2",
        toolName: "apply_patch",
        outcome: "failed",
        startedAt: 5_000
    });
    expect(summarizePermissionReviews(reviews)).toMatchObject({
        failed: 1,
        approvalRate: 0,
        averageDurationMs: 20_000
    });
});
