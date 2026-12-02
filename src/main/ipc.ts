import { dialog, ipcMain } from "electron";
import type { IpcMainInvokeEvent } from "electron";
import { isAbsolute } from "node:path";
import { z } from "zod";
import type { Jarvix } from "../core/index.ts";
import { assertStorageId } from "../core/storage-id.ts";
import type { JarvixConfig } from "../protocol/config.ts";
import { IPC_CHANNELS } from "../protocol/ipc.ts";
import { pathCompletionQuerySchema } from "../protocol/path-completion.ts";
import {
    DEFAULT_PERMISSION_MODE,
    permissionModeSchema
} from "../protocol/permission.ts";
import { createProjectInputSchema } from "../protocol/project.ts";
import {
    OBSERVATION_RANGES,
    OBSERVATION_RANGE_LIMITS
} from "../protocol/provider-context.ts";
import {
    sessionContextSchema,
    sessionGoalContentSchema,
    sessionMessageSelectionSchema,
    sessionNameSchema
} from "../protocol/session.ts";
import { usageAuditQuerySchema } from "../protocol/usage.ts";
import { mainLogger } from "./logger.ts";
import { testDecisionModel } from "./services/decision-model-test.ts";
import type { ModelCatalogService } from "./services/model-catalog.ts";
import { completePaths, describePaths } from "./services/path-completion.ts";
import { syncProviderModels } from "./services/provider-model-sync.ts";
import type { UsageStatsService } from "./services/usage-stats.ts";
import type { MainWindowController } from "./window.ts";

const SLOW_IPC_MS = 1_000;
const log = mainLogger("ipc");
const providerLog = mainLogger("provider");
const decisionModelLog = mainLogger("decision-model");

export type IpcDependencies = {
    jarvix: Jarvix;
    windows: MainWindowController;
    catalog: ModelCatalogService;
    usage: UsageStatsService;
    getConfig(): JarvixConfig;
    updateConfig(payload: unknown): JarvixConfig | Promise<JarvixConfig>;
};

const skillListScopeSchema = z.enum(["all", "user", "project"]).default("all");
const promptIdSchema = z.string().trim().min(1).max(256);

const skillNameSchema = z.string()
    .max(256)
    .transform((value) => value.trim())
    .refine((value) => value.length > 0);

const absolutePathArraySchema = z.array(z.string().min(1))
    .max(64)
    .transform((values) => [...new Set(values)])
    .refine((values) => values.every((item) => isAbsolute(item)));

const workingDirectoriesSchema = z.array(z.string())
    .max(64)
    .transform((values) => [...new Set(values)])
    .refine((values) => values.every((item) => isAbsolute(item)))
    .default([]);
const projectOrderSchema = z.array(z.string().min(1)).max(1_000);
const sessionOrderSchema = z.array(z.string().min(1)).max(10_000);
const observationRangeSchema = z.enum(OBSERVATION_RANGES).default("recent100");
const observationLimitSchema = z.number()
    .int()
    .min(1)
    .max(OBSERVATION_RANGE_LIMITS.all)
    .default(OBSERVATION_RANGE_LIMITS.custom);

function elapsedMs(startedAt: number): number {
    return Math.round((performance.now() - startedAt) * 10) / 10;
}

function parseWith<T>(schema: z.ZodType<T>, value: unknown, message: string): T {
    const parsed = schema.safeParse(value);
    if (!parsed.success) {
        throw new Error(message);
    }
    return parsed.data;
}

function requirePayload(value: unknown, message: string): Record<string, unknown> {
    if (typeof value !== "object" || value === null) {
        throw new Error(message);
    }
    return value as Record<string, unknown>;
}

function requireSessionId(value: unknown): string {
    if (typeof value !== "string" || value.length === 0) {
        throw new Error("Session id must be a non-empty string");
    }
    return assertStorageId(value, "session");
}

export function registerIpc(dependencies: IpcDependencies): void {
    const {
        jarvix,
        windows,
        catalog,
        usage,
        getConfig,
        updateConfig
    } = dependencies;

    const handle = (
        channel: string,
        handler: (...args: unknown[]) => unknown
    ): void => {
        ipcMain.handle(channel, async (event: IpcMainInvokeEvent, ...args: unknown[]) => {
            const startedAt = performance.now();
            const details = { channel, webContentsId: event.sender.id };
            log.debug("IPC handler started", details);
            try {
                windows.assertSender(event);
                const result = await handler(...args);
                const durationMs = elapsedMs(startedAt);
                if (durationMs >= SLOW_IPC_MS) {
                    log.warn("IPC handler completed slowly", { ...details, durationMs });
                } else {
                    log.debug("IPC handler completed", { ...details, durationMs });
                }
                return result;
            } catch (error) {
                log.error("IPC handler failed", error, {
                    ...details,
                    durationMs: elapsedMs(startedAt)
                });
                throw error;
            }
        });
    };

    handle(IPC_CHANNELS.request, async (payload: unknown) => {
        const request = requirePayload(payload, "Invalid request payload");
        if (typeof request.question !== "string") {
            throw new Error("Question must be a string");
        }
        return jarvix.request(
            request.question,
            requireSessionId(request.sessionId),
            parseWith(promptIdSchema.optional(), request.promptId, "Invalid prompt id"),
            true
        );
    });

    handle(IPC_CHANNELS.requestStop, (sessionId: unknown) => {
        jarvix.stopRequest(requireSessionId(sessionId));
    });

    handle(IPC_CHANNELS.requestInject, (payload: unknown) => {
        const request = requirePayload(payload, "Invalid request payload");
        const { question, sessionId, promptId } = request;
        if (typeof question !== "string" || question.trim().length === 0) {
            throw new Error("Question must be a non-empty string");
        }
        if (typeof promptId !== "string" || promptId.trim().length === 0) {
            throw new Error("Prompt id must be a non-empty string");
        }
        return jarvix.injectPrompt(question, requireSessionId(sessionId), promptId);
    });

    handle(IPC_CHANNELS.pathsComplete, async (payload: unknown) => {
        const request = requirePayload(payload, "Invalid path completion payload");
        return completePaths(
            parseWith(pathCompletionQuerySchema, request.query, "Invalid path completion query"),
            parseWith(sessionContextSchema, request.context ?? {}, "Invalid session context")
        );
    });

    handle(IPC_CHANNELS.pathsResolve, async (payload: unknown) => {
        const request = requirePayload(payload, "Invalid path resolution payload");
        return describePaths(
            parseWith(absolutePathArraySchema, request.paths, "Invalid paths"),
            parseWith(sessionContextSchema, request.context ?? {}, "Invalid session context")
        );
    });

    handle(IPC_CHANNELS.configGet, () => getConfig());

    handle(IPC_CHANNELS.configSet, (payload: unknown) => updateConfig(payload));

    handle(IPC_CHANNELS.catalogGet, (force: unknown) => catalog.get(force === true));

    handle(IPC_CHANNELS.providerModelsSync, (provider: unknown) => (
        syncProviderModels(provider, fetch, providerLog)
    ));

    handle(IPC_CHANNELS.decisionModelTest, (request: unknown) => (
        testDecisionModel(request, fetch, decisionModelLog)
    ));

    handle(IPC_CHANNELS.usageStats, (payload: unknown) => (
        usage.stats(parseWith(
            usageAuditQuerySchema,
            requirePayload(payload, "Invalid usage query"),
            "Invalid usage query"
        ))
    ));

    handle(IPC_CHANNELS.skillsList, (workingDirectories: unknown, scope: unknown) => (
        jarvix.listSkills(
            parseWith(workingDirectoriesSchema, workingDirectories, "Invalid working directories"),
            parseWith(skillListScopeSchema, scope, "Invalid skill scope")
        )
    ));

    handle(IPC_CHANNELS.skillLoad, (payload: unknown) => {
        const request = requirePayload(payload, "Invalid skill load payload");
        return jarvix.loadSkill(
            requireSessionId(request.sessionId),
            parseWith(skillNameSchema, request.name, "Skill name must be a non-empty string")
        );
    });

    handle(IPC_CHANNELS.projectCreate, (payload: unknown) => {
        const project = parseWith(createProjectInputSchema, payload, "Invalid project payload");
        return jarvix.createProject(project.name, project.workingDirectories);
    });

    handle(IPC_CHANNELS.projectReorder, (projectIds: unknown) => {
        jarvix.reorderProjects(
            parseWith(projectOrderSchema, projectIds, "Invalid project order")
                .map((id) => assertStorageId(id, "project"))
        );
    });

    handle(IPC_CHANNELS.projectsList, () => jarvix.listProjects());

    handle(IPC_CHANNELS.pickWorkingDirectories, async () => {
        const window = windows.current;
        if (!window) {
            return [];
        }
        const result = await dialog.showOpenDialog(window, {
            properties: ["openDirectory", "multiSelections"]
        });
        return result.canceled ? [] : result.filePaths;
    });

    handle(IPC_CHANNELS.pickWorkingDirectory, async () => {
        const window = windows.current;
        if (!window) {
            return null;
        }
        const result = await dialog.showOpenDialog(window, {
            properties: ["openDirectory"]
        });
        return result.canceled ? null : result.filePaths[0] ?? null;
    });

    handle(IPC_CHANNELS.sessionCreate, (payload: unknown) => {
        const session = requirePayload(payload, "Invalid session payload");
        return jarvix.createSession(
            parseWith(sessionContextSchema, session.context ?? {}, "Invalid session context"),
            undefined,
            session.permission === undefined
                ? DEFAULT_PERMISSION_MODE
                : parseWith(permissionModeSchema, session.permission, "Invalid permission mode")
        );
    });

    handle(IPC_CHANNELS.sessionFork, (payload: unknown) => {
        const request = requirePayload(payload, "Invalid session fork payload");
        return jarvix.forkSession(
            requireSessionId(request.sessionId),
            parseWith(sessionMessageSelectionSchema, request.selection, "Invalid message selection")
        );
    });

    handle(IPC_CHANNELS.permissionSet, (payload: unknown) => {
        const request = requirePayload(payload, "Invalid permission payload");
        return jarvix.setPermission(
            requireSessionId(request.sessionId),
            parseWith(permissionModeSchema, request.permission, "Invalid permission mode")
        );
    });

    handle(IPC_CHANNELS.sessionUpdateContext, (payload: unknown) => {
        const session = requirePayload(payload, "Invalid session context payload");
        return jarvix.updateSessionContext(
            requireSessionId(session.sessionId),
            parseWith(sessionContextSchema, session.context ?? {}, "Invalid session context")
        );
    });

    handle(IPC_CHANNELS.sessionRename, (payload: unknown) => {
        const session = requirePayload(payload, "Invalid session rename payload");
        return jarvix.renameSession(
            requireSessionId(session.sessionId),
            parseWith(sessionNameSchema, session.name, "Invalid session name")
        );
    });

    handle(IPC_CHANNELS.sessionAutoName, (payload: unknown) => {
        const session = requirePayload(payload, "Invalid session auto-name payload");
        const { sessionId, firstPrompt } = session;
        if (firstPrompt !== undefined && typeof firstPrompt !== "string") {
            throw new Error("Invalid first prompt");
        }
        return jarvix.autoNameSession(requireSessionId(sessionId), firstPrompt);
    });

    handle(IPC_CHANNELS.sessionArchive, (sessionId: unknown) => jarvix.archiveSession(requireSessionId(sessionId)));

    handle(IPC_CHANNELS.sessionUnarchive, (sessionId: unknown) => {
        jarvix.unarchiveSession(requireSessionId(sessionId));
    });

    handle(IPC_CHANNELS.sessionDelete, (sessionId: unknown) => jarvix.deleteSession(requireSessionId(sessionId)));

    handle(IPC_CHANNELS.sessionGoalSet, (payload: unknown) => {
        const request = requirePayload(payload, "Invalid goal payload");
        return jarvix.setGoal(
            requireSessionId(request.sessionId),
            parseWith(sessionGoalContentSchema, request.content, "Invalid goal content")
        );
    });

    handle(IPC_CHANNELS.sessionGoalClear, (sessionId: unknown) => {
        jarvix.clearGoal(requireSessionId(sessionId));
    });

    handle(IPC_CHANNELS.sessionOpen, (sessionId: unknown) => (
        jarvix.loadSession(requireSessionId(sessionId))
    ));

    handle(IPC_CHANNELS.agentTeam, (sessionId) => jarvix.getAgentTeam(requireSessionId(sessionId)));

    handle(IPC_CHANNELS.agentSession, (sessionId, agentId) => (
        jarvix.openAgentSession(requireSessionId(sessionId), requireSessionId(agentId))
    ));

    handle(IPC_CHANNELS.sessionRelease, (sessionId: unknown) => (
        jarvix.releaseSession(requireSessionId(sessionId))
    ));

    handle(IPC_CHANNELS.sessionProviderContext, (payload: unknown) => {
        const request = requirePayload(payload, "Invalid provider context request");
        const id = requireSessionId(request.sessionId);
        const range = parseWith(
            observationRangeSchema,
            request.range,
            "Invalid observation range"
        );
        const limit = range === "custom"
            ? parseWith(
                observationLimitSchema,
                request.limit,
                "Invalid observation limit"
            )
            : OBSERVATION_RANGE_LIMITS[range];
        return {
            ...jarvix.getProviderContext(id),
            usageHistory: usage.contextHistory(id, limit),
            cacheHistory: usage.cacheHistory(id, limit),
            performance: usage.sessionPerformance(id, limit)
        };
    });

    handle(IPC_CHANNELS.sessionsList, () => jarvix.listSessions());

    handle(IPC_CHANNELS.sessionsListArchived, () => jarvix.listArchivedSessions());

    handle(IPC_CHANNELS.sessionsReorder, (sessionIds: unknown) => {
        jarvix.reorderSessions(
            parseWith(sessionOrderSchema, sessionIds, "Invalid session order")
                .map((id) => assertStorageId(id, "session"))
        );
    });
}
