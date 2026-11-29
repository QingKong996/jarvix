import { join } from "node:path";
import { expect, test, vi } from "vitest";
import type { SandboxActivity } from "../../protocol/sandbox-activity.ts";
import { SandboxActivityService } from "./sandbox-activity.ts";
import { SandboxPrewarmService } from "./sandbox-prewarm.ts";

const firstDirectory = join(process.cwd(), "prewarm-a");
const secondDirectory = join(process.cwd(), "prewarm-b");
const thirdDirectory = join(process.cwd(), "prewarm-c");
const fourthDirectory = join(process.cwd(), "prewarm-d");

test("prewarms unique project directories in parallel and reports progress", async () => {
    const activity = new SandboxActivityService();
    const snapshots: SandboxActivity[] = [];
    activity.subscribe((snapshot) => snapshots.push(snapshot));
    const directories: string[] = [];
    let active = 0;
    let maxActive = 0;
    const prewarm = vi.fn(async (directory: string) => {
        active += 1;
        maxActive = Math.max(maxActive, active);
        directories.push(directory);
        await new Promise((resolve) => setImmediate(resolve));
        active -= 1;
    });
    const service = new SandboxPrewarmService({
        listProjects: () => [
            {
                name: "First",
                workingDirectories: [firstDirectory, firstDirectory]
            },
            {
                name: "Second",
                workingDirectories: [
                    secondDirectory,
                    thirdDirectory,
                    fourthDirectory
                ]
            }
        ],
        readiness: async () => ({ ready: true }),
        prewarm,
        activity
    });

    await service.run();

    expect(new Set(directories)).toEqual(new Set([
        firstDirectory,
        secondDirectory,
        thirdDirectory,
        fourthDirectory
    ]));
    expect(maxActive).toBe(3);
    expect(prewarm).toHaveBeenCalledTimes(4);
    expect(snapshots).toContainEqual(expect.objectContaining({
        state: "running",
        kind: "prewarm",
        completed: 0,
        total: 4
    }));
    expect(snapshots).toContainEqual(expect.objectContaining({
        state: "running",
        kind: "prewarm",
        completed: 2,
        total: 4
    }));
    expect(activity.get()).toMatchObject({ state: "idle" });
});

test("continues after a failed project and skips prewarm without a ready sandbox", async () => {
    const activity = new SandboxActivityService();
    const prewarm = vi.fn(async (directory: string) => {
        if (directory === firstDirectory) {
            throw new Error("first failed");
        }
    });
    const service = new SandboxPrewarmService({
        listProjects: () => [{
            name: "Project",
            workingDirectories: [firstDirectory, secondDirectory]
        }],
        readiness: async () => ({ ready: true }),
        prewarm,
        activity
    });

    await service.run();
    expect(prewarm).toHaveBeenCalledTimes(2);
    expect(activity.get()).toMatchObject({ state: "idle" });

    const skipped = vi.fn(async () => undefined);
    const notReady = new SandboxPrewarmService({
        listProjects: () => [{
            name: "Project",
            workingDirectories: [firstDirectory]
        }],
        readiness: async () => ({ ready: false }),
        prewarm: skipped,
        activity
    });

    await notReady.run();
    expect(skipped).not.toHaveBeenCalled();
});
