import type { WebSearchConfig } from "../../protocol/web-search.ts";
import { ApplyPatchTool, type ApplyPatchToolOptions } from "./apply-patch/apply-patch.ts";
import { BackgroundTaskManager } from "./shell/background-task-manager.ts";
import { ShellTool, type ShellToolOptions } from "./shell/shell.ts";
import { LocalTimeTool, SleepTool } from "./time/time.ts";
import {
    ViewImageTool,
    type ViewImageToolOptions
} from "./view-image/view-image.ts";
import { WebFetchTool } from "./web/web-fetch.ts";
import { WebSearchTool } from "./web/web-search.ts";
import type { Tool } from "./tool-manager.ts";
import { ToolManagerRegistry } from "./tool-manager-registry.ts";
import type { ToolExecutor } from "./types.ts";

export type DefaultToolsOptions = {
    shell?: ShellToolOptions;
    applyPatch?: ApplyPatchToolOptions;
    viewImage?: ViewImageToolOptions;
    getWebSearchConfig?: () => WebSearchConfig | undefined;
};

export function createDefaultToolList(options: DefaultToolsOptions = {}): readonly Tool[] {
    return [
        new BackgroundTaskManager(new ShellTool(options.shell)),
        new ApplyPatchTool(options.applyPatch),
        new LocalTimeTool(),
        new SleepTool(),
        new ViewImageTool(options.viewImage),
        new WebSearchTool(options.getWebSearchConfig),
        new WebFetchTool(options.getWebSearchConfig)
    ];
}

/** Build the tool set available to a standard Jarvix conversation. */
export function createDefaultTools(options: DefaultToolsOptions = {}): ToolExecutor {
    return new ToolManagerRegistry(
        {
            sessionId: "default",
            permission: () => "auto-review",
            workingDirectories: () => []
        },
        createDefaultToolList(options)
    );
}
