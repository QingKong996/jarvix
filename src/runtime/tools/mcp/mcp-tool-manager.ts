import type { McpRuntime } from "../../../mcp/runtime.ts";
import type { ToolManager } from "../tool-manager.ts";
import { McpTool } from "./mcp-tool.ts";

export const MCP_TOOL_MANAGER_ID = "jarvix.mcp";

export function createMcpToolManager(runtime: McpRuntime): ToolManager {
    const byRoot = new Map<string, { loaded: Set<string>; references: number }>();
    return {
        id: MCP_TOOL_MANAGER_ID,
        create({ sessionId, agentParentId }) {
            const rootId = agentParentId ?? sessionId;
            const selection = byRoot.get(rootId) ?? { loaded: new Set<string>(), references: 0 };
            const tool = new McpTool(runtime, selection.loaded, () => {
                selection.references -= 1;
                if (selection.references === 0) {
                    byRoot.delete(rootId);
                }
            });
            selection.references += 1;
            byRoot.set(rootId, selection);
            return [tool];
        },
        dispose() {
            void runtime.close();
        }
    };
}
