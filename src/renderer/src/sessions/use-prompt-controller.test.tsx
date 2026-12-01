// @vitest-environment jsdom

import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import type { JarvixBridge } from "../../../protocol/ipc.ts";
import {
    DEFAULT_PERMISSION_MODE,
    type PermissionMode
} from "../../../protocol/permission.ts";
import type {
    JarvixGoal,
    JarvixSessionContext
} from "../../../protocol/session.ts";
import {
    activateTranscriptSession,
    clearTranscriptSession,
    getCommitted,
    ingest
} from "../components/transcript/state/transcript-store.ts";
import { RequestEventGate } from "../request-event-gate.ts";
import { usePromptController } from "./use-prompt-controller.ts";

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
        setGoal: vi.fn(),
        autoNameSession: vi.fn(async () => ""),
        injectPrompt: vi.fn(),
        stopRequest: vi.fn()
    } as unknown as JarvixBridge;
    const setSessionRunning = vi.fn();
    const activeSessionIdRef = { current: "session-a" as string | null };
    const goalRef = { current: null as JarvixGoal | null };
    const hasUserMessagesBySessionRef = {
        current: new Set(["session-a", "session-b"])
    };
    const sessionContextRef = { current: {} as JarvixSessionContext };
    const sessionPermissionRef = {
        current: DEFAULT_PERMISSION_MODE as PermissionMode
    };
    const requestEventGate = new RequestEventGate();

    const { result } = renderHook(() => usePromptController({
        bridge,
        ready: true,
        busy: false,
        setBusy: vi.fn(),
        activeSessionIdRef,
        selectionRevisionRef: { current: 0 },
        sessionContextRef,
        sessionPermissionRef,
        goalRef,
        setGoal: vi.fn(),
        hasUserMessagesBySessionRef,
        requestEventGate,
        activateSession: vi.fn(),
        refreshSessions: vi.fn(async () => undefined),
        setSessionRunning
    }));

    act(() => {
        void result.current.send("first");
    });
    await waitFor(() => {
        expect(request).toHaveBeenCalledWith("first", "session-a", expect.any(String));
    });

    activeSessionIdRef.current = "session-b";
    act(() => {
        void result.current.send("second");
    });
    await waitFor(() => {
        expect(request).toHaveBeenCalledWith("second", "session-b", expect.any(String));
    });

    expect(setSessionRunning).toHaveBeenCalledWith("session-a", true);
    expect(setSessionRunning).toHaveBeenCalledWith("session-b", true);

    await act(async () => {
        pending.get("session-a")?.();
        pending.get("session-b")?.();
    });

    await waitFor(() => {
        expect(setSessionRunning).toHaveBeenCalledWith("session-a", false);
        expect(setSessionRunning).toHaveBeenCalledWith("session-b", false);
    });
});

test("keeps the request running until a stopped reply can be committed for branching", async () => {
    activateTranscriptSession("session-a", []);
    let complete = (): void => undefined;
    const bridge = {
        request: vi.fn(() => new Promise<void>((resolve) => { complete = resolve; })),
        stopRequest: vi.fn(async () => undefined)
    } as unknown as JarvixBridge;
    const setSessionRunning = vi.fn();
    const requestEventGate = new RequestEventGate();
    const { result } = renderHook(() => usePromptController({
        bridge,
        ready: true,
        busy: false,
        setBusy: vi.fn(),
        activeSessionIdRef: { current: "session-a" },
        selectionRevisionRef: { current: 0 },
        sessionContextRef: { current: {} },
        sessionPermissionRef: { current: DEFAULT_PERMISSION_MODE },
        goalRef: { current: null },
        setGoal: vi.fn(),
        hasUserMessagesBySessionRef: { current: new Set(["session-a"]) },
        requestEventGate,
        activateSession: vi.fn(),
        refreshSessions: vi.fn(async () => undefined),
        setSessionRunning
    }));

    const sending = result.current.send("question");
    await waitFor(() => expect(bridge.request).toHaveBeenCalled());
    ingest("session-a", [{ type: "text.delta", index: 0, delta: "partial" }]);
    await result.current.stop();
    expect(bridge.stopRequest).toHaveBeenCalledWith("session-a");
    expect(setSessionRunning.mock.calls).toEqual([["session-a", true]]);

    ingest("session-a", requestEventGate.filter("session-a", [{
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
    expect(setSessionRunning.mock.calls).toEqual([["session-a", true], ["session-a", false]]);
});
