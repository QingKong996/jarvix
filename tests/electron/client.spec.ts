import {
    _electron as electron,
    expect,
    test as base,
    type ElectronApplication,
    type Locator,
    type Page
} from "@playwright/test";
import {
    mkdirSync,
    mkdtempSync,
    rmSync,
    writeFileSync
} from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join, parse, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { SESSION_FORMAT_VERSION } from "../../src/core/session/persistence/records.ts";
import type { JarvixBridge } from "../../src/protocol/ipc.ts";

const repoRoot = resolve(fileURLToPath(new URL("../..", import.meta.url)));
const branchFixtureSessionId = "message-action-parent";
const teamRootId = "agent-team-root";
const teamMemberId = "agent-team-member";

type Client = {
    app: ElectronApplication;
    page: Page;
    runtimeErrors: string[];
    restart(): Promise<Page>;
};

const test = base.extend<{ client: Client; withBranchFixture: boolean; withTeamFixture: boolean }>({
    withBranchFixture: [false, { option: true }],
    withTeamFixture: [false, { option: true }],
    client: async ({ withBranchFixture, withTeamFixture }, use) => {
        const profile = createProfile(withBranchFixture, withTeamFixture);
        const launch = () => electron.launch({
            args: [
                repoRoot,
                `--user-data-dir=${join(profile.home, "electron-profile")}`,
                ...(process.env.CI ? ["--no-sandbox"] : [])
            ],
            cwd: repoRoot,
            env: profile.environment
        });

        const runtimeErrors: string[] = [];
        const firstWindow = async (app: ElectronApplication): Promise<Page> => {
            const page = await app.firstWindow();
            page.on("pageerror", (error) => {
                runtimeErrors.push(error.message);
            });
            return page;
        };

        let app = await launch();
        try {
            const page = await firstWindow(app);
            await use({
                app,
                page,
                runtimeErrors,
                async restart() {
                    await app.close();
                    app = await launch();
                    return firstWindow(app);
                }
            });
        } finally {
            await app.close();
            rmSync(profile.home, {
                recursive: true,
                force: true,
                maxRetries: 5,
                retryDelay: 100
            });
        }
    }
});

test("boots the client with a working preload bridge", async ({ client }) => {
    const { page, runtimeErrors } = client;

    await expect(page).toHaveTitle("Jarvix");
    await expect(page.locator("html")).toHaveAttribute("lang", "zh");
    await expect(page.getByTestId("app-shell")).toHaveAttribute("data-busy", "false");
    await expect(page.getByTestId("session-sidebar")).toBeVisible();
    await expect(page.locator("main")).toBeVisible();
    await expect(page.getByTestId("composer-form")).toBeVisible();

    const bridgeMethods = await page.evaluate(() => Object.keys(
        (window as unknown as {
            jarvix: Record<string, unknown>;
        }).jarvix
    ));
    expect(bridgeMethods).toEqual(expect.arrayContaining([
        "getConfig",
        "request",
        "createSession",
        "listSessions"
    ]));
    expect(runtimeErrors).toEqual([]);
});

test("opens settings and persists a theme change through IPC", async ({ client }) => {
    const { page } = client;

    await page.getByTestId("open-settings").click();
    await expect(page.getByTestId("settings-dialog")).toBeVisible();
    await page.getByTestId("settings-section-general").click();
    await page.locator("#settings-theme").click();
    await page.getByRole("option", { name: "深色" }).click();
    await page.getByTestId("settings-save").click();

    await expect(page.getByTestId("settings-dialog")).toBeHidden();
    const config = await page.evaluate(() => (
        window as unknown as {
            jarvix: {
                getConfig(): Promise<{ theme?: string }>;
            };
        }
    ).jarvix.getConfig());
    expect(config.theme).toBe("dark");
});

test("opens the model editor beside the editable provider form and refreshes model limits", async ({ client }) => {
    const { app, page, runtimeErrors } = client;
    let reportedContext = 32_768;
    let reportedOutput = 4_096;
    const server = createServer((request, response) => {
        if (request.url !== "/v1/models") {
            response.writeHead(404).end();
            return;
        }
        response.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({
            data: [
                {
                    id: "fixture-model",
                    display_name: "Fixture Model",
                    context_length: reportedContext,
                    max_output_tokens: reportedOutput,
                    pricing: { prompt: "0.0000000625" }
                },
                ...Array.from({ length: 12 }, (_, index) => ({ id: `fixture-model-${index + 2}` })),
                { id: "cubence/gpt-6.2-astra" },
                { id: "rightcode/gpt-6.2-astra", display_name: "gpt-6.2-astra" }
            ]
        }));
    });
    await new Promise<void>((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
    const { port } = server.address() as AddressInfo;
    const width = (locator: Locator) => locator.evaluate((element) => element.clientWidth);

    try {
        await page.getByTestId("open-settings").click();
        await page.getByTestId("settings-section-model").click();
        await page.getByRole("button", { name: "自定义供应商" }).click();
        const dialog = page.getByRole("dialog", { name: "自定义供应商" });
        const baseUrl = dialog.getByRole("textbox", { name: "Base URL" });
        const save = dialog.getByRole("button", { name: "保存", exact: true });
        const cancel = dialog.getByRole("button", { name: "取消", exact: true });
        await baseUrl.fill(`http://127.0.0.1:${port}/v1`);
        await dialog.getByRole("button", { name: "同步模型" }).click();
        const modelList = dialog.getByRole("region", { name: "模型", exact: true });
        const list = modelList.getByRole("list", { name: "其他模型", exact: true });
        const fixtureModel = page.getByRole("button", { name: "Fixture Model", exact: true });
        const row = list.getByRole("listitem").filter({ has: fixtureModel });
        const model = row.getByRole("button", { name: "Fixture Model", exact: true });
        await expect(modelList).toBeInViewport({ ratio: 1 });
        await expect(list.getByRole("listitem").nth(2)).toBeInViewport({ ratio: 1 });

        await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.setSize(760, 600));
        await dialog.evaluate((element) => Promise.all(element.getAnimations().map((animation) => animation.finished)));
        await expect(save).toBeInViewport({ ratio: 1 });
        await expect(model).toBeInViewport({ ratio: 0.9 });
        const closedWidth = await width(dialog);
        const originalFieldWidth = await width(baseUrl);
        await model.click();
        const editor = dialog.getByRole("region", { name: "模型设置" });
        await expect(editor.getByLabel("上下文长度")).toHaveValue("32768");
        await expect(editor.getByLabel("最大输出长度")).toHaveValue("4096");
        await expect.poll(async () => await width(dialog) - closedWidth).toBeGreaterThanOrEqual(await width(editor));
        expect(await width(baseUrl)).toBe(originalFieldWidth);
        const editorLeft = (await editor.boundingBox())!.x;
        for (const action of [cancel, save]) {
            await expect(action).toBeInViewport({ ratio: 1 });
            expect((await action.boundingBox())!.x).toBeGreaterThan(editorLeft);
        }

        await expect(baseUrl).toBeEditable();
        await dialog.getByRole("textbox", { name: "名称", exact: true }).fill("Fixture Provider");
        const search = dialog.getByRole("textbox", { name: "搜索模型" });
        await search.fill("missing");
        await expect(model).toBeHidden();
        await expect(editor).toBeVisible();
        await search.clear();
        await expect(dialog.getByRole("button", { name: "添加模型" })).toBeEnabled();
        await expect(row.getByRole("button", { name: "移除模型" })).toBeEnabled();

        const name = editor.getByLabel("模型名称");
        await name.fill("Local Model Name");
        reportedContext = 64_000;
        reportedOutput = 8_000;
        await dialog.getByRole("button", { name: "同步模型" }).click();
        await expect(editor.getByLabel("上下文长度")).toHaveValue("64000");
        await expect(editor.getByLabel("最大输出长度")).toHaveValue("8000");
        await expect(name).toHaveValue("Local Model Name");

        await expect(model).toHaveAttribute("aria-pressed", "true");
        await model.click();
        await expect(editor).toBeHidden();
        await expect(model).toHaveAttribute("aria-pressed", "false");
        await expect.poll(() => width(dialog)).toBe(closedWidth);

        await model.click();
        await expect(name).toHaveValue("Local Model Name");
        const collapse = editor.getByRole("button", { name: "收起模型设置" });
        await editor.getByLabel("最大输出长度").fill("64000");
        await collapse.click();
        await expect(editor).toBeHidden();
        await save.click();
        await expect(editor.getByRole("alert")).toBeVisible();
        await editor.getByLabel("最大输出长度").fill("7000");

        await search.fill("gpt-6.2-astra");
        for (const source of ["cubence", "rightcode"]) {
            const sourceList = modelList.getByRole("list", { name: source, exact: true });
            const sourceModel = sourceList.getByRole("button", { name: "gpt-6.2-astra", exact: true });
            await expect(sourceModel).toHaveAttribute("title", `${source}/gpt-6.2-astra`);
        }
        await search.fill("cubence");
        await expect(modelList.getByRole("list", { name: "rightcode", exact: true })).toHaveCount(0);
        await collapse.click();
        await expect(editor).toBeHidden();
        await save.click();
        await expect(dialog).toBeHidden();
        await page.getByTestId("settings-save").click();
        await expect(page.getByTestId("settings-dialog")).toBeHidden();

        const config = await page.evaluate(() => (
            window as unknown as { jarvix: JarvixBridge }
        ).jarvix.getConfig());
        expect(config.providers).toMatchObject([{
            name: "Fixture Provider",
            models: expect.arrayContaining([expect.objectContaining({
                id: "fixture-model", name: "Local Model Name", contextWindow: 64_000, maxTokens: 7_000,
                cost: expect.objectContaining({ input: 0.0625 })
            })])
        }]);

        const modelMenuTrigger = page.getByTestId("model-menu-trigger");
        await modelMenuTrigger.click();
        await page.getByRole("menuitem", { name: /^模型/ }).click();
        const menu = page.getByRole("menu");
        const cubence = menu.getByRole("group", { name: "Fixture Provider · cubence", exact: true });
        const rightcode = menu.getByRole("group", { name: "Fixture Provider · rightcode", exact: true });
        await expect(rightcode.getByRole("menuitem", { name: "gpt-6.2-astra", exact: true }))
            .toHaveAttribute("title", "rightcode/gpt-6.2-astra");
        await cubence.getByRole("menuitem", { name: "gpt-6.2-astra", exact: true }).click();
        await expect(modelMenuTrigger).toHaveAccessibleName("gpt-6.2-astra · cubence");
        const selected = await page.evaluate(async () => {
            const { jarvix } = window as unknown as { jarvix: JarvixBridge };
            return (await jarvix.getConfig()).selectedModel;
        });
        expect(selected?.id).toBe("cubence/gpt-6.2-astra");
        expect(runtimeErrors).toEqual([]);
    } finally {
        await new Promise<void>((resolve) => server.close(() => resolve()));
    }
});

test.describe("Agent Team", () => {
    test.use({ withTeamFixture: true });

    test("monitors a persistent team in the right sidebar", async ({ client }) => {
        const { app, page, runtimeErrors } = client;
        const spawn = page.locator('[data-slot="agent-tool"][data-tool="spawn"]');
        await expect(spawn.getByText("Review Worker")).toBeVisible();
        await expect(spawn.getByText("Please review the proposed changes.")).toBeVisible();
        await expect(spawn).not.toContainText(teamMemberId);
        const mail = page.locator('[data-slot="agent-tool"][data-tool="send_message"]');
        await expect(mail.getByText("发给 Review Worker")).toBeVisible();
        await expect(mail).not.toContainText(teamMemberId);
        const mainMail = page.locator('main [data-slot="agent-mail-message"]');
        await expect(mainMail.getByText("来自 Review Worker")).toBeVisible();
        await expect(mainMail.getByText("Review report: no issues found.")).toBeVisible();
        await expect(mainMail).not.toContainText(teamMemberId);
        await page.getByRole("main").getByTestId("right-sidebar-open").click();
        await page.getByTestId("right-sidebar-add-tab").click();
        await page.getByTestId("right-sidebar-new-tab-agents").click();
        const panel = page.getByTestId("agent-team-panel");
        await expect(panel.locator(".react-flow__node").getByText("Review Worker")).toBeVisible();
        const edges = panel.locator(".react-flow__edge-path");
        await expect(edges).toHaveCount(5);
        const clippedMembers = () => panel.locator(".react-flow").evaluate((graph) => {
            const viewport = graph.getBoundingClientRect();
            return Array.from(graph.querySelectorAll<HTMLElement>(".react-flow__node")).filter((node) => {
                const card = node.getBoundingClientRect();
                return card.left < viewport.left - 1 || card.right > viewport.right + 1 ||
                    card.top < viewport.top - 1 || card.bottom > viewport.bottom + 1;
            }).map((node) => node.dataset.id);
        });
        await expect.poll(clippedMembers).toEqual([]);
        const route = await panel.evaluate((element, rootId) => {
            const cards = Array.from(element.querySelectorAll<HTMLElement>(".react-flow__node"));
            const root = cards.find((card) => card.dataset.id === rootId)!.getBoundingClientRect();
            const children = new Map(cards.filter((card) => card.dataset.id !== rootId)
                .map((card) => [card.dataset.id, card.getBoundingClientRect()]));
            const near = (actual: number, expected: number) => Math.abs(actual - expected) < 1.5;
            const centerY = (rect: DOMRect) => (rect.top + rect.bottom) / 2;
            const connections: { startY: number; endY: number }[] = [];

            for (const path of Array.from(element.querySelectorAll<SVGPathElement>(".react-flow__edge-path"))) {
                const data = path.getAttribute("d") ?? "";
                if (!/^M[\s,+\-\d.eE]+C[\s,+\-\d.eE]+$/.test(data)) {
                    return `Unexpected path ${data}`;
                }
                const matrix = path.getScreenCTM()!;
                const length = path.getTotalLength();
                const start = path.getPointAtLength(0).matrixTransform(matrix);
                const end = path.getPointAtLength(length).matrixTransform(matrix);
                const child = children.get(path.closest(".react-flow__edge")?.getAttribute("data-id") ?? undefined);
                if (!near(start.x, root.right) || start.y <= root.top || start.y >= root.bottom ||
                    !child || !near(end.x, child.left) || !near(end.y, centerY(child))) {
                    return "Path ends are detached from a card";
                }
                connections.push({ startY: start.y, endY: end.y });
            }
            connections.sort((left, right) => left.endY - right.endY);
            return connections.every(({ startY }, index) => index === 0 || startY - connections[index - 1]!.startY > 1);
        }, teamRootId);
        expect(route).toBe(true);
        await panel.locator(".react-flow__node").getByText("Review Worker").click();
        await expect(panel.locator('[data-slot="agent-mail-message"]').getByText("Please review the proposed changes.")).toBeVisible();
        await expect(panel.getByText("Review is complete.")).toBeVisible();
        await expect(edges).toHaveCount(5);
        await expect.poll(clippedMembers).toEqual([]);
        const status = panel.locator('[data-slot="agent-tool"][data-tool="change_status"]');
        await expect(status.getByText("已完成")).toBeVisible();
        await expect(status.getByText("No findings")).toBeVisible();
        const beforeResize = await panel.locator(".react-flow").boundingBox();
        await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.setSize(1100, 540));
        await expect.poll(async () => (await panel.locator(".react-flow").boundingBox())?.height ?? 0)
            .toBeLessThan(beforeResize!.height);
        await expect(edges).toHaveCount(5);
        await expect.poll(clippedMembers).toEqual([]);
        await panel.getByRole("tab", { name: "共享白板" }).click();
        await expect(panel.getByText("Current review findings")).toBeVisible();
        await expect(page.getByTestId("session-sidebar").getByText("Review Worker")).toHaveCount(0);
        expect(runtimeErrors).toEqual([]);
    });

    test("keeps a subagent and its edge visible while the model is running", async ({ client }) => {
        const { page, runtimeErrors } = client;
        let completeAgent!: () => void;
        const releaseAgent = new Promise<void>((resolve) => { completeAgent = resolve; });
        let continueAgent!: () => void;
        const nextAgentTurn = new Promise<void>((resolve) => { continueAgent = resolve; });
        const server = createServer(async (request, response) => {
            let body = "";
            for await (const chunk of request) {
                body += chunk;
            }
            const { tools } = JSON.parse(body) as { tools?: { function: { name: string } }[] };
            const root = tools?.some((tool) => tool.function.name === "spawn");
            const id = root ? "root-reply" : "agent-reply";
            const write = (delta: object, finishReason: string | null): void => {
                const chunk = { id, model: "team-fixture", choices: [{ index: 0, delta, finish_reason: finishReason }] };
                response.write(`data: ${JSON.stringify(chunk)}\n\n`);
            };
            response.writeHead(200, { "Content-Type": "text/event-stream" });
            if (root && !body.includes("runtime-spawn")) {
                write({ role: "assistant", tool_calls: [{ index: 0, id: "runtime-spawn", type: "function", function: {
                    name: "spawn", arguments: JSON.stringify({ name: "Live Reviewer", task: "Review the changes." })
                } }] }, null);
                write({}, "tool_calls");
            } else if (!root && !body.includes("runtime-status")) {
                await nextAgentTurn;
                write({ role: "assistant", tool_calls: [{ index: 0, id: "runtime-status", type: "function", function: {
                    name: "change_status", arguments: JSON.stringify({ status: "in_progress", note: "Reviewing the patch." })
                } }] }, null);
                write({}, "tool_calls");
            } else {
                write({ role: "assistant", content: root ? "Delegated" : "Reviewing" }, null);
                if (!root) {
                    await releaseAgent;
                }
                write({}, "stop");
            }
            response.end("data: [DONE]\n\n");
        });
        await new Promise<void>((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
        const { port } = server.address() as AddressInfo;
        try {
            await page.getByRole("main").getByTestId("right-sidebar-open").click();
            await page.getByTestId("right-sidebar-add-tab").click();
            await page.getByTestId("right-sidebar-new-tab-agents").click();
            const panel = page.getByTestId("agent-team-panel");
            await expect(panel.locator(".react-flow__edge-path")).toHaveCount(5);
            await page.evaluate(async ({ port, rootId }) => {
                const { jarvix } = window as unknown as { jarvix: JarvixBridge };
                const config = await jarvix.getConfig();
                await jarvix.setConfig({
                    ...config,
                    providers: [{ id: "custom:team-fixture", name: "Team Fixture", protocol: "openai-completions",
                        baseUrl: `http://127.0.0.1:${port}/v1`, apiKey: "fixture", env: [], models: [{
                            id: "team-fixture", name: "Team Fixture", reasoning: false, toolCall: true, input: ["text"],
                            contextWindow: 100_000, maxTokens: 1_000, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
                        }]
                    }],
                    selectedModel: { provider: "custom:team-fixture", id: "team-fixture" }
                });
                await jarvix.request("Delegate a review.", rootId);
            }, { port, rootId: teamRootId });
            const member = panel.locator(".react-flow__node").filter({ hasText: "Live Reviewer" });
            await expect(member.getByText("运行中")).toBeVisible();
            await expect(member).toBeInViewport();
            const memberId = await member.getAttribute("data-id");
            const edge = panel.locator(`.react-flow__edge[data-id="${memberId}"] .react-flow__edge-path`);
            await expect(edge).toHaveCount(1);
            await member.getByRole("button", { name: "Live Reviewer" }).click();
            await member.evaluate((node) => {
                const panel = node.closest('[data-testid="agent-team-panel"]')!;
                const watch = new MutationObserver(() => {
                    if (!node.isConnected || getComputedStyle(node).visibility === "hidden") {
                        panel.setAttribute("data-test-disappeared", "true");
                        watch.disconnect();
                    }
                });
                watch.observe(panel, { attributes: true, attributeFilter: ["style"], childList: true, subtree: true });
            });
            continueAgent();
            await expect(panel.locator('[data-slot="agent-tool"][data-tool="change_status"]').getByText("Reviewing the patch.")).toBeVisible();
            await expect(member.getByText("运行中")).toBeVisible();
            await expect(panel).not.toHaveAttribute("data-test-disappeared", "true");
            completeAgent();
            await expect(member.getByText("空闲")).toBeVisible();
            await expect(edge).toHaveCount(1);
            expect(runtimeErrors).toEqual([]);
        } finally {
            continueAgent();
            completeAgent();
            server.closeAllConnections();
            await new Promise<void>((resolve) => server.close(() => resolve()));
        }
    });
});

test("keeps browser-style sidebar tabs below the window title bar", async ({ client }) => {
    const { app, page, runtimeErrors } = client;
    const titleBar = page.getByTestId("window-title-bar");
    const sidebar = page.getByRole("complementary", { name: "右侧栏" });
    const openSidebar = page.getByRole("main").getByTestId("right-sidebar-open");
    const closeSidebar = sidebar.getByTestId("right-sidebar-close");
    const tabs = sidebar.getByRole("tablist");
    const addTab = sidebar.getByTestId("right-sidebar-add-tab");

    await expect(titleBar.getByTestId("right-sidebar-open")).toHaveCount(0);
    await openSidebar.click();
    await expect(sidebar).toBeVisible();
    await expect(titleBar.getByTestId("right-sidebar-close")).toHaveCount(0);
    await expect(titleBar.getByRole("tablist")).toHaveCount(0);

    await expect(titleBar.getByTestId("window-controls")).toBeVisible();
    await expect.poll(() => titleBar.evaluate((header) => {
        const headerBounds = header.getBoundingClientRect();
        const borderWidth = Number.parseFloat(getComputedStyle(header).borderBottomWidth);
        return headerBounds.width === window.innerWidth
            && headerBounds.height >= 40
            && borderWidth > 0;
    })).toBe(true);
    await expect.poll(async () => {
        const headerBounds = await titleBar.boundingBox();
        const closeBounds = await titleBar
            .getByTestId("window-controls")
            .getByRole("button")
            .last()
            .boundingBox();
        const borderRadius = await titleBar
            .getByTestId("window-controls")
            .getByRole("button")
            .last()
            .evaluate((element) => getComputedStyle(element).borderRadius);
        if (!headerBounds || !closeBounds) {
            return false;
        }
        return Math.abs(headerBounds.y - closeBounds.y) < 1
            && Math.abs(closeBounds.x + closeBounds.width - headerBounds.width) < 1
            && borderRadius === "0px";
    }).toBe(true);

    await expect.poll(async () => {
        const titleBounds = await titleBar.boundingBox();
        const sidebarBounds = await sidebar.boundingBox();
        const tabBounds = await tabs.boundingBox();
        const closeBounds = await closeSidebar.boundingBox();
        return Boolean(titleBounds && sidebarBounds && tabBounds && closeBounds
            && tabBounds.y >= titleBounds.y + titleBounds.height
            && tabBounds.x >= sidebarBounds.x && tabBounds.x - sidebarBounds.x < 20
            && tabBounds.x + tabBounds.width < closeBounds.x);
    }).toBe(true);

    const contextTab = tabs.getByTestId("right-sidebar-tab-context");
    await expect(contextTab).toHaveAttribute("aria-selected", "true");
    await addTab.click();
    const newTab = tabs.getByTestId("right-sidebar-tab-new");
    await expect(newTab).toHaveAttribute("aria-selected", "true");
    await contextTab.click();
    await expect(contextTab).toHaveAttribute("aria-selected", "true");

    await app.evaluate(({ BrowserWindow }) => {
        BrowserWindow.getAllWindows()[0]?.setSize(820, 680);
    });
    await expect(page.getByTestId("right-sidebar-overlay")).toBeVisible();
    await newTab.click();
    await expect(newTab).toHaveAttribute("aria-selected", "true");
    await closeSidebar.click();
    await expect(sidebar).toBeHidden();
    await expect(openSidebar).toBeFocused();
    expect(runtimeErrors).toEqual([]);
});

test("resizes the sidebars down to their minimum widths", async ({ client }) => {
    const { page } = client;
    const leftSidebar = page.getByTestId("session-sidebar");
    const rightSidebar = page.getByRole("complementary", { name: "右侧栏" });
    const rightPanel = page.locator('[data-panel][id="right-sidebar"]');
    const leftHandle = page.locator('[role="separator"][aria-controls="sidebar"]');
    const rightHandle = page.getByTestId("right-sidebar-resize-handle");

    await leftHandle.press("Home");
    await expect.poll(async () => Math.round((await leftSidebar.boundingBox())?.width ?? 0))
        .toBe(160);

    await page.getByTestId("right-sidebar-open").click();
    await expect.poll(async () => (await rightSidebar.boundingBox())?.width ?? 0)
        .toBeGreaterThan(400);
    await expect.poll(() => rightPanel.evaluate((panel) => panel.getAnimations().length))
        .toBe(0);
    await rightHandle.press("End");
    await expect.poll(async () => Math.round((await rightSidebar.boundingBox())?.width ?? 0))
        .toBe(256);

    await page.getByTestId("right-sidebar-close").click();
    await expect(rightSidebar).toBeHidden();
    expect(Math.round((await leftSidebar.boundingBox())?.width ?? 0)).toBe(160);
    await page.getByTestId("right-sidebar-open").click();
    await expect.poll(async () => Math.round((await rightSidebar.boundingBox())?.width ?? 0))
        .toBe(256);
});

test("opens the right sidebar without resizing the left sidebar", async ({ client }) => {
    const { page } = client;
    const leftSidebar = page.getByTestId("session-sidebar");
    const rightSidebar = page.getByRole("complementary", { name: "右侧栏" });
    const rightPanel = page.locator('[data-panel][id="right-sidebar"]');
    const rightHandle = page.getByTestId("right-sidebar-resize-handle");
    const leftWidth = async () => Math.round((await leftSidebar.boundingBox())?.width ?? 0);
    const rightWidth = async () => Math.round((await rightSidebar.boundingBox())?.width ?? 0);

    await expect.poll(leftWidth).toBe(280);

    const leftWidthsDuringOpen = await page.evaluate(async () => {
        const left = document.querySelector('[data-testid="session-sidebar"]');
        const trigger = document.querySelector('[data-testid="right-sidebar-open"]');
        if (!(left instanceof HTMLElement) || !(trigger instanceof HTMLElement)) {
            throw new Error("Sidebar layout elements are missing");
        }
        const widths: number[] = [];
        const started = performance.now();
        trigger.click();
        await new Promise<void>((resolve) => {
            const sample = (): void => {
                widths.push(Math.round(left.getBoundingClientRect().width));
                if (performance.now() - started < 400) {
                    window.requestAnimationFrame(sample);
                } else {
                    resolve();
                }
            };
            window.requestAnimationFrame(sample);
        });
        return widths;
    });
    expect(new Set(leftWidthsDuringOpen)).toEqual(new Set([280]));

    await expect.poll(rightWidth).toBeGreaterThan(400);
    await expect.poll(() => rightPanel.evaluate((panel) => panel.getAnimations().length))
        .toBe(0);
    const expandedRightWidth = await rightWidth();
    expect(await leftWidth()).toBe(280);

    const handle = await rightHandle.boundingBox();
    if (!handle) {
        throw new Error("Right sidebar resize handle is not visible");
    }
    const handleX = handle.x + handle.width / 2;
    const handleY = handle.y + handle.height / 2;
    await page.mouse.move(handleX, handleY);
    await page.mouse.down();
    await page.mouse.move(handleX - 80, handleY, { steps: 4 });
    await page.mouse.up();
    await expect.poll(leftWidth).toBeLessThan(280);
    await expect.poll(rightWidth).toBeGreaterThan(expandedRightWidth);
});

test("restores the left sidebar pixel width when restarting in a narrower window", async ({ client }) => {
    const { app, page } = client;
    const leftSidebar = page.getByTestId("session-sidebar");
    const leftHandle = page.locator('[role="separator"][aria-controls="sidebar"]');
    await expect(page.getByTestId("app-shell")).toHaveAttribute("data-busy", "false");
    await app.evaluate(({ BrowserWindow }) => {
        BrowserWindow.getAllWindows()[0]?.setSize(1920, 720);
    });
    await expect.poll(() => page.evaluate(() => window.innerWidth)).toBeGreaterThan(1600);
    await expect.poll(async () => Number(await leftHandle.getAttribute("aria-valuemax")))
        .toBeLessThan(21);

    const handle = await leftHandle.boundingBox();
    if (!handle) {
        throw new Error("Left sidebar resize handle is not visible");
    }
    const handleX = handle.x + handle.width / 2;
    const handleY = handle.y + handle.height / 2;
    await page.mouse.move(handleX, handleY);
    await page.mouse.down();
    await page.mouse.move(handleX + 120, handleY, { steps: 4 });
    await page.mouse.up();
    await expect.poll(async () => Math.round((await leftSidebar.boundingBox())?.width ?? 0)).toBe(320);

    const restartedPage = await client.restart();
    const restoredSidebar = restartedPage.getByTestId("session-sidebar");
    await expect(restartedPage.getByTestId("app-shell")).toHaveAttribute("data-busy", "false");
    await expect.poll(() => restartedPage.evaluate(() => window.innerWidth)).toBeLessThan(1200);
    await expect.poll(async () => Math.round((await restoredSidebar.boundingBox())?.width ?? 0)).toBe(320);
});

test("opens and closes the create project dialog", async ({ client }) => {
    const { page } = client;

    await page.getByTestId("new-project").click();
    await expect(page.getByTestId("create-project-dialog")).toBeVisible();
    await expect(page.getByTestId("project-name")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("create-project-dialog")).toBeHidden();
});

test.describe("session branches", () => {
    test.use({ withBranchFixture: true });

    test("branches from a message and opens the new child session", async ({ client }) => {
        const { page, runtimeErrors } = client;
        const transcript = page.locator("main section[data-session-id]");
        await expect(transcript).toHaveAttribute("data-session-id", branchFixtureSessionId);
        await expect(transcript.getByText("Later parent prompt")).toBeVisible();

        const answerRow = transcript.locator("[data-index]").filter({ has: page.getByText("Branch test answer") });
        await expect(answerRow.getByRole("button", { name: "复制消息" })).toBeVisible();
        const forkButton = answerRow.getByRole("button", { name: "从此消息创建子会话" });
        const confirmation = page.getByRole("dialog", { name: "从此消息创建分支？" });
        await forkButton.click();
        await expect(confirmation).toBeVisible();
        await confirmation.getByRole("button", { name: "取消" }).click();
        await expect(confirmation).toBeHidden();
        await expect(transcript).toHaveAttribute("data-session-id", branchFixtureSessionId);
        await expect(page.getByTestId("session-sidebar").locator("[data-session-id]")).toHaveCount(1);

        await forkButton.click();
        await confirmation.getByRole("button", { name: "创建分支" }).click();

        await expect(transcript).not.toHaveAttribute("data-session-id", branchFixtureSessionId);
        const childId = await transcript.getAttribute("data-session-id");
        expect(childId).toBeTruthy();
        await expect(transcript.getByText("Later parent prompt")).toHaveCount(0);
        const child = await page.evaluate(async (sessionId) => {
            const { jarvix } = window as unknown as { jarvix: JarvixBridge };
            return (await jarvix.listSessions()).find((session) => session.id === sessionId);
        }, childId);
        expect(child).toMatchObject({ parentSessionId: branchFixtureSessionId, name: "分支-Branch fixture" });
        await expect(page.getByRole("button", { name: "分支-Branch fixture" })).toBeVisible();

        await expect(answerRow.getByRole("button", { name: "从此消息创建子会话" })).toBeVisible();
        await page.locator(`[data-session-id="${branchFixtureSessionId}"] button`).first().click();
        await expect(transcript).toHaveAttribute("data-session-id", branchFixtureSessionId);
        await expect(transcript.getByText("Branch test answer")).toHaveCount(1);
        await expect(transcript.getByText("Later parent prompt")).toBeVisible();
        expect(runtimeErrors).toEqual([]);
    });
});

function createProfile(withBranchFixture: boolean, withTeamFixture: boolean): {
    home: string;
    environment: Record<string, string>;
} {
    const home = mkdtempSync(join(tmpdir(), "jarvix-electron-"));
    const appData = join(home, "AppData", "Roaming");
    const localAppData = join(home, "AppData", "Local");
    const configDirectory = join(home, ".jarvix");
    mkdirSync(appData, { recursive: true });
    mkdirSync(localAppData, { recursive: true });
    mkdirSync(configDirectory, { recursive: true });
    if (withBranchFixture) {
        writeBranchFixture(configDirectory);
    }
    if (withTeamFixture) {
        writeTeamFixture(configDirectory);
    }
    writeFileSync(
        join(configDirectory, "config.json"),
        `${JSON.stringify({ language: "zh", theme: "light" }, null, 2)}\n`,
        "utf8"
    );

    const homeRoot = parse(home).root;
    return {
        home,
        environment: {
            ...definedEnvironment(),
            USERPROFILE: home,
            HOME: home,
            HOMEDRIVE: homeRoot.replace(/\\+$/, ""),
            HOMEPATH: home.slice(homeRoot.length - 1),
            APPDATA: appData,
            LOCALAPPDATA: localAppData,
            XDG_CONFIG_HOME: join(home, ".config"),
            ELECTRON_DISABLE_SECURITY_WARNINGS: "1"
        }
    };
}

function writeBranchFixture(configDirectory: string): void {
    const sessionsDirectory = join(configDirectory, "sessions");
    mkdirSync(sessionsDirectory);
    const timestamp = Date.now();
    const records = [
        {
            type: "session",
            version: SESSION_FORMAT_VERSION,
            id: branchFixtureSessionId,
            name: "Branch fixture",
            createdAt: timestamp,
            status: "active",
            permission: "auto-review"
        },
        { type: "message", id: "first-prompt", message: { role: "user", content: "First parent prompt", timestamp } },
        {
            type: "message",
            id: "branch-answer",
            message: {
                role: "assistant",
                content: [
                    { type: "thinking", thinking: "Private branch reasoning" },
                    { type: "text", text: "**Branch test answer**" }
                ],
                provider: "test",
                model: "test",
                api: "openai-completions",
                usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
                stopReason: "stop",
                timestamp
            }
        },
        { type: "message", id: "later-prompt", message: { role: "user", content: "Later parent prompt", timestamp } }
    ];
    writeFileSync(
        join(sessionsDirectory, `${branchFixtureSessionId}.jsonl`),
        `${records.map((record) => JSON.stringify(record)).join("\n")}\n`,
        "utf8"
    );
}

function writeTeamFixture(configDirectory: string): void {
    const directory = join(configDirectory, "sessions");
    mkdirSync(directory, { recursive: true });
    const root = { id: teamRootId, name: "Team Root" };
    const member = { id: teamMemberId, name: "Review Worker" };
    const teammates = ["Planner", "Researcher", "Builder", "Verifier"].map((name) => ({
        id: `agent-team-${name.toLowerCase()}`,
        name
    }));
    const members = [teammates[0]!, teammates[1]!, member, ...teammates.slice(2)];
    const timestamp = Date.now();
    const header = { type: "session", version: SESSION_FORMAT_VERSION, status: "active", createdAt: timestamp, permission: "auto-review" };
    for (const teammate of teammates) {
        writeFileSync(join(directory, `${teammate.id}.jsonl`),
            `${JSON.stringify({ ...header, ...teammate, agentParentId: root.id })}\n`, "utf8");
    }
    const record = (id: string, message: Record<string, unknown>) => JSON.stringify({ type: "message", id, message });
    const toolTurn = (name: string, args: Record<string, unknown>) => record(`${name}-turn`, {
        role: "assistant", timestamp, provider: "test", model: "test", api: "openai-completions",
        content: [{ type: "toolCall", id: name, name, arguments: args }],
        usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
        stopReason: "toolUse"
    });
    const toolResult = { role: "toolResult", timestamp, isError: false };
    const assignment = "Please review the proposed changes.";
    const spawnArgs = { name: member.name, task: assignment };
    const spawnOutput = JSON.stringify(member);
    writeFileSync(join(directory, `${root.id}.jsonl`), [
        JSON.stringify({ ...header, ...root }),
        toolTurn("spawn", spawnArgs),
        record("spawn-result", {
            ...toolResult, toolCallId: "spawn", toolName: "spawn", content: spawnOutput,
            details: { kind: "generic", name: "spawn", arguments: spawnArgs, status: "completed", output: spawnOutput }
        }),
        toolTurn("send_message", { agentId: member.id, message: "Send back the review." }),
        record("send-result", {
            ...toolResult, toolCallId: "send_message", toolName: "send_message",
            content: JSON.stringify({ messageId: "review-follow-up" })
        }),
        record("root-mail", {
            role: "user",
            context: "agent-mail",
            content: `Mailbox message from ${JSON.stringify(member.name)} (${member.id}):\nReview report: no issues found.`,
            timestamp
        }),
        ""
    ].join("\n"), "utf8");
    const status = { status: "completed", note: "No findings" };
    writeFileSync(join(directory, `${member.id}.jsonl`), [
        JSON.stringify({ ...header, ...member, agentParentId: root.id }),
        record("review-assignment", {
            role: "user",
            context: "agent-mail",
            content: `Mailbox message from ${JSON.stringify(root.name)} (${root.id}):\n${assignment}`,
            timestamp
        }),
        record("review-result", { role: "system", content: "Review is complete.", timestamp }),
        toolTurn("change_status", status),
        record("status-result", {
            ...toolResult, toolCallId: "change_status", toolName: "change_status", content: JSON.stringify(status),
            details: { kind: "agent.team", name: "change_status", arguments: status, status: "completed", output: "", result: status }
        }),
        ""
    ].join("\n"), "utf8");
    writeFileSync(join(configDirectory, "agent-teams.json"), JSON.stringify({
        version: 1,
        teams: [{
            rootId: root.id,
            archived: false,
            members: members.map((agent) => ({ ...agent, taskStatus: "completed" })),
            sharedboard: { content: "Current review findings", revision: 1, updatedAt: timestamp, updatedBy: member },
            mailbox: [{ id: "review-assignment", from: root, to: member, content: assignment, sentAt: timestamp, deliveredAt: timestamp }]
        }],
        detachedMail: [],
        pausedRoots: [],
        requests: []
    }), "utf8");
}

function definedEnvironment(): Record<string, string> {
    return Object.fromEntries(
        Object.entries(process.env).filter(
            (entry): entry is [string, string] => entry[1] !== undefined
        )
    );
}
