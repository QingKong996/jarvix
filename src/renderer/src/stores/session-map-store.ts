import { createStore, useStore } from "zustand";
import type { JarvixEvent } from "../../../protocol/event.ts";

export type SessionMapStore<T> = {
    ingest(sessionId: string, events: readonly JarvixEvent[]): void;
    clear(sessionId: string): void;
    get(sessionId: string | null): readonly T[];
    use(sessionId: string | null): readonly T[];
};

/** Creates a per-session external store fed by JarvixEvent batches. */
export function createSessionMapStore<T>(
    reduce: (current: readonly T[], events: readonly JarvixEvent[]) => readonly T[]
): SessionMapStore<T> {
    const empty: readonly T[] = [];
    const store = createStore(() => new Map<string, readonly T[]>());
    const selectSession = (sessionId: string | null) => (sessions: ReadonlyMap<string, readonly T[]>) => (
        sessionId ? sessions.get(sessionId) ?? empty : empty
    );

    return {
        ingest(sessionId, events) {
            const sessions = store.getState();
            const current = sessions.get(sessionId) ?? empty;
            const next = reduce(current, events);
            if (next === current) return;
            const updated = new Map(sessions);
            if (next.length === 0) updated.delete(sessionId);
            else updated.set(sessionId, next);
            store.setState(updated, true);
        },
        clear(sessionId) {
            const sessions = store.getState();
            if (!sessions.has(sessionId)) return;
            const updated = new Map(sessions);
            updated.delete(sessionId);
            store.setState(updated, true);
        },
        get(sessionId) {
            return selectSession(sessionId)(store.getState());
        },
        use(sessionId) {
            return useStore(store, selectSession(sessionId));
        }
    };
}
