import { useSyncExternalStore } from "react";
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
    const listeners = new Set<() => void>();
    let bySession = new Map<string, readonly T[]>();

    const notify = (): void => {
        for (const listener of listeners) {
            listener();
        }
    };

    const subscribe = (listener: () => void): (() => void) => {
        listeners.add(listener);
        return () => {
            listeners.delete(listener);
        };
    };

    const get = (sessionId: string | null): readonly T[] => (
        sessionId ? bySession.get(sessionId) ?? empty : empty
    );

    return {
        ingest(sessionId, events) {
            const current = bySession.get(sessionId) ?? empty;
            const next = reduce(current, events);
            if (next === current) {
                return;
            }
            bySession = new Map(bySession);
            if (next.length === 0) {
                bySession.delete(sessionId);
            } else {
                bySession.set(sessionId, next);
            }
            notify();
        },
        clear(sessionId) {
            if (!bySession.has(sessionId)) {
                return;
            }
            bySession = new Map(bySession);
            bySession.delete(sessionId);
            notify();
        },
        get,
        use(sessionId) {
            return useSyncExternalStore(
                subscribe,
                () => get(sessionId),
                () => empty
            );
        }
    };
}
