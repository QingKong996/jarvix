import { ChartColumn, Globe, Network, ScanEye, ShieldCheck, Terminal } from "lucide-react";

export type RightSidebarPanel = "context" | "background" | "usage" | "reviews" | "web" | "agents";

type RightSidebarLabelKey =
    | "rightSidebar.tabs.context"
    | "rightSidebar.tabs.background"
    | "rightSidebar.tabs.usage"
    | "rightSidebar.tabs.reviews"
    | "rightSidebar.tabs.web"
    | "rightSidebar.tabs.agents";

type RightSidebarPanelDefinition = {
    panel: RightSidebarPanel;
    labelKey: RightSidebarLabelKey;
    icon: typeof ScanEye;
};

const PANEL_DEFINITIONS = {
    context: {
        labelKey: "rightSidebar.tabs.context",
        icon: ScanEye
    },
    background: {
        labelKey: "rightSidebar.tabs.background",
        icon: Terminal
    },
    usage: {
        labelKey: "rightSidebar.tabs.usage",
        icon: ChartColumn
    },
    reviews: {
        labelKey: "rightSidebar.tabs.reviews",
        icon: ShieldCheck
    },
    web: {
        labelKey: "rightSidebar.tabs.web",
        icon: Globe
    },
    agents: {
        labelKey: "rightSidebar.tabs.agents",
        icon: Network
    }
} as const satisfies Record<RightSidebarPanel, Omit<RightSidebarPanelDefinition, "panel">>;

export const RIGHT_SIDEBAR_PANELS = (
    Object.keys(PANEL_DEFINITIONS) as RightSidebarPanel[]
).map((panel) => rightSidebarPanel(panel));

export function rightSidebarPanel(panel: RightSidebarPanel): RightSidebarPanelDefinition {
    return { panel, ...PANEL_DEFINITIONS[panel] };
}
