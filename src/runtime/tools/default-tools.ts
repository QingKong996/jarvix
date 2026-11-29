import { ApplyPatchTool, type ApplyPatchToolOptions } from "./apply-patch/apply-patch.ts";
import { BackgroundTaskManager } from "./shell/background-task-manager.ts";
import { ShellTool, type ShellToolOptions } from "./shell/shell.ts";
import { LocalTimeTool, SleepTool } from "./time/time.ts";
import {
    ViewImageTool,
    type ViewImageToolOptions
} from "./view-image/view-image.ts";
import { ToolRegistry } from "./tool-registry.ts";
import type { ToolExecutor } from "./types.ts";

export type DefaultToolsOptions = {
    shell?: ShellToolOptions;
    applyPatch?: ApplyPatchToolOptions;
    viewImage?: ViewImageToolOptions;
};

/** Build the tool set available to a standard Jarvix conversation. */
export function createDefaultTools(options: DefaultToolsOptions = {}): ToolExecutor {
    return new ToolRegistry([
        new BackgroundTaskManager(new ShellTool(options.shell)),
        new ApplyPatchTool(options.applyPatch),
        new LocalTimeTool(),
        new SleepTool(),
        new ViewImageTool(options.viewImage)
    ]);
}
