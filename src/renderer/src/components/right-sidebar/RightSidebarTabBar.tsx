import { useLayoutEffect, useRef } from "react";
import { Globe, Plus, X } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { quickTransition } from "../../motion.ts";
import { Button } from "../ui/button.tsx";
import { rightSidebarPanel } from "./panel-registry.ts";
import type { RightSidebarTabs } from "./use-right-sidebar-tabs.ts";

type RightSidebarTabBarProps = {
    tabs: RightSidebarTabs;
    onCloseSidebar(): void;
};

export function RightSidebarTabBar({ tabs, onCloseSidebar }: RightSidebarTabBarProps) {
    const { t } = useTranslation();
    const activeTabRef = useRef<HTMLDivElement>(null);

    useLayoutEffect(() => {
        activeTabRef.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }, [tabs.state.activeTabId]);

    const closeTab = (id: string): void => {
        tabs.closeTab(id);
        if (tabs.state.tabs.length === 1) {
            onCloseSidebar();
        }
    };

    return (
        <div className="relative flex min-w-0 items-center gap-1 self-end">
            <div
                role="tablist"
                aria-label={t("rightSidebar.title")}
                className="flex min-w-0 items-center gap-0.5 overflow-x-auto scrollbar-none"
            >
                <AnimatePresence initial={false}>
                    {tabs.state.tabs.map((tab) => {
                        const active = tab.id === tabs.state.activeTabId;
                        const definition = tab.panel ? rightSidebarPanel(tab.panel) : null;
                        const label = definition ? t(definition.labelKey) : t("rightSidebar.newTab");
                        const Icon = definition?.icon ?? Globe;
                        return (
                            <motion.div
                                key={tab.id}
                                ref={active ? activeTabRef : undefined}
                                layout
                                initial={{ opacity: 0, scale: 0.96 }}
                                animate={{ opacity: 1, scale: 1 }}
                                exit={{ opacity: 0, scale: 0.96, width: 0 }}
                                transition={quickTransition}
                                className="shrink-0 overflow-hidden"
                            >
                                <div
                                    role="presentation"
                                    className={cn(
                                        "relative flex h-8 min-w-28 max-w-48 shrink-0 items-center rounded-t-lg border border-b-0 pr-1 pl-2.5 transition-colors",
                                        active
                                            ? "border-border bg-background text-foreground"
                                            : "border-transparent text-muted-foreground hover:bg-accent/70 hover:text-foreground"
                                    )}
                                >
                                    <button
                                        type="button"
                                        role="tab"
                                        aria-selected={active}
                                        onClick={() => tabs.activateTab(tab.id)}
                                        data-testid={tab.panel
                                            ? `right-sidebar-tab-${tab.panel}`
                                            : "right-sidebar-tab-new"}
                                        className="relative flex min-w-0 flex-1 items-center gap-1.5 rounded-sm py-1 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/25"
                                    >
                                        <Icon className="size-3.5 shrink-0" />
                                        <span className="truncate text-compact font-medium">{label}</span>
                                    </button>
                                    <button
                                        type="button"
                                        onClick={() => closeTab(tab.id)}
                                        aria-label={t("rightSidebar.closeTab", { name: label })}
                                        title={t("rightSidebar.closeTab", { name: label })}
                                        className="relative ml-1 inline-flex size-5 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors outline-none hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/25"
                                    >
                                        <X className="size-3" />
                                    </button>
                                </div>
                            </motion.div>
                        );
                    })}
                </AnimatePresence>
            </div>
            <Button
                type="button"
                variant="muted"
                size="icon-sm"
                onClick={tabs.addTab}
                aria-label={t("rightSidebar.newTab")}
                title={t("rightSidebar.newTab")}
                data-testid="right-sidebar-add-tab"
            >
                <Plus />
            </Button>
        </div>
    );
}
