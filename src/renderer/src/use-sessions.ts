import { useCallback, useRef, useState, type RefObject } from "react";
import type { JarvixContextUsage } from "../../protocol/context-usage.ts";
import {
    DEFAULT_PERMISSION_MODE,
    type PermissionMode
} from "../../protocol/permission.ts";
import type { JarvixProject } from "../../protocol/project.ts";
import {
    sessionContextFrom,
    type JarvixGoal,
    type JarvixSession,
    type JarvixSessionContext,
    type JarvixSessionSummary
} from "../../protocol/session.ts";
import { activateTranscriptSession } from "./components/transcript/state/transcript-store.ts";
import { RequestEventGate } from "./request-event-gate.ts";
import {
    loadArchivedSessions,
    loadProjects,
    loadSessions
} from "./sessions/session-data.ts";
import { usePromptController } from "./sessions/use-prompt-controller.ts";
import { useSessionActions } from "./sessions/use-session-actions.ts";
import { useSessionEvents } from "./sessions/use-session-events.ts";

const bridge = window.jarvix;

function useSyncedState<T>(initial: T): [T, RefObject<T>, (next: T) => void] {
    const [value, setValue] = useState<T>(initial);
    const ref = useRef<T>(initial);
    const update = useCallback((next: T): void => {
        ref.current = next;
        setValue(next);
    }, []);
    return [value, ref, update];
}

/** Owns renderer-side session selection and request orchestration. */
export function useSessions() {
    const [projects, setProjects] = useState<JarvixProject[]>([]);
    const [sessions, setSessions] = useState<JarvixSessionSummary[]>([]);
    const [archivedSessions, setArchivedSessions] = useState<JarvixSessionSummary[]>([]);
    const [activeSessionId, activeSessionIdRef, setActiveSessionIdSynced] = useSyncedState<string | null>(null);
    const [sessionContext, sessionContextRef, updateContextState] = useSyncedState<JarvixSessionContext>({});
    const [sessionPermission, sessionPermissionRef, updatePermissionState] = useSyncedState<PermissionMode>(
        DEFAULT_PERMISSION_MODE
    );
    const [goal, goalRef, updateGoalState] = useSyncedState<JarvixGoal | null>(null);
    const [contextUsage, setContextUsage] = useState<JarvixContextUsage | null>(null);
    const [providerContextRevision, setProviderContextRevision] = useState(0);
    const [busy, setBusy] = useState(false);
    const [runningSessionIds, runningSessionIdsRef, setRunningSessionIds] = useSyncedState<ReadonlySet<string>>(new Set());
    const [ready, setReady] = useState(false);
    const [requestEventGate] = useState(() => new RequestEventGate());
    const hasUserMessagesBySessionRef = useRef(new Set<string>());
    const selectionRevisionRef = useRef(0);
    const sessionsRevisionRef = useRef(0);
    const archivedSessionsRevisionRef = useRef(0);

    const updateSessionName = useCallback((sessionId: string, name: string): void => {
        setSessions((current) => current.map((session) => (
            session.id === sessionId ? { ...session, name } : session
        )));
    }, []);

    const releaseSession = useCallback((sessionId: string | null): void => {
        if (!bridge || !sessionId) {
            return;
        }
        void bridge.releaseSession(sessionId).catch(() => undefined);
    }, []);

    const setSessionRunning = useCallback((
        sessionId: string,
        running: boolean
    ): void => {
        const current = runningSessionIdsRef.current;
        if (current.has(sessionId) === running) {
            return;
        }
        const next = new Set(current);
        if (running) {
            next.add(sessionId);
        } else {
            next.delete(sessionId);
        }
        setRunningSessionIds(next);
    }, [runningSessionIdsRef, setRunningSessionIds]);

    const activateSession = useCallback((session: JarvixSession | null): void => {
        const sessionId = session?.meta.id ?? null;
        const hasUserMessages = session?.messages.some(
            (message) => (
                message.role === "user" &&
                message.context === undefined
            )
        ) ?? false;
        if (sessionId && hasUserMessages) {
            hasUserMessagesBySessionRef.current.add(sessionId);
        }
        setActiveSessionIdSynced(sessionId);
        updateContextState(session ? sessionContextFrom(session.meta) : {});
        updatePermissionState(session?.meta.permission ?? DEFAULT_PERMISSION_MODE);
        updateGoalState(session?.meta.goal ?? null);
        setContextUsage(session?.contextUsage ?? null);
        activateTranscriptSession(sessionId, session?.messages ?? [], session?.messageIds);
    }, [
        setActiveSessionIdSynced,
        updateContextState,
        updateGoalState,
        updatePermissionState
    ]);

    const refreshSessions = useCallback(async (): Promise<void> => {
        const revision = ++sessionsRevisionRef.current;
        const next = await loadSessions(bridge);
        if (!next || revision !== sessionsRevisionRef.current) {
            return;
        }
        setSessions((current) => {
            const names = new Map(
                current.map((session) => [session.id, session.name])
            );
            return next.map((session) => {
                const name = names.get(session.id);
                return name === undefined || name === session.name
                    ? session
                    : { ...session, name };
            });
        });
    }, []);

    const refreshArchivedSessions = useCallback(async (): Promise<void> => {
        const revision = ++archivedSessionsRevisionRef.current;
        const next = await loadArchivedSessions(bridge);
        if (next && revision === archivedSessionsRevisionRef.current) {
            setArchivedSessions(next);
        }
    }, []);

    const removeSession = useCallback((sessionId: string): void => {
        sessionsRevisionRef.current += 1;
        setSessions((current) => current.filter((session) => session.id !== sessionId));
    }, []);

    const refreshProjects = useCallback(async (): Promise<void> => {
        const next = await loadProjects(bridge);
        if (next) {
            setProjects(next);
        }
    }, []);

    const setActiveSessionId = useCallback((
        value: string | null | ((previous: string | null) => string | null)
    ): void => {
        const next = typeof value === "function"
            ? value(activeSessionIdRef.current)
            : value;
        setActiveSessionIdSynced(next);
    }, [activeSessionIdRef, setActiveSessionIdSynced]);

    const actions = useSessionActions({
        bridge,
        ready,
        busy,
        setBusy,
        setActiveSessionId,
        setContextUsage,
        activeSessionIdRef,
        selectionRevisionRef,
        activateSession,
        releaseSession,
        updateContextState,
        updateGoalState,
        updatePermissionState,
        updateSessionName,
        removeSession,
        refreshProjects,
        refreshSessions,
        refreshArchivedSessions
    });

    useSessionEvents({
        bridge,
        activeSessionIdRef,
        requestEventGate,
        activateSession,
        updateGoalState,
        updateSessionName,
        setProjects,
        setSessions,
        setArchivedSessions,
        setContextUsage,
        setProviderContextRevision,
        setReady,
        setSessionRunning
    });

    const { send, stop, submitGoal, clearGoal, loadSkill } = usePromptController({
        bridge,
        ready,
        busy,
        setBusy,
        activeSessionIdRef,
        selectionRevisionRef,
        sessionContextRef,
        sessionPermissionRef,
        goalRef,
        setGoal: updateGoalState,
        hasUserMessagesBySessionRef,
        requestEventGate,
        activateSession,
        refreshSessions,
        runningSessionIdsRef
    });

    const running = activeSessionId !== null && runningSessionIds.has(activeSessionId);

    return {
        projects,
        sessions,
        archivedSessions,
        sessionContext,
        sessionPermission,
        contextUsage,
        goal,
        providerContextRevision,
        activeSessionId,
        busy,
        running,
        runningSessionIds,
        ready,
        ...actions,
        send,
        stop,
        submitGoal,
        clearGoal,
        loadSkill
    };
}
