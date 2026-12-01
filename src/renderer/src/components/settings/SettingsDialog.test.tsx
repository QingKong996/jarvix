// @vitest-environment jsdom

import {
    cleanup,
    fireEvent,
    render,
    screen,
    waitFor,
    within
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, beforeEach, expect, test, vi } from "vitest";
import { i18n } from "../../../../i18n/index.ts";
import type { JarvixConfig } from "../../../../protocol/config.ts";
import type { JarvixBridge } from "../../../../protocol/ipc.ts";
import {
    providerConfigSchema,
    type ModelCatalog
} from "../../../../protocol/providers.ts";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";

const setConfig = vi.fn<(config: JarvixConfig) => Promise<JarvixConfig>>();
const getModelCatalog = vi.fn<() => Promise<ModelCatalog>>();
const listSkills = vi.fn<() => Promise<never[]>>();
const testDecisionModel = vi.fn<JarvixBridge["testDecisionModel"]>();
let SettingsDialog: typeof import("./SettingsDialog.tsx").SettingsDialog;

const archivedSession: JarvixSessionSummary = {
    id: "archived-1",
    name: "Old investigation",
    workingDirectory: "C:\\work\\jarvix",
    createdAt: 1_000,
    updatedAt: 2_000,
    status: "archived",
    archivedAt: 3_000
};

beforeAll(async () => {
    await i18n.changeLanguage("zh");
    Object.defineProperty(window, "matchMedia", {
        configurable: true,
        value: vi.fn().mockImplementation((query: string) => ({
            matches: false,
            media: query,
            onchange: null,
            addListener: vi.fn(),
            removeListener: vi.fn(),
            addEventListener: vi.fn(),
            removeEventListener: vi.fn(),
            dispatchEvent: vi.fn()
        }))
    });
    Object.defineProperty(window, "scrollTo", {
        configurable: true,
        value: vi.fn()
    });
    Object.defineProperty(globalThis, "ResizeObserver", {
        configurable: true,
        value: class {
            observe(): void {}
            unobserve(): void {}
            disconnect(): void {}
        }
    });
    Object.defineProperty(Element.prototype, "hasPointerCapture", {
        configurable: true,
        value: vi.fn(() => false)
    });
    Object.defineProperty(Element.prototype, "setPointerCapture", {
        configurable: true,
        value: vi.fn()
    });
    Object.defineProperty(Element.prototype, "releasePointerCapture", {
        configurable: true,
        value: vi.fn()
    });
    Object.defineProperty(Element.prototype, "scrollIntoView", {
        configurable: true,
        value: vi.fn()
    });
    window.jarvix = {
        setConfig,
        getModelCatalog,
        listSkills,
        testDecisionModel
    } as unknown as JarvixBridge;
    ({ SettingsDialog } = await import("./SettingsDialog.tsx"));
});

beforeEach(() => {
    setConfig.mockReset();
    setConfig.mockImplementation(async (config) => config);
    getModelCatalog.mockReset();
    getModelCatalog.mockResolvedValue({
        providers: [],
        fetchedAt: 0,
        stale: false
    });
    listSkills.mockReset();
    listSkills.mockResolvedValue([]);
    testDecisionModel.mockReset();
    testDecisionModel.mockResolvedValue({
        ok: true,
        model: "jev-next"
    });
});

afterEach(() => {
    cleanup();
});

const config: JarvixConfig = {
    language: "zh",
    theme: "light"
};

function renderDialog(
    onOpenChange = vi.fn(),
    onSaved = vi.fn(),
    dialogConfig: JarvixConfig = config
): void {
    render(
        <I18nextProvider i18n={i18n}>
            <SettingsDialog
                open
                onOpenChange={onOpenChange}
                config={dialogConfig}
                onSaved={onSaved}
                archivedSessions={[archivedSession]}
                onUnarchiveSession={vi.fn(async () => true)}
            />
        </I18nextProvider>
    );
}

function submitSettingsForm(): void {
    const form = screen.getByTestId("settings-dialog").querySelector("form");
    if (!form) {
        throw new Error("Settings form was not rendered");
    }
    fireEvent.submit(form);
}

const reviewProvider = providerConfigSchema.parse({
    id: "custom:review",
    name: "Review provider",
    protocol: "openai-completions",
    baseUrl: "https://example.com/v1",
    models: [
        { id: "session-model", name: "Session model" },
        { id: "review-model", name: "Review model" }
    ]
});
const decisionApiKey = "decision-key";

test("saves a configured provider model for permission review", async () => {
    const user = userEvent.setup();
    renderDialog(vi.fn(), vi.fn(), {
        language: "zh",
        theme: "light",
        providers: [reviewProvider],
        selectedModel: {
            provider: reviewProvider.id,
            id: "session-model"
        }
    });

    await screen.findByText("Review provider");
    await user.click(screen.getByTestId("settings-section-advanced"));
    await user.click(screen.getByLabelText("权限审核模型"));
    await user.click(await screen.findByRole("option", {
        name: "Review provider · Review model"
    }));
    submitSettingsForm();

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalledWith(expect.objectContaining({
            permissionReviewModel: {
                provider: reviewProvider.id,
                id: "review-model"
            }
        }));
    });
});

test("adds multiple decision models and selects one for permission review", async () => {
    const user = userEvent.setup();
    renderDialog(vi.fn(), vi.fn(), {
        language: "zh",
        theme: "light",
        decisionModels: [{
            id: "existing",
            name: "Existing decision",
            protocol: "typesafe-system-one",
            apiKey: "existing-key"
        }]
    });

    const decisionModels = screen.getByRole("region", { name: "决策模型" });
    await user.click(within(decisionModels).getByRole("button", {
        name: "添加模型"
    }));

    const dialog = await screen.findByRole("dialog", {
        name: "添加决策模型"
    });
    await user.type(within(dialog).getByLabelText("名称"), "备用决策");
    await user.type(
        within(dialog).getByLabelText("Base URL"),
        "https://decision.example.com/v1"
    );
    await within(dialog).findByText(
        "实际请求地址：https://decision.example.com/v1/systemone"
    );
    await user.type(
        within(dialog).getByLabelText("API Key"),
        decisionApiKey
    );
    await user.type(within(dialog).getByLabelText("模型"), "jev-next");
    await user.click(within(dialog).getByRole("button", {
        name: "测试连接"
    }));
    await waitFor(() => {
        expect(testDecisionModel).toHaveBeenCalledWith({
            protocol: "typesafe-system-one",
            baseUrl: "https://decision.example.com",
            apiKey: decisionApiKey,
            model: "jev-next"
        });
    });
    await within(dialog).findByText("测试通过 · jev-next");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));
    await screen.findByText("备用决策");

    await user.click(screen.getByTestId("settings-section-advanced"));
    await user.click(screen.getByLabelText("权限审核模型"));
    await user.click(await screen.findByRole("option", {
        name: "备用决策 · TypeSafe System One"
    }));
    submitSettingsForm();

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalled();
    });
    const saved = setConfig.mock.calls[0]?.[0];
    expect(saved?.decisionModels).toHaveLength(2);
    expect(saved?.decisionModels?.[1]).toMatchObject({
        name: "备用决策",
        protocol: "typesafe-system-one",
        baseUrl: "https://decision.example.com",
        apiKey: decisionApiKey,
        model: "jev-next"
    });
    expect(saved?.permissionReviewModel).toEqual({
        kind: "decision",
        id: saved?.decisionModels?.[1]?.id
    });
});

test("switches settings sections and renders archived sessions", async () => {
    const user = userEvent.setup();
    renderDialog();

    await screen.findByTestId("settings-dialog");
    await screen.findByText("尚未添加供应商");
    const navigation = within(screen.getByRole("navigation", { name: "设置" }));
    expect(navigation.getAllByRole("button").slice(0, 3).map((button) => button.textContent))
        .toEqual(["通用", "高级", "模型"]);

    await user.click(screen.getByTestId("settings-section-general"));
    expect(screen.getByTestId("settings-section-general").getAttribute("aria-current"))
        .toBe("page");

    await user.click(screen.getByTestId("settings-section-archived"));
    expect(screen.getByTestId("settings-section-archived").getAttribute("aria-current"))
        .toBe("page");
    expect(screen.getByText("Old investigation")).toBeTruthy();
});

test("adds a provider from the dialog and switches supported web capabilities independently", async () => {
    const user = userEvent.setup();
    renderDialog(vi.fn(), vi.fn(), {
        ...config,
        webSearch: { searchProvider: "brave", apiKeys: { brave: "brave-test-key" } }
    });

    await user.click(screen.getByRole("button", { name: "搜索服务" }));
    const webTools = within(screen.getByRole("region", { name: "搜索服务" }));
    const providers = within(webTools.getByRole("table", { name: "已添加的供应商" }));
    expect(providers.getByRole("columnheader", { name: "搜索" })).toBeTruthy();
    expect(providers.getByRole("columnheader", { name: "读取" })).toBeTruthy();
    const brave = within(providers.getByRole("row", { name: /Brave Search/ }));
    expect(brave.getByRole("switch", { name: "Brave Search 网页搜索", checked: true })).toBeTruthy();
    expect(brave.getAllByRole("switch")).toHaveLength(1);
    expect(webTools.queryByLabelText(/API Key/)).toBeNull();

    await user.click(webTools.getByRole("button", { name: "添加供应商" }));
    const dialog = within(await screen.findByRole("dialog", { name: "添加供应商" }));
    const provider = dialog.getByRole("combobox", { name: "供应商" });
    const key = dialog.getByLabelText<HTMLInputElement>("API Key");
    const saveProvider = dialog.getByRole<HTMLButtonElement>("button", { name: "保存" });
    expect(key.disabled).toBe(true);
    expect(saveProvider.disabled).toBe(true);
    await user.click(provider);
    const options = within(await screen.findByRole("listbox"));
    expect(options.queryByRole("option", { name: "Brave Search" })).toBeNull();
    await user.click(options.getByRole("option", { name: "Tavily" }));
    await user.type(key, "fixture-tavily-key");
    await user.click(provider);
    await user.click(await screen.findByRole("option", { name: "DeepSeek" }));
    expect(key.getAttribute("type")).toBe("password");
    expect(key.value).toBe("");
    await user.click(saveProvider);
    expect((await dialog.findByRole("alert")).textContent).toContain("API Key");
    await user.type(key, " fixture-deepseek-key ");
    await user.click(saveProvider);
    expect(setConfig).not.toHaveBeenCalled();
    expect(webTools.queryByLabelText(/API Key/)).toBeNull();

    const deepSeek = within(providers.getByRole("row", { name: /DeepSeek/ }));
    const braveSearch = brave.getByRole("switch", { name: "Brave Search 网页搜索" });
    const deepSeekSearch = deepSeek.getByRole("switch", { name: "DeepSeek 网页搜索" });
    const deepSeekFetch = deepSeek.getByRole("switch", { name: "DeepSeek 网页读取" });
    await user.click(deepSeekFetch);
    expect(braveSearch.getAttribute("aria-checked")).toBe("true");
    await user.click(deepSeekSearch);
    expect(braveSearch.getAttribute("aria-checked")).toBe("false");
    expect(deepSeekFetch.getAttribute("aria-checked")).toBe("true");
    await user.click(deepSeekFetch);
    expect(deepSeekSearch.getAttribute("aria-checked")).toBe("true");
    expect(deepSeekFetch.getAttribute("aria-checked")).toBe("false");
    await user.click(deepSeekFetch);
    await user.click(deepSeekSearch);
    submitSettingsForm();

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalledWith(expect.objectContaining({
            webSearch: {
                fetchProvider: "deepseek",
                apiKeys: { brave: "brave-test-key", deepseek: "fixture-deepseek-key" }
            }
        }));
    });
});

test("preserves a cancelled web provider edit and resets both selections when it is removed", async () => {
    const user = userEvent.setup();
    renderDialog(vi.fn(), vi.fn(), {
        ...config,
        webSearch: {
            searchProvider: "deepseek",
            fetchProvider: "deepseek",
            apiKeys: { deepseek: "fixture-deepseek-key", tavily: "fixture-tavily-key" }
        }
    });

    await user.click(screen.getByRole("button", { name: "搜索服务" }));
    const webTools = within(screen.getByRole("region", { name: "搜索服务" }));
    await user.click(webTools.getByRole("button", { name: "编辑 DeepSeek" }));
    const dialog = within(await screen.findByRole("dialog", { name: "DeepSeek" }));
    const key = dialog.getByLabelText<HTMLInputElement>("API Key");
    expect(key.value).toBe("fixture-deepseek-key");
    await user.clear(key);
    await user.click(dialog.getByRole("button", { name: "取消" }));

    await user.click(webTools.getByRole("button", { name: "编辑 DeepSeek" }));
    const reopened = within(await screen.findByRole("dialog", { name: "DeepSeek" }));
    expect(reopened.getByLabelText<HTMLInputElement>("API Key").value).toBe("fixture-deepseek-key");
    await user.click(reopened.getByRole("button", { name: "取消" }));
    await user.click(webTools.getByRole("button", { name: "删除 DeepSeek" }));

    const remaining = webTools.getAllByRole("switch");
    expect(remaining).toHaveLength(1);
    expect(remaining[0]?.getAttribute("aria-checked")).toBe("false");
    await user.click(webTools.getByRole("button", { name: "添加供应商" }));
    const addDialog = within(await screen.findByRole("dialog", { name: "添加供应商" }));
    await user.click(addDialog.getByRole("combobox", { name: "供应商" }));
    expect(await screen.findByRole("option", { name: "DeepSeek" })).toBeTruthy();
    await user.keyboard("{Escape}");
    await user.click(addDialog.getByRole("button", { name: "取消" }));
    submitSettingsForm();

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalledWith(expect.objectContaining({
            webSearch: { apiKeys: { tavily: "fixture-tavily-key" } }
        }));
    });
});

test("disables adding web providers when every provider is configured", async () => {
    const user = userEvent.setup();
    renderDialog(vi.fn(), vi.fn(), {
        ...config,
        webSearch: {
            apiKeys: { brave: "brave-test-key", tavily: "fixture-tavily-key", deepseek: "fixture-deepseek-key", anysearch: "" }
        }
    });

    await user.click(screen.getByRole("button", { name: "搜索服务" }));
    const addProvider = screen.getByRole<HTMLButtonElement>("button", { name: "添加供应商" });
    expect(addProvider.disabled).toBe(true);
});

test("adds AnySearch with no key and keeps both tool switches opt-in", async () => {
    const user = userEvent.setup();
    renderDialog();

    await user.click(screen.getByRole("button", { name: "搜索服务" }));
    const webTools = within(screen.getByRole("region", { name: "搜索服务" }));
    const addProvider = webTools.getByRole("button", { name: "添加供应商" });
    await user.click(addProvider);
    const dialog = within(await screen.findByRole("dialog", { name: "添加供应商" }));
    await user.click(dialog.getByRole("combobox", { name: "供应商" }));
    await user.click(await screen.findByRole("option", { name: "AnySearch" }));

    const key = dialog.getByLabelText<HTMLInputElement>("API Key");
    expect(key.required).toBe(false);
    expect(key.value).toBe("");
    expect(dialog.getByText(/留空即可匿名使用 AnySearch/).id).toBe(key.getAttribute("aria-describedby"));
    await user.click(dialog.getByRole("button", { name: "保存" }));

    const anySearch = within(webTools.getByRole("row", { name: /AnySearch/ }));
    const searchSwitch = anySearch.getByRole("switch", { name: "AnySearch 网页搜索", checked: false });
    anySearch.getByRole("switch", { name: "AnySearch 网页读取", checked: false });
    await user.click(searchSwitch);
    submitSettingsForm();

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalledWith(expect.objectContaining({
            webSearch: { searchProvider: "anysearch", apiKeys: { anysearch: "" } }
        }));
    });
});

test.each(["0", "100.1", "invalid"])("blocks saving %s as a compaction percentage", async (value) => {
    const user = userEvent.setup();
    renderDialog();

    await user.click(screen.getByTestId("settings-section-advanced"));
    await user.type(screen.getByLabelText("上下文压缩阈值"), value);
    await user.click(screen.getByTestId("settings-section-general"));
    await user.click(screen.getByTestId("settings-save"));

    expect((await screen.findByRole("alert")).textContent)
        .toBe("上下文压缩阈值必须大于 0%，且不超过 100%。");
    expect(screen.getByTestId("settings-section-advanced").getAttribute("aria-current"))
        .toBe("page");
    expect(setConfig).not.toHaveBeenCalled();
});

test("confirms before closing when settings have unsaved changes", async () => {
    const user = userEvent.setup();
    const onOpenChange = vi.fn();
    renderDialog(onOpenChange);

    await screen.findByText("尚未添加供应商");
    await user.click(screen.getByTestId("settings-section-advanced"));
    await user.type(screen.getByLabelText("上下文压缩阈值"), "12.5");
    await user.click(screen.getByTestId("dialog-close"));

    const confirmDialog = await screen.findByRole("dialog", {
        name: "保存更改？"
    });
    expect(onOpenChange).not.toHaveBeenCalled();

    await user.click(within(confirmDialog).getByRole("button", {
        name: "不保存"
    }));

    expect(onOpenChange).toHaveBeenCalledWith(false);
    expect(setConfig).not.toHaveBeenCalled();
});

test("saves from the unsaved changes confirmation", async () => {
    const user = userEvent.setup();
    const onOpenChange = vi.fn();
    renderDialog(onOpenChange);

    await screen.findByText("尚未添加供应商");
    await user.click(screen.getByTestId("settings-section-advanced"));
    await user.type(screen.getByLabelText("上下文压缩阈值"), "12.5");
    await user.click(screen.getByTestId("dialog-close"));

    const confirmDialog = await screen.findByRole("dialog", {
        name: "保存更改？"
    });
    await user.click(within(confirmDialog).getByTestId("settings-save-before-close"));

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalledWith(expect.objectContaining({
            contextCompactionThresholdPercent: 12.5
        }));
        expect(onOpenChange).toHaveBeenCalledWith(false);
    });
});

test("closes without confirmation when settings are unchanged", async () => {
    const user = userEvent.setup();
    const onOpenChange = vi.fn();
    renderDialog(onOpenChange);

    await screen.findByText("尚未添加供应商");
    await user.click(screen.getByTestId("dialog-close"));

    expect(onOpenChange).toHaveBeenCalledWith(false);
    expect(screen.queryByRole("dialog", { name: "保存更改？" })).toBeNull();
});

test("saves a compaction percentage from advanced settings and closes the dialog", async () => {
    const user = userEvent.setup();
    const onOpenChange = vi.fn();
    const onSaved = vi.fn();
    renderDialog(onOpenChange, onSaved);

    await user.click(screen.getByTestId("settings-section-advanced"));
    await user.type(screen.getByLabelText("上下文压缩阈值"), "12.5");
    await user.click(screen.getByTestId("settings-save"));

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalledWith(expect.objectContaining({
            language: "zh",
            theme: "light",
            contextCompactionThresholdPercent: 12.5,
            providers: [],
            mcpServers: {},
            skills: {}
        }));
        expect(onSaved).toHaveBeenCalledOnce();
        expect(onOpenChange).toHaveBeenCalledWith(false);
    });
});

test("clears a saved compaction percentage to restore the automatic threshold", async () => {
    const user = userEvent.setup();
    renderDialog(vi.fn(), vi.fn(), { ...config, contextCompactionThresholdPercent: 12.5 });

    await user.click(screen.getByTestId("settings-section-advanced"));
    const threshold = screen.getByRole<HTMLInputElement>("textbox", { name: "上下文压缩阈值" });
    expect(threshold.value).toBe("12.5");
    await user.clear(threshold);
    await user.click(screen.getByTestId("settings-save"));

    await waitFor(() => expect(setConfig).toHaveBeenCalledOnce());
    expect(setConfig.mock.lastCall?.[0]).not.toHaveProperty("contextCompactionThresholdPercent");
});

test("saves concise transcript mode from general settings", async () => {
    const user = userEvent.setup();
    renderDialog();

    await screen.findByText("尚未添加供应商");
    await user.click(screen.getByTestId("settings-section-general"));
    await user.click(screen.getByLabelText("流程展示"));
    await user.click(await screen.findByRole("option", { name: "简洁" }));
    submitSettingsForm();

    await waitFor(() => {
        expect(setConfig).toHaveBeenCalledWith(expect.objectContaining({
            conciseTranscript: true
        }));
    });
});
