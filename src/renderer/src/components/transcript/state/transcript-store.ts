import { create } from "zustand";
import type { LlmMessage } from "../../../../../protocol/llm.ts";
import type { JarvixEvent } from "../../../../../protocol/event.ts";
import { initialTranscriptState, transcriptReducer, type TranscriptAction } from "./transcript.ts";
import type { CommittedTurn, LiveTurn, TranscriptState } from "./types.ts";

const states = new Map<string | null, TranscriptState>();
const hydrated = new Set<string>();
let activeSessionId: string | null = null;
let sequence = 0;

export const useTranscript = create<TranscriptState>(() => initialTranscriptState);

function setTranscript(sessionId: string | null, state: TranscriptState): void {
    states.set(sessionId, state);
    if (sessionId === activeSessionId) {
        useTranscript.setState((current) => (
            current.committed === state.committed && current.live === state.live && current.injected === state.injected
                ? current
                : state
        ), true);
    }
}

function apply(sessionId: string | null, action: TranscriptAction): void {
    const current = states.get(sessionId) ?? initialTranscriptState;
    const next = transcriptReducer(current, action);
    if (next !== current) setTranscript(sessionId, next);
}

export function getCommitted(): CommittedTurn[] {
    return useTranscript.getState().committed;
}

export function getLive(): LiveTurn | null {
    return useTranscript.getState().live;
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
        useTranscript.setState(states.get(sessionId) ?? initialTranscriptState, true);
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
            setTranscript(sessionId, {
                ...live,
                committed: [
                    ...loaded.committed,
                    ...live.committed.filter((turn) => !turn.messageId || !persisted.has(turn.messageId))
                ]
            });
            return;
        }
    }
    setTranscript(sessionId, loaded);
}

export function clearTranscriptSession(sessionId: string): void {
    hydrated.delete(sessionId);
    if (states.delete(sessionId) && sessionId === activeSessionId) {
        useTranscript.setState(initialTranscriptState, true);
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
