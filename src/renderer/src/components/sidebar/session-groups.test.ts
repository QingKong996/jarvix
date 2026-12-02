import { expect, test } from "vitest";
import type { JarvixProject } from "../../../../protocol/project.ts";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";
import { moveId, projectGroups } from "./session-groups.ts";

const projects: JarvixProject[] = [
    {
        type: "project",
        version: 1,
        id: "older",
        name: "Older",
        workingDirectories: ["C:\\older"],
        createdAt: 100,
        sortOrder: 100
    },
    {
        type: "project",
        version: 1,
        id: "newest",
        name: "Newest",
        workingDirectories: ["C:\\newest"],
        createdAt: 200,
        sortOrder: 300
    },
    {
        type: "project",
        version: 1,
        id: "middle",
        name: "Middle",
        workingDirectories: ["C:\\middle"],
        createdAt: 300,
        sortOrder: 200
    }
];

const sessions: JarvixSessionSummary[] = [
    {
        id: "first",
        name: "First",
        projectId: "newest",
        createdAt: 100,
        sortOrder: 100,
        updatedAt: 1_000,
        status: "active"
    },
    {
        id: "second",
        name: "Second",
        projectId: "newest",
        createdAt: 200,
        sortOrder: 200,
        updatedAt: 2_000,
        status: "active"
    },
    {
        id: "temporary",
        name: "Temporary",
        workingDirectory: "C:\\scratch",
        createdAt: 300,
        sortOrder: 300,
        updatedAt: 3_000,
        status: "active"
    }
];

test("orders projects and sessions by sort order with temporary sessions last", () => {
    const groups = projectGroups(projects, sessions);

    expect(groups.map((group) => group.key))
        .toEqual(["newest", "middle", "older", "temporary"]);
    expect(groups[0]?.sessions.map((session) => session.id))
        .toEqual(["second", "first"]);
});

test("moves ids before or after a target id", () => {
    expect(moveId(["a", "b", "c"], "c", "a", false)).toEqual(["c", "a", "b"]);
    expect(moveId(["a", "b", "c"], "a", "b", true)).toEqual(["b", "a", "c"]);
    expect(moveId(["a", "b", "c"], "a", "a", true)).toEqual(["a", "b", "c"]);
});
