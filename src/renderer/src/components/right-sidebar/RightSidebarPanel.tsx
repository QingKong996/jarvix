import { useLayoutEffect, useRef, useState, type ComponentProps, type RefObject } from "react";
import type { GroupImperativeHandle } from "react-resizable-panels";
import { ResizableHandle, ResizablePanel } from "@/components/ui/resizable";
import { CONTENT_PANEL_MIN_PERCENT, LEFT_SIDEBAR_PANEL_ID } from "@/use-main-panel-layout";
import { RightSidebar } from "./RightSidebar.tsx";
import { RIGHT_SIDEBAR_MIN_SIZE, RIGHT_SIDEBAR_PANEL_ID } from "./use-right-sidebar-layout.ts";

const PANEL_TRANSITION = "flex-grow 240ms cubic-bezier(0.22, 1, 0.36, 1)";
const DEFAULT_OPEN_SIZE = 50;
const MAX_OPEN_SIZE = 60;

type RightSidebarPanelProps = Omit<ComponentProps<typeof RightSidebar>, "variant"> & {
    open: boolean;
    groupRef: RefObject<GroupImperativeHandle | null>;
    contentRef: RefObject<HTMLDivElement | null>;
    savedSize?: number;
};

export function RightSidebarPanel({
    open,
    groupRef,
    contentRef,
    savedSize,
    onClose,
    ...sidebarProps
}: RightSidebarPanelProps) {
    const elementRef = useRef<HTMLDivElement>(null);
    const expandedSizeRef = useRef(savedSize || DEFAULT_OPEN_SIZE);
    const [contentMounted, setContentMounted] = useState(open);
    // Applying resize constraints with `open` would clamp the panel before its transition starts.
    const [constraintsActive, setConstraintsActive] = useState(false);
    const [chartsSettled, setChartsSettled] = useState(false);

    useLayoutEffect(() => {
        if (open) {
            setChartsSettled(false);
        }
        const element = elementRef.current;
        const contentElement = contentRef.current;
        if (!element || !contentElement) {
            return;
        }

        element.style.transition = PANEL_TRANSITION;
        contentElement.style.transition = PANEL_TRANSITION;
        const clearTransition = (): void => {
            element.style.transition = "";
            contentElement.style.transition = "";
        };
        let timeout = 0;
        const frame = window.requestAnimationFrame(() => {
            const group = groupRef.current;
            if (!group) {
                return;
            }
            const layout = group.getLayout();
            const size = layout[RIGHT_SIDEBAR_PANEL_ID];
            const contentSize = layout.content;
            const leftSize = layout[LEFT_SIDEBAR_PANEL_ID];
            if (size === undefined || contentSize === undefined || leftSize === undefined) {
                return;
            }
            if (!open && size === 0) {
                clearTransition();
                setConstraintsActive(false);
                setContentMounted(false);
                return;
            }

            if (!open) {
                expandedSizeRef.current = size;
            }
            const maxOpenSize = Math.min(
                MAX_OPEN_SIZE,
                100 - leftSize - CONTENT_PANEL_MIN_PERCENT
            );
            const nextSize = open
                ? Math.min(expandedSizeRef.current, Math.max(0, maxOpenSize))
                : 0;
            group.setLayout({
                ...layout,
                content: Math.max(0, contentSize + size - nextSize),
                [RIGHT_SIDEBAR_PANEL_ID]: nextSize
            });
            setConstraintsActive(open);
            timeout = window.setTimeout(() => {
                clearTransition();
                if (open) {
                    setChartsSettled(true);
                }
                if (!open) {
                    setContentMounted(false);
                }
            }, 240);
        });
        if (open) {
            setContentMounted(true);
        }
        return () => {
            window.cancelAnimationFrame(frame);
            window.clearTimeout(timeout);
            clearTransition();
        };
    }, [contentRef, open, groupRef]);

    const constrained = open && constraintsActive;

    return (
        <>
            <ResizableHandle
                data-testid="right-sidebar-resize-handle"
                data-sidebar-handle=""
                data-sidebar-hidden={open ? undefined : ""}
                disabled={!open}
            />
            <ResizablePanel
                id={RIGHT_SIDEBAR_PANEL_ID}
                defaultSize="0%"
                minSize={constrained ? RIGHT_SIDEBAR_MIN_SIZE : 0}
                collapsedSize={constrained ? RIGHT_SIDEBAR_MIN_SIZE : 0}
                maxSize={`${MAX_OPEN_SIZE}%`}
                collapsible
                disabled={!open}
                elementRef={elementRef}
                className="overflow-hidden"
            >
                {contentMounted ? (
                    <RightSidebar
                        variant="panel"
                        deferCharts={!chartsSettled}
                        onClose={onClose}
                        {...sidebarProps}
                    />
                ) : null}
            </ResizablePanel>
        </>
    );
}
