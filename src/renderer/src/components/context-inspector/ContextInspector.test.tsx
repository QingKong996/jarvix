// @vitest-environment jsdom

import {
    cleanup,
    render,
    screen,
    waitFor,
    within
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, expect, test, vi } from "vitest";
import { i18n } from "../../../../i18n/index.ts";
import type { JarvixBridge } from "../../../../protocol/ipc.ts";
import { ContextInspector } from "./ContextInspector.tsx";

beforeAll(async () => {
    await i18n.changeLanguage("zh");
});

afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
});

test("refreshes request performance along with the current session context", async () => {
    const getProviderContext = vi.fn<JarvixBridge["getProviderContext"]>()
        .mockResolvedValueOnce({ systemPrompt: "", messages: [] })
        .mockResolvedValueOnce({
            systemPrompt: "",
            messages: [],
            performance: {
                requests: 4,
                completed: 3,
                latestTokensPerSecond: 30,
                averageTokensPerSecond: 60,
                latestTtftMs: 0,
                averageTtftMs: 500,
                history: [
                    { step: 1, atMs: 1_000, tokensPerSecond: 70, successRate: 1, ttftMs: 1_000 },
                    { step: 2, atMs: 2_000, tokensPerSecond: 30, successRate: 1, ttftMs: 0 },
                    { step: 3, atMs: 3_000, tokensPerSecond: null, successRate: 1, ttftMs: null },
                    { step: 4, atMs: 4_000, tokensPerSecond: null, successRate: 0.75, ttftMs: null }
                ]
            }
        })
        .mockResolvedValue({ systemPrompt: "", messages: [] });
    vi.stubGlobal("jarvix", { getProviderContext });

    const inspector = (revision: number) => (
        <I18nextProvider i18n={i18n}>
            <ContextInspector
                sessionId="session"
                providerContextRevision={revision}
                contextUsage={null}
            />
        </I18nextProvider>
    );
    const { rerender } = render(inspector(0));
    const performance = within(await screen.findByRole("region", { name: "请求性能" }));
    expect(performance.getAllByText("—")).toHaveLength(3);
    expect(performance.getByText("暂无趋势数据")).toBeTruthy();

    rerender(inspector(1));

    expect(await performance.findByText("75%")).toBeTruthy();
    expect(performance.getByText("3 / 4")).toBeTruthy();
    expect(performance.getByText("30")).toBeTruthy();
    expect(performance.getByText("均值 60")).toBeTruthy();
    expect(performance.getByText("0ms")).toBeTruthy();
    expect(performance.getByText("均值 500ms")).toBeTruthy();
    expect(performance.getByRole("figure", { name: "TPS趋势" })).toBeTruthy();
    expect(performance.getByRole("figure", { name: "累计成功率趋势" })).toBeTruthy();
    expect(performance.getByRole("figure", { name: "首字延迟趋势" })).toBeTruthy();
    expect(performance.queryByText("暂无趋势数据")).toBeNull();
    expect(getProviderContext).toHaveBeenCalledTimes(2);
    expect(getProviderContext).toHaveBeenLastCalledWith(
        "session",
        "recent100",
        100
    );

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "全部" }));

    await waitFor(() => {
        expect(getProviderContext).toHaveBeenLastCalledWith(
            "session",
            "all",
            1_000
        );
    });

    await user.click(screen.getByRole("button", { name: "自定义" }));
    await waitFor(() => {
        expect(getProviderContext).toHaveBeenLastCalledWith(
            "session",
            "custom",
            100
        );
    });

    const customLimit = screen.getByRole("spinbutton", {
        name: "自定义观测条数"
    });
    await user.clear(customLimit);
    await user.type(customLimit, "250");
    await user.tab();

    await waitFor(() => {
        expect(getProviderContext).toHaveBeenLastCalledWith(
            "session",
            "custom",
            250
        );
    });
});
