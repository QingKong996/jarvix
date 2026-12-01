import { useLayoutEffect, useRef, useState, type ComponentProps, type RefObject } from "react";
import type { GroupImperativeHandle } from "react-resizable-panels";
import { ResizableHandle, ResizablePanel } from "@/components/ui/resizable";
import { RightSidebar } from "./RightSidebar.tsx";
import { RIGHT_SIDEBAR_PANEL_ID } from "./use-right-sidebar-layout.ts";

const PANEL_TRANSITION = "flex-grow 240ms cubic-bezier(0.22, 1, 0.36, 1)";
const DEFAULT_OPEN_SIZE = 50;

type RightSidebarPanelProps = Omit<ComponentProps<typeof RightSidebar>, "variant"> & {
    open: boolean;
    groupRef: RefObject<GroupImperativeHandle | null>;
    savedSize?: number;
};

export function RightSidebarPanel({
    open,
    groupRef,
    savedSize,
    onClose,
    ...sidebarProps
}: RightSidebarPanelProps) {
    const elementRef = useRef<HTMLDivElement>(null);
    const expandedSizeRef = useRef(savedSize || DEFAULT_OPEN_SIZE);
    const [contentMounted, setContentMounted] = useState(open);

    useLayoutEffect(() => {
        const element = elementRef.current;
        if (!element) {
            return;
        }

        element.style.transition = PANEL_TRANSITION;
        let timeout = 0;
        const frame = window.requestAnimationFrame(() => {
            const group = groupRef.current;
            if (!group) {
                return;
            }
            const layout = group.getLayout();
            const size = layout[RIGHT_SIDEBAR_PANEL_ID];
            const contentSize = layout.content;
            if (size === undefined || contentSize === undefined) {
                return;
            }
            if (!open && size === 0) {
                element.style.transition = "";
                setContentMounted(false);
                return;
            }

            if (!open) {
                expandedSizeRef.current = size;
            }
            const nextSize = open ? expandedSizeRef.current : 0;
            group.setLayout({
                ...layout,
                content: Math.max(0, contentSize + size - nextSize),
                [RIGHT_SIDEBAR_PANEL_ID]: nextSize
            });
            timeout = window.setTimeout(() => {
                element.style.transition = "";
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
            element.style.transition = "";
        };
    }, [open, groupRef]);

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
                minSize={256}
                maxSize="60%"
                collapsible={!open}
                disabled={!open}
                elementRef={elementRef}
                className="overflow-hidden"
            >
                {contentMounted ? (
                    <RightSidebar
                        variant="panel"
                        onClose={onClose}
                        {...sidebarProps}
                    />
                ) : null}
            </ResizablePanel>
        </>
    );
}
