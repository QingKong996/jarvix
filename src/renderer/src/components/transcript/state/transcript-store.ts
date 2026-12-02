import type { LlmMessage } from "../../../../../protocol/llm.ts";
import type { JarvixEvent } from "../../../../../protocol/event.ts";
import { initialTranscriptState, transcriptReducer, type TranscriptAction } from "./transcript.ts";
import type { CommittedTurn, LiveTurn, TranscriptState } from "./types.ts";

const states = new Map<string | null, TranscriptState>();
const hydrated = new Set<string>();
let activeSessionId: string | null = null;
let sequence = 0;

const committedListeners = new Set<() => void>();
const liveListeners = new Set<() => void>();
const injectedListeners = new Set<() => void>();

function notify(listeners: Set<() => void>): void {
    for (const listener of listeners) {
        listener();
    }
}

function apply(sessionId: string | null, action: TranscriptAction): void {
    const current = states.get(sessionId) ?? initialTranscriptState;
    const next = transcriptReducer(current, action);
    if (next === current) {
        return;
    }
    const committedChanged = next.committed !== current.committed;
    const liveChanged = next.live !== current.live;
    const injectedChanged = next.injected !== current.injected;
    states.set(sessionId, next);
    if (sessionId !== activeSessionId) {
        return;
    }
    if (committedChanged) {
        notify(committedListeners);
    }
    if (liveChanged) {
        notify(liveListeners);
    }
    if (injectedChanged) {
        notify(injectedListeners);
    }
}

export function subscribeCommitted(listener: () => void): () => void {
    committedListeners.add(listener);
    return () => {
        committedListeners.delete(listener);
    };
}

export function subscribeLive(listener: () => void): () => void {
    liveListeners.add(listener);
    return () => {
        liveListeners.delete(listener);
    };
}

export function subscribeInjected(listener: () => void): () => void {
    injectedListeners.add(listener);
    return () => {
        injectedListeners.delete(listener);
    };
}

export function getCommitted(): CommittedTurn[] {
    return states.get(activeSessionId)?.committed ?? initialTranscriptState.committed;
}

export function getLive(): LiveTurn | null {
    return states.get(activeSessionId)?.live ?? initialTranscriptState.live;
}

export function getInjected(): CommittedTurn[] {
    return states.get(activeSessionId)?.injected ?? initialTranscriptState.injected;
}

/** Single entry for every batch relayed from the main process. */
export function ingest(sessionId: string, events: JarvixEvent[]): void {
    apply(sessionId, { type: "events.batch", events });
}

/** Reconcile the persisted transcript with any events received before selection. */
export function activateTranscriptSession(
    sessionId: string | null,
    messages: LlmMessage[],
    messageIds?: readonly string[]
): void {
    activeSessionId = sessionId;
    if (sessionId && hydrated.has(sessionId)) {
        return;
    }
    const loaded = transcriptReducer(initialTranscriptState, {
        type: "session.loaded",
        messages,
        messageIds
    });
    if (sessionId !== null) {
        hydrated.add(sessionId);
        const live = states.get(sessionId);
        if (live) {
            const persisted = new Set(loaded.committed.map((turn) => turn.messageId));
            states.set(sessionId, {
                ...live,
                committed: [
                    ...loaded.committed,
                    ...live.committed.filter((turn) => !turn.messageId || !persisted.has(turn.messageId))
                ]
            });
            return;
        }
    }
    states.set(sessionId, loaded);
}

export function clearTranscriptSession(sessionId: string): void {
    hydrated.delete(sessionId);
    if (states.delete(sessionId) && sessionId === activeSessionId) {
        notify(committedListeners);
        notify(liveListeners);
        notify(injectedListeners);
    }
}

export function beginTurn(sessionId: string, text: string): string {
    sequence += 1;
    const userId = `user-${sequence}`;
    apply(sessionId, { type: "turn.send", userId, assistantId: `assistant-${sequence}`, text });
    return userId;
}

export function injectUserPrompt(sessionId: string, text: string): string {
    sequence += 1;
    const userId = `user-${sequence}`;
    apply(sessionId, { type: "turn.inject", userId, text });
    return userId;
}

export function discardInjectedPrompt(sessionId: string, userId: string): void {
    apply(sessionId, { type: "turn.discard", userId });
}

export function finishRequest(sessionId: string): void {
    apply(sessionId, { type: "turn.finish" });
}

export function failRequest(sessionId: string | null, error: string): void {
    apply(sessionId, { type: "request.error", error });
}

export function stopTurn(sessionId: string): void {
    apply(sessionId, { type: "turn.stop" });
}
