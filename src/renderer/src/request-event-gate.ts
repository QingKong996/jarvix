import type { JarvixEvent } from "../../protocol/event.ts";

/**
 * Filters renderer events while an aborted request is winding down.
 * Tool results are kept so the stopped assistant turn can finish cleanly.
 */
export class RequestEventGate {
    private readonly paused = new Set<string>();
    private readonly awaitingStart = new Set<string>();

    pause(sessionId: string): void {
        this.paused.add(sessionId);
        this.awaitingStart.delete(sessionId);
    }

    resume(sessionId: string): void {
        if (this.paused.delete(sessionId)) {
            this.awaitingStart.add(sessionId);
        }
    }

    cancelPause(sessionId: string): void {
        this.paused.delete(sessionId);
        this.awaitingStart.delete(sessionId);
    }

    filter(sessionId: string, events: readonly JarvixEvent[]): JarvixEvent[] {
        if (this.awaitingStart.has(sessionId)) {
            const startIndex = events.findIndex((event) => event.type === "start");
            if (startIndex === -1) {
                return events.filter(isRetainedBeforeRequestStart);
            }
            this.awaitingStart.delete(sessionId);
            return [
                ...events.slice(0, startIndex).filter(isRetainedBeforeRequestStart),
                ...events.slice(startIndex)
            ];
        }
        if (this.paused.has(sessionId)) {
            return events.filter(isRetainedWhileStopped);
        }
        return [...events];
    }
}

function isRetainedBeforeRequestStart(event: JarvixEvent): boolean {
    return event.type === "error"
        || event.type === "request.error"
        || isRetainedWhileStopped(event);
}

function isRetainedWhileStopped(event: JarvixEvent): boolean {
    return (event.type === "done" && event.messageId !== undefined)
        || event.type === "tool.end"
        || event.type === "session.renamed"
        || event.type === "prompt.committed"
        || event.type === "agent.mail"
        || event.type.startsWith("backgroundTask.")
        || event.type.startsWith("permission.review.")
        || (
            event.type === "system.message"
            && (event.message.notice?.kind === "background.task_exit" || event.message.notice?.kind === "request.interrupted")
        );
}
