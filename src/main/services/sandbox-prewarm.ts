import { resolve } from "node:path";
import { type JarvixLogger, noopLogger } from "../../core/logger.ts";
import { permissionPathKey } from "../../core/permissions/path-key.ts";
import { createPermissionRules } from "../../core/permissions/rules.ts";
import type { JarvixProject } from "../../protocol/project.ts";
import { SandboxRunnerHost } from "../../sandbox/launch.ts";
import { createSandboxPolicy } from "../../sandbox/policy.ts";
import { SandboxActivityService } from "./sandbox-activity.ts";

type PrewarmProject = Pick<JarvixProject, "name" | "workingDirectories">;

type SandboxPrewarmOptions = {
    listProjects(): readonly PrewarmProject[];
    readiness(): Promise<{ ready: boolean }>;
    prewarm(directory: string, signal: AbortSignal): Promise<void>;
    activity: SandboxActivityService;
    logger?: JarvixLogger;
};

type PrewarmTarget = {
    directory: string;
    projectName: string;
};

const PREWARM_CONCURRENCY = 3;

export class SandboxPrewarmService {
    private readonly listProjects: () => readonly PrewarmProject[];
    private readonly readiness: () => Promise<{ ready: boolean }>;
    private readonly prewarm: (directory: string, signal: AbortSignal) => Promise<void>;
    private readonly activity: SandboxActivityService;
    private readonly logger: JarvixLogger;
    private readonly controller = new AbortController();
    private runPromise: Promise<void> | null = null;

    constructor(options: SandboxPrewarmOptions) {
        this.listProjects = options.listProjects;
        this.readiness = options.readiness;
        this.prewarm = options.prewarm;
        this.activity = options.activity;
        this.logger = options.logger ?? noopLogger;
    }

    run(): Promise<void> {
        this.runPromise ??= this.execute();
        return this.runPromise;
    }

    stop(): void {
        this.controller.abort();
    }

    private async execute(): Promise<void> {
        const signal = this.controller.signal;
        if (signal.aborted) {
            return;
        }

        let ready: boolean;
        try {
            ready = (await this.readiness()).ready;
        } catch (error) {
            this.logger.warn("Sandbox prewarm readiness check failed", {
                error: errorMessage(error)
            });
            return;
        }
        if (!ready) {
            this.logger.debug("Skipped sandbox prewarm because setup is incomplete");
            return;
        }

        const targets = prewarmTargets(this.listProjects());
        if (targets.length === 0) {
            return;
        }

        this.logger.info("Sandbox prewarm started", {
            projectDirectoryCount: targets.length
        });
        try {
            let nextIndex = 0;
            let completed = 0;
            this.activity.setPrewarm(completed, targets.length);
            const worker = async (): Promise<void> => {
                while (!signal.aborted) {
                    const target = targets[nextIndex];
                    nextIndex += 1;
                    if (!target) {
                        return;
                    }
                    const startedAt = performance.now();
                    try {
                        await this.prewarm(target.directory, signal);
                        this.logger.info("Sandbox project prewarmed", {
                            project: target.projectName,
                            directory: target.directory,
                            durationMs: elapsedMs(startedAt)
                        });
                    } catch (error) {
                        if (!signal.aborted) {
                            this.logger.warn("Sandbox project prewarm failed", {
                                project: target.projectName,
                                directory: target.directory,
                                durationMs: elapsedMs(startedAt),
                                error: errorMessage(error)
                            });
                        }
                    }
                    completed += 1;
                    if (!signal.aborted) {
                        this.activity.setPrewarm(completed, targets.length);
                    }
                }
            };
            await Promise.all(
                Array.from(
                    { length: Math.min(PREWARM_CONCURRENCY, targets.length) },
                    worker
                )
            );
        } finally {
            this.activity.clearPrewarm();
            this.logger.info("Sandbox prewarm finished", {
                aborted: signal.aborted,
                projectDirectoryCount: targets.length
            });
        }
    }
}

export async function prewarmSandboxDirectory(
    directory: string,
    signal: AbortSignal
): Promise<void> {
    const policy = createSandboxPolicy(
        createPermissionRules("project-read-write", [directory])
    );
    if (policy === null) {
        return;
    }

    const host = new SandboxRunnerHost({
        shutdownTimeoutMs: 60_000
    });
    try {
        await host.prewarm(policy, signal);
    } finally {
        await host.disposeAsync();
    }
}

function prewarmTargets(projects: readonly PrewarmProject[]): PrewarmTarget[] {
    const targets = new Map<string, PrewarmTarget>();
    for (const project of projects) {
        for (const workingDirectory of project.workingDirectories) {
            const directory = resolve(workingDirectory);
            const key = permissionPathKey(directory);
            if (!targets.has(key)) {
                targets.set(key, {
                    directory,
                    projectName: project.name
                });
            }
        }
    }
    return [...targets.values()];
}

function elapsedMs(startedAt: number): number {
    return Math.round((performance.now() - startedAt) * 10) / 10;
}

function errorMessage(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
}
