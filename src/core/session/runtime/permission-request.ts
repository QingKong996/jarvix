import type { LlmAdapter } from "../../llm/index.ts";
import type { JarvixConfig } from "../../../protocol/config.ts";
import type { JarvixEvent } from "../../../protocol/event.ts";
import type {
    PermissionGrantInput,
    PermissionMode,
    PermissionResolution
} from "../../../protocol/permission.ts";
import type { JarvixLogger } from "../../logger.ts";
import {
    reviewPermissionRequest,
    type PermissionReviewResult
} from "../../permissions/permission-reviewer.ts";
import type { SessionPermissions } from "../../permissions/session-permissions.ts";

type SessionPermissionRequestInput = {
    request: PermissionGrantInput;
    permissions: SessionPermissions;
    permission: PermissionMode;
    llm: LlmAdapter;
    config: JarvixConfig;
    workingDirectories: readonly string[];
    signal: AbortSignal;
    emit(event: JarvixEvent): void;
    sessionId?: string;
    logger?: JarvixLogger;
};

export async function requestSessionPermission(
    input: SessionPermissionRequestInput
): Promise<PermissionResolution> {
    const source = input.permission === "auto-review"
        ? "auto-review"
        : "user";
    if (input.signal.aborted) {
        return {
            decision: "cancelled",
            source,
            reason: "The permission request was cancelled because the task stopped."
        };
    }

    const handle = input.permissions.begin(input.request, input.signal);
    if (input.permission === "auto-review") {
        const startedAt = performance.now();
        input.logger?.info("Automatic permission review started", {
            sessionId: input.sessionId,
            requestId: handle.request.id,
            domainChangeCount: input.request.domains.length,
            directoryChangeCount: input.request.directories.length
        });
        const review = await reviewSafely(input);
        const decision = review.approved ? "approved" : "cancelled";
        const accepted = input.permissions.respond(handle.request.id, decision);
        const resolved = accepted ? decision : await handle.decision;
        const reason = accepted
            ? review.reason
            : "The permission request was cancelled before the review completed.";
        input.emit({
            type: "permission.resolved",
            requestId: handle.request.id,
            decision: resolved,
            source: "auto-review",
            reason
        });
        input.logger?.info("Automatic permission review finished", {
            sessionId: input.sessionId,
            requestId: handle.request.id,
            decision: resolved,
            reason,
            durationMs: Math.round(performance.now() - startedAt)
        });
        return {
            decision: resolved,
            source: "auto-review",
            reason
        };
    }

    input.logger?.info("Tool permission requested", {
        sessionId: input.sessionId,
        requestId: handle.request.id,
        domainChangeCount: input.request.domains.length,
        directoryChangeCount: input.request.directories.length
    });
    input.emit({
        type: "permission.request",
        request: handle.request
    });
    const decision = await handle.decision;
    input.logger?.info("Tool permission resolved", {
        sessionId: input.sessionId,
        requestId: handle.request.id,
        decision
    });
    input.emit({
        type: "permission.resolved",
        requestId: handle.request.id,
        decision,
        source: "user"
    });
    return {
        decision,
        source: "user"
    };
}

async function reviewSafely(
    input: SessionPermissionRequestInput
): Promise<PermissionReviewResult> {
    try {
        return await reviewPermissionRequest({
            llm: input.llm,
            config: input.config,
            request: input.request,
            workingDirectories: input.workingDirectories,
            signal: input.signal,
            logger: input.logger
        });
    } catch (error) {
        input.logger?.warn("Automatic permission review failed", {
            sessionId: input.sessionId,
            reason: error instanceof Error ? error.message : String(error)
        });
        return {
            approved: false,
            reason: "The automatic permission review could not be completed."
        };
    }
}
