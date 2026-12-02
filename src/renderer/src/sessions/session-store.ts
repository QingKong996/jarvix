import { createStore } from "zustand/vanilla";
import type { JarvixContextUsage } from "../../../protocol/context-usage.ts";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import { DEFAULT_PERMISSION_MODE, type PermissionMode } from "../../../protocol/permission.ts";
import type { JarvixProject } from "../../../protocol/project.ts";
import {
    sessionContextFrom,
    type JarvixGoal,
    type JarvixSession,
    type JarvixSessionContext,
    type JarvixSessionSummary
} from "../../../protocol/session.ts";
import { activateTranscriptSession } from "../components/transcript/state/transcript-store.ts";
import { RequestEventGate } from "../request-event-gate.ts";

type SessionState = {
    projects: JarvixProject[];
    sessions: JarvixSessionSummary[];
    archivedSessions: JarvixSessionSummary[];
    activeSessionId: string | null;
    sessionContext: JarvixSessionContext;
    sessionPermission: PermissionMode;
    goal: JarvixGoal | null;
    contextUsage: JarvixContextUsage | null;
    providerContextRevision: number;
    runningSessionIds: ReadonlySet<string>;
    busy: boolean;
    ready: boolean;
};

export function createSessionStore(bridge: JarvixBridge | undefined) {
    const state = createStore<SessionState>()(() => ({
        projects: [], sessions: [], archivedSessions: [], activeSessionId: null,
        sessionContext: {}, sessionPermission: DEFAULT_PERMISSION_MODE, goal: null,
        contextUsage: null, providerContextRevision: 0, runningSessionIds: new Set(),
        busy: false, ready: false
    }));
    const { getState, setState } = state;
    const sessionsWithUserMessages = new Set<string>();
    let sessionsRevision = 0;
    let archivedRevision = 0;

    return {
        state,
        bridge,
        sessionsWithUserMessages,
        requestEventGate: new RequestEventGate(),
        selectionRevision: 0,
        activateSession(session: JarvixSession | null, draftContext: JarvixSessionContext = {}): void {
            const id = session?.meta.id ?? null;
            if (id && session?.messages.some((message) => message.role === "user" && message.context === undefined)) {
                sessionsWithUserMessages.add(id);
            }
            activateTranscriptSession(id, session?.messages ?? [], session?.messageIds);
            setState({
                activeSessionId: id,
                sessionContext: session ? sessionContextFrom(session.meta) : draftContext,
                sessionPermission: session?.meta.permission ?? DEFAULT_PERMISSION_MODE,
                goal: session?.meta.goal ?? null,
                contextUsage: session?.contextUsage ?? null
            });
        },
        releaseSession(id: string | null): void {
            if (id) void bridge?.releaseSession(id).catch(() => undefined);
        },
        renameSession(id: string, name: string): void {
            setState(({ sessions }) => ({
                sessions: sessions.map((session) => session.id === id ? { ...session, name } : session)
            }));
        },
        removeSession(id: string): void {
            sessionsRevision += 1;
            setState(({ sessions }) => ({ sessions: sessions.filter((session) => session.id !== id) }));
        },
        setRunning(id: string, running: boolean): void {
            const { runningSessionIds } = getState();
            if (runningSessionIds.has(id) === running) return;
            const next = new Set(runningSessionIds);
            if (running) next.add(id);
            else next.delete(id);
            setState({ runningSessionIds: next });
        },
        async refreshProjects(): Promise<void> {
            const projects = await bridge?.listProjects().catch(() => undefined);
            if (projects) setState({ projects });
        },
        async refreshSessions(): Promise<void> {
            const revision = ++sessionsRevision;
            const sessions = await bridge?.listSessions().catch(() => undefined);
            if (sessions && revision === sessionsRevision) {
                const names = new Map(getState().sessions.map(({ id, name }) => [id, name]));
                setState({ sessions: sessions.map((session) => {
                    const name = names.get(session.id);
                    return name === undefined || name === session.name ? session : { ...session, name };
                }) });
            }
        },
        async refreshArchivedSessions(): Promise<void> {
            const revision = ++archivedRevision;
            const archivedSessions = await bridge?.listArchivedSessions().catch(() => undefined);
            if (archivedSessions && revision === archivedRevision) setState({ archivedSessions });
        }
    };
}

export type SessionStore = ReturnType<typeof createSessionStore>;
