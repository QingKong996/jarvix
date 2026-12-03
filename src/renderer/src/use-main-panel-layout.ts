import { useCallback, useRef, useState } from "react";
import { useDefaultLayout, type GroupProps } from "react-resizable-panels";
import { RIGHT_SIDEBAR_PANEL_ID } from "./components/right-sidebar/use-right-sidebar-layout.ts";

export const MAIN_LAYOUT_ID = "jarvix:main";
export const LEFT_SIDEBAR_PANEL_ID = "sidebar";
export const CONTENT_PANEL_MIN_PERCENT = 30;

const LEFT_SIDEBAR_WIDTH_KEY = `${MAIN_LAYOUT_ID}:left-sidebar-width`;
const DEFAULT_LEFT_SIDEBAR_WIDTH = 280;

export function useMainPanelLayout(panelIds: string[]) {
    const groupElementRef = useRef<HTMLDivElement>(null);
    const previousLeftWidth = useRef<number | undefined>(undefined);
    const [leftDefaultWidth] = useState(() => {
        const width = Number(localStorage.getItem(LEFT_SIDEBAR_WIDTH_KEY));
        return Number.isFinite(width) && width > 0 ? width : DEFAULT_LEFT_SIDEBAR_WIDTH;
    });
    const { defaultLayout, onLayoutChanged: saveLayout } = useDefaultLayout({
        id: MAIN_LAYOUT_ID,
        panelIds,
        onlySaveAfterUserInteractions: true
    });

    const onLayoutChanged = useCallback<NonNullable<GroupProps["onLayoutChanged"]>>((layout, meta) => {
        const group = groupElementRef.current;
        const leftPercentage = layout[LEFT_SIDEBAR_PANEL_ID];
        if (group && leftPercentage !== undefined) {
            const separatorWidth = Array.from(group.querySelectorAll<HTMLElement>(":scope > [role='separator']"))
                .reduce((width, separator) => width + separator.offsetWidth, 0);
            const leftWidth = Math.round((group.clientWidth - separatorWidth) * leftPercentage / 100);
            if (meta.isUserInteraction && leftWidth > 0 && leftWidth !== previousLeftWidth.current) {
                localStorage.setItem(LEFT_SIDEBAR_WIDTH_KEY, String(leftWidth));
            }
            previousLeftWidth.current = leftWidth;
        }
        saveLayout(layout, meta);
    }, [saveLayout]);

    return {
        groupElementRef,
        leftDefaultWidth,
        savedRightSize: defaultLayout?.[RIGHT_SIDEBAR_PANEL_ID],
        onLayoutChanged
    };
}
