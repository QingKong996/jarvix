import { ingestBackgroundTasks } from "../background-tasks/store.ts";
import { finishRequest, ingest, stopTurn } from "../components/transcript/state/transcript-store.ts";
import { ingestPermissionReviews } from "../permission-reviews/store.ts";
import type { SessionStore } from "./session-store.ts";

export function connectSessionEvents(store: SessionStore): (() => void) | undefined {
    const { bridge, state: { getState, setState }, requestEventGate } = store;
    if (!bridge) {
        setState({ ready: true });
        return;
    }

    let cancelled = false;
    const requestIds = new Map<string, string>();
    const observedDuringStartup = new Set<string>();
    const unsubscribe = bridge.onEvents(({ sessionId, events }) => {
        let providerContextChanged = false;
        let finished: { aborted: boolean } | undefined;
        for (const event of events) {
            switch (event.type) {
                case "request.started":
                    if (!getState().ready) observedDuringStartup.add(sessionId);
                    requestIds.set(sessionId, event.requestId);
                    requestEventGate.cancelPause(sessionId);
                    store.setRunning(sessionId, true);
                    break;
                case "request.finished": {
                    if (!getState().ready) observedDuringStartup.add(sessionId);
                    const current = requestIds.get(sessionId);
                    if (!current || current === event.requestId) {
                        requestIds.delete(sessionId);
                        store.setRunning(sessionId, false);
                        finished = event;
                    }
                    break;
                }
                case "context.usage":
                    if (sessionId === getState().activeSessionId) {
                        setState({ contextUsage: event.usage });
                        providerContextChanged = true;
                    }
                    break;
                case "goal.updated":
                    if (sessionId === getState().activeSessionId) setState({ goal: event.goal });
                    break;
            }
        }
        if (providerContextChanged) {
            setState(({ providerContextRevision }) => ({ providerContextRevision: providerContextRevision + 1 }));
        }
        const filtered = requestEventGate.filter(sessionId, events);
        if (filtered.length > 0) {
            ingestBackgroundTasks(sessionId, filtered);
            ingestPermissionReviews(sessionId, filtered);
            const renamed = filtered.find((event) => event.type === "session.renamed");
            if (renamed) store.renameSession(sessionId, renamed.name);
            ingest(sessionId, filtered);
        }
        if (finished) {
            if (finished.aborted) stopTurn(sessionId);
            finishRequest(sessionId);
        }
    });

    void (async () => {
        try {
            const [projects, sessions, archivedSessions] = await Promise.all([
                bridge.listProjects(), bridge.listSessions(), bridge.listArchivedSessions()
            ]);
            if (cancelled) return;
            setState({ projects, sessions, archivedSessions });
            for (const { id, requestId } of sessions) {
                if (requestId && !observedDuringStartup.has(id)) {
                    requestIds.set(id, requestId);
                    store.setRunning(id, true);
                }
            }
            const latest = sessions[0];
            const session = latest ? await bridge.openSession(latest.id) : null;
            if (!cancelled) store.activateSession(session);
        } catch {
            if (!cancelled) store.activateSession(null);
        } finally {
            observedDuringStartup.clear();
            if (!cancelled) setState({ ready: true });
        }
    })();
    return () => {
        cancelled = true;
        unsubscribe();
    };
}
