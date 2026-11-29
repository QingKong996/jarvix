import { isAbsolute, resolve } from "node:path";
import type { LlmToolCallBlock, LlmToolDefinition } from "../../../protocol/llm.ts";
import {
    permissionGrantInputSchema,
    type PermissionAction,
    type PermissionDirectoryChange,
    type PermissionGrantInput,
    type PermissionMode,
    type PermissionResolution
} from "../../../protocol/permission.ts";
import { permissionPathKey } from "../../../core/permissions/path-key.ts";
import type {
    ToolExecutionResult,
    ToolExecutionObserver,
    ToolExecutor,
    ToolStopEvent
} from "../types.ts";
import {
    REQUEST_PERMISSION_TOOL,
    createPermissionRequestToolCallViewData,
    type PermissionRequestView
} from "./view.ts";

export { REQUEST_PERMISSION_TOOL } from "./view.ts";

export const REQUEST_PERMISSION_TOOL_DEFINITIONS: readonly LlmToolDefinition[] = [{
    name: REQUEST_PERMISSION_TOOL,
    description: [
        "Request temporary sandbox permission changes for the current session.",
        "Each domain change enables or disables a network host.",
        "Each directory change enables or disables read or write access for an absolute path.",
        "Call this only when the sandbox blocks an operation the user asked for.",
        "Provide at least one domain or directory change.",
        "The active permission mode decides whether the user or an automatic reviewer approves it.",
        "Approval applies only to this session and is not saved to disk."
    ].join(" "),
    parameters: {
        type: "object",
        properties: {
            domains: {
                type: "array",
                maxItems: 64,
                description: "Network domain changes. Omit when only directory access changes are needed.",
                items: {
                    type: "object",
                    properties: {
                        action: {
                            type: "string",
                            enum: ["enable", "disable"],
                            description: "Enable or disable access to the domain."
                        },
                        domain: {
                            type: "string",
                            description: "Host or pattern, such as registry.npmjs.org or *.example.com."
                        }
                    },
                    required: ["action", "domain"],
                    additionalProperties: false
                }
            },
            directories: {
                type: "array",
                maxItems: 64,
                description: "Filesystem directory changes. Omit when only domain access changes are needed.",
                items: {
                    type: "object",
                    properties: {
                        action: {
                            type: "string",
                            enum: ["enable", "disable"],
                            description: "Enable or disable the requested access."
                        },
                        access: {
                            type: "string",
                            enum: ["read", "write"],
                            description: "Filesystem access to change."
                        },
                        path: {
                            type: "string",
                            description: "Absolute directory path."
                        }
                    },
                    required: ["action", "access", "path"],
                    additionalProperties: false
                }
            }
        },
        additionalProperties: false
    }
}];

export type RequestPermissionToolOptions = {
    sandboxActive?: () => boolean;
};

export class RequestPermissionTool implements ToolExecutor {
    readonly definitions = REQUEST_PERMISSION_TOOL_DEFINITIONS;
    private readonly sandboxActive?: () => boolean;

    constructor(options: RequestPermissionToolOptions = {}) {
        this.sandboxActive = options.sandboxActive;
    }

    getRegisteredTools(permission: PermissionMode): readonly LlmToolDefinition[] {
        return permission === "full-access" ? [] : this.definitions;
    }

    handles(name: string): boolean {
        return name === REQUEST_PERMISSION_TOOL;
    }

    async execute(
        call: LlmToolCallBlock,
        observer: ToolExecutionObserver,
        signal?: AbortSignal
    ): Promise<ToolExecutionResult> {
        const parsed = permissionGrantInputSchema.safeParse(call.arguments);
        if (!parsed.success) {
            return result(call, "cancelled", parsed.error.message, true, "failed");
        }
        if (this.sandboxActive && !this.sandboxActive()) {
            return result(
                call,
                "cancelled",
                "The sandbox is not active for this session; permission changes cannot be requested.",
                true,
                "failed"
            );
        }

        const directories = new Map<string, PermissionDirectoryChange>();
        const directoryActions = new Map<string, PermissionAction>();
        for (const change of parsed.data.directories) {
            if (!isAbsolute(change.path)) {
                return result(
                    call,
                    "cancelled",
                    "Every requested directory path must be an absolute path.",
                    true,
                    "failed"
                );
            }
            const path = resolve(change.path);
            const targetKey = `${change.access}\0${permissionPathKey(path)}`;
            const existingAction = directoryActions.get(targetKey);
            if (existingAction && existingAction !== change.action) {
                return result(
                    call,
                    "cancelled",
                    "The same directory access cannot be enabled and disabled in one request.",
                    true,
                    "failed"
                );
            }
            directoryActions.set(targetKey, change.action);
            directories.set(`${change.action}\0${targetKey}`, { ...change, path });
        }
        if (!observer.requestPermission) {
            return result(
                call,
                "cancelled",
                "Permission requests are not available in this environment.",
                true,
                "failed"
            );
        }

        const request: PermissionGrantInput = {
            domains: parsed.data.domains,
            directories: [...directories.values()]
        };
        const resolution = await observer.requestPermission(request);
        if (resolution.decision === "approved") {
            return result(
                call,
                "approved",
                approvalMessage(request, resolution),
                false,
                "completed",
                request
            );
        }
        if (signal?.aborted) {
            return result(
                call,
                "cancelled",
                "The permission request was cancelled because the task stopped.",
                true,
                "failed",
                request
            );
        }
        return result(
            call,
            "cancelled",
            denialMessage(resolution),
            false,
            "completed",
            request
        );
    }

    dispose(): void {
        // No resources to release.
    }

    async stop(): Promise<readonly ToolStopEvent[]> {
        return [];
    }
}

function result(
    call: LlmToolCallBlock,
    decision: PermissionRequestView["decision"],
    output: string,
    isError: boolean,
    status: PermissionRequestView["status"],
    request?: PermissionGrantInput
): ToolExecutionResult {
    const data: PermissionRequestView = request
        ? {
            kind: "permission.request",
            domains: request.domains,
            directories: request.directories,
            decision,
            output,
            status
        }
        : {
            ...createPermissionRequestToolCallViewData(call.name, call.arguments, status)!,
            decision,
            output,
            status
        };
    return {
        content: output,
        data,
        isError,
        endReason: "exited"
    };
}

function approvalMessage(
    request: PermissionGrantInput,
    resolution: PermissionResolution
): string {
    const sections = [
        resolution.source === "auto-review"
            ? "The automatic permission review approved these changes for the current session and applied them to subsequent sandboxed tool calls."
            : "Permission changes approved for the current session and applied to subsequent sandboxed tool calls.",
        "These changes are kept in memory only and are discarded when Jarvix exits."
    ];
    appendSection(
        sections,
        "Enabled domains",
        request.domains
            .filter((change) => change.action === "enable")
            .map((change) => change.domain)
    );
    appendSection(
        sections,
        "Disabled domains",
        request.domains
            .filter((change) => change.action === "disable")
            .map((change) => change.domain)
    );
    for (const access of ["read", "write"] as const) {
        appendSection(
            sections,
            `${access === "read" ? "Read" : "Write"} access enabled`,
            request.directories
                .filter((change) => change.access === access && change.action === "enable")
                .map((change) => change.path)
        );
        appendSection(
            sections,
            `${access === "read" ? "Read" : "Write"} access disabled`,
            request.directories
                .filter((change) => change.access === access && change.action === "disable")
                .map((change) => change.path)
        );
    }
    if (resolution.source === "auto-review" && resolution.reason) {
        sections.push(`Review reason: ${resolution.reason}`);
    }
    return sections.join("\n\n");
}

function denialMessage(resolution: PermissionResolution): string {
    if (resolution.source === "auto-review") {
        const review = resolution.reason
            ? `\n\nReview reason: ${resolution.reason}`
            : "";
        return "The automatic permission review did not approve the request. "
            + `No permission changes were applied.${review}`;
    }
    return "The user cancelled the permission request. No permission changes were applied.";
}

function appendSection(sections: string[], title: string, values: readonly string[]): void {
    if (values.length > 0) {
        sections.push(`${title}:\n${values.map((value) => `- ${value}`).join("\n")}`);
    }
}
