import { randomUUID } from "node:crypto";
import { rmSync, unlinkSync } from "node:fs";
import type { LlmMessage, LlmUserMessage } from "../../../protocol/llm.ts";
import {
    DEFAULT_PERMISSION_MODE,
    permissionModeSchema,
    type PermissionMode
} from "../../../protocol/permission.ts";
import { assertStorageId } from "../../storage-id.ts";
import {
    defaultSessionName,
    type JarvixGoal,
    type JarvixGoalUpdate,
    type JarvixSession,
    type JarvixSessionContext,
    type JarvixSessionMeta,
    type JarvixSessionStatus,
    sessionGoalFrom,
    sessionNameSchema
} from "../../../protocol/session.ts";
import {
    defaultSessionDirectory,
    sessionFile,
    sessionMetaFileFor
} from "./paths.ts";
import { loadSessionMeta } from "./reader.ts";
import {
    ensureMessageRecordId,
    messageRecordId,
    normalizeSessionContext,
    SESSION_FORMAT_VERSION,
    type SessionCompactRecord,
    type SessionMessageRecord
} from "./records.ts";
import {
    appendSessionRecord,
    createSessionFile,
    writeSessionMeta
} from "./writer.ts";

export { SESSION_FORMAT_VERSION } from "./records.ts";

export { defaultSessionDirectory, sessionFile } from "./paths.ts";
export {
    listArchivedSessionSummaries,
    listSessionSummaries,
    loadSession,
    loadSessionMeta,
    readSessionNamingContext
} from "./reader.ts";

export function createSession(
    context: JarvixSessionContext = {},
    name = "",
    directory = defaultSessionDirectory(),
    permission: PermissionMode = DEFAULT_PERMISSION_MODE,
    origin?: { parentSessionId: string; messages: LlmMessage[] } | { agentParentId: string }
): JarvixSession {
    const normalizedContext = normalizeSessionContext(context);
    const now = Date.now();
    const meta: JarvixSessionMeta = {
        type: "session",
        version: SESSION_FORMAT_VERSION,
        id: randomUUID(),
        name: name.trim() || defaultSessionName(),
        createdAt: now,
        sortOrder: now,
        status: "active",
        permission: permissionModeSchema.parse(permission),
        ...normalizedContext
    };

    if (origin && "agentParentId" in origin) {
        meta.agentParentId = assertStorageId(origin.agentParentId, "session");
    } else if (origin) {
        meta.parentSessionId = assertStorageId(origin.parentSessionId, "session");
    }
    const messages = origin && "messages" in origin ? origin.messages : [];
    createSessionFile(sessionFile(meta.id, directory), meta, messages);
    return { meta, messages };
}

/** Replace a session's project or custom working directory. */
export function updateSessionContext(
    id: string,
    context: JarvixSessionContext,
    directory = defaultSessionDirectory()
): JarvixSessionMeta {
    const normalizedContext = normalizeSessionContext(context);
    return mutateSessionMeta(id, directory, (meta) => {
        delete meta.projectId;
        delete meta.workingDirectory;
        Object.assign(meta, normalizedContext);
    });
}

/** Replace a session's permission without changing its messages. */
export function updateSessionPermission(
    id: string,
    permission: PermissionMode,
    directory = defaultSessionDirectory()
): JarvixSessionMeta {
    const parsed = permissionModeSchema.parse(permission);
    return mutateSessionMeta(id, directory, (meta) => {
        meta.permission = parsed;
    });
}

/** Update the session goal while preserving its messages. */
export function updateSessionGoal(
    id: string,
    update: JarvixGoalUpdate,
    directory = defaultSessionDirectory()
): JarvixGoal {
    const meta = mutateSessionMeta(id, directory, (next) => {
        next.goal = sessionGoalFrom(update, next.goal);
    });
    return meta.goal!;
}

/** Remove the session goal while preserving its messages. */
export function clearSessionGoal(
    id: string,
    directory = defaultSessionDirectory()
): JarvixSessionMeta {
    return mutateSessionMeta(id, directory, (meta) => {
        delete meta.goal;
    });
}

/** Replace a session's display name while preserving its messages. */
export function updateSessionName(
    id: string,
    name: string,
    directory = defaultSessionDirectory()
): JarvixSessionMeta {
    const parsed = sessionNameSchema.parse(name);
    return mutateSessionMeta(id, directory, (meta) => {
        meta.name = parsed;
    });
}

/** Replace a session name only when its persisted value still matches the expected name. */
export function updateSessionNameIfUnchanged(
    id: string,
    expectedName: string,
    name: string,
    directory = defaultSessionDirectory()
): { meta: JarvixSessionMeta; updated: boolean } {
    const { file, meta: current } = requireSessionFile(id, directory);
    if (current.name !== expectedName) {
        return { meta: current, updated: false };
    }

    const meta: JarvixSessionMeta = {
        ...current,
        version: SESSION_FORMAT_VERSION,
        name: sessionNameSchema.parse(name)
    };
    writeSessionMeta(file, meta);
    return { meta, updated: true };
}

/** Change a session's archive state while preserving its messages. */
export function updateSessionStatus(
    id: string,
    status: JarvixSessionStatus,
    directory = defaultSessionDirectory(),
    archivedAt = Date.now()
): JarvixSessionMeta {
    return mutateSessionMeta(id, directory, (meta) => {
        meta.status = status;
        if (status === "archived") {
            meta.archivedAt = archivedAt;
        } else {
            delete meta.archivedAt;
        }
    });
}

/** Persist a complete active session order for the sidebar. */
export function reorderSessions(
    sessionIds: readonly string[],
    directory = defaultSessionDirectory()
): JarvixSessionMeta[] {
    const ids = sessionIds.map((id) => assertStorageId(id, "session"));
    if (new Set(ids).size !== ids.length) {
        throw new Error("Session order contains duplicate ids");
    }

    const base = Date.now();
    const updates = ids.map((id, index) => {
        const { file, meta } = requireSessionFile(id, directory);
        if (meta.status !== "active" || meta.agentParentId) {
            throw new Error("Only active main sessions can be reordered.");
        }
        return {
            file,
            meta: {
                ...meta,
                version: SESSION_FORMAT_VERSION,
                sortOrder: base - index
            }
        };
    });
    for (const update of updates) {
        writeSessionMeta(update.file, update.meta);
    }
    return updates.map((update) => update.meta);
}

/** Permanently remove a session file and all of its messages. */
export function deleteSession(
    id: string,
    directory = defaultSessionDirectory()
): void {
    const { file } = requireSessionFile(id, directory);
    unlinkSync(file);
    rmSync(sessionMetaFileFor(file), { force: true });
}

/** Append one message to an existing session file as a new JSONL line. */
export function appendSessionMessage(
    id: string,
    message: LlmMessage,
    directory = defaultSessionDirectory()
): void {
    const recordId = messageRecordId(message);
    const record: SessionMessageRecord = {
        type: "message",
        ...(recordId ? { id: recordId } : {}),
        message
    };
    appendSessionRecord(sessionFile(id, directory), record);
}

export function appendSessionCompaction(
    id: string,
    message: LlmUserMessage,
    messageIds: readonly string[],
    directory = defaultSessionDirectory()
): void {
    const record: SessionCompactRecord = {
        type: "compact",
        version: 1,
        id: ensureMessageRecordId(message),
        messageIds: [...messageIds],
        message
    };
    appendSessionRecord(sessionFile(id, directory), record);
}

function mutateSessionMeta(
    id: string,
    directory: string,
    mutate: (meta: JarvixSessionMeta) => void
): JarvixSessionMeta {
    const { file, meta } = requireSessionFile(id, directory);
    meta.version = SESSION_FORMAT_VERSION;
    mutate(meta);
    writeSessionMeta(file, meta);
    return meta;
}

function requireSessionFile(
    id: string,
    directory = defaultSessionDirectory()
): { file: string; meta: JarvixSessionMeta } {
    const meta = loadSessionMeta(id, directory);
    if (!meta) {
        throw new Error(`Session not found: ${id}`);
    }
    return { file: sessionFile(id, directory), meta };
}
