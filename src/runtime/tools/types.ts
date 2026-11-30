import type {
    LlmImageContent,
    LlmToolCallBlock,
    LlmToolDefinition
} from "../../protocol/llm.ts";
import type { PermissionMode } from "../../protocol/permission.ts";
import type {
    ToolCallEndReason,
    ToolCallOutputDelta,
    ToolCallViewData,
    ToolEndEvent,
    ToolStopEvent,
    ToolTaskEvent,
    ToolTaskSnapshot,
    ToolTaskState
} from "../../protocol/tool.ts";

export type {
    ToolCallEndReason,
    ToolEndEvent,
    ToolStopEvent,
    ToolTaskEvent,
    ToolTaskSnapshot,
    ToolTaskState
};

export type ToolExecutionResult = {
    content: string;
    images?: readonly LlmImageContent[];
    data: ToolCallViewData;
    isError: boolean;
    endReason: ToolCallEndReason;
    task?: ToolTaskSnapshot;
};

/**
 * A tool that is searchable before it is advertised to the model.
 * `loadDeferredTool` moves it into the registered tool set for the session.
 */
export type DeferredToolDefinition = {
    definition: LlmToolDefinition;
    /** Alternate exact names accepted by load_tool. */
    aliases?: readonly string[];
    /** Compact fields included in fuzzy search results. */
    searchMetadata?: Readonly<Record<string, string | number | boolean>>;
    /** Full fields included in exact search results. */
    exactMetadata?: Readonly<Record<string, unknown>>;
};

export type DeferredToolLoadResult =
    | "loaded"
    | "already-loaded"
    | "unknown"
    | "failed";

export type ToolOutputHandler = (delta: ToolCallOutputDelta) => void;

export type ToolBackgroundEnd = {
    taskId: string;
    exitCode: number | null;
    error: string | null;
    unreadOutput: string;
    data: ToolCallViewData;
    isError: boolean;
};

export type ToolBackgroundEndHandler = (result: ToolBackgroundEnd) => void;

export type ToolTaskEventHandler = (event: ToolTaskEvent) => void;

export type ToolExecutionObserver = {
    onOutput: ToolOutputHandler;
    onBackgroundEnd?: ToolBackgroundEndHandler;
    onTaskEvent?: ToolTaskEventHandler;
};

export type ToolCategory = "shell" | "patch" | "image" | "meta" | "other";

export type ToolPolicy = {
    category?: ToolCategory;
    /** Whether auto-review can skip reviewing this call. */
    isSafeCall?(arguments_: Readonly<Record<string, unknown>>): boolean;
    /** Whether the independent goal verifier is allowed to expose and run this tool. */
    allowInVerifier?: boolean;
};

export type ToolExecutor = {
    readonly definitions: readonly LlmToolDefinition[];
    getRegisteredTools?(permission: PermissionMode): readonly LlmToolDefinition[];
    getContextSnapshotTools?(): readonly LlmToolDefinition[];
    getDeferredTools?(): readonly DeferredToolDefinition[];
    loadDeferredTool?(name: string): DeferredToolLoadResult;
    getPolicy?(name: string): ToolPolicy | undefined;
    hasActiveWork?(): boolean;
    handles(name: string): boolean;
    execute(
        call: LlmToolCallBlock,
        observer: ToolExecutionObserver,
        signal?: AbortSignal
    ): Promise<ToolExecutionResult>;
    stop(): Promise<readonly ToolStopEvent[]>;
    dispose(): void;
};
