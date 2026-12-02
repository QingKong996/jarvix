import { contextBridge, ipcRenderer, webUtils } from "electron";
import type { IpcRendererEvent } from "electron";
import type { JarvixBridge, JarvixEventBatch } from "../protocol/ipc.ts";
import { IPC_CHANNELS } from "../protocol/ipc.ts";
import { OBSERVATION_RANGE_LIMITS } from "../protocol/provider-context.ts";

const bridge: JarvixBridge = {
    request: (question, sessionId, promptId) => ipcRenderer.invoke(
        IPC_CHANNELS.request,
        { question, sessionId, promptId }
    ),
    injectPrompt: (question, sessionId, promptId) => ipcRenderer.invoke(
        IPC_CHANNELS.requestInject,
        { question, sessionId, promptId }
    ),
    stopRequest: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.requestStop, sessionId),
    completePaths: (query, context) => ipcRenderer.invoke(
        IPC_CHANNELS.pathsComplete,
        { query, context }
    ),
    pathForFile: (file) => webUtils.getPathForFile(
        file as Parameters<typeof webUtils.getPathForFile>[0]
    ),
    resolvePaths: (paths, context) => ipcRenderer.invoke(
        IPC_CHANNELS.pathsResolve,
        { paths, context }
    ),
    onEvents: (listener) => {
        const handler = (_event: IpcRendererEvent, batch: JarvixEventBatch): void => {
            listener(batch);
        };
        ipcRenderer.on(IPC_CHANNELS.event, handler);
        return () => {
            ipcRenderer.removeListener(IPC_CHANNELS.event, handler);
        };
    },
    getConfig: () => ipcRenderer.invoke(IPC_CHANNELS.configGet),
    getModelCatalog: (force = false) => ipcRenderer.invoke(IPC_CHANNELS.catalogGet, force),
    syncProviderModels: (provider) => ipcRenderer.invoke(IPC_CHANNELS.providerModelsSync, provider),
    testDecisionModel: (request) => ipcRenderer.invoke(
        IPC_CHANNELS.decisionModelTest,
        request
    ),
    getUsageStats: (query) => ipcRenderer.invoke(IPC_CHANNELS.usageStats, query),
    setConfig: (config) => ipcRenderer.invoke(IPC_CHANNELS.configSet, config),
    listSkills: (workingDirectories, scope = "all") => ipcRenderer.invoke(
        IPC_CHANNELS.skillsList,
        workingDirectories,
        scope
    ),
    loadSkill: (sessionId, name) => ipcRenderer.invoke(
        IPC_CHANNELS.skillLoad,
        { sessionId, name }
    ),
    createProject: (name, workingDirectories) => ipcRenderer.invoke(
        IPC_CHANNELS.projectCreate,
        { name, workingDirectories }
    ),
    reorderProjects: (projectIds) => ipcRenderer.invoke(
        IPC_CHANNELS.projectReorder,
        projectIds
    ),
    listProjects: () => ipcRenderer.invoke(IPC_CHANNELS.projectsList),
    pickWorkingDirectories: () => ipcRenderer.invoke(IPC_CHANNELS.pickWorkingDirectories),
    pickWorkingDirectory: () => ipcRenderer.invoke(IPC_CHANNELS.pickWorkingDirectory),
    createSession: (context = {}, permission) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionCreate,
        { context, permission }
    ),
    forkSession: (sessionId, selection) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionFork,
        { sessionId, selection }
    ),
    updateSessionContext: (sessionId, context) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionUpdateContext,
        { sessionId, context }
    ),
    setPermission: (sessionId, permission) => ipcRenderer.invoke(
        IPC_CHANNELS.permissionSet,
        { sessionId, permission }
    ),
    renameSession: (sessionId, name) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionRename,
        { sessionId, name }
    ),
    autoNameSession: (sessionId, firstPrompt) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionAutoName,
        { sessionId, firstPrompt }
    ),
    archiveSession: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.sessionArchive, sessionId),
    unarchiveSession: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.sessionUnarchive, sessionId),
    deleteSession: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.sessionDelete, sessionId),
    setGoal: (sessionId, content) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionGoalSet,
        { sessionId, content }
    ),
    clearGoal: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.sessionGoalClear, sessionId),
    openSession: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.sessionOpen, sessionId),
    getAgentTeam: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.agentTeam, sessionId),
    openAgentSession: (sessionId, agentId) => ipcRenderer.invoke(IPC_CHANNELS.agentSession, sessionId, agentId),
    releaseSession: (sessionId) => ipcRenderer.invoke(IPC_CHANNELS.sessionRelease, sessionId),
    getProviderContext: (
        sessionId,
        range = "recent100",
        limit = OBSERVATION_RANGE_LIMITS.custom
    ) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionProviderContext,
        { sessionId, range, limit }
    ),
    listSessions: () => ipcRenderer.invoke(IPC_CHANNELS.sessionsList),
    listArchivedSessions: () => ipcRenderer.invoke(IPC_CHANNELS.sessionsListArchived),
    reorderSessions: (sessionIds) => ipcRenderer.invoke(
        IPC_CHANNELS.sessionsReorder,
        sessionIds
    )
};

contextBridge.exposeInMainWorld("jarvix", bridge);
