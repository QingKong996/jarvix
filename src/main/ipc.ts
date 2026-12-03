import { dialog, ipcMain, type IpcMainInvokeEvent } from "electron";
import { isAbsolute } from "node:path";
import { z } from "zod";
import type { Jarvix } from "../core/index.ts";
import { assertStorageId } from "../core/storage-id.ts";
import type { JarvixConfig } from "../protocol/config.ts";
import { IPC_METHOD_CHANNELS, type JarvixBridge } from "../protocol/ipc.ts";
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

type IpcMethod = keyof typeof IPC_METHOD_CHANNELS;
type IpcHandlers = {
    [Method in IpcMethod]: (...args: unknown[]) =>
        Awaited<ReturnType<JarvixBridge[Method]>> | ReturnType<JarvixBridge[Method]>;
};

const skillListScopeSchema = z.enum(["all", "user", "project"]).default("all");
const promptIdSchema = z.string().trim().min(1).max(256).optional();
const initialPermissionSchema = permissionModeSchema.default(DEFAULT_PERMISSION_MODE);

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

function parseSessionContext(value: unknown) {
    return parseWith(sessionContextSchema, value ?? {}, "Invalid session context");
}

function requireSessionId(value: unknown): string {
    if (typeof value !== "string" || value.length === 0) {
        throw new Error("Session id must be a non-empty string");
    }
    return assertStorageId(value, "session");
}

export function registerIpc(dependencies: IpcDependencies): void {
    const { jarvix, windows, catalog, usage, getConfig, updateConfig } = dependencies;

    async function pickDirectories(multiple: boolean): Promise<string[]> {
        const window = windows.current;
        if (!window) {
            return [];
        }
        const result = await dialog.showOpenDialog(window, {
            properties: multiple ? ["openDirectory", "multiSelections"] : ["openDirectory"]
        });
        return result.canceled ? [] : result.filePaths;
    }

    const handlers: IpcHandlers = {
        minimizeWindow() {
            windows.current?.minimize();
        },
        toggleMaximizeWindow() {
            const window = windows.current;
            if (!window) {
                return { maximized: false };
            }
            const maximized = !window.isMaximized();
            if (maximized) {
                window.maximize();
            } else {
                window.unmaximize();
            }
            return { maximized };
        },
        closeWindow() {
            windows.current?.close();
        },
        getWindowState: () => ({ maximized: windows.current?.isMaximized() ?? false }),
        request(question, sessionId, promptId) {
            if (typeof question !== "string") {
                throw new Error("Question must be a string");
            }
            return jarvix.request(
                question,
                requireSessionId(sessionId),
                parseWith(promptIdSchema, promptId, "Invalid prompt id"),
                true
            );
        },
        injectPrompt(question, sessionId, promptId) {
            if (typeof question !== "string" || question.trim().length === 0) {
                throw new Error("Question must be a non-empty string");
            }
            if (typeof promptId !== "string" || promptId.trim().length === 0) {
                throw new Error("Prompt id must be a non-empty string");
            }
            return jarvix.injectPrompt(question, requireSessionId(sessionId), promptId);
        },
        stopRequest: (sessionId) => jarvix.stopRequest(requireSessionId(sessionId)),
        completePaths: (query, context) => completePaths(
            parseWith(pathCompletionQuerySchema, query, "Invalid path completion query"),
            parseSessionContext(context)
        ),
        resolvePaths: (paths, context) => describePaths(
            parseWith(absolutePathArraySchema, paths, "Invalid paths"),
            parseSessionContext(context)
        ),
        getConfig: () => getConfig(),
        setConfig: (config) => updateConfig(config),
        getModelCatalog: (force) => catalog.get(force === true),
        syncProviderModels: (provider) => syncProviderModels(provider, fetch, providerLog),
        testDecisionModel: (request) => testDecisionModel(request, fetch, decisionModelLog),
        getUsageStats: (query) => usage.stats(parseWith(usageAuditQuerySchema, query, "Invalid usage query")),
        listSkills: (workingDirectories, scope) => jarvix.listSkills(
            parseWith(workingDirectoriesSchema, workingDirectories, "Invalid working directories"),
            parseWith(skillListScopeSchema, scope, "Invalid skill scope")
        ),
        loadSkill: (sessionId, name) => jarvix.loadSkill(
            requireSessionId(sessionId),
            parseWith(skillNameSchema, name, "Skill name must be a non-empty string")
        ),
        createProject(name, workingDirectories) {
            const project = parseWith(createProjectInputSchema, { name, workingDirectories }, "Invalid project payload");
            return jarvix.createProject(project.name, project.workingDirectories);
        },
        reorderProjects: (projectIds) => jarvix.reorderProjects(
            parseWith(projectOrderSchema, projectIds, "Invalid project order")
                .map((id) => assertStorageId(id, "project"))
        ),
        listProjects: () => jarvix.listProjects(),
        pickWorkingDirectories: () => pickDirectories(true),
        pickWorkingDirectory: async () => (await pickDirectories(false))[0] ?? null,
        createSession: (context, permission) => jarvix.createSession(
            parseSessionContext(context),
            undefined,
            parseWith(initialPermissionSchema, permission, "Invalid permission mode")
        ),
        forkSession: (sessionId, selection) => jarvix.forkSession(
            requireSessionId(sessionId),
            parseWith(sessionMessageSelectionSchema, selection, "Invalid message selection")
        ),
        setPermission: (sessionId, permission) => jarvix.setPermission(
            requireSessionId(sessionId),
            parseWith(permissionModeSchema, permission, "Invalid permission mode")
        ),
        updateSessionContext: (sessionId, context) => jarvix.updateSessionContext(
            requireSessionId(sessionId),
            parseSessionContext(context)
        ),
        renameSession: (sessionId, name) => jarvix.renameSession(
            requireSessionId(sessionId),
            parseWith(sessionNameSchema, name, "Invalid session name")
        ),
        autoNameSession(sessionId, firstPrompt) {
            if (firstPrompt !== undefined && typeof firstPrompt !== "string") {
                throw new Error("Invalid first prompt");
            }
            return jarvix.autoNameSession(requireSessionId(sessionId), firstPrompt);
        },
        archiveSession: (sessionId) => jarvix.archiveSession(requireSessionId(sessionId)),
        unarchiveSession: (sessionId) => jarvix.unarchiveSession(requireSessionId(sessionId)),
        deleteSession: (sessionId) => jarvix.deleteSession(requireSessionId(sessionId)),
        setGoal: (sessionId, content) => jarvix.setGoal(
            requireSessionId(sessionId),
            parseWith(sessionGoalContentSchema, content, "Invalid goal content")
        ),
        clearGoal: (sessionId) => jarvix.clearGoal(requireSessionId(sessionId)),
        openSession: (sessionId) => jarvix.loadSession(requireSessionId(sessionId)),
        getAgentTeam: (sessionId) => jarvix.getAgentTeam(requireSessionId(sessionId)),
        openAgentSession: (sessionId, agentId) => jarvix.openAgentSession(
            requireSessionId(sessionId), requireSessionId(agentId)
        ),
        releaseSession: (sessionId) => jarvix.releaseSession(requireSessionId(sessionId)),
        getProviderContext(sessionId, observationRange, customLimit) {
            const id = requireSessionId(sessionId);
            const range = parseWith(observationRangeSchema, observationRange, "Invalid observation range");
            const limit = range === "custom"
                ? parseWith(observationLimitSchema, customLimit, "Invalid observation limit")
                : OBSERVATION_RANGE_LIMITS[range];
            return {
                ...jarvix.getProviderContext(id),
                usageHistory: usage.contextHistory(id, limit),
                cacheHistory: usage.cacheHistory(id, limit),
                performance: usage.sessionPerformance(id, limit)
            };
        },
        listSessions: () => jarvix.listSessions(),
        listArchivedSessions: () => jarvix.listArchivedSessions(),
        reorderSessions: (sessionIds) => jarvix.reorderSessions(
            parseWith(sessionOrderSchema, sessionIds, "Invalid session order")
                .map((id) => assertStorageId(id, "session"))
        )
    };

    for (const method of Object.keys(IPC_METHOD_CHANNELS) as IpcMethod[]) {
        const channel = IPC_METHOD_CHANNELS[method];
        ipcMain.handle(channel, async (event: IpcMainInvokeEvent, ...args: unknown[]) => {
            const startedAt = performance.now();
            const details = { channel, webContentsId: event.sender.id };
            log.debug("IPC handler started", details);
            try {
                windows.assertSender(event);
                const result = await handlers[method](...args);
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
    }
}
