import {
    useEffect,
    type Dispatch,
    type RefObject,
    type SetStateAction
} from "react";
import type { JarvixContextUsage } from "../../../protocol/context-usage.ts";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import type { JarvixProject } from "../../../protocol/project.ts";
import type {
    JarvixGoal,
    JarvixSession,
    JarvixSessionSummary
} from "../../../protocol/session.ts";
import { ingestBackgroundTasks } from "../background-tasks/store.ts";
import { finishRequest, ingest, stopTurn } from "../components/transcript/state/transcript-store.ts";
import { ingestPermissionReviews } from "../permission-reviews/store.ts";
import type { RequestEventGate } from "../request-event-gate.ts";
import { loadSessionSnapshot } from "./session-data.ts";

export type SessionEventsOptions = {
    bridge: JarvixBridge | undefined;
    activeSessionIdRef: RefObject<string | null>;
    requestEventGate: RequestEventGate;
    activateSession: (session: JarvixSession | null) => void;
    updateSessionName: (sessionId: string, name: string) => void;
    updateGoalState: (goal: JarvixGoal | null) => void;
    setProjects: Dispatch<SetStateAction<JarvixProject[]>>;
    setSessions: Dispatch<SetStateAction<JarvixSessionSummary[]>>;
    setArchivedSessions: Dispatch<SetStateAction<JarvixSessionSummary[]>>;
    setContextUsage: Dispatch<SetStateAction<JarvixContextUsage | null>>;
    setProviderContextRevision: Dispatch<SetStateAction<number>>;
    setReady: Dispatch<SetStateAction<boolean>>;
    setSessionRunning(sessionId: string, running: boolean): void;
};

export function useSessionEvents(options: SessionEventsOptions): void {
    const {
        bridge,
        activeSessionIdRef,
        requestEventGate,
        activateSession,
        updateSessionName,
        updateGoalState,
        setProjects,
        setSessions,
        setArchivedSessions,
        setContextUsage,
        setProviderContextRevision,
        setReady,
        setSessionRunning
    } = options;

    useEffect(() => {
        if (!bridge) {
            setReady(true);
            return;
        }

        let cancelled = false;
        const requestIds = new Map<string, string>();
        const observed = new Set<string>();
        const unsubscribe = bridge.onEvents((batch) => {
            let providerContextChanged = false;
            let finished: { aborted: boolean } | undefined;
            for (const event of batch.events) {
                if (event.type === "request.started") {
                    observed.add(batch.sessionId);
                    requestIds.set(batch.sessionId, event.requestId);
                    requestEventGate.cancelPause(batch.sessionId);
                    setSessionRunning(batch.sessionId, true);
                }
                if (event.type === "request.finished") {
                    observed.add(batch.sessionId);
                    const current = requestIds.get(batch.sessionId);
                    if (!current || current === event.requestId) {
                        requestIds.delete(batch.sessionId);
                        setSessionRunning(batch.sessionId, false);
                        finished = event;
                    }
                }
                if (
                    event.type === "context.usage" &&
                    batch.sessionId === activeSessionIdRef.current
                ) {
                    setContextUsage(event.usage);
                    providerContextChanged = true;
                }
                if (
                    event.type === "goal.updated" &&
                    batch.sessionId === activeSessionIdRef.current
                ) {
                    updateGoalState(event.goal);
                }
            }
            if (providerContextChanged) {
                setProviderContextRevision((revision) => revision + 1);
            }
            const events = requestEventGate.filter(batch.sessionId, batch.events);
            if (events.length > 0) {
                ingestBackgroundTasks(batch.sessionId, events);
                ingestPermissionReviews(batch.sessionId, events);
                for (const event of events) {
                    if (event.type === "session.renamed") {
                        updateSessionName(batch.sessionId, event.name);
                        break;
                    }
                }
                ingest(batch.sessionId, events);
            }
            if (finished) {
                if (finished.aborted) {
                    stopTurn(batch.sessionId);
                }
                finishRequest(batch.sessionId);
            }
        });

        void (async () => {
            try {
                const snapshot = await loadSessionSnapshot(bridge);
                if (cancelled) {
                    return;
                }
                setProjects(snapshot.projects);
                setSessions(snapshot.sessions);
                setArchivedSessions(snapshot.archivedSessions);
                for (const { id, requestId } of snapshot.sessions) {
                    if (requestId && !observed.has(id)) {
                        requestIds.set(id, requestId);
                        setSessionRunning(id, true);
                    }
                }
                const latest = snapshot.sessions[0];
                const session = latest ? await bridge.openSession(latest.id) : null;
                if (!cancelled) {
                    activateSession(session);
                }
            } catch {
                if (!cancelled) {
                    activateSession(null);
                }
            } finally {
                if (!cancelled) {
                    setReady(true);
                }
            }
        })();

        return () => {
            cancelled = true;
            unsubscribe();
        };
    }, [
        activateSession,
        activeSessionIdRef,
        bridge,
        requestEventGate,
        setArchivedSessions,
        setContextUsage,
        setProjects,
        setProviderContextRevision,
        setReady,
        setSessions,
        setSessionRunning,
        updateGoalState,
        updateSessionName
    ]);
}
