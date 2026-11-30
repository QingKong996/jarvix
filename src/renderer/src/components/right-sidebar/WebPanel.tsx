import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { ArrowLeft, ArrowRight, RotateCw, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui/button.tsx";
import { resolveWebAddress } from "./web-address.ts";

const HOME_URL = "https://www.bing.com";

export function WebPanel() {
    const { t } = useTranslation();
    const webviewRef = useRef<HTMLElement & {
        getURL(): string;
        canGoBack(): boolean;
        canGoForward(): boolean;
        goBack(): void;
        goForward(): void;
        reload(): void;
        stop(): void;
        loadURL(url: string): Promise<void>;
    }>(null);
    const [address, setAddress] = useState(HOME_URL);
    const [canGoBack, setCanGoBack] = useState(false);
    const [canGoForward, setCanGoForward] = useState(false);
    const [loading, setLoading] = useState(true);
    const editingRef = useRef(false);

    const syncNavigation = useCallback((): void => {
        const webview = webviewRef.current;
        if (!webview) {
            return;
        }
        setCanGoBack(webview.canGoBack());
        setCanGoForward(webview.canGoForward());
        if (!editingRef.current) {
            setAddress(webview.getURL() || HOME_URL);
        }
    }, []);

    useEffect(() => {
        const webview = webviewRef.current;
        if (!webview) {
            return;
        }
        const handleNavigation = (): void => syncNavigation();
        const handleStart = (): void => setLoading(true);
        const handleStop = (): void => {
            setLoading(false);
            syncNavigation();
        };

        webview.addEventListener("did-navigate", handleNavigation);
        webview.addEventListener("did-navigate-in-page", handleNavigation);
        webview.addEventListener("did-start-loading", handleStart);
        webview.addEventListener("did-stop-loading", handleStop);
        return () => {
            webview.removeEventListener("did-navigate", handleNavigation);
            webview.removeEventListener("did-navigate-in-page", handleNavigation);
            webview.removeEventListener("did-start-loading", handleStart);
            webview.removeEventListener("did-stop-loading", handleStop);
        };
    }, [syncNavigation]);

    const navigate = (event: FormEvent<HTMLFormElement>): void => {
        event.preventDefault();
        const target = resolveWebAddress(address);
        const webview = webviewRef.current;
        if (!target || !webview) {
            return;
        }
        editingRef.current = false;
        setAddress(target);
        setLoading(true);
        void webview.loadURL(target).catch(() => {
            setLoading(false);
            syncNavigation();
        });
    };

    const goBack = (): void => {
        webviewRef.current?.goBack();
    };

    const goForward = (): void => {
        webviewRef.current?.goForward();
    };

    const reloadOrStop = (): void => {
        const webview = webviewRef.current;
        if (!webview) {
            return;
        }
        if (loading) {
            webview.stop();
        } else {
            webview.reload();
        }
    };

    return (
        <section className="flex h-full min-h-0 flex-col bg-background">
            <div className="flex h-11 shrink-0 items-center gap-1 border-b border-border px-2">
                <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    aria-label={t("rightSidebar.web.back")}
                    title={t("rightSidebar.web.back")}
                    disabled={!canGoBack}
                    onClick={goBack}
                    className="text-muted-foreground hover:text-foreground"
                >
                    <ArrowLeft />
                </Button>
                <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    aria-label={t("rightSidebar.web.forward")}
                    title={t("rightSidebar.web.forward")}
                    disabled={!canGoForward}
                    onClick={goForward}
                    className="text-muted-foreground hover:text-foreground"
                >
                    <ArrowRight />
                </Button>
                <form onSubmit={navigate} className="min-w-0 flex-1">
                    <input
                        type="text"
                        value={address}
                        onChange={(event) => {
                            editingRef.current = true;
                            setAddress(event.target.value);
                        }}
                        onFocus={(event) => {
                            editingRef.current = true;
                            event.currentTarget.select();
                        }}
                        onBlur={() => {
                            editingRef.current = false;
                            syncNavigation();
                        }}
                        aria-label={t("rightSidebar.web.address")}
                        placeholder={t("rightSidebar.web.addressPlaceholder")}
                        spellCheck={false}
                        autoCapitalize="off"
                        autoCorrect="off"
                        className="h-7 w-full rounded-md border border-transparent bg-surface-subtle px-2.5 text-xs text-foreground transition-colors outline-none placeholder:text-muted-foreground hover:border-border focus:border-foreground/30 focus:ring-2 focus:ring-ring/20"
                    />
                </form>
                <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    aria-label={loading
                        ? t("rightSidebar.web.stop")
                        : t("rightSidebar.web.reload")}
                    title={loading
                        ? t("rightSidebar.web.stop")
                        : t("rightSidebar.web.reload")}
                    onClick={reloadOrStop}
                    className="text-muted-foreground hover:text-foreground"
                >
                    {loading ? <X /> : <RotateCw />}
                </Button>
            </div>
            <webview
                ref={webviewRef}
                src={HOME_URL}
                partition="persist:jarvix-web"
                webpreferences="contextIsolation=yes,nodeIntegration=no,sandbox=yes"
                data-testid="web-panel"
                className="flex min-h-0 w-full flex-1 bg-white"
            />
        </section>
    );
}
