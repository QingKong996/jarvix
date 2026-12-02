import { z } from "zod";
import type { LlmMessage } from "./llm.ts";
import type { JarvixContextUsage } from "./context-usage.ts";
import type { PermissionMode } from "./permission.ts";

export const SESSION_NAME_MAX_LENGTH = 80;

export const sessionNameSchema = z.string().trim().min(1).max(SESSION_NAME_MAX_LENGTH);

export function defaultSessionName(language?: string): string {
    return language === "en" ? "Untitled session" : "未命名会话";
}

export const SESSION_GOAL_MAX_LENGTH = 64_000;

export const sessionGoalContentSchema = z
    .string()
    .trim()
    .min(1)
    .max(SESSION_GOAL_MAX_LENGTH);

export const SESSION_GOAL_STATUSES = ["in_progress", "paused", "completed"] as const;
export const sessionGoalStatusSchema = z.enum(SESSION_GOAL_STATUSES);
export type JarvixGoalStatus = z.infer<typeof sessionGoalStatusSchema>;

export type JarvixGoal = {
    content: string;
    status: JarvixGoalStatus;
    createdAt: number;
    updatedAt: number;
};

export type JarvixGoalUpdate = Partial<Pick<JarvixGoal, "content" | "status">>;

export function sessionGoalFrom(
    update: JarvixGoalUpdate,
    previous?: JarvixGoal
): JarvixGoal {
    const now = Date.now();
    return {
        content: sessionGoalContentSchema.parse(update.content ?? previous?.content),
        status: update.status ?? previous?.status ?? "in_progress",
        createdAt: previous?.createdAt ?? now,
        updatedAt: now
    };
}

export const SESSION_STATUSES = ["active", "archived"] as const;
export type JarvixSessionStatus = (typeof SESSION_STATUSES)[number];

/** Project or one-off working directory associated with a session. */
export const sessionContextSchema = z
    .object({
        projectId: z.string().trim().min(1).optional(),
        workingDirectory: z.string().trim().min(1).optional()
    })
    .refine(
        (context) => !(context.projectId && context.workingDirectory),
        "Session cannot use both a project and a custom working directory"
    )
    .transform(({ projectId, workingDirectory }) => ({
        ...(projectId ? { projectId } : {}),
        ...(workingDirectory ? { workingDirectory } : {})
    }));

export type JarvixSessionContext = z.infer<typeof sessionContextSchema>;

export function sessionContextFrom(context: JarvixSessionContext): JarvixSessionContext {
    return sessionContextSchema.parse(context);
}

export const sessionMessageSelectionSchema = z.object({
    messageId: z.string().min(1).max(256),
    blockIndex: z.int().nonnegative().optional()
});

export type SessionMessageSelection = z.infer<typeof sessionMessageSelectionSchema>;

/** Session header, stored as the first line of a session file. */
export type JarvixSessionMeta = JarvixSessionContext & {
    type: "session";
    version: number;
    id: string;
    /** Non-empty display name. */
    name: string;
    createdAt: number;
    sortOrder?: number;
    status: JarvixSessionStatus;
    archivedAt?: number;
    permission: PermissionMode;
    goal?: JarvixGoal;
    parentSessionId?: string;
    agentParentId?: string;
};

/** A session loaded into memory. */
export type JarvixSession = {
    meta: JarvixSessionMeta;
    messages: LlmMessage[];
    messageIds?: string[];
    contextUsage?: JarvixContextUsage;
    requestId?: string;
};

/** Lightweight session data for the sidebar; messages stay on disk. */
export type JarvixSessionSummary = JarvixSessionContext & {
    id: string;
    name: string;
    createdAt: number;
    sortOrder?: number;
    updatedAt: number;
    status: JarvixSessionStatus;
    archivedAt?: number;
    goal?: JarvixGoal;
    parentSessionId?: string;
    agentParentId?: string;
    requestId?: string;
};
