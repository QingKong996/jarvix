import { z } from "zod";

export const AGENT_TASK_STATUSES = ["in_progress", "blocked", "completed", "failed"] as const;
export const agentTaskStatusSchema = z.enum(AGENT_TASK_STATUSES);
export type AgentTaskStatus = z.infer<typeof agentTaskStatusSchema>;

export const agentIdentitySchema = z.object({ id: z.string(), name: z.string() });
export type AgentIdentity = z.infer<typeof agentIdentitySchema>;

export const agentMailboxMessageSchema = z.object({
    id: z.string(),
    from: agentIdentitySchema,
    to: agentIdentitySchema,
    content: z.string(),
    sentAt: z.number(),
    deliveredAt: z.number().optional()
});
export type AgentMailboxMessage = z.infer<typeof agentMailboxMessageSchema>;

export const SHAREDBOARD_MAX_LENGTH = 128_000;

export const sharedboardSchema = z.object({
    content: z.string(),
    revision: z.int().nonnegative(),
    updatedAt: z.number().optional(),
    updatedBy: agentIdentitySchema.optional()
});
export type Sharedboard = z.infer<typeof sharedboardSchema>;

export const agentActivitySchema = z.enum(["idle", "running", "interrupted", "failed"]);
export type AgentActivity = z.infer<typeof agentActivitySchema>;

export type AgentTeamMember = AgentIdentity & {
    activity: AgentActivity;
    taskStatus: AgentTaskStatus;
    statusNote?: string;
};

export type AgentTeam = {
    root: AgentIdentity & { activity: AgentActivity };
    members: AgentTeamMember[];
    sharedboard: Sharedboard;
    mailbox: AgentMailboxMessage[];
};

export type AgentWaitResult =
    | { outcome: "message"; agentId: string; messageId: string }
    | { outcome: "status"; agentId: string; status: AgentTaskStatus }
    | { outcome: "killed"; agentId: string }
    | { outcome: "timeout" | "cancelled" | "user_prompt" };

export const requestInterruptionSchema = z.object({
    source: z.enum(["user", "system"]),
    reason: z.string().optional()
});
export type RequestInterruption = z.infer<typeof requestInterruptionSchema>;
