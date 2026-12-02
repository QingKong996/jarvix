import { z } from "zod";
import { agentActivitySchema, agentIdentitySchema, agentTaskStatusSchema, sharedboardSchema } from "./agent-team.ts";
import type { ToolCallStatus } from "./tool.ts";

const agentSchema = agentIdentitySchema.extend({
    activity: agentActivitySchema,
    taskStatus: agentTaskStatusSchema.optional(),
    statusNote: z.string().optional()
});
const revision = z.int().nonnegative();
const waitResultSchema = z.discriminatedUnion("outcome", [
    z.object({ outcome: z.literal("message"), agentId: z.string(), messageId: z.string() }),
    z.object({ outcome: z.literal("status"), agentId: z.string(), status: agentTaskStatusSchema }),
    z.object({ outcome: z.literal("killed"), agentId: z.string() }),
    z.object({ outcome: z.enum(["timeout", "cancelled", "user_prompt"]) })
]);

const resultSchemas = {
    spawn: agentIdentitySchema,
    kill: z.object({ agentId: z.string(), archived: z.literal(true) }),
    list_subagents: z.array(agentSchema),
    list_agents: z.array(agentSchema),
    send_message: z.object({ messageId: z.string() }),
    fetch_sharedboard: sharedboardSchema,
    append_sharedboard: z.object({ revision }),
    update_sharedboard: z.object({ outcome: z.enum(["updated", "conflict"]), revision }),
    wait: waitResultSchema,
    change_status: z.object({ status: agentTaskStatusSchema, note: z.string().optional() })
};

export type AgentToolName = keyof typeof resultSchemas;

export const DEFAULT_AGENT_WAIT_STATUSES = ["completed", "failed"] as const;

export type AgentToolViewFor<Name extends AgentToolName> = {
    kind: "agent.team";
    name: Name;
    arguments: Record<string, unknown>;
    output: string;
    status: ToolCallStatus;
    result?: z.output<(typeof resultSchemas)[Name]>;
    targets?: z.infer<typeof agentIdentitySchema>[];
};

export type AgentToolView = { [Name in AgentToolName]: AgentToolViewFor<Name> }[AgentToolName];

export function isAgentToolName(name: string): name is AgentToolName {
    return Object.hasOwn(resultSchemas, name);
}

export function agentToolTargetIds({ name, arguments: args }: Pick<AgentToolView, "name" | "arguments">): string[] {
    if (name === "wait" && Array.isArray(args.agentIds)) {
        return [...new Set(args.agentIds.filter((id): id is string => typeof id === "string" && id.length > 0))];
    }
    if ((name === "kill" || name === "send_message") && typeof args.agentId === "string" && args.agentId) {
        return [args.agentId];
    }
    return [];
}

export function createAgentToolView(
    name: AgentToolName,
    arguments_: Record<string, unknown>,
    status: ToolCallStatus,
    output = ""
): AgentToolView {
    const data = { kind: "agent.team" as const, name, arguments: arguments_, status, output };
    if ((status !== "completed" && status !== "timed_out") || !output) {
        return data;
    }
    try {
        const parsed = resultSchemas[name].safeParse(JSON.parse(output));
        if (parsed.success) {
            return { ...data, result: parsed.data, output: "" } as AgentToolView;
        }
    } catch {
        return data;
    }
    return data;
}

export function isAgentToolView(value: Record<string, unknown>): boolean {
    const { name, arguments: arguments_, result, targets } = value;
    return typeof name === "string"
        && isAgentToolName(name)
        && typeof arguments_ === "object" && arguments_ !== null && !Array.isArray(arguments_)
        && (result === undefined || resultSchemas[name].safeParse(result).success)
        && (targets === undefined || z.array(agentIdentitySchema).safeParse(targets).success);
}
