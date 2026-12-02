import {
    useCallback,
    useRef,
    type Dispatch,
    type RefObject,
    type SetStateAction
} from "react";
import type { JarvixContextUsage } from "../../../protocol/context-usage.ts";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import {
    DEFAULT_PERMISSION_MODE,
    type PermissionMode
} from "../../../protocol/permission.ts";
import type { JarvixProject } from "../../../protocol/project.ts";
import type {
    JarvixGoal,
    JarvixSession,
    JarvixSessionContext,
    SessionMessageSelection
} from "../../../protocol/session.ts";
import { clearBackgroundTasks } from "../background-tasks/store.ts";
import {
    activateTranscriptSession,
    clearTranscriptSession
} from "../components/transcript/state/transcript-store.ts";
import { clearPermissionReviews } from "../permission-reviews/store.ts";

export type SessionActionsOptions = {
    bridge: JarvixBridge | undefined;
    ready: boolean;
    busy: boolean;
    setBusy: Dispatch<SetStateAction<boolean>>;
    setActiveSessionId: Dispatch<SetStateAction<string | null>>;
    setContextUsage: Dispatch<SetStateAction<JarvixContextUsage | null>>;
    activeSessionIdRef: RefObject<string | null>;
    selectionRevisionRef: RefObject<number>;
    activateSession: (session: JarvixSession | null) => void;
    releaseSession: (sessionId: string | null) => void;
    updateContextState: (context: JarvixSessionContext) => void;
    updatePermissionState: (permission: PermissionMode) => void;
    updateGoalState: (goal: JarvixGoal | null) => void;
    updateSessionName: (sessionId: string, name: string) => void;
    removeSession: (sessionId: string) => void;
    refreshProjects: () => Promise<void>;
    refreshSessions: () => Promise<void>;
    refreshArchivedSessions: () => Promise<void>;
};

export function useSessionActions(options: SessionActionsOptions) {
    const {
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
        updatePermissionState,
        updateGoalState,
        updateSessionName,
        removeSession,
        refreshProjects,
        refreshSessions,
        refreshArchivedSessions
    } = options;
    const archivingSessionIdsRef = useRef(new Set<string>());

    const startNewSession = useCallback((projectId?: string | null): void => {
        if (!bridge || !ready || busy) {
            return;
        }
        const previousSessionId = activeSessionIdRef.current;
        selectionRevisionRef.current += 1;
        activeSessionIdRef.current = null;
        setActiveSessionId(null);
        updateContextState(projectId ? { projectId } : {});
        updatePermissionState(DEFAULT_PERMISSION_MODE);
        updateGoalState(null);
        setContextUsage(null);
        activateTranscriptSession(null, []);
        releaseSession(previousSessionId);
    }, [
        activeSessionIdRef,
        bridge,
        busy,
        ready,
        releaseSession,
        setActiveSessionId,
        setContextUsage,
        updateContextState,
        updateGoalState,
        updatePermissionState
    ]);

    const createProject = useCallback(async (
        name: string,
        workingDirectories: string[]
    ): Promise<JarvixProject | null> => {
        if (!bridge || !ready || busy) {
            return null;
        }
        setBusy(true);
        try {
            const project = await bridge.createProject(name, workingDirectories);
            await refreshProjects();
            return project;
        } finally {
            setBusy(false);
        }
    }, [bridge, busy, ready, refreshProjects, setBusy]);

    const moveSessionToProject = useCallback(async (
        sessionId: string,
        projectId: string | null,
        orderedSessionIds: string[]
    ): Promise<void> => {
        if (!bridge || !ready || busy) {
            return;
        }
        setBusy(true);
        try {
            const context: JarvixSessionContext = projectId ? { projectId } : {};
            const updated = await bridge.updateSessionContext(sessionId, context);
            if (activeSessionIdRef.current === sessionId) {
                updateContextState(updated);
            }
            await bridge.reorderSessions(orderedSessionIds);
            await refreshSessions();
        } catch {
            return;
        } finally {
            setBusy(false);
        }
    }, [
        activeSessionIdRef,
        bridge,
        busy,
        ready,
        refreshSessions,
        setBusy,
        updateContextState
    ]);

    const reorderProjects = useCallback(async (
        projectIds: string[]
    ): Promise<boolean> => {
        if (!bridge || !ready || busy) {
            return false;
        }
        setBusy(true);
        try {
            await bridge.reorderProjects(projectIds);
            await refreshProjects();
            return true;
        } catch {
            return false;
        } finally {
            setBusy(false);
        }
    }, [bridge, busy, ready, refreshProjects, setBusy]);

    const reorderSessions = useCallback(async (
        sessionIds: string[]
    ): Promise<boolean> => {
        if (!bridge || !ready || busy) {
            return false;
        }
        setBusy(true);
        try {
            await bridge.reorderSessions(sessionIds);
            await refreshSessions();
            return true;
        } catch {
            return false;
        } finally {
            setBusy(false);
        }
    }, [bridge, busy, ready, refreshSessions, setBusy]);

    const updateSessionContext = useCallback(async (
        context: JarvixSessionContext
    ): Promise<void> => {
        if (!bridge || !ready || busy) {
            return;
        }
        const sessionId = activeSessionIdRef.current;
        if (!sessionId) {
            updateContextState(context);
            return;
        }

        setBusy(true);
        try {
            const updated = await bridge.updateSessionContext(sessionId, context);
            if (activeSessionIdRef.current === sessionId) {
                updateContextState(updated);
            }
            await refreshSessions();
        } finally {
            setBusy(false);
        }
    }, [
        activeSessionIdRef,
        bridge,
        busy,
        ready,
        refreshSessions,
        setBusy,
        updateContextState
    ]);

    const updateSessionPermission = useCallback(async (
        permission: PermissionMode
    ): Promise<void> => {
        if (!bridge || !ready) {
            return;
        }
        const sessionId = activeSessionIdRef.current;
        if (!sessionId) {
            updatePermissionState(permission);
            return;
        }

        const updated = await bridge.setPermission(sessionId, permission);
        if (activeSessionIdRef.current === sessionId) {
            updatePermissionState(updated);
        }
    }, [
        activeSessionIdRef,
        bridge,
        ready,
        updatePermissionState
    ]);

    const renameSession = useCallback(async (
        sessionId: string,
        name: string
    ): Promise<boolean> => {
        if (!bridge || !ready || busy) {
            return false;
        }
        setBusy(true);
        try {
            const renamed = await bridge.renameSession(sessionId, name);
            updateSessionName(sessionId, renamed);
            return true;
        } catch {
            return false;
        } finally {
            setBusy(false);
        }
    }, [bridge, busy, ready, setBusy, updateSessionName]);

    const autoNameSession = useCallback(async (sessionId: string): Promise<boolean> => {
        if (!bridge || !ready || busy) {
            return false;
        }
        setBusy(true);
        try {
            const name = await bridge.autoNameSession(sessionId);
            updateSessionName(sessionId, name);
            return true;
        } catch {
            return false;
        } finally {
            setBusy(false);
        }
    }, [bridge, busy, ready, setBusy, updateSessionName]);

    const archiveSession = useCallback(async (sessionId: string): Promise<boolean> => {
        if (
            !bridge ||
            !ready ||
            busy ||
            archivingSessionIdsRef.current.has(sessionId)
        ) {
            return false;
        }
        archivingSessionIdsRef.current.add(sessionId);
        try {
            await bridge.archiveSession(sessionId);
            removeSession(sessionId);
            if (activeSessionIdRef.current === sessionId) {
                selectionRevisionRef.current += 1;
                activateSession(null);
            }
            releaseSession(sessionId);
            clearTranscriptSession(sessionId);
            await refreshArchivedSessions();
            return true;
        } catch {
            return false;
        } finally {
            archivingSessionIdsRef.current.delete(sessionId);
        }
    }, [
        activateSession,
        activeSessionIdRef,
        bridge,
        busy,
        ready,
        refreshArchivedSessions,
        releaseSession,
        removeSession
    ]);

    const unarchiveSession = useCallback(async (sessionId: string): Promise<boolean> => {
        if (!bridge || !ready || busy) {
            return false;
        }
        setBusy(true);
        try {
            await bridge.unarchiveSession(sessionId);
            await Promise.all([refreshSessions(), refreshArchivedSessions()]);
            return true;
        } catch {
            return false;
        } finally {
            setBusy(false);
        }
    }, [
        bridge,
        busy,
        ready,
        refreshArchivedSessions,
        refreshSessions,
        setBusy
    ]);

    const deleteSession = useCallback(async (sessionId: string): Promise<boolean> => {
        if (!bridge || !ready || busy) {
            return false;
        }
        setBusy(true);
        try {
            await bridge.deleteSession(sessionId);
            clearBackgroundTasks(sessionId);
            clearPermissionReviews(sessionId);
            if (activeSessionIdRef.current === sessionId) {
                selectionRevisionRef.current += 1;
                activateSession(null);
            }
            clearTranscriptSession(sessionId);
            await Promise.all([refreshSessions(), refreshArchivedSessions()]);
            return true;
        } catch {
            return false;
        } finally {
            setBusy(false);
        }
    }, [
        activateSession,
        activeSessionIdRef,
        bridge,
        busy,
        ready,
        refreshArchivedSessions,
        refreshSessions,
        setBusy
    ]);

    const selectSession = useCallback(async (sessionId: string): Promise<void> => {
        if (!bridge || !ready) {
            return;
        }
        const revision = ++selectionRevisionRef.current;
        if (sessionId === activeSessionIdRef.current) {
            return;
        }
        try {
            const previousSessionId = activeSessionIdRef.current;
            const session = await bridge.openSession(sessionId);
            if (!session) {
                return;
            }
            if (revision !== selectionRevisionRef.current) {
                releaseSession(sessionId);
                return;
            }
            activateSession(session);
            releaseSession(previousSessionId);
        } catch {
            return;
        }
    }, [
        activateSession,
        activeSessionIdRef,
        bridge,
        ready,
        releaseSession,
        selectionRevisionRef
    ]);

    const forkSession = useCallback(async (
        sessionId: string,
        selection: SessionMessageSelection
    ): Promise<boolean> => {
        if (!bridge || !ready || busy || sessionId !== activeSessionIdRef.current) {
            return false;
        }
        const revision = ++selectionRevisionRef.current;
        setBusy(true);
        try {
            const child = await bridge.forkSession(sessionId, selection);
            if (revision === selectionRevisionRef.current) {
                activateSession(child);
                releaseSession(sessionId);
            } else if (activeSessionIdRef.current !== child.meta.id) {
                releaseSession(child.meta.id);
            }
            await refreshSessions();
            return true;
        } catch {
            return false;
        } finally {
            setBusy(false);
        }
    }, [
        activateSession,
        activeSessionIdRef,
        bridge,
        busy,
        ready,
        refreshSessions,
        releaseSession,
        selectionRevisionRef,
        setBusy
    ]);

    return {
        createProject,
        reorderProjects,
        reorderSessions,
        startNewSession,
        updateSessionContext,
        updateSessionPermission,
        renameSession,
        autoNameSession,
        archiveSession,
        unarchiveSession,
        deleteSession,
        moveSessionToProject,
        selectSession,
        forkSession
    };
}
