import type { LlmJsonObject } from "./llm.ts";
import type { AgentIdentity } from "./agent-team.ts";
import { createAgentToolView, isAgentToolName, isAgentToolView, type AgentToolView } from "./agent-tool.ts";
import { webSearchResultsSchema, type WebSearchResults } from "./web-search.ts";

export const APPLY_PATCH_TOOL = "apply_patch";
export const EXEC_COMMAND_TOOL = "exec_command";
export const WRITE_STDIN_TOOL = "write_stdin";
export const LOCAL_TIME_TOOL = "get_local_time";
export const SLEEP_TOOL = "sleep";
export const VIEW_IMAGE_TOOL = "view_image";
export const WEB_SEARCH_TOOL = "web_search";
export const WEB_FETCH_TOOL = "web_fetch";
export const UPDATE_GOAL_TOOL = "update_goal";

export const MAX_TOOL_OUTPUT_CHARS = 128 * 1024;
export const OUTPUT_TRUNCATION_NOTICE = "\n[... earlier output truncated ...]\n";

export type ToolCallEndReason = "exited" | "background" | "terminated";
export type ToolCallStatus = "pending" | "running" | "completed" | "timed_out" | "failed";

export type ToolTaskState = {
    id: string;
    kind: "shell";
    command: string;
    cwd: string;
    status: "running" | "completed" | "failed";
    exitCode: number | null;
    error: string | null;
    unreadCharacters: number;
    truncatedCharacters: number;
};

export type ToolTaskSnapshot = ToolTaskState & {
    output: string;
};

export type ToolTaskEvent =
    | { type: "backgroundTask.start"; task: ToolTaskSnapshot }
    | {
        type: "backgroundTask.output";
        taskId: string;
        output: string;
        truncatedCharacters: number;
    }
    | { type: "backgroundTask.end"; task: ToolTaskState }
    | { type: "backgroundTask.consume"; task: ToolTaskState }
    | { type: "backgroundTask.discard"; task: ToolTaskState };

export type ApplyPatchView = {
    kind: "apply_patch";
    patch: string;
    cwd: string;
    output: string;
    status: ToolCallStatus;
};

export type ShellExecCommandView = {
    kind: "shell.exec_command";
    command: string;
    output: string;
    status: ToolCallStatus;
};

export type ShellWriteStdinView = {
    kind: "shell.write_stdin";
    sessionId: string;
    command: string;
    output: string;
    status: ToolCallStatus;
};

export type ShellToolCallViewData = ShellExecCommandView | ShellWriteStdinView;

export type ShellToolCallOutputDelta =
    | { kind: "shell.exec_command"; output: string }
    | { kind: "shell.write_stdin"; output: string };

export type LocalTimeView = {
    kind: "time.local_time";
    localTime: string;
    timeZone: string;
    utcOffset: string;
    epochMillis: number;
    output: string;
    status: ToolCallStatus;
};

export type SleepView = {
    kind: "time.sleep";
    durationMs: number;
    startedAt: number;
    elapsedMs: number;
    output: string;
    status: ToolCallStatus;
};

export type TimeToolCallViewData = LocalTimeView | SleepView;

export type ViewImageView = {
    kind: "image.view_image";
    path: string;
    mimeType: string;
    imageUrl: string;
    output: string;
    status: ToolCallStatus;
};

export type WebSearchView = WebSearchResults & {
    kind: "web.search";
    output: string;
    status: ToolCallStatus;
};

export type GenericToolView = {
    kind: "generic";
    name: string;
    arguments: Record<string, unknown>;
    output: string;
    status: ToolCallStatus;
};

export type ToolCallViewData =
    | ShellToolCallViewData
    | ApplyPatchView
    | TimeToolCallViewData
    | ViewImageView
    | WebSearchView
    | AgentToolView
    | GenericToolView;

export type ToolCallOutputDelta =
    | ShellToolCallOutputDelta
    | { kind: "agent.team"; output: string; targets: AgentIdentity[] }
    | { kind: "generic"; output: string };

export type ToolEndEvent = {
    type: "tool.end";
    toolCallId: string;
    toolName: string;
    data: ToolCallViewData;
    isError: boolean;
    endReason: ToolCallEndReason;
};

export type ToolStopEvent = ToolEndEvent | ToolTaskEvent;

export function appendBoundedOutput(output: string, chunk: string): string {
    const combined = output + chunk;
    if (combined.length <= MAX_TOOL_OUTPUT_CHARS) {
        return combined;
    }

    const bodyLength = MAX_TOOL_OUTPUT_CHARS - OUTPUT_TRUNCATION_NOTICE.length;
    let start = combined.length - bodyLength;
    const firstCodeUnit = combined.charCodeAt(start);
    if (firstCodeUnit >= 0xdc00 && firstCodeUnit <= 0xdfff) {
        start += 1;
    }
    return OUTPUT_TRUNCATION_NOTICE + combined.slice(start);
}

export function formatTruncatedOutput(output: string, discardedCharacters: number): string {
    if (discardedCharacters === 0) {
        return output;
    }
    return `${OUTPUT_TRUNCATION_NOTICE}[${discardedCharacters} earlier characters were discarded; only the latest ${MAX_TOOL_OUTPUT_CHARS} characters are retained.]\n${output}`;
}

export function createGenericToolCallViewData(
    name: string,
    arguments_: Record<string, unknown>,
    status: ToolCallStatus = "pending"
): GenericToolView {
    return {
        kind: "generic",
        name,
        arguments: arguments_,
        output: "",
        status
    };
}

export function createToolCallViewData(
    name: string,
    arguments_: Record<string, unknown>,
    status: ToolCallStatus = "pending"
): ToolCallViewData {
    switch (name) {
        case EXEC_COMMAND_TOOL:
            return {
                kind: "shell.exec_command",
                command: stringArgument(arguments_.command),
                output: "",
                status
            };
        case WRITE_STDIN_TOOL:
            return {
                kind: "shell.write_stdin",
                sessionId: stringArgument(arguments_.sessionId),
                command: stringArgument(arguments_.command),
                output: "",
                status
            };
        case APPLY_PATCH_TOOL:
            return {
                kind: "apply_patch",
                patch: stringArgument(arguments_.patch),
                cwd: stringArgument(arguments_.cwd),
                output: "",
                status
            };
        case LOCAL_TIME_TOOL:
            return {
                kind: "time.local_time",
                localTime: "",
                timeZone: "",
                utcOffset: "",
                epochMillis: 0,
                output: "",
                status
            };
        case SLEEP_TOOL:
            return {
                kind: "time.sleep",
                durationMs: numberArgument(arguments_.durationMs),
                startedAt: Date.now(),
                elapsedMs: 0,
                output: "",
                status
            };
        case VIEW_IMAGE_TOOL:
            return {
                kind: "image.view_image",
                path: stringArgument(arguments_.path),
                mimeType: "",
                imageUrl: "",
                output: "",
                status
            };
        case WEB_SEARCH_TOOL:
            return {
                kind: "web.search",
                query: stringArgument(arguments_.query).trim(),
                provider: null,
                results: [],
                output: "",
                status
            };
        default:
            return isAgentToolName(name)
                ? createAgentToolView(name, arguments_, status)
                : createGenericToolCallViewData(name, arguments_, status);
    }
}

export function appendToolOutput(
    data: ToolCallViewData,
    delta: ToolCallOutputDelta
): ToolCallViewData {
    if (data.kind !== delta.kind) {
        return data;
    }
    if (data.kind === "agent.team" && delta.kind === "agent.team") {
        return { ...data, targets: delta.targets };
    }
    return {
        ...data,
        output: appendBoundedOutput(data.output, delta.output)
    };
}

export function toToolResultDetails(data: ToolCallViewData): LlmJsonObject {
    const persisted = data.kind === "image.view_image"
        ? { ...data, imageUrl: "" }
        : data;
    return persisted as unknown as LlmJsonObject;
}

export function isToolCallViewData(value: unknown): value is ToolCallViewData {
    if (!isRecord(value) || typeof value.kind !== "string" || !isToolCallStatus(value.status) || typeof value.output !== "string") {
        return false;
    }
    switch (value.kind) {
        case "generic":
            return typeof value.name === "string" && isRecord(value.arguments);
        case "agent.team":
            return isAgentToolView(value);
        case "shell.exec_command":
            return typeof value.command === "string";
        case "shell.write_stdin":
            return typeof value.command === "string" && typeof value.sessionId === "string";
        case "apply_patch":
            return typeof value.patch === "string" && typeof value.cwd === "string";
        case "time.local_time":
            return typeof value.localTime === "string"
                && typeof value.timeZone === "string"
                && typeof value.utcOffset === "string"
                && typeof value.epochMillis === "number";
        case "time.sleep":
            return typeof value.durationMs === "number"
                && typeof value.startedAt === "number"
                && typeof value.elapsedMs === "number";
        case "image.view_image":
            return typeof value.path === "string"
                && typeof value.mimeType === "string"
                && typeof value.imageUrl === "string";
        case "web.search":
            return webSearchResultsSchema.safeParse(value).success;
        default:
            return false;
    }
}

function stringArgument(value: unknown): string {
    return typeof value === "string" ? value : "";
}

function numberArgument(value: unknown): number {
    return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function isToolCallStatus(value: unknown): value is ToolCallStatus {
    return value === "pending"
        || value === "running"
        || value === "completed"
        || value === "timed_out"
        || value === "failed";
}

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}
