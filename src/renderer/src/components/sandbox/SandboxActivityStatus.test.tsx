// @vitest-environment jsdom

import { act, cleanup, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, expect, test, vi } from "vitest";
import { i18n } from "../../../../i18n/index.ts";
import {
    IDLE_SANDBOX_ACTIVITY,
    type SandboxActivity
} from "../../../../protocol/sandbox-activity.ts";
import type { JarvixBridge } from "../../../../protocol/ipc.ts";

let SandboxActivityStatus: typeof import("./SandboxActivityStatus.tsx").SandboxActivityStatus;
let emitActivity: ((activity: SandboxActivity) => void) | null = null;

beforeAll(async () => {
    await i18n.changeLanguage("zh");
    window.jarvix = {
        getSandboxActivity: vi.fn(async () => IDLE_SANDBOX_ACTIVITY),
        onSandboxActivity: vi.fn((listener: (activity: SandboxActivity) => void) => {
            emitActivity = listener;
            return () => {
                emitActivity = null;
            };
        })
    } as unknown as JarvixBridge;
    ({ SandboxActivityStatus } = await import("./SandboxActivityStatus.tsx"));
});

afterEach(() => {
    cleanup();
    vi.useRealTimers();
});

test("shows sandbox prewarm progress only after a delay", () => {
    vi.useFakeTimers();
    render(
        <I18nextProvider i18n={i18n}>
            <SandboxActivityStatus />
        </I18nextProvider>
    );

    act(() => {
        emitActivity?.({
            revision: 1,
            state: "running",
            kind: "prewarm",
            completed: 1,
            total: 2
        });
    });
    act(() => {
        vi.advanceTimersByTime(499);
    });
    expect(screen.queryByTestId("sandbox-activity")).toBeNull();

    act(() => {
        vi.advanceTimersByTime(1);
    });
    expect(screen.getByTestId("sandbox-activity").textContent).toContain(
        "正在预热沙箱 1/2"
    );

    act(() => {
        emitActivity?.({
            revision: 2,
            state: "idle"
        });
    });
    expect(screen.queryByTestId("sandbox-activity")).toBeNull();
});
