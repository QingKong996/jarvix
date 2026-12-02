import { useState } from "react";
import { useDraggable, useDroppable } from "@dnd-kit/core";
import { ChevronRight, Folder, Inbox, Plus, Settings2 } from "lucide-react";
import { AnimatePresence, motion, useIsPresent } from "motion/react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import type { JarvixProject } from "../../../../protocol/project.ts";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";
import { quickTransition, smoothTransition } from "../../motion.ts";
import { Button } from "../ui/button.tsx";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "../ui/collapsible.tsx";
import { SidebarSessionItem } from "./SidebarSessionItem.tsx";
import { dropTargetId, type SessionGroup } from "./session-groups.ts";

type SidebarSessionGroupProps = {
    group: SessionGroup;
    activeSessionId: string | null;
    runningSessionIds: ReadonlySet<string>;
    busy: boolean;
    projectDragging: boolean;
    projectDropGap?: "before" | "after";
    onSelectSession(sessionId: string): void;
    onNewSession(projectId?: string | null): void;
    onRenameSession(session: JarvixSessionSummary): void;
    onAutoNameSession(sessionId: string): void;
    onArchiveSession(sessionId: string): void;
    onRequestDeleteSession(session: JarvixSessionSummary): void;
    onOpenProjectDetails(project: JarvixProject): void;
};

export function SidebarSessionGroup({
    group,
    activeSessionId,
    runningSessionIds,
    busy,
    projectDragging,
    projectDropGap,
    onSelectSession,
    onNewSession,
    onRenameSession,
    onAutoNameSession,
    onArchiveSession,
    onRequestDeleteSession,
    onOpenProjectDetails
}: SidebarSessionGroupProps) {
    const { t } = useTranslation();
    const present = useIsPresent();
    const [open, setOpen] = useState(true);
    const projectId = group.project?.id ?? null;
    const { setNodeRef, isOver } = useDroppable({
        id: dropTargetId(projectId),
        data: { type: "group", projectId },
        disabled: !present
    });
    const {
        attributes: projectAttributes,
        listeners: projectListeners,
        setNodeRef: setProjectNodeRef,
        isDragging
    } = useDraggable({
        id: `project-drag:${projectId ?? "temporary"}`,
        data: group.project ? { type: "project", project: group.project } : {},
        disabled: !group.project || busy
    });
    const label = group.project?.name ?? t("projects.temporary");
    const GroupIcon = group.project ? Folder : Inbox;

    return (
        <Collapsible open={open} onOpenChange={setOpen} asChild>
            <section
                ref={setNodeRef}
                inert={!present}
                data-project-group={projectId ?? "temporary"}
                data-project-draggable={group.project ? "true" : undefined}
                className={cn(
                    "relative rounded-xl transition-colors",
                    isOver && !projectDragging && "z-10 bg-accent/60 ring-1 ring-foreground/25",
                    isDragging && "opacity-35"
                )}
            >
                {projectDropGap ? (
                    <span
                        aria-hidden="true"
                        className={cn(
                            "pointer-events-none absolute right-2 left-2 z-20 h-0.5 rounded-full bg-foreground/45",
                            projectDropGap === "before" ? "top-0" : "bottom-0"
                        )}
                    />
                ) : null}
                <div className="flex items-center gap-0.5">
                    <CollapsibleTrigger asChild>
                        <button
                            ref={group.project ? setProjectNodeRef : undefined}
                            type="button"
                            className={cn(
                                "flex h-9 min-w-0 flex-1 items-center gap-2 rounded-lg px-2.5 text-left text-sm font-medium text-foreground outline-none transition-colors hover:bg-accent/70 focus-visible:ring-2 focus-visible:ring-ring/25",
                                group.project && "cursor-grab active:cursor-grabbing"
                            )}
                            title={label}
                            {...(group.project ? projectAttributes : {})}
                            {...(group.project ? projectListeners : {})}
                        >
                            <motion.span
                                aria-hidden="true"
                                animate={{ rotate: open ? 90 : 0 }}
                                transition={quickTransition}
                                className="inline-flex shrink-0 text-muted-foreground"
                            >
                                <ChevronRight className="size-3.5" />
                            </motion.span>
                            <GroupIcon className="size-4 shrink-0 text-muted-foreground" />
                            <span className="min-w-0 flex-1 truncate">{label}</span>
                        </button>
                    </CollapsibleTrigger>
                    {group.project ? (
                        <>
                            <Button
                                type="button"
                                variant="muted"
                                size="icon-xs"
                                aria-label={t("projects.newSessionIn", { name: group.project.name })}
                                title={t("projects.newSession")}
                                onClick={() => onNewSession(group.project!.id)}
                                disabled={busy}
                            >
                                <Plus />
                            </Button>
                            <Button
                                type="button"
                                variant="muted"
                                size="icon-xs"
                                aria-label={t("projects.details.open")}
                                title={t("projects.details.open")}
                                onClick={() => onOpenProjectDetails(group.project!)}
                            >
                                <Settings2 />
                            </Button>
                        </>
                    ) : null}
                </div>

                <CollapsibleContent asChild>
                    <motion.div
                        initial={{ height: 0, opacity: 0 }}
                        animate={{ height: "auto", opacity: 1 }}
                        transition={smoothTransition}
                        className="overflow-hidden"
                    >
                        <div className="flex flex-col gap-0.5 py-0.5">
                            <AnimatePresence initial={false}>
                                {group.sessions.map((session) => (
                                    <motion.div
                                        key={session.id}
                                        layout="position"
                                        initial={{ opacity: 0, y: -4 }}
                                        animate={{ opacity: 1, y: 0 }}
                                        exit={{ opacity: 0, height: 0, y: -4 }}
                                        transition={quickTransition}
                                        className="overflow-hidden"
                                    >
                                        <SidebarSessionItem
                                            session={session}
                                            dragId={`session:${group.key}:${session.id}`}
                                            groupPresent={present}
                                            active={session.id === activeSessionId}
                                            running={runningSessionIds.has(session.id)}
                                            busy={busy}
                                            onSelect={onSelectSession}
                                            onRename={onRenameSession}
                                            onAutoName={onAutoNameSession}
                                            onArchive={onArchiveSession}
                                            onRequestDelete={onRequestDeleteSession}
                                        />
                                    </motion.div>
                                ))}
                            </AnimatePresence>
                        </div>
                    </motion.div>
                </CollapsibleContent>
            </section>
        </Collapsible>
    );
}
