import type { JarvixProject } from "../../../../protocol/project.ts";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";

export type SessionGroup = {
    key: string;
    project: JarvixProject | null;
    sessions: JarvixSessionSummary[];
};

export type SessionDragData = {
    type: "session";
    session: JarvixSessionSummary;
};

export type ProjectDragData = {
    type: "project";
    project: JarvixProject;
};

export type GroupDropData = {
    type: "group";
    projectId: string | null;
};

export type SessionDropData = {
    type: "session-drop";
    sessionId: string;
    projectId: string | null;
};

export function isSessionDragData(value: unknown): value is SessionDragData {
    return isRecord(value) && value.type === "session" && isSessionSummary(value.session);
}

export function isProjectDragData(value: unknown): value is ProjectDragData {
    return isRecord(value) && value.type === "project" && isProject(value.project);
}

export function isGroupDropData(value: unknown): value is GroupDropData {
    return isRecord(value) &&
        value.type === "group" &&
        (value.projectId === null || typeof value.projectId === "string");
}

export function isSessionDropData(value: unknown): value is SessionDropData {
    return isRecord(value) &&
        value.type === "session-drop" &&
        typeof value.sessionId === "string" &&
        (value.projectId === null || typeof value.projectId === "string");
}

export function dropTargetId(projectId: string | null): string {
    return projectId ? `project:${projectId}` : "temporary";
}

export function projectGroups(
    projects: JarvixProject[],
    sessions: JarvixSessionSummary[]
): SessionGroup[] {
    const orderedProjects = [...projects].sort((left, right) => (
        (right.sortOrder ?? right.createdAt) - (left.sortOrder ?? left.createdAt) ||
        right.createdAt - left.createdAt ||
        left.id.localeCompare(right.id)
    ));
    const groups = new Map<string, SessionGroup>();
    for (const project of orderedProjects) {
        groups.set(project.id, {
            key: project.id,
            project,
            sessions: []
        });
    }

    const temporary: SessionGroup = {
        key: "temporary",
        project: null,
        sessions: []
    };

    for (const session of sessions) {
        const group = session.projectId ? groups.get(session.projectId) : undefined;
        (group ?? temporary).sessions.push(session);
    }

    if (temporary.sessions.length > 0) {
        groups.set(temporary.key, temporary);
    }

    return [...groups.values()]
        .map((group) => ({
            ...group,
            sessions: [...group.sessions].sort((left, right) => (
                (right.sortOrder ?? right.createdAt) - (left.sortOrder ?? left.createdAt) ||
                right.createdAt - left.createdAt ||
                left.id.localeCompare(right.id)
            ))
        }))
        .sort((left, right) => {
            if (left.key === "temporary" || right.key === "temporary") {
                return left.key === "temporary" ? 1 : -1;
            }
            return 0;
        });
}

export function moveId(
    ids: readonly string[],
    id: string,
    targetId: string | undefined,
    after: boolean
): string[] {
    const next = ids.filter((candidate) => candidate !== id);
    if (!targetId || targetId === id) {
        return [...ids];
    }
    const targetIndex = next.indexOf(targetId);
    if (targetIndex === -1) {
        return [...ids];
    }
    next.splice(targetIndex + (after ? 1 : 0), 0, id);
    return next;
}

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isSessionSummary(value: unknown): value is JarvixSessionSummary {
    return isRecord(value) &&
        typeof value.id === "string" &&
        typeof value.name === "string" &&
        typeof value.updatedAt === "number";
}

function isProject(value: unknown): value is JarvixProject {
    return isRecord(value) &&
        value.type === "project" &&
        typeof value.id === "string" &&
        typeof value.name === "string";
}
