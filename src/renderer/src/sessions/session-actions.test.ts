import { expect, test, vi } from "vitest";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import { createSessionActions } from "./session-actions.ts";
import { createSessionStore } from "./session-store.ts";

test("archives a session without putting the sidebar into a busy state", async () => {
    const session = { id: "session-1", name: "Session", createdAt: 1, updatedAt: 1, status: "active" } as const;
    const archivedSession = { ...session, status: "archived", archivedAt: 2 } as const;
    const bridge = {
        archiveSession: vi.fn(async () => undefined),
        releaseSession: vi.fn(async () => true),
        listArchivedSessions: vi.fn(async () => [archivedSession])
    } as unknown as JarvixBridge;
    const store = createSessionStore(bridge);
    store.state.setState({ ready: true, activeSessionId: session.id, sessions: [session] });
    const busyStates: boolean[] = [];
    const unsubscribe = store.state.subscribe(({ busy }) => busyStates.push(busy));

    await expect(createSessionActions(store).archiveSession(session.id)).resolves.toBe(true);
    expect(bridge.archiveSession).toHaveBeenCalledWith(session.id);
    expect(bridge.releaseSession).toHaveBeenCalledWith(session.id);
    expect(store.state.getState()).toMatchObject({
        activeSessionId: null, sessions: [], archivedSessions: [archivedSession], busy: false
    });
    expect(busyStates).not.toContain(true);
    unsubscribe();
});
