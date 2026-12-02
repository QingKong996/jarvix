import { useCallback } from "react";
import { useDraggable, useDroppable } from "@dnd-kit/core";
import { Archive, LoaderCircle, Pencil, Sparkles, Trash2 } from "lucide-react";
import { useIsPresent } from "motion/react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";
import { Button } from "../ui/button.tsx";
import {
    ContextMenu,
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuTrigger
} from "../ui/context-menu.tsx";

type SidebarSessionItemProps = {
    session: JarvixSessionSummary;
    dragId: string;
    groupPresent: boolean;
    active: boolean;
    running: boolean;
    busy: boolean;
    onSelect(sessionId: string): void;
    onRename(session: JarvixSessionSummary): void;
    onAutoName(sessionId: string): void;
    onArchive(sessionId: string): void;
    onRequestDelete(session: JarvixSessionSummary): void;
};

export function SidebarSessionItem({
    session,
    dragId,
    groupPresent,
    active: selected,
    running,
    busy,
    onSelect,
    onRename,
    onAutoName,
    onArchive,
    onRequestDelete
}: SidebarSessionItemProps) {
    const { t } = useTranslation();
    const rowPresent = useIsPresent();
    const present = groupPresent && rowPresent;
    const active = present && selected;
    const actionsDisabled = busy || running || !present;
    const { attributes, listeners, setNodeRef: setDraggableNodeRef, isDragging } = useDraggable({
        id: dragId,
        data: { type: "session", session },
        disabled: actionsDisabled
    });
    const { setNodeRef: setDroppableNodeRef, isOver } = useDroppable({
        id: `drop:${dragId}`,
        data: {
            type: "session-drop",
            sessionId: session.id,
            projectId: session.projectId ?? null
        },
        disabled: busy || !present
    });
    const setNodeRef = useCallback((node: HTMLElement | null): void => {
        setDraggableNodeRef(node);
        setDroppableNodeRef(node);
    }, [setDraggableNodeRef, setDroppableNodeRef]);

    return (
        <ContextMenu>
            <ContextMenuTrigger asChild disabled={actionsDisabled}>
                <div
                    ref={setNodeRef}
                    inert={!present}
                    data-session-id={present ? session.id : undefined}
                    data-session-status={session.status}
                    data-session-running={running ? "true" : undefined}
                    data-session-project={session.projectId ?? "temporary"}
                    data-session-working-directory={session.workingDirectory}
                    className={cn(
                        "group relative flex h-9 w-full items-center overflow-hidden rounded-lg text-sm transition-colors",
                        active
                            ? "font-medium text-accent-foreground"
                            : "text-muted-foreground hover:bg-accent/70 hover:text-foreground",
                        isOver && "bg-accent/50 text-foreground",
                        isDragging && "opacity-35"
                    )}
                >
                    {active ? (
                        <span
                            aria-hidden="true"
                            className="absolute inset-0 rounded-lg bg-accent"
                        />
                    ) : null}
                    <button
                        type="button"
                        aria-current={active ? "page" : undefined}
                        title={isDragging ? undefined : session.name}
                        onClick={() => onSelect(session.id)}
                        disabled={busy}
                        className="relative z-10 flex h-full min-w-0 flex-1 cursor-grab items-center rounded-lg pr-1.5 pl-8 text-left text-sm outline-none disabled:cursor-not-allowed disabled:opacity-50 focus-visible:ring-2 focus-visible:ring-ring/25 active:cursor-grabbing"
                        {...attributes}
                        {...listeners}
                    >
                        <span className="min-w-0 flex-1 truncate">{session.name}</span>
                    </button>
                    {running ? (
                        <span
                            role="status"
                            aria-label={t("sessions.running")}
                            title={t("sessions.running")}
                            className="relative z-10 mr-2 inline-flex shrink-0 text-muted-foreground"
                        >
                            <LoaderCircle className="size-3.5 animate-spin" />
                        </span>
                    ) : (
                        <Button
                            type="button"
                            variant="reveal"
                            size="icon-xs"
                            aria-label={t("sessions.archive")}
                            title={t("sessions.archive")}
                            disabled={busy}
                            onClick={() => onArchive(session.id)}
                            className="relative z-10 mr-1 shrink-0"
                        >
                            <Archive />
                        </Button>
                    )}
                </div>
            </ContextMenuTrigger>
            <ContextMenuContent className="w-44">
                <ContextMenuItem onSelect={() => onRename(session)}>
                    <Pencil />
                    {t("sessions.rename")}
                </ContextMenuItem>
                <ContextMenuItem onSelect={() => onAutoName(session.id)}>
                    <Sparkles />
                    {t("sessions.autoName")}
                </ContextMenuItem>
                <ContextMenuItem
                    className="text-destructive focus:bg-destructive/10 focus:text-destructive"
                    onSelect={() => onRequestDelete(session)}
                >
                    <Trash2 />
                    {t("sessions.delete")}
                </ContextMenuItem>
            </ContextMenuContent>
        </ContextMenu>
    );
}
