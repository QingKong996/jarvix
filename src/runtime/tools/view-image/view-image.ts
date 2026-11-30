import { readFile, stat } from "node:fs/promises";
import { resolve } from "node:path";
import { z } from "zod";
import type { LlmToolCallBlock, LlmToolDefinition } from "../../../protocol/llm.ts";
import type {
    ToolExecutionObserver,
    ToolExecutionResult,
    ToolExecutor,
    ToolPolicy,
    ToolStopEvent
} from "../types.ts";
import type { Tool } from "../tool-manager.ts";
import {
    VIEW_IMAGE_TOOL,
    type ViewImageView
} from "../../../protocol/tool.ts";

export { VIEW_IMAGE_TOOL };

const DEFAULT_CWD = process.cwd();
const MAX_IMAGE_BYTES = 20 * 1024 * 1024;
const viewImageArguments = z.object({
    path: z.string().trim().min(1)
}).strict();

export const VIEW_IMAGE_TOOL_DEFINITIONS: readonly LlmToolDefinition[] = [{
    name: VIEW_IMAGE_TOOL,
    description: [
        "View a local image file from the filesystem when visual inspection is needed.",
        "Use this for images already available on disk.",
        "Relative paths are resolved from the working directory."
    ].join(" "),
    parameters: {
        type: "object",
        properties: {
            path: {
                type: "string",
                description: "Local filesystem path to an image file."
            }
        },
        required: ["path"],
        additionalProperties: false
    }
}];

export type ViewImageToolOptions = {
    defaultCwd?: string | (() => string | undefined);
};

/** Loads a local image and returns it as pi-ai image content. */
export class ViewImageTool implements ToolExecutor, Tool {
    readonly definitions = VIEW_IMAGE_TOOL_DEFINITIONS;
    readonly policies: Readonly<Record<string, ToolPolicy>> = {
        [VIEW_IMAGE_TOOL]: {
            category: "image",
            allowInVerifier: true,
            isSafeCall: () => true
        }
    };
    private readonly defaultCwd?: string | (() => string | undefined);

    constructor(options: ViewImageToolOptions = {}) {
        this.defaultCwd = options.defaultCwd;
    }

    handles(name: string): boolean {
        return name === VIEW_IMAGE_TOOL;
    }

    async execute(
        call: LlmToolCallBlock,
        observer: ToolExecutionObserver & { signal?: AbortSignal },
        signal?: AbortSignal
    ): Promise<ToolExecutionResult> {
        const activeSignal = signal ?? observer.signal;
        if (activeSignal?.aborted) {
            return failedResult(call, "Image read stopped.", "");
        }

        const parsed = viewImageArguments.safeParse(call.arguments);
        if (!parsed.success) {
            return failedResult(
                call,
                `Invalid arguments for ${call.name}: ${parsed.error.message}`,
                ""
            );
        }

        const path = this.resolvePath(parsed.data.path);

        try {
            const metadata = await stat(path);
            if (!metadata.isFile()) {
                return failedResult(call, `Image path is not a file: ${path}`, path);
            }
            if (metadata.size > MAX_IMAGE_BYTES) {
                return failedResult(
                    call,
                    `Image is too large (${metadata.size} bytes; limit ${MAX_IMAGE_BYTES} bytes).`,
                    path
                );
            }

            const bytes = await readFile(path);
            if (activeSignal?.aborted) {
                return failedResult(call, "Image read stopped.", path);
            }
            if (bytes.length > MAX_IMAGE_BYTES) {
                return failedResult(
                    call,
                    `Image is too large (${bytes.length} bytes; limit ${MAX_IMAGE_BYTES} bytes).`,
                    path
                );
            }
            const mimeType = detectImageMimeType(bytes);
            if (!mimeType) {
                return failedResult(
                    call,
                    "Unable to process image: invalid or unsupported image data.",
                    path
                );
            }

            const data = bytes.toString("base64");
            const imageUrl = `data:${mimeType};base64,${data}`;
            const view: ViewImageView = {
                kind: "image.view_image",
                path,
                mimeType,
                imageUrl,
                output: "",
                status: "completed"
            };
            return {
                content: "",
                images: [{
                    type: "image",
                    data,
                    mimeType
                }],
                data: view,
                isError: false,
                endReason: "exited"
            };
        } catch (error) {
            return failedResult(
                call,
                `Unable to read image at ${path}: ${errorMessage(error)}`,
                path
            );
        }
    }

    dispose(): void {
        // No resources to release.
    }

    async stop(): Promise<readonly ToolStopEvent[]> {
        return [];
    }

    private resolvePath(path: string): string {
        const configured = typeof this.defaultCwd === "function"
            ? this.defaultCwd()
            : this.defaultCwd;
        return resolve(configured ?? DEFAULT_CWD, path);
    }
}

function detectImageMimeType(bytes: Buffer): string | null {
    if (
        bytes.length >= 8 &&
        bytes[0] === 0x89 &&
        bytes[1] === 0x50 &&
        bytes[2] === 0x4e &&
        bytes[3] === 0x47 &&
        bytes[4] === 0x0d &&
        bytes[5] === 0x0a &&
        bytes[6] === 0x1a &&
        bytes[7] === 0x0a
    ) {
        return "image/png";
    }
    if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
        return "image/jpeg";
    }
    const signature = bytes.subarray(0, 6).toString("ascii");
    if (signature === "GIF87a" || signature === "GIF89a") {
        return "image/gif";
    }
    if (
        bytes.length >= 12 &&
        bytes.subarray(0, 4).toString("ascii") === "RIFF" &&
        bytes.subarray(8, 12).toString("ascii") === "WEBP"
    ) {
        return "image/webp";
    }
    return null;
}

function failedResult(
    call: LlmToolCallBlock,
    message: string,
    path: string
): ToolExecutionResult {
    const fallbackPath = typeof call.arguments.path === "string"
        ? call.arguments.path
        : "";
    return {
        content: message,
        data: {
            kind: "image.view_image",
            path: path || fallbackPath,
            mimeType: "",
            imageUrl: "",
            output: message,
            status: "failed"
        },
        isError: true,
        endReason: "exited"
    };
}

function errorMessage(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
}
