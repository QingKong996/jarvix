import { useSyncExternalStore } from "react";
import type { JarvixEvent } from "../../../protocol/event.ts";
import type {
    PermissionReviewOutcome,
    PermissionReviewSource
} from "../../../protocol/permission.ts";

const EMPTY_REVIEWS: readonly PermissionReviewEntry[] = [];
const MAX_REVIEWS_PER_SESSION = 100;
const listeners = new Set<() => void>();
let reviewsBySession = new Map<string, readonly PermissionReviewEntry[]>();

export type PermissionReviewEntry = {
    id: string;
    toolCallId: string;
    toolName: string;
    outcome: PermissionReviewOutcome | "reviewing";
    model?: string;
    source?: PermissionReviewSource;
    reason?: string;
    confidence?: number;
    startedAt: number;
    endedAt?: number;
    durationMs?: number;
};

export type PermissionReviewSummary = {
    total: number;
    reviewing: number;
    approved: number;
    denied: number;
    failed: number;
    approvalRate: number;
    averageDurationMs: number | null;
};

export function reducePermissionReviews(
    reviews: readonly PermissionReviewEntry[],
    events: readonly JarvixEvent[]
): readonly PermissionReviewEntry[] {
    let next = reviews;
    for (const event of events) {
        if (event.type === "permission.review.start") {
            const review: PermissionReviewEntry = {
                id: event.reviewId,
                toolCallId: event.toolCallId,
                toolName: event.toolName,
                outcome: "reviewing",
                model: event.model,
                source: event.source,
                startedAt: event.startedAt
            };
            next = [
                review,
                ...next.filter((item) => item.id !== review.id)
            ].slice(0, MAX_REVIEWS_PER_SESSION);
            continue;
        }
        if (event.type !== "permission.review.end") {
            continue;
        }
        const existing = next.find((item) => item.id === event.reviewId);
        const completed: PermissionReviewEntry = {
            ...(existing ?? {
                id: event.reviewId,
                toolCallId: event.toolCallId,
                toolName: event.toolName,
                startedAt: Math.max(0, event.endedAt - event.durationMs)
            }),
            outcome: event.outcome,
            reason: event.reason,
            confidence: event.confidence,
            endedAt: event.endedAt,
            durationMs: event.durationMs
        };
        next = existing
            ? next.map((item) => item.id === completed.id ? completed : item)
            : [completed, ...next].slice(0, MAX_REVIEWS_PER_SESSION);
    }
    return next;
}

export function summarizePermissionReviews(
    reviews: readonly PermissionReviewEntry[]
): PermissionReviewSummary {
    let reviewing = 0;
    let approved = 0;
    let denied = 0;
    let failed = 0;
    let durationTotal = 0;
    let durationCount = 0;
    for (const review of reviews) {
        switch (review.outcome) {
            case "reviewing":
                reviewing += 1;
                break;
            case "approved":
                approved += 1;
                break;
            case "denied":
                denied += 1;
                break;
            case "failed":
                failed += 1;
                break;
        }
        if (review.durationMs !== undefined) {
            durationTotal += review.durationMs;
            durationCount += 1;
        }
    }
    const completed = approved + denied + failed;
    return {
        total: reviews.length,
        reviewing,
        approved,
        denied,
        failed,
        approvalRate: completed > 0 ? approved / completed : 0,
        averageDurationMs: durationCount > 0
            ? durationTotal / durationCount
            : null
    };
}

export function ingestPermissionReviews(
    sessionId: string,
    events: readonly JarvixEvent[]
): void {
    const current = reviewsBySession.get(sessionId) ?? EMPTY_REVIEWS;
    const next = reducePermissionReviews(current, events);
    if (next === current) {
        return;
    }
    reviewsBySession = new Map(reviewsBySession);
    if (next.length === 0) {
        reviewsBySession.delete(sessionId);
    } else {
        reviewsBySession.set(sessionId, next);
    }
    for (const listener of listeners) {
        listener();
    }
}

export function clearPermissionReviews(sessionId: string): void {
    if (!reviewsBySession.has(sessionId)) {
        return;
    }
    reviewsBySession = new Map(reviewsBySession);
    reviewsBySession.delete(sessionId);
    for (const listener of listeners) {
        listener();
    }
}

export function permissionReviewsFor(
    sessionId: string | null
): readonly PermissionReviewEntry[] {
    return sessionId
        ? reviewsBySession.get(sessionId) ?? EMPTY_REVIEWS
        : EMPTY_REVIEWS;
}

function subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
        listeners.delete(listener);
    };
}

export function usePermissionReviews(
    sessionId: string | null
): readonly PermissionReviewEntry[] {
    return useSyncExternalStore(
        subscribe,
        () => permissionReviewsFor(sessionId),
        () => EMPTY_REVIEWS
    );
}
