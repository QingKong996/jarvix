import { useEffect, useState } from "react";
import { Copy, Minus, Square, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "./ui/button.tsx";

const bridge = window.jarvix;

export function WindowTitleBar(): React.JSX.Element {
    const { t } = useTranslation();
    const isMac = bridge?.platform === "darwin";
    const showWindowControls = Boolean(bridge) && !isMac;
    const [maximized, setMaximized] = useState(false);

    useEffect(() => {
        if (!showWindowControls) {
            return;
        }
        let active = true;
        const syncWindowState = (): void => {
            void bridge.getWindowState()
                .then((state) => {
                    if (active) {
                        setMaximized(state.maximized);
                    }
                })
                .catch(() => undefined);
        };
        syncWindowState();
        window.addEventListener("resize", syncWindowState);
        return () => {
            active = false;
            window.removeEventListener("resize", syncWindowState);
        };
    }, [showWindowControls]);

    const toggleMaximize = (): void => {
        void bridge.toggleMaximizeWindow()
            .then((state) => setMaximized(state.maximized))
            .catch(() => undefined);
    };

    return (
        <header
            data-testid="window-title-bar"
            data-platform={bridge?.platform}
            className="window-title-bar flex h-10 shrink-0 border-b border-border bg-sidebar select-none"
        >
            <div className={`window-title-bar-content flex min-w-0 flex-1 items-center ${isMac ? "pl-20" : "pl-3"}`}>
                <span className="shrink-0 text-body font-semibold tracking-tight text-foreground">Jarvix</span>
            </div>
            {showWindowControls ? (
                <div
                    data-testid="window-controls"
                    className="window-title-bar-controls flex h-full shrink-0 items-stretch"
                >
                    <Button
                        type="button"
                        variant="muted"
                        size="window"
                        aria-label={t("ui.windowControls.minimize")}
                        title={t("ui.windowControls.minimize")}
                        onClick={() => void bridge.minimizeWindow()}
                    >
                        <Minus className="size-3.5" strokeWidth={1.8} />
                    </Button>
                    <Button
                        type="button"
                        variant="muted"
                        size="window"
                        aria-label={t(maximized ? "ui.windowControls.restore" : "ui.windowControls.maximize")}
                        title={t(maximized ? "ui.windowControls.restore" : "ui.windowControls.maximize")}
                        onClick={toggleMaximize}
                    >
                        {maximized
                            ? <Copy className="size-3" strokeWidth={1.8} />
                            : <Square className="size-3" strokeWidth={1.8} />}
                    </Button>
                    <Button
                        type="button"
                        variant="window-close"
                        size="window"
                        aria-label={t("ui.windowControls.close")}
                        title={t("ui.windowControls.close")}
                        onClick={() => void bridge.closeWindow()}
                    >
                        <X className="size-3.5" strokeWidth={1.8} />
                    </Button>
                </div>
            ) : null}
        </header>
    );
}
