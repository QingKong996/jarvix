// @vitest-environment jsdom

import { act, renderHook } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import { useSessionActions } from "./use-session-actions.ts";

test("archives a session without putting the sidebar into a busy state", async () => {
    const archiveSessionBridge = vi.fn(async () => undefined);
    const setBusy = vi.fn();
    const removeSession = vi.fn();
    const activateSession = vi.fn();
    const releaseSession = vi.fn();
    const refreshArchivedSessions = vi.fn(async () => undefined);
    const bridge = {
        archiveSession: archiveSessionBridge
    } as unknown as JarvixBridge;

    const { result } = renderHook(() => useSessionActions({
        bridge,
        ready: true,
        busy: false,
        setBusy,
        setActiveSessionId: vi.fn(),
        setContextUsage: vi.fn(),
        activeSessionIdRef: { current: "session-1" },
        selectionRevisionRef: { current: 0 },
        activateSession,
        releaseSession,
        updateContextState: vi.fn(),
        updatePermissionState: vi.fn(),
        updateGoalState: vi.fn(),
        updateSessionName: vi.fn(),
        removeSession,
        refreshProjects: vi.fn(async () => undefined),
        refreshSessions: vi.fn(async () => undefined),
        refreshArchivedSessions
    }));

    let archived = false;
    await act(async () => {
        archived = await result.current.archiveSession("session-1");
    });

    expect(archived).toBe(true);
    expect(archiveSessionBridge).toHaveBeenCalledWith("session-1");
    expect(removeSession).toHaveBeenCalledWith("session-1");
    expect(activateSession).toHaveBeenCalledWith(null);
    expect(releaseSession).toHaveBeenCalledWith("session-1");
    expect(refreshArchivedSessions).toHaveBeenCalledOnce();
    expect(setBusy).not.toHaveBeenCalled();
});
