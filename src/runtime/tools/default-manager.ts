import type { ToolManager } from "./tool-manager.ts";
import { createDefaultToolList } from "./default-tools.ts";
import { ShellSessionBudget } from "./shell/shell.ts";

export const DEFAULT_TOOL_MANAGER_ID = "jarvix.default";

export type DefaultToolManagerOptions = {
    sharedBudget: ShellSessionBudget;
};

export function createDefaultToolManager(
    options: DefaultToolManagerOptions
): ToolManager {
    return {
        id: DEFAULT_TOOL_MANAGER_ID,
        create(context) {
            return createDefaultToolList({
                shell: {
                    defaultCwd: () => context.workingDirectories()[0],
                    sharedBudget: options.sharedBudget
                },
                applyPatch: {
                    defaultCwd: () => context.workingDirectories()[0]
                },
                viewImage: {
                    defaultCwd: () => context.workingDirectories()[0]
                }
            });
        }
    };
}
