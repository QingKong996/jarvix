import {
    closeSync,
    fstatSync,
    openSync,
    readdirSync,
    readSync,
    statSync,
    type Stats
} from "node:fs";
import { join } from "node:path";
import type { LlmMessage } from "../../../protocol/llm.ts";
import type {
    JarvixSession,
    JarvixSessionMeta,
    JarvixSessionSummary
} from "../../../protocol/session.ts";
import { isStorageId } from "../../storage-id.ts";
import {
    defaultSessionDirectory,
    sessionFile,
    sessionMetaFileFor,
    SESSION_FILE_EXTENSION
} from "./paths.ts";
import {
    SESSION_HEADER_MAX_BYTES,
    assignMessageRecordId,
    isSessionCompactRecord,
    isSessionMessage,
    messageRecordId,
    parseRecord,
    parseSessionMeta
} from "./records.ts";

const SESSION_HEADER_CHUNK_SIZE = 4 * 1024;
const SESSION_LOAD_CHUNK_SIZE = 64 * 1024;
const SESSION_TAIL_CHUNK_SIZE = 64 * 1024;

type SessionSummaryCache = Map<string, {
    version: string;
    summary: JarvixSessionSummary | null;
}>;

const sessionSummaryCaches = new Map<string, SessionSummaryCache>();

/** Load a session, or null when the file is unreadable or has no valid session header. */
export function loadSession(
    id: string,
    directory = defaultSessionDirectory()
): JarvixSession | null {
    const file = sessionFile(id, directory);
    let meta = readSessionSidecarMeta(file);
    const messages: LlmMessage[] = [];
    let messageOrdinal = 0;
    try {
        for (const record of readRecords(file)) {
            if (!meta) {
                meta = parseSessionMeta(record);
            } else if (isSessionMessage(record)) {
                assignMessageRecordId(record.message, record.id ?? `legacy:${messageOrdinal}`);
                messageOrdinal += 1;
                messages.push(record.message);
            } else if (isSessionCompactRecord(record)) {
                applyCompaction(messages, record);
            }
        }
    } catch {
        return null;
    }
    return meta?.id === id ? { meta, messages } : null;
}

function* readRecords(
    file: string,
    byteLimit = Infinity,
    chunkSize = SESSION_LOAD_CHUNK_SIZE
): Generator<unknown> {
    const descriptor = openSync(file, "r");
    const pending: Buffer[] = [];
    try {
        const buffer = Buffer.allocUnsafe(chunkSize);
        let bytesRemaining = byteLimit;
        while (bytesRemaining > 0) {
            const bytesRead = readSync(descriptor, buffer, 0, Math.min(buffer.length, bytesRemaining), null);
            if (bytesRead === 0) {
                break;
            }
            bytesRemaining -= bytesRead;
            const chunk = buffer.subarray(0, bytesRead);
            let start = 0;
            while (start < bytesRead) {
                const newline = chunk.indexOf(0x0a, start);
                if (newline === -1) {
                    pending.push(Buffer.from(chunk.subarray(start)));
                    break;
                }
                const part = chunk.subarray(start, newline);
                const line = pending.length === 0 ? part : Buffer.concat([...pending, part]);
                pending.length = 0;
                yield parseRecord(line.toString("utf8"));
                start = newline + 1;
            }
        }
        if (pending.length > 0 && (bytesRemaining > 0 || fstatSync(descriptor).size <= byteLimit)) {
            yield parseRecord(Buffer.concat(pending).toString("utf8"));
        }
    } finally {
        closeSync(descriptor);
    }
}

function applyCompaction(
    messages: LlmMessage[],
    record: {
        id: string;
        messageIds: readonly string[];
        message: LlmMessage;
    }
): void {
    if (record.messageIds.length === 0) {
        return;
    }
    const start = messages.findIndex(
        (message) => messageRecordId(message) === record.messageIds[0]
    );
    if (
        start === -1 ||
        start + record.messageIds.length > messages.length
    ) {
        return;
    }
    for (let index = 1; index < record.messageIds.length; index += 1) {
        if (messageRecordId(messages[start + index]!) !== record.messageIds[index]) {
            return;
        }
    }
    assignMessageRecordId(record.message, record.id);
    messages.splice(start, record.messageIds.length, record.message);
}

/** List session summaries by creation order or manual sidebar order. */
export function listSessionSummaries(
    directory = defaultSessionDirectory()
): JarvixSessionSummary[] {
    let entries: string[];
    try {
        entries = readdirSync(directory);
    } catch {
        return [];
    }

    const candidates: { id: string; file: string; stats: Stats }[] = [];
    for (const entry of entries) {
        if (!entry.endsWith(SESSION_FILE_EXTENSION)) {
            continue;
        }
        const file = join(directory, entry);
        let stats;
        try {
            stats = statSync(file);
        } catch {
            continue;
        }
        if (!stats.isFile()) {
            continue;
        }
        const id = entry.slice(0, -SESSION_FILE_EXTENSION.length);
        if (!isStorageId(id)) {
            continue;
        }
        candidates.push({ id, file, stats });
    }

    const cache = sessionSummaryCacheFor(directory);
    const candidateFiles = new Set(candidates.map((candidate) => candidate.file));
    const summaries: JarvixSessionSummary[] = [];
    for (const candidate of candidates) {
        const summary = readSessionSummary(
            candidate.file,
            candidate.id,
            candidate.stats,
            cache
        );
        if (summary) {
            summaries.push(summary);
        }
    }
    for (const file of cache.keys()) {
        if (!candidateFiles.has(file)) {
            cache.delete(file);
        }
    }
    return summaries.sort((left, right) => (
        (right.sortOrder ?? right.createdAt) - (left.sortOrder ?? left.createdAt) ||
        right.createdAt - left.createdAt ||
        left.id.localeCompare(right.id)
    ));
}

/** List archived session summaries newest archive first. */
export function listArchivedSessionSummaries(
    directory = defaultSessionDirectory()
): JarvixSessionSummary[] {
    return listSessionSummaries(directory)
        .filter((session) => session.status === "archived")
        .sort(
            (left, right) =>
                (right.archivedAt ?? 0) - (left.archivedAt ?? 0) ||
                right.createdAt - left.createdAt
        );
}

/** Read the stored name and first user prompt without loading the full history. */
export function readSessionNamingContext(
    id: string,
    directory = defaultSessionDirectory()
): { name: string; firstPrompt: string | null } | null {
    const meta = loadSessionMeta(id, directory);
    if (!meta) {
        return null;
    }
    return {
        name: meta.name,
        firstPrompt: readFirstUserPrompt(sessionFile(id, directory))
    };
}

/** Read session metadata from its sidecar, falling back to the legacy JSONL header. */
function readSessionMeta(file: string): JarvixSessionMeta | null {
    return readSessionSidecarMeta(file) ?? parseSessionMeta(readFirstRecord(file));
}

export function loadSessionMeta(
    id: string,
    directory = defaultSessionDirectory()
): JarvixSessionMeta | null {
    const file = sessionFile(id, directory);
    if (!statsIfExists(file)?.isFile()) {
        return null;
    }
    const meta = readSessionMeta(file);
    return meta?.id === id ? meta : null;
}

function readSessionSidecarMeta(file: string): JarvixSessionMeta | null {
    return parseSessionMeta(readFirstRecord(sessionMetaFileFor(file)));
}

function readFirstRecord(file: string): unknown {
    try {
        for (const record of readRecords(file, SESSION_HEADER_MAX_BYTES, SESSION_HEADER_CHUNK_SIZE)) {
            return record;
        }
    } catch {
        return null;
    }
    return null;
}

function readSessionSummary(
    file: string,
    id: string,
    dataStats: Stats,
    cache: SessionSummaryCache
): JarvixSessionSummary | null {
    const metaStats = statsIfExists(sessionMetaFileFor(file));
    const version = `${fileVersion(dataStats)}|${fileVersion(metaStats)}`;
    const cached = cache.get(file);
    if (cached?.version === version) {
        return cached.summary;
    }

    const meta = readSessionMeta(file);
    if (!meta || meta.id !== id) {
        cache.set(file, { version, summary: null });
        return null;
    }
    const lastMessageAt = readLastMessageTimestamp(file) ?? meta.createdAt;
    const summary: JarvixSessionSummary = {
        id: meta.id,
        name: meta.name,
        createdAt: meta.createdAt,
        ...(meta.sortOrder !== undefined ? { sortOrder: meta.sortOrder } : {}),
        updatedAt: meta.parentSessionId
            ? Math.max(meta.createdAt, lastMessageAt)
            : lastMessageAt,
        status: meta.status,
        ...(meta.archivedAt !== undefined ? { archivedAt: meta.archivedAt } : {}),
        ...(meta.goal ? { goal: meta.goal } : {}),
        ...(meta.parentSessionId ? { parentSessionId: meta.parentSessionId } : {}),
        ...(meta.agentParentId ? { agentParentId: meta.agentParentId } : {}),
        ...(meta.projectId ? { projectId: meta.projectId } : {}),
        ...(meta.workingDirectory ? { workingDirectory: meta.workingDirectory } : {})
    };
    cache.set(file, { version, summary });
    return summary;
}

function sessionSummaryCacheFor(directory: string): SessionSummaryCache {
    let cache = sessionSummaryCaches.get(directory);
    if (!cache) {
        cache = new Map();
        sessionSummaryCaches.set(directory, cache);
    }
    return cache;
}

function fileVersion(stats: Stats | undefined): string {
    return stats
        ? `${stats.dev}:${stats.ino}:${stats.size}:${stats.mtimeMs}:${stats.ctimeMs}`
        : "";
}

function statsIfExists(file: string): Stats | undefined {
    try {
        return statSync(file, { throwIfNoEntry: false });
    } catch {
        return undefined;
    }
}

function readLastMessageTimestamp(file: string): number | null {
    let descriptor: number | undefined;
    const pending: Buffer[] = [];
    try {
        descriptor = openSync(file, "r");
        let offset = fstatSync(descriptor).size;
        while (offset > 0) {
            const length = Math.min(SESSION_TAIL_CHUNK_SIZE, offset);
            offset -= length;
            const chunk = Buffer.allocUnsafe(length);
            if (readSync(descriptor, chunk, 0, length, offset) !== length) {
                return null;
            }
            let end = length;
            while (end > 0) {
                const newline = chunk.lastIndexOf(0x0a, end - 1);
                pending.push(chunk.subarray(newline + 1, end));
                if (newline === -1 && offset > 0) {
                    break;
                }
                const record = parseRecord(joinTailLine(pending).toString("utf8"));
                pending.length = 0;
                if (isSessionMessage(record) || isSessionCompactRecord(record)) {
                    return record.message.timestamp;
                }
                end = newline;
            }
        }
        return null;
    } catch {
        return null;
    } finally {
        if (descriptor !== undefined) {
            closeSync(descriptor);
        }
    }
}

function joinTailLine(parts: readonly Buffer[]): Buffer {
    if (parts.length === 1) return parts[0]!;
    const line = Buffer.allocUnsafe(parts.reduce((size, part) => size + part.length, 0));
    let offset = line.length;
    for (const part of parts) {
        offset -= part.length;
        part.copy(line, offset);
    }
    return line;
}

function readFirstUserPrompt(file: string): string | null {
    try {
        for (const record of readRecords(file)) {
            if (isSessionMessage(record) && record.message.role === "user" && record.message.context === undefined) {
                return record.message.content;
            }
        }
    } catch {
        return null;
    }
    return null;
}
