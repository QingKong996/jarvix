import { afterEach, expect, test, vi } from "vitest";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import {
    activateTranscriptSession,
    clearTranscriptSession,
    getCommitted,
    ingest
} from "../components/transcript/state/transcript-store.ts";
import { createPromptActions } from "./prompt-actions.ts";
import { createSessionStore } from "./session-store.ts";

afterEach(() => {
    clearTranscriptSession("session-a");
    clearTranscriptSession("session-b");
});

test("runs requests concurrently when the user switches sessions", async () => {
    const pending = new Map<string, () => void>();
    const request = vi.fn((_question: string, sessionId: string) => (
        new Promise<void>((resolve) => {
            pending.set(sessionId, resolve);
        })
    ));
    const bridge = {
        request,
        listSessions: vi.fn(async () => [])
    } as unknown as JarvixBridge;
    const store = createSessionStore(bridge);
    store.state.setState({ ready: true, activeSessionId: "session-a" });
    store.sessionsWithUserMessages.add("session-a").add("session-b");
    const { send } = createPromptActions(store);

    const first = send("first");
    await vi.waitFor(() => {
        expect(request).toHaveBeenCalledWith("first", "session-a", expect.any(String));
    });

    store.state.setState({ activeSessionId: "session-b" });
    const second = send("second");
    await vi.waitFor(() => {
        expect(request).toHaveBeenCalledWith("second", "session-b", expect.any(String));
    });

    pending.get("session-a")?.();
    pending.get("session-b")?.();
    await Promise.all([first, second]);
    expect(request).toHaveBeenCalledTimes(2);
});

test("can stop a request started by the backend and preserve its interrupted reply", async () => {
    activateTranscriptSession("session-a", []);
    let complete = (): void => undefined;
    const bridge = {
        request: vi.fn(() => new Promise<void>((resolve) => { complete = resolve; })),
        stopRequest: vi.fn(async () => undefined),
        listSessions: vi.fn(async () => [])
    } as unknown as JarvixBridge;
    const store = createSessionStore(bridge);
    store.state.setState({ ready: true, activeSessionId: "session-a" });
    store.setRunning("session-a", true);
    store.sessionsWithUserMessages.add("session-a");
    const { send, stop } = createPromptActions(store);

    const sending = send("question");
    await vi.waitFor(() => expect(bridge.request).toHaveBeenCalled());
    ingest("session-a", [{ type: "text.delta", index: 0, delta: "partial" }]);
    await stop();
    expect(bridge.stopRequest).toHaveBeenCalledWith("session-a");
    expect(store.state.getState().runningSessionIds.has("session-a")).toBe(true);

    ingest("session-a", store.requestEventGate.filter("session-a", [{
        type: "done",
        messageId: "saved-interrupted-reply",
        message: {
            role: "assistant",
            provider: "test",
            model: "test",
            api: "test",
            content: [{ type: "text", text: "partial" }],
            usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
            stopReason: "aborted",
            timestamp: 1
        }
    }]));
    complete();
    await sending;

    expect(getCommitted().at(-1)).toMatchObject({ messageId: "saved-interrupted-reply", reason: "aborted" });
});
