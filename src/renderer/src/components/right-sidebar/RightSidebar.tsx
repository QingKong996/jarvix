import { lazy, Suspense, useEffect, useId } from "react";
import { PanelRightClose } from "lucide-react";
import { motion } from "motion/react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import type { JarvixConfig } from "../../../../protocol/config.ts";
import type { JarvixContextUsage } from "../../../../protocol/context-usage.ts";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";
import { ContextInspector } from "../context-inspector/ContextInspector.tsx";
import { Button } from "../ui/button.tsx";
import { BackgroundTasksPanel } from "./BackgroundTasksPanel.tsx";
import { PermissionReviewPanel } from "./PermissionReviewPanel.tsx";
import { RightSidebarNewTab } from "./RightSidebarNewTab.tsx";
import { RightSidebarTabBar } from "./RightSidebarTabBar.tsx";
import { shouldDismissRightSidebar } from "./right-sidebar-escape.ts";
import { activeSidebarTab } from "./sidebar-tabs.ts";
import type { RightSidebarTabs } from "./use-right-sidebar-tabs.ts";
import { UsagePanel } from "./UsagePanel.tsx";
import { WebPanel } from "./WebPanel.tsx";
import { panelTransition, quickTransition } from "../../motion.ts";

const AgentTeamPanel = lazy(() => import("./AgentTeamPanel.tsx").then(({ AgentTeamPanel }) => ({ default: AgentTeamPanel })));

type RightSidebarProps = {
    variant: "panel" | "overlay";
    deferCharts?: boolean;
    tabs: RightSidebarTabs;
    sessionId: string | null;
    providerContextRevision: number;
    contextUsage: JarvixContextUsage | null;
    config: JarvixConfig | null;
    sessions: JarvixSessionSummary[];
    onConfigChange: (config: JarvixConfig) => Promise<void>;
    onClose(): void;
};

export function RightSidebar({
    variant,
    deferCharts = false,
    tabs,
    sessionId,
    providerContextRevision,
    contextUsage,
    config,
    sessions,
    onConfigChange,
    onClose
}: RightSidebarProps) {
    const { t } = useTranslation();
    const titleId = useId();

    useEffect(() => {
        const handleKeyDown = (event: KeyboardEvent): void => {
            if (shouldDismissRightSidebar(event, document)) {
                onClose();
            }
        };
        window.addEventListener("keydown", handleKeyDown);
        return () => window.removeEventListener("keydown", handleKeyDown);
    }, [onClose]);

    const activeTab = activeSidebarTab(tabs.state);

    return (
        <>
            {variant === "overlay" ? (
                <motion.div
                    aria-hidden="true"
                    data-testid="right-sidebar-overlay"
                    onClick={onClose}
                    initial={{ opacity: 0 }}
                    animate={{ opacity: 1 }}
                    exit={{ opacity: 0 }}
                    transition={quickTransition}
                    className="absolute inset-0 z-20 bg-black/35 dark:bg-black/55"
                />
            ) : null}
            <motion.aside
                aria-labelledby={titleId}
                data-testid="right-sidebar"
                initial={variant === "overlay"
                    ? { opacity: 0, clipPath: "inset(0 0 0 100%)" }
                    : false}
                animate={variant === "overlay"
                    ? { opacity: 1, clipPath: "inset(0 0 0 0%)" }
                    : { opacity: 1 }}
                exit={variant === "overlay"
                    ? {
                        opacity: 0,
                        clipPath: "inset(0 0 0 100%)",
                        transition: quickTransition
                    }
                    : undefined}
                transition={panelTransition}
                className={cn(
                    "flex h-full min-h-0 w-full flex-col bg-sidebar",
                    variant === "overlay"
                        ? "absolute inset-y-0 right-0 z-30 w-[min(44rem,calc(100vw-2rem))] border-l border-border-strong shadow-panel dark:shadow-panel-dark"
                        : "shrink-0"
                )}
            >
                <h2 id={titleId} className="sr-only">
                    {t("rightSidebar.title")}
                </h2>
                <header className="relative flex h-10 shrink-0 items-center justify-between gap-2 px-3 before:pointer-events-none before:absolute before:inset-x-0 before:bottom-0 before:border-b before:border-border">
                    <RightSidebarTabBar tabs={tabs} onCloseSidebar={onClose} />
                    <Button
                        type="button"
                        variant="muted"
                        size="icon-sm"
                        aria-label={t("rightSidebar.close")}
                        title={t("rightSidebar.close")}
                        onClick={onClose}
                        data-testid="right-sidebar-close"
                    >
                        <PanelRightClose />
                    </Button>
                </header>
                <div className="flex min-h-0 flex-1 flex-col">
                    {activeTab.panel !== "web" ? (
                        <div className="flex min-h-0 flex-1 flex-col">
                            {activeTab.panel === null ? (
                                <RightSidebarNewTab onOpenPanel={tabs.openPanel} />
                            ) : activeTab.panel === "context" ? (
                                <ContextInspector
                                    sessionId={sessionId}
                                    providerContextRevision={providerContextRevision}
                                    contextUsage={contextUsage}
                                    deferCharts={deferCharts}
                                />
                            ) : activeTab.panel === "background" ? (
                                <BackgroundTasksPanel sessionId={sessionId} />
                            ) : activeTab.panel === "usage" ? (
                                <UsagePanel
                                    config={config}
                                    sessions={sessions}
                                    onConfigChange={onConfigChange}
                                />
                            ) : activeTab.panel === "agents" ? (
                                <Suspense fallback={null}>
                                    <AgentTeamPanel key={sessionId} sessionId={sessionId} />
                                </Suspense>
                            ) : (
                                <PermissionReviewPanel sessionId={sessionId} />
                            )}
                        </div>
                    ) : null}
                    {tabs.state.tabs.some((tab) => tab.panel === "web") ? (
                        <div className={cn(
                            "min-h-0 flex-1 flex-col",
                            activeTab.panel === "web" ? "flex" : "hidden"
                        )}>
                            <WebPanel />
                        </div>
                    ) : null}
                </div>
            </motion.aside>
        </>
    );
}
