import { BrowserWindow, nativeTheme, shell } from "electron";
import type { IpcMainInvokeEvent, TitleBarOverlay } from "electron";
import { join } from "node:path";
import { DEFAULT_THEME, type Theme } from "../protocol/config.ts";
import { mainLogger } from "./logger.ts";

const WINDOW_BACKGROUND: Record<Theme, string> = {
    dark: "#191919",
    light: "#ffffff"
};
const TITLE_BAR_OVERLAY: Record<Theme, TitleBarOverlay> = {
    dark: { color: "#141414", symbolColor: "#ececec", height: 40 },
    light: { color: "#f9f9f9", symbolColor: "#171717", height: 40 }
};
const supportsOverlayStyling = process.platform === "win32" || process.platform === "linux";
const log = mainLogger("window");

function activeTheme(theme: Theme | undefined): Theme {
    return theme ?? DEFAULT_THEME;
}

function isExternalUrl(url: string): boolean {
    return url.startsWith("https://") || url.startsWith("http://");
}

export class MainWindowController {
    private window: BrowserWindow | null = null;
    private theme: Theme = DEFAULT_THEME;

    get current(): BrowserWindow | null {
        if (!this.window || this.window.isDestroyed()) {
            return null;
        }
        return this.window;
    }

    applyTheme(theme: Theme | undefined): void {
        this.theme = activeTheme(theme);
        nativeTheme.themeSource = this.theme;
        const window = this.current;
        if (window) {
            window.setBackgroundColor(WINDOW_BACKGROUND[this.theme]);
            if (supportsOverlayStyling) {
                window.setTitleBarOverlay(TITLE_BAR_OVERLAY[this.theme]);
            }
        }
        log.debug("Applied window theme", { theme: this.theme, windowId: window?.id });
    }

    ensureOpen(): void {
        if (BrowserWindow.getAllWindows().length === 0) {
            this.open();
        }
    }

    focus(): void {
        const window = this.current;
        if (!window) {
            log.info("Focus requested without an open window");
            this.ensureOpen();
            return;
        }
        if (window.isMinimized()) {
            window.restore();
        }
        window.show();
        window.focus();
        log.debug("Focused main window", { windowId: window.id });
    }

    assertSender(event: IpcMainInvokeEvent): void {
        if (event.sender !== this.current?.webContents) {
            log.warn("Rejected IPC from an unexpected sender", {
                senderId: event.sender.id
            });
            throw new Error("Unexpected IPC sender");
        }
    }

    send(channel: string, payload: unknown): void {
        this.current?.webContents.send(channel, payload);
    }

    private open(): BrowserWindow {
        log.info("Creating main window", { theme: this.theme });
        const window = new BrowserWindow({
            width: 1080,
            height: 720,
            minWidth: 760,
            minHeight: 520,
            backgroundColor: WINDOW_BACKGROUND[this.theme],
            titleBarStyle: "hidden",
            titleBarOverlay: supportsOverlayStyling ? TITLE_BAR_OVERLAY[this.theme] : true,
            autoHideMenuBar: true,
            webPreferences: {
                preload: join(import.meta.dirname, "../preload/index.cjs"),
                contextIsolation: true,
                nodeIntegration: false,
                sandbox: true,
                webviewTag: true
            }
        });

        this.window = window;
        window.once("ready-to-show", () => {
            log.info("Main window is ready to show", { windowId: window.id });
        });
        window.on("closed", () => {
            log.info("Main window closed", { windowId: window.id });
            if (this.window === window) {
                this.window = null;
            }
        });
        window.webContents.on("did-finish-load", () => {
            log.info("Renderer finished loading", {
                windowId: window.id,
                url: window.webContents.getURL()
            });
        });

        window.webContents.setWindowOpenHandler(({ url }) => {
            if (isExternalUrl(url)) {
                log.info("Opening external URL in the system browser", { url });
                void shell.openExternal(url).catch((error: unknown) => {
                    log.error("Failed to open external URL", error, { url });
                });
            } else {
                log.warn("Blocked non-HTTP window.open request", { url });
            }
            return { action: "deny" };
        });

        window.webContents.on("will-navigate", (event, url) => {
            event.preventDefault();
            if (isExternalUrl(url)) {
                log.info("Redirecting navigation to the system browser", { url });
                void shell.openExternal(url).catch((error: unknown) => {
                    log.error("Failed to open external URL", error, { url });
                });
            } else {
                log.warn("Blocked navigation", { url });
            }
        });

        window.webContents.on(
            "will-attach-webview",
            (event, webPreferences, params) => {
                delete webPreferences.preload;
                webPreferences.nodeIntegration = false;
                webPreferences.nodeIntegrationInSubFrames = false;
                webPreferences.contextIsolation = true;
                webPreferences.sandbox = true;
                webPreferences.webSecurity = true;
                if (!isExternalUrl(params.src ?? "")) {
                    event.preventDefault();
                    log.warn("Blocked webview attachment", { url: params.src });
                }
            }
        );

        window.webContents.on("did-attach-webview", (_event, guest) => {
            guest.setWindowOpenHandler(({ url }) => {
                if (isExternalUrl(url)) {
                    log.info("Opening webview popup in the sidebar", { url });
                    void guest.loadURL(url).catch((error: unknown) => {
                        log.error("Failed to load webview popup URL", error, { url });
                    });
                } else {
                    log.warn("Blocked non-HTTP webview popup", { url });
                }
                return { action: "deny" };
            });
            guest.on("will-navigate", (event, url) => {
                if (!isExternalUrl(url)) {
                    event.preventDefault();
                    log.warn("Blocked non-HTTP webview navigation", { url });
                }
            });
        });

        const rendererUrl = process.env.ELECTRON_RENDERER_URL;
        const load = rendererUrl
            ? window.loadURL(rendererUrl)
            : window.loadFile(join(import.meta.dirname, "../renderer/index.html"));
        void load.catch((error: unknown) => {
            log.error("Failed to load renderer", error, {
                rendererUrl: rendererUrl ?? null
            });
        });

        return window;
    }
}
