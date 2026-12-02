import { useState } from "react";
import {
    DndContext,
    DragOverlay,
    PointerSensor,
    pointerWithin,
    useSensor,
    useSensors,
    type CollisionDetection,
    type DragEndEvent,
    type DragOverEvent,
    type DragStartEvent
} from "@dnd-kit/core";
import { Folder, FolderPlus, Plus, Settings } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { useTranslation } from "react-i18next";
import type { JarvixProject } from "../../../../protocol/project.ts";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";
import { quickTransition } from "../../motion.ts";
import { NavigationItem } from "../common/NavigationItem.tsx";
import { DeleteSessionDialog } from "../sessions/DeleteSessionDialog.tsx";
import { RenameSessionDialog } from "../sessions/RenameSessionDialog.tsx";
import { Button } from "../ui/button.tsx";
import { SidebarSessionGroup } from "./SidebarSessionGroup.tsx";
import {
    isGroupDropData,
    isProjectDragData,
    isSessionDragData,
    isSessionDropData,
    moveId,
    projectGroups
} from "./session-groups.ts";

type SidebarProps = {
    projects: JarvixProject[];
    sessions: JarvixSessionSummary[];
    activeSessionId: string | null;
    runningSessionIds: ReadonlySet<string>;
    busy: boolean;
    onSelectSession(sessionId: string): void;
    onNewProject(): void;
    onNewSession(projectId?: string | null): void;
    onMoveSession(
        sessionId: string,
        projectId: string | null,
        orderedSessionIds: string[]
    ): void;
    onReorderProjects(projectIds: string[]): void;
    onReorderSessions(sessionIds: string[]): void;
    onRenameSession(sessionId: string, name: string): Promise<boolean>;
    onAutoNameSession(sessionId: string): Promise<boolean>;
    onArchiveSession(sessionId: string): Promise<boolean>;
    onDeleteSession(sessionId: string): Promise<boolean>;
    onOpenProjectDetails(project: JarvixProject): void;
    onOpenSettings(): void;
};

export function Sidebar({
    projects,
    sessions,
    activeSessionId,
    runningSessionIds,
    busy,
    onSelectSession,
    onNewProject,
    onNewSession,
    onMoveSession,
    onReorderProjects,
    onReorderSessions,
    onRenameSession,
    onAutoNameSession,
    onArchiveSession,
    onDeleteSession,
    onOpenProjectDetails,
    onOpenSettings
}: SidebarProps) {
    const { t } = useTranslation();
    const [draggedSession, setDraggedSession] = useState<JarvixSessionSummary | null>(null);
    const [draggedProject, setDraggedProject] = useState<JarvixProject | null>(null);
    const [projectDropGap, setProjectDropGap] = useState<{
        groupKey: string;
        position: "before" | "after";
    } | null>(null);
    const [renameTarget, setRenameTarget] = useState<JarvixSessionSummary | null>(null);
    const [deleteTarget, setDeleteTarget] = useState<JarvixSessionSummary | null>(null);
    const sensors = useSensors(useSensor(PointerSensor, {
        activationConstraint: { distance: 6 }
    }));
    const groups = projectGroups(projects, sessions);
    const knownProjectIds = new Set(projects.map((project) => project.id));

    function handleDragStart(event: DragStartEvent): void {
        setProjectDropGap(null);
        const data = event.active.data.current;
        if (isSessionDragData(data)) {
            setDraggedSession(data.session);
        } else if (isProjectDragData(data)) {
            setDraggedProject(data.project);
        }
    }

    function handleDragEnd(event: DragEndEvent): void {
        setProjectDropGap(null);
        setDraggedSession(null);
        setDraggedProject(null);
        const data = event.active.data.current;
        if (isProjectDragData(data)) {
            handleProjectDragEnd(event, data.project);
            return;
        }
        if (isSessionDragData(data)) {
            handleSessionDragEnd(event, data.session);
        }
    }

    function handleDragOver(event: DragOverEvent): void {
        const data = event.active.data.current;
        const overData = event.over?.data.current;
        if (!isProjectDragData(data) || !isGroupDropData(overData)) {
            setProjectDropGap(null);
            return;
        }

        const projectIds = groups.flatMap((group) => (
            group.project ? [group.project.id] : []
        ));
        if (overData.projectId === null) {
            const next = [
                ...projectIds.filter((projectId) => projectId !== data.project.id),
                data.project.id
            ];
            setProjectDropGap(sameIds(projectIds, next)
                ? null
                : { groupKey: "temporary", position: "before" });
            return;
        }

        const currentIndex = projectIds.indexOf(data.project.id);
        const targetIndex = projectIds.indexOf(overData.projectId);
        if (currentIndex === -1 || targetIndex === -1 || currentIndex === targetIndex) {
            setProjectDropGap(null);
            return;
        }
        const next = moveId(
            projectIds,
            data.project.id,
            overData.projectId,
            targetIndex > currentIndex
        );
        setProjectDropGap(sameIds(projectIds, next)
            ? null
            : {
                groupKey: overData.projectId,
                position: targetIndex > currentIndex ? "after" : "before"
            });
    }

    function handleProjectDragEnd(
        event: DragEndEvent,
        project: JarvixProject
    ): void {
        const overData = event.over?.data.current;
        if (!isGroupDropData(overData)) {
            return;
        }
        const projectIds = groups.flatMap((group) => (
            group.project ? [group.project.id] : []
        ));
        if (overData.projectId === null) {
            const next = [
                ...projectIds.filter((projectId) => projectId !== project.id),
                project.id
            ];
            if (!sameIds(projectIds, next)) {
                onReorderProjects(next);
            }
            return;
        }

        const currentIndex = projectIds.indexOf(project.id);
        const targetIndex = projectIds.indexOf(overData.projectId);
        if (currentIndex === -1 || targetIndex === -1) {
            return;
        }
        const next = moveId(
            projectIds,
            project.id,
            overData.projectId,
            targetIndex > currentIndex
        );
        if (!sameIds(projectIds, next)) {
            onReorderProjects(next);
        }
    }

    function handleSessionDragEnd(
        event: DragEndEvent,
        session: JarvixSessionSummary
    ): void {
        const overData = event.over?.data.current;

        const currentProjectId = session.projectId && knownProjectIds.has(session.projectId)
            ? session.projectId
            : null;
        if (isSessionDropData(overData)) {
            if (overData.sessionId === session.id) {
                return;
            }
            const targetGroup = groupForProjectId(overData.projectId);
            if (!targetGroup) {
                return;
            }
            const currentIds = targetGroup.sessions.map((item) => item.id);
            const next = moveId(
                currentIds,
                session.id,
                overData.sessionId,
                activeCenterAfter(event)
            );
            if (sameIds(currentIds, next)) {
                return;
            }
            if (currentProjectId === overData.projectId) {
                onReorderSessions(next);
            } else {
                onMoveSession(session.id, overData.projectId, next);
            }
            return;
        }

        if (!isGroupDropData(overData) || overData.projectId === currentProjectId) {
            return;
        }
        const targetGroup = groupForProjectId(overData.projectId);
        if (!targetGroup) {
            return;
        }
        onMoveSession(session.id, overData.projectId, [
            ...targetGroup.sessions.map((item) => item.id).filter((id) => id !== session.id),
            session.id
        ]);
    }

    function groupForProjectId(projectId: string | null) {
        return groups.find((group) => (
            projectId === null ? group.project === null : group.project?.id === projectId
        ));
    }

    function activeCenterAfter(event: DragEndEvent): boolean {
        const activeRect = event.active.rect.current.translated;
        const overRect = event.over?.rect;
        if (!activeRect || !overRect) {
            return false;
        }
        return activeRect.top + activeRect.height / 2 >
            overRect.top + overRect.height / 2;
    }

    return (
        <aside data-testid="session-sidebar" className="flex h-full min-h-0 flex-col bg-sidebar text-sidebar-foreground">
            <div className="flex min-h-0 flex-1 flex-col p-3">
                <NavigationItem
                    onClick={() => onNewSession()}
                    disabled={busy}
                    icon={<Plus />}
                    data-testid="new-session"
                    className="font-medium text-foreground"
                >
                    {t("sessions.new")}
                </NavigationItem>

                <div className="mt-5 flex items-center justify-between px-2.5">
                    <p className="text-xs font-medium text-muted-foreground">
                        {t("projects.title")}
                    </p>
                    <Button
                        type="button"
                        variant="muted"
                        size="icon-xs"
                        aria-label={t("projects.new")}
                        title={t("projects.new")}
                        onClick={onNewProject}
                        disabled={busy}
                        data-testid="new-project"
                    >
                        <FolderPlus />
                    </Button>
                </div>

                <DndContext
                    sensors={sensors}
                    collisionDetection={sidebarCollisionDetection}
                    onDragStart={handleDragStart}
                    onDragOver={handleDragOver}
                    onDragCancel={() => {
                        setProjectDropGap(null);
                        setDraggedSession(null);
                        setDraggedProject(null);
                    }}
                    onDragEnd={handleDragEnd}
                >
                    <nav
                        aria-label={t("projects.title")}
                        className="-mx-0.5 mt-1.5 flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto px-0.5 py-0.5"
                    >
                        {groups.length === 0 ? (
                            <p className="px-3 py-2 text-xs text-muted-foreground">{t("projects.empty")}</p>
                        ) : (
                            <AnimatePresence initial={false}>
                                {groups.map((group) => (
                                    <motion.div
                                        key={group.key}
                                        layout="position"
                                        exit={{ opacity: 0, height: 0 }}
                                        transition={quickTransition}
                                        className="shrink-0 overflow-hidden"
                                    >
                                        <SidebarSessionGroup
                                            group={group}
                                            activeSessionId={activeSessionId}
                                            runningSessionIds={runningSessionIds}
                                            busy={busy}
                                            projectDragging={draggedProject !== null}
                                            projectDropGap={projectDropGap?.groupKey === group.key
                                                ? projectDropGap.position
                                                : undefined}
                                            onSelectSession={onSelectSession}
                                            onNewSession={onNewSession}
                                            onRenameSession={setRenameTarget}
                                            onAutoNameSession={(sessionId) => {
                                                void onAutoNameSession(sessionId);
                                            }}
                                            onArchiveSession={(sessionId) => {
                                                void onArchiveSession(sessionId);
                                            }}
                                            onRequestDeleteSession={setDeleteTarget}
                                            onOpenProjectDetails={onOpenProjectDetails}
                                        />
                                    </motion.div>
                                ))}
                            </AnimatePresence>
                        )}
                    </nav>

                    <DragOverlay dropAnimation={null}>
                        {draggedSession ? (
                            <div className="flex h-full w-full min-w-0 items-center gap-2 rounded-xl border border-border-strong bg-popover px-3.5 text-sm text-popover-foreground shadow-popover dark:shadow-popover-dark">
                                <span className="truncate">{draggedSession.name}</span>
                            </div>
                        ) : null}
                        {draggedProject ? (
                            <div className="flex h-9 w-full min-w-0 items-center gap-2 rounded-lg border border-border-strong bg-popover px-2.5 text-sm font-medium text-popover-foreground shadow-popover dark:shadow-popover-dark">
                                <Folder className="size-4 shrink-0 text-muted-foreground" />
                                <span className="truncate">{draggedProject.name}</span>
                            </div>
                        ) : null}
                    </DragOverlay>
                </DndContext>
            </div>

            <div className="p-3">
                <NavigationItem onClick={onOpenSettings} icon={<Settings />} data-testid="open-settings">
                    {t("nav.settings")}
                </NavigationItem>
            </div>

            <RenameSessionDialog
                session={renameTarget}
                onOpenChange={(open) => {
                    if (!open) {
                        setRenameTarget(null);
                    }
                }}
                onRename={onRenameSession}
            />

            <DeleteSessionDialog
                session={deleteTarget}
                onOpenChange={(open) => {
                    if (!open) {
                        setDeleteTarget(null);
                    }
                }}
                onDelete={onDeleteSession}
            />
        </aside>
    );
}

const sidebarCollisionDetection: CollisionDetection = (args) => {
    const collisions = pointerWithin(args);
    const activeType = args.active.data.current?.type;
    if (activeType !== "session" && activeType !== "project") {
        return collisions;
    }

    const preferredType = activeType === "session" ? "session-drop" : "group";
    const withType = (type: string) => collisions.filter((collision) => (
        args.droppableContainers.find((container) => container.id === collision.id)
            ?.data.current?.type === type
    ));
    const preferred = withType(preferredType);
    return preferred.length > 0 ? preferred : withType("group");
};

function sameIds(left: readonly string[], right: readonly string[]): boolean {
    return left.length === right.length &&
        left.every((id, index) => id === right[index]);
}
