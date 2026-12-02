import {
    useCallback,
    useRef,
    type Dispatch,
    type RefObject,
    type SetStateAction
} from "react";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import type { PermissionMode } from "../../../protocol/permission.ts";
import type {
    JarvixGoal,
    JarvixSession,
    JarvixSessionContext
} from "../../../protocol/session.ts";
import {
    discardInjectedPrompt,
    failRequest,
    injectUserPrompt
} from "../components/transcript/state/transcript-store.ts";
import type { RequestEventGate } from "../request-event-gate.ts";

export type PromptControllerOptions = {
    bridge: JarvixBridge | undefined;
    ready: boolean;
    busy: boolean;
    setBusy: Dispatch<SetStateAction<boolean>>;
    activeSessionIdRef: RefObject<string | null>;
    selectionRevisionRef: RefObject<number>;
    sessionContextRef: RefObject<JarvixSessionContext>;
    sessionPermissionRef: RefObject<PermissionMode>;
    goalRef: RefObject<JarvixGoal | null>;
    setGoal: (goal: JarvixGoal | null) => void;
    hasUserMessagesBySessionRef: RefObject<Set<string>>;
    requestEventGate: RequestEventGate;
    activateSession: (session: JarvixSession | null) => void;
    refreshSessions: () => Promise<void>;
    runningSessionIdsRef: RefObject<ReadonlySet<string>>;
};

export function usePromptController(options: PromptControllerOptions) {
    const {
        bridge,
        ready,
        busy,
        setBusy,
        activeSessionIdRef,
        selectionRevisionRef,
        sessionContextRef,
        sessionPermissionRef,
        goalRef,
        setGoal,
        hasUserMessagesBySessionRef,
        requestEventGate,
        activateSession,
        refreshSessions,
        runningSessionIdsRef
    } = options;
    const creatingSessionRef = useRef(false);
    const stoppingRef = useRef(new Set<string>());

    const ensureSession = useCallback(async (
        initialSessionId: string | null,
        selectionRevision: number
    ): Promise<string> => {
        if (initialSessionId || !bridge) {
            return initialSessionId ?? "";
        }
        creatingSessionRef.current = true;
        const created = await bridge.createSession(
            sessionContextRef.current,
            sessionPermissionRef.current
        );
        await refreshSessions();
        if (selectionRevision === selectionRevisionRef.current) {
            activateSession(created);
        }
        return created.meta.id;
    }, [
        activateSession,
        bridge,
        refreshSessions,
        selectionRevisionRef,
        sessionContextRef,
        sessionPermissionRef
    ]);

    const stopActiveRequest = useCallback(async (sessionId: string): Promise<void> => {
        if (!bridge || !runningSessionIdsRef.current.has(sessionId) || stoppingRef.current.has(sessionId)) {
            return;
        }
        stoppingRef.current.add(sessionId);
        requestEventGate.pause(sessionId);
        try {
            await bridge.stopRequest(sessionId);
        } catch {
            requestEventGate.cancelPause(sessionId);
        } finally {
            stoppingRef.current.delete(sessionId);
        }
    }, [bridge, requestEventGate, runningSessionIdsRef]);

    const runPrompt = useCallback(async (
        question: string,
        initialSessionId: string | null,
        goalContent?: string
    ): Promise<void> => {
        if (!bridge) {
            return;
        }

        let sessionId = initialSessionId;
        let promptId: string | undefined;
        const selectionRevision = selectionRevisionRef.current;
        try {
            const shouldAutoName = !sessionId ||
                !hasUserMessagesBySessionRef.current.has(sessionId);
            sessionId = await ensureSession(sessionId, selectionRevision);

            if (goalContent !== undefined) {
                const nextGoal = await bridge.setGoal(sessionId, goalContent);
                if (activeSessionIdRef.current === sessionId) {
                    goalRef.current = nextGoal;
                    setGoal(nextGoal);
                }
            }

            promptId = question.trim().length > 0 ? injectUserPrompt(sessionId, question) : undefined;
            hasUserMessagesBySessionRef.current.add(sessionId);

            const namingPrompt = question.trim() || goalContent;
            if (shouldAutoName && namingPrompt) {
                void bridge.autoNameSession(sessionId, namingPrompt).catch(() => undefined);
            }

            await bridge.request(question, sessionId, promptId);
        } catch (error) {
            if (sessionId && promptId) {
                discardInjectedPrompt(sessionId, promptId);
            }
            failRequest(sessionId, errorMessage(error));
        } finally {
            creatingSessionRef.current = false;
            await refreshSessions();
        }
    }, [
        activeSessionIdRef,
        bridge,
        ensureSession,
        goalRef,
        hasUserMessagesBySessionRef,
        refreshSessions,
        selectionRevisionRef,
        setGoal
    ]);

    const send = useCallback(async (question: string): Promise<void> => {
        const normalized = question.trim();
        const goal = goalRef.current;
        if ((!normalized && (!goal || goal.status === "completed")) || !bridge || !ready) {
            return;
        }

        const sessionId = activeSessionIdRef.current;
        if (sessionId && !normalized && runningSessionIdsRef.current.has(sessionId)) {
            return;
        }
        if (busy || (!sessionId && creatingSessionRef.current)) {
            return;
        }

        await runPrompt(normalized, sessionId);
    }, [activeSessionIdRef, bridge, busy, goalRef, ready, runningSessionIdsRef, runPrompt]);

    const submitGoal = useCallback(async (content: string): Promise<void> => {
        const normalized = content.trim();
        if (!normalized || !bridge || !ready || busy) {
            return;
        }
        const sessionId = activeSessionIdRef.current;
        if (
            (sessionId && runningSessionIdsRef.current.has(sessionId)) ||
            (!sessionId && creatingSessionRef.current)
        ) {
            return;
        }
        await runPrompt("", sessionId, normalized);
    }, [activeSessionIdRef, bridge, busy, ready, runningSessionIdsRef, runPrompt]);

    const loadSkill = useCallback(async (name: string): Promise<void> => {
        if (!bridge || !ready) {
            throw new Error("Jarvix is not ready");
        }
        const activeSessionId = activeSessionIdRef.current;
        const selectionRevision = selectionRevisionRef.current;
        if (
            busy ||
            (activeSessionId && runningSessionIdsRef.current.has(activeSessionId)) ||
            (!activeSessionId && creatingSessionRef.current)
        ) {
            throw new Error("Wait for the active request to finish");
        }

        setBusy(true);
        try {
            const sessionId = await ensureSession(activeSessionId, selectionRevision);
            await bridge.loadSkill(sessionId, name);
        } finally {
            creatingSessionRef.current = false;
            setBusy(false);
        }
    }, [activeSessionIdRef, bridge, busy, ensureSession, ready, runningSessionIdsRef, selectionRevisionRef, setBusy]);

    const stop = useCallback(async (): Promise<void> => {
        const sessionId = activeSessionIdRef.current;
        if (!sessionId) {
            return;
        }
        await stopActiveRequest(sessionId);
    }, [activeSessionIdRef, stopActiveRequest]);

    const clearGoal = useCallback(async (): Promise<void> => {
        const sessionId = activeSessionIdRef.current;
        if (!bridge || !sessionId) {
            goalRef.current = null;
            setGoal(null);
            return;
        }

        await stopActiveRequest(sessionId);
        try {
            await bridge.clearGoal(sessionId);
        } catch {
            return;
        }
        if (activeSessionIdRef.current === sessionId) {
            goalRef.current = null;
            setGoal(null);
        }
        await refreshSessions();
    }, [activeSessionIdRef, bridge, goalRef, refreshSessions, setGoal, stopActiveRequest]);

    return { send, stop, submitGoal, clearGoal, loadSkill };
}

function errorMessage(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
}
