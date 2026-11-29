import { useLayoutEffect, useRef, useState, type ComponentProps } from "react";
import { ResizableHandle, ResizablePanel } from "@/components/ui/resizable";
import { RightSidebar } from "./RightSidebar.tsx";
import { RIGHT_SIDEBAR_PANEL_ID } from "./use-right-sidebar-layout.ts";

const PANEL_TRANSITION = "flex-grow 240ms cubic-bezier(0.22, 1, 0.36, 1)";

type RightSidebarPanelProps = Omit<ComponentProps<typeof RightSidebar>, "variant"> & {
    open: boolean;
};

export function RightSidebarPanel({
    open,
    onClose,
    ...sidebarProps
}: RightSidebarPanelProps) {
    const panelRef = useRef<HTMLDivElement>(null);
    const mountedRef = useRef(false);
    const [contentMounted, setContentMounted] = useState(open);

    useLayoutEffect(() => {
        const panel = panelRef.current;
        if (!panel) {
            return;
        }

        let frame = 0;
        let fallbackTimer = 0;
        const finishTransition = (): void => {
            window.clearTimeout(fallbackTimer);
            panel.style.transition = "";
            panel.removeEventListener("transitionend", handleTransitionEnd);
        };
        const handleTransitionEnd = (event: TransitionEvent): void => {
            if (event.propertyName === "flex-grow") {
                finishTransition();
                if (!open) {
                    setContentMounted(false);
                }
            }
        };

        if (!mountedRef.current) {
            mountedRef.current = true;
            panel.style.transition = "none";
            panel.setAttribute("data-sidebar-closed", "");
            if (!open) {
                setContentMounted(false);
                return;
            }
            void panel.offsetWidth;
            panel.style.transition = PANEL_TRANSITION;
            frame = requestAnimationFrame(() => {
                panel.addEventListener("transitionend", handleTransitionEnd);
                panel.removeAttribute("data-sidebar-closed");
            });
            return () => {
                cancelAnimationFrame(frame);
                finishTransition();
            };
        }

        if (open) {
            setContentMounted(true);
        } else {
            fallbackTimer = window.setTimeout(() => {
                finishTransition();
                setContentMounted(false);
            }, 300);
        }
        panel.style.transition = PANEL_TRANSITION;
        panel.addEventListener("transitionend", handleTransitionEnd);
        if (open) {
            panel.removeAttribute("data-sidebar-closed");
        } else {
            panel.setAttribute("data-sidebar-closed", "");
        }

        return () => {
            window.clearTimeout(fallbackTimer);
            panel.removeEventListener("transitionend", handleTransitionEnd);
        };
    }, [open]);

    return (
        <>
            <ResizableHandle
                data-testid="right-sidebar-resize-handle"
                className={open ? undefined : "pointer-events-none"}
                style={{
                    opacity: open ? 1 : 0,
                    transition: "opacity 240ms cubic-bezier(0.22, 1, 0.36, 1)"
                }}
            />
            <ResizablePanel
                id={RIGHT_SIDEBAR_PANEL_ID}
                defaultSize={480}
                minSize={320}
                maxSize={720}
                groupResizeBehavior="preserve-pixel-size"
                elementRef={panelRef}
                style={{ overflow: "hidden" }}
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
