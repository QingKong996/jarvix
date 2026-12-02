import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import {
    createProjectInputSchema,
    jarvixProjectSchema,
    type JarvixProject
} from "../../protocol/project.ts";
import { assertStorageId, isStorageId } from "../storage-id.ts";

export const PROJECT_FORMAT_VERSION = 1;

const PROJECT_FILE_EXTENSION = ".json";
const PROJECT_FILE_MODE = 0o600;
const MAX_PROJECT_FILE_BYTES = 1024 * 1024;

export function projectFile(id: string, directory = defaultProjectDirectory()): string {
    return join(
        directory,
        `${assertStorageId(id, "project")}${PROJECT_FILE_EXTENSION}`
    );
}

export function createProject(
    name: string,
    workingDirectories: readonly string[],
    directory = defaultProjectDirectory()
): JarvixProject {
    const input = createProjectInputSchema.parse({ name, workingDirectories });
    const now = Date.now();
    const project = jarvixProjectSchema.parse({
        type: "project",
        version: PROJECT_FORMAT_VERSION,
        id: randomUUID(),
        name: input.name,
        workingDirectories: normalizeWorkingDirectories(input.workingDirectories),
        createdAt: now,
        sortOrder: now
    });
    writeProject(project, directory);
    return project;
}

export function loadProject(id: string, directory = defaultProjectDirectory()): JarvixProject | null {
    const file = projectFile(id, directory);
    try {
        const stats = statSync(file);
        if (!stats.isFile() || stats.size > MAX_PROJECT_FILE_BYTES) {
            return null;
        }
        const project = parseProject(JSON.parse(readFileSync(file, "utf8")));
        return project?.id === id ? project : null;
    } catch {
        return null;
    }
}

export function listProjects(directory = defaultProjectDirectory()): JarvixProject[] {
    let entries: string[];
    try {
        entries = readdirSync(directory);
    } catch {
        return [];
    }

    const projects: JarvixProject[] = [];
    for (const entry of entries) {
        if (!entry.endsWith(PROJECT_FILE_EXTENSION)) {
            continue;
        }
        const file = join(directory, entry);
        try {
            const stats = statSync(file);
            if (!stats.isFile() || stats.size > MAX_PROJECT_FILE_BYTES) {
                continue;
            }
            const project = parseProject(JSON.parse(readFileSync(file, "utf8")));
            if (
                project &&
                isStorageId(project.id) &&
                `${project.id}${PROJECT_FILE_EXTENSION}` === entry
            ) {
                projects.push(project);
            }
        } catch {
            continue;
        }
    }

    return projects.sort(compareProjects);
}

/** Persist a complete project order, newest or manually placed first. */
export function reorderProjects(
    projectIds: readonly string[],
    directory = defaultProjectDirectory()
): void {
    const ids = projectIds.map((id) => assertStorageId(id, "project"));
    if (new Set(ids).size !== ids.length) {
        throw new Error("Project order contains duplicate ids");
    }

    const projects = listProjects(directory);
    const projectsById = new Map(projects.map((project) => [project.id, project]));
    if (
        ids.length !== projects.length ||
        projects.some((project) => !ids.includes(project.id))
    ) {
        throw new Error("Project order must include every project exactly once");
    }

    const base = Date.now();
    ids.forEach((id, index) => {
        writeProject({
            ...projectsById.get(id)!,
            sortOrder: base - index
        }, directory);
    });
}

function defaultProjectDirectory(): string {
    return join(homedir(), ".jarvix", "projects");
}

function normalizeWorkingDirectories(workingDirectories: readonly string[]): string[] {
    const directories = workingDirectories
        .map((directory) => directory.trim())
        .filter((directory) => directory.length > 0)
        .map((directory) => resolve(directory));
    return [...new Set(directories)];
}

function serializeProject(project: JarvixProject): string {
    return `${JSON.stringify(project)}\n`;
}

function writeProject(project: JarvixProject, directory: string): void {
    const contents = serializeProject(project);
    if (Buffer.byteLength(contents, "utf8") > MAX_PROJECT_FILE_BYTES) {
        throw new Error(
            `Project file exceeds the safe size limit of ${MAX_PROJECT_FILE_BYTES} bytes`
        );
    }

    mkdirSync(directory, { recursive: true });
    writeFileSync(projectFile(project.id, directory), contents, {
        encoding: "utf8",
        mode: PROJECT_FILE_MODE
    });
}

function compareProjects(left: JarvixProject, right: JarvixProject): number {
    return (
        (right.sortOrder ?? right.createdAt) - (left.sortOrder ?? left.createdAt) ||
        right.createdAt - left.createdAt ||
        left.id.localeCompare(right.id)
    );
}

function parseProject(value: unknown): JarvixProject | null {
    const parsed = jarvixProjectSchema.safeParse(value);
    return parsed.success ? parsed.data : null;
}
