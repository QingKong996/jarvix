import {
    _electron as electron,
    expect,
    test as base,
    type ElectronApplication,
    type Page
} from "@playwright/test";
import {
    mkdirSync,
    mkdtempSync,
    rmSync,
    writeFileSync
} from "node:fs";
import { tmpdir } from "node:os";
import { join, parse, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { SESSION_FORMAT_VERSION } from "../../src/core/session/persistence/records.ts";
import type { JarvixBridge } from "../../src/protocol/ipc.ts";

const repoRoot = resolve(fileURLToPath(new URL("../..", import.meta.url)));
const branchFixtureSessionId = "message-action-parent";

type Client = {
    app: ElectronApplication;
    page: Page;
    runtimeErrors: string[];
    restart(): Promise<Page>;
};

const test = base.extend<{ client: Client; withBranchFixture: boolean }>({
    withBranchFixture: [false, { option: true }],
    client: async ({ withBranchFixture }, use) => {
        const profile = createProfile(withBranchFixture);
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

    await expect.poll(() => titleBar.evaluate((header) => {
        const overlay = (navigator as Navigator & {
            windowControlsOverlay?: { visible: boolean; getTitlebarAreaRect(): DOMRect };
        }).windowControlsOverlay;
        if (!overlay?.visible) {
            return false;
        }
        const area = overlay.getTitlebarAreaRect();
        const headerBounds = header.getBoundingClientRect();
        const borderWidth = Number.parseFloat(getComputedStyle(header).borderBottomWidth);
        return area.width < window.innerWidth
            && headerBounds.width === window.innerWidth
            && borderWidth > 0 && headerBounds.bottom - borderWidth >= area.bottom;
    })).toBe(true);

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

function createProfile(withBranchFixture: boolean): {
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

function definedEnvironment(): Record<string, string> {
    return Object.fromEntries(
        Object.entries(process.env).filter(
            (entry): entry is [string, string] => entry[1] !== undefined
        )
    );
}
