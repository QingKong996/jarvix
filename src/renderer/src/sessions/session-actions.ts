import type { JarvixBridge } from "../../../protocol/ipc.ts";
import type { PermissionMode } from "../../../protocol/permission.ts";
import type { JarvixSessionContext, SessionMessageSelection } from "../../../protocol/session.ts";
import { clearBackgroundTasks } from "../background-tasks/store.ts";
import { clearTranscriptSession } from "../components/transcript/state/transcript-store.ts";
import { clearPermissionReviews } from "../permission-reviews/store.ts";
import type { SessionStore } from "./session-store.ts";

export function createSessionActions(store: SessionStore) {
    const { bridge, state: { getState, setState }, activateSession, releaseSession } = store;
    const archiving = new Set<string>();

    async function whileBusy<T>(action: (bridge: JarvixBridge) => Promise<T>): Promise<T | undefined> {
        const { busy, ready } = getState();
        if (!bridge || !ready || busy) return;
        setState({ busy: true });
        try {
            return await action(bridge);
        } finally {
            setState({ busy: false });
        }
    }

    async function runAction(action: (bridge: JarvixBridge) => Promise<void>): Promise<boolean> {
        return await whileBusy(async (bridge) => {
            await action(bridge);
            return true;
        }).catch(() => false) ?? false;
    }

    function clearSelection(id: string): void {
        if (getState().activeSessionId === id) {
            store.selectionRevision += 1;
            activateSession(null);
        }
    }

    async function refreshSessionLists(): Promise<void> {
        await Promise.all([store.refreshSessions(), store.refreshArchivedSessions()]);
    }

    return {
        startNewSession(projectId?: string | null): void {
            const { activeSessionId, ready, busy } = getState();
            if (!bridge || !ready || busy) return;
            store.selectionRevision += 1;
            activateSession(null, projectId ? { projectId } : {});
            releaseSession(activeSessionId);
        },
        async createProject(name: string, workingDirectories: string[]) {
            return await whileBusy(async (bridge) => {
                const project = await bridge.createProject(name, workingDirectories);
                await store.refreshProjects();
                return project;
            }) ?? null;
        },
        async moveSessionToProject(id: string, projectId: string | null, orderedIds: string[]): Promise<void> {
            await runAction(async (bridge) => {
                const sessionContext = await bridge.updateSessionContext(id, projectId ? { projectId } : {});
                if (getState().activeSessionId === id) setState({ sessionContext });
                await bridge.reorderSessions(orderedIds);
                await store.refreshSessions();
            });
        },
        reorderProjects: (ids: string[]) => runAction(async (bridge) => {
            await bridge.reorderProjects(ids);
            await store.refreshProjects();
        }),
        reorderSessions: (ids: string[]) => runAction(async (bridge) => {
            await bridge.reorderSessions(ids);
            await store.refreshSessions();
        }),
        async updateSessionContext(context: JarvixSessionContext): Promise<void> {
            const { activeSessionId, ready, busy } = getState();
            if (!bridge || !ready || busy) return;
            if (!activeSessionId) {
                setState({ sessionContext: context });
                return;
            }
            await whileBusy(async (bridge) => {
                const sessionContext = await bridge.updateSessionContext(activeSessionId, context);
                if (getState().activeSessionId === activeSessionId) setState({ sessionContext });
                await store.refreshSessions();
            });
        },
        async updateSessionPermission(permission: PermissionMode): Promise<void> {
            const { activeSessionId, ready } = getState();
            if (!bridge || !ready) return;
            const sessionPermission = activeSessionId ? await bridge.setPermission(activeSessionId, permission) : permission;
            if (getState().activeSessionId === activeSessionId) setState({ sessionPermission });
        },
        renameSession: (id: string, name: string) => runAction(async (bridge) => {
            store.renameSession(id, await bridge.renameSession(id, name));
        }),
        autoNameSession: (id: string) => runAction(async (bridge) => {
            store.renameSession(id, await bridge.autoNameSession(id));
        }),
        async archiveSession(id: string): Promise<boolean> {
            const { busy, ready } = getState();
            if (!bridge || !ready || busy || archiving.has(id)) return false;
            archiving.add(id);
            try {
                await bridge.archiveSession(id);
                store.removeSession(id);
                clearSelection(id);
                releaseSession(id);
                clearTranscriptSession(id);
                await store.refreshArchivedSessions();
                return true;
            } catch {
                return false;
            } finally {
                archiving.delete(id);
            }
        },
        unarchiveSession: (id: string) => runAction(async (bridge) => {
            await bridge.unarchiveSession(id);
            await refreshSessionLists();
        }),
        deleteSession: (id: string) => runAction(async (bridge) => {
            await bridge.deleteSession(id);
            clearBackgroundTasks(id);
            clearPermissionReviews(id);
            clearSelection(id);
            clearTranscriptSession(id);
            await refreshSessionLists();
        }),
        async selectSession(id: string): Promise<void> {
            const { activeSessionId, ready } = getState();
            if (!bridge || !ready) return;
            const revision = ++store.selectionRevision;
            if (id === activeSessionId) return;
            const session = await bridge.openSession(id).catch(() => null);
            if (!session) return;
            if (revision === store.selectionRevision) {
                activateSession(session);
                releaseSession(activeSessionId);
            } else if (getState().activeSessionId !== id) {
                releaseSession(id);
            }
        },
        async forkSession(id: string, selection: SessionMessageSelection): Promise<boolean> {
            if (getState().activeSessionId !== id) return false;
            return runAction(async (bridge) => {
                const revision = ++store.selectionRevision;
                const child = await bridge.forkSession(id, selection);
                if (revision === store.selectionRevision) {
                    activateSession(child);
                    releaseSession(id);
                } else if (getState().activeSessionId !== child.meta.id) {
                    releaseSession(child.meta.id);
                }
                await store.refreshSessions();
            });
        }
    };
}
