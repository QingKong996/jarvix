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
    beginTurn,
    discardInjectedPrompt,
    failRequest,
    finishRequest,
    injectUserPrompt,
    stopTurn
} from "../components/transcript/state/transcript-store.ts";
import type { RequestEventGate } from "../request-event-gate.ts";

type ActiveRequest = {
    completion: Promise<void>;
    resolveCompletion: () => void;
    stopping: boolean;
};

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
    setSessionRunning: (sessionId: string, running: boolean) => void;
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
        setSessionRunning
    } = options;
    const requestsRef = useRef(new Map<string, ActiveRequest>());
    const creatingSessionRef = useRef(false);

    const beginRequest = useCallback((sessionId: string): ActiveRequest => {
        let resolveCompletion = (): void => undefined;
        const completion = new Promise<void>((resolve) => {
            resolveCompletion = resolve;
        });
        const request: ActiveRequest = { completion, resolveCompletion, stopping: false };
        requestsRef.current.set(sessionId, request);
        setSessionRunning(sessionId, true);
        return request;
    }, [setSessionRunning]);

    const endRequest = useCallback((
        sessionId: string,
        request: ActiveRequest
    ): void => {
        if (requestsRef.current.get(sessionId) === request) {
            requestsRef.current.delete(sessionId);
        }
        setSessionRunning(sessionId, false);
        request.resolveCompletion();
    }, [setSessionRunning]);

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
        const request = requestsRef.current.get(sessionId);
        if (!bridge || !request || request.stopping) {
            return;
        }
        request.stopping = true;
        requestEventGate.pause(sessionId);
        try {
            await bridge.stopRequest(sessionId);
        } catch {
            if (requestsRef.current.get(sessionId) === request) {
                request.stopping = false;
                requestEventGate.cancelPause(sessionId);
            }
        }
    }, [bridge, requestEventGate]);

    const runPrompt = useCallback(async (
        question: string,
        initialSessionId: string | null,
        goalContent?: string
    ): Promise<void> => {
        if (!bridge) {
            return;
        }

        let sessionId = initialSessionId;
        let request: ActiveRequest | null = null;
        const selectionRevision = selectionRevisionRef.current;
        try {
            const shouldAutoName = !sessionId ||
                !hasUserMessagesBySessionRef.current.has(sessionId);
            sessionId = await ensureSession(sessionId, selectionRevision);
            request = beginRequest(sessionId);

            if (goalContent !== undefined) {
                const nextGoal = await bridge.setGoal(sessionId, goalContent);
                if (activeSessionIdRef.current === sessionId) {
                    goalRef.current = nextGoal;
                    setGoal(nextGoal);
                }
            }

            requestEventGate.resume(sessionId);
            const promptId = question.trim().length > 0 ? beginTurn(sessionId, question) : undefined;
            hasUserMessagesBySessionRef.current.add(sessionId);

            const namingPrompt = question.trim() || goalContent;
            if (shouldAutoName && namingPrompt) {
                void bridge.autoNameSession(sessionId, namingPrompt).catch(() => undefined);
            }

            try {
                await bridge.request(question, sessionId, promptId);
            } catch (error) {
                failRequest(sessionId, errorMessage(error));
            }
        } catch (error) {
            failRequest(sessionId, errorMessage(error));
        } finally {
            if (sessionId) {
                if (request?.stopping) {
                    stopTurn(sessionId);
                }
                finishRequest(sessionId);
                if (request) {
                    endRequest(sessionId, request);
                }
            }
            creatingSessionRef.current = false;
            await refreshSessions();
        }
    }, [
        activeSessionIdRef,
        beginRequest,
        bridge,
        endRequest,
        ensureSession,
        goalRef,
        hasUserMessagesBySessionRef,
        refreshSessions,
        requestEventGate,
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
        if (sessionId) {
            const request = requestsRef.current.get(sessionId);
            if (request) {
                if (!normalized) {
                    return;
                }
                const promptId = injectUserPrompt(sessionId, normalized);
                try {
                    if (await bridge.injectPrompt(normalized, sessionId, promptId)) {
                        return;
                    }
                } catch (error) {
                    discardInjectedPrompt(sessionId, promptId);
                    failRequest(sessionId, errorMessage(error));
                    return;
                }
                discardInjectedPrompt(sessionId, promptId);
                await request.completion.catch(() => undefined);
                if (
                    requestsRef.current.has(sessionId) ||
                    activeSessionIdRef.current !== sessionId
                ) {
                    return;
                }
                await runPrompt(normalized, sessionId);
                return;
            }
        }
        if (busy || (!sessionId && creatingSessionRef.current)) {
            return;
        }

        await runPrompt(normalized, sessionId);
    }, [activeSessionIdRef, bridge, busy, goalRef, ready, runPrompt]);

    const submitGoal = useCallback(async (content: string): Promise<void> => {
        const normalized = content.trim();
        if (!normalized || !bridge || !ready || busy) {
            return;
        }
        const sessionId = activeSessionIdRef.current;
        if (
            (sessionId && requestsRef.current.has(sessionId)) ||
            (!sessionId && creatingSessionRef.current)
        ) {
            return;
        }
        await runPrompt("", sessionId, normalized);
    }, [activeSessionIdRef, bridge, busy, ready, runPrompt]);

    const loadSkill = useCallback(async (name: string): Promise<void> => {
        if (!bridge || !ready) {
            throw new Error("Jarvix is not ready");
        }
        const activeSessionId = activeSessionIdRef.current;
        const selectionRevision = selectionRevisionRef.current;
        if (
            busy ||
            (activeSessionId && requestsRef.current.has(activeSessionId)) ||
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
    }, [activeSessionIdRef, bridge, busy, ensureSession, ready, selectionRevisionRef, setBusy]);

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
