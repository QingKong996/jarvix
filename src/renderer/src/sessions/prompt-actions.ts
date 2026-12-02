import type { JarvixBridge } from "../../../protocol/ipc.ts";
import { discardInjectedPrompt, failRequest, injectUserPrompt } from "../components/transcript/state/transcript-store.ts";
import type { SessionStore } from "./session-store.ts";

export function createPromptActions(store: SessionStore) {
    const { bridge, state: { getState, setState }, requestEventGate, sessionsWithUserMessages } = store;
    let creatingSession = false;
    const stopping = new Set<string>();

    async function ensureSession(bridge: JarvixBridge, id: string | null): Promise<string> {
        if (id) return id;
        const { sessionContext, sessionPermission } = getState();
        const revision = store.selectionRevision;
        creatingSession = true;
        try {
            const created = await bridge.createSession(sessionContext, sessionPermission);
            await store.refreshSessions();
            if (revision === store.selectionRevision) store.activateSession(created);
            return created.meta.id;
        } finally {
            creatingSession = false;
        }
    }

    async function stopRequest(id: string): Promise<void> {
        if (!bridge || !getState().runningSessionIds.has(id) || stopping.has(id)) return;
        stopping.add(id);
        requestEventGate.pause(id);
        try {
            await bridge.stopRequest(id);
        } catch {
            requestEventGate.cancelPause(id);
        } finally {
            stopping.delete(id);
        }
    }

    async function runPrompt(bridge: JarvixBridge, question: string, id: string | null, goalContent?: string): Promise<void> {
        let sessionId = id;
        let promptId: string | undefined;
        try {
            const shouldAutoName = !id || !sessionsWithUserMessages.has(id);
            sessionId = await ensureSession(bridge, id);
            if (goalContent !== undefined) {
                const goal = await bridge.setGoal(sessionId, goalContent);
                if (getState().activeSessionId === sessionId) setState({ goal });
            }
            if (question) promptId = injectUserPrompt(sessionId, question);
            sessionsWithUserMessages.add(sessionId);
            const namingPrompt = question || goalContent;
            if (shouldAutoName && namingPrompt) {
                void bridge.autoNameSession(sessionId, namingPrompt).catch(() => undefined);
            }
            await bridge.request(question, sessionId, promptId);
        } catch (error) {
            if (sessionId && promptId) discardInjectedPrompt(sessionId, promptId);
            failRequest(sessionId, error instanceof Error ? error.message : String(error));
        } finally {
            await store.refreshSessions();
        }
    }

    return {
        async send(question: string): Promise<void> {
            const prompt = question.trim();
            const { activeSessionId, ready, busy, goal, runningSessionIds } = getState();
            if (!bridge || !ready || busy || (!activeSessionId && creatingSession)) return;
            if (!prompt && (
                !goal || goal.status === "completed" || (activeSessionId && runningSessionIds.has(activeSessionId))
            )) return;
            await runPrompt(bridge, prompt, activeSessionId);
        },
        async submitGoal(content: string): Promise<void> {
            const goal = content.trim();
            const { activeSessionId, ready, busy, runningSessionIds } = getState();
            if (!goal || !bridge || !ready || busy) return;
            if (activeSessionId ? runningSessionIds.has(activeSessionId) : creatingSession) return;
            await runPrompt(bridge, "", activeSessionId, goal);
        },
        async loadSkill(name: string): Promise<void> {
            const { activeSessionId, ready, busy, runningSessionIds } = getState();
            if (!bridge || !ready) throw new Error("Jarvix is not ready");
            if (busy || (activeSessionId ? runningSessionIds.has(activeSessionId) : creatingSession)) {
                throw new Error("Wait for the active request to finish");
            }
            setState({ busy: true });
            try {
                await bridge.loadSkill(await ensureSession(bridge, activeSessionId), name);
            } finally {
                setState({ busy: false });
            }
        },
        async stop(): Promise<void> {
            const { activeSessionId } = getState();
            if (activeSessionId) await stopRequest(activeSessionId);
        },
        async clearGoal(): Promise<void> {
            const { activeSessionId } = getState();
            if (!bridge || !activeSessionId) {
                setState({ goal: null });
                return;
            }
            await stopRequest(activeSessionId);
            try {
                await bridge.clearGoal(activeSessionId);
            } catch {
                return;
            }
            if (getState().activeSessionId === activeSessionId) setState({ goal: null });
            await store.refreshSessions();
        }
    };
}
