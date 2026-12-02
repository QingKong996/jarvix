import { readFileSync, writeFileSync } from "node:fs";
import { z } from "zod";
import {
    agentIdentitySchema,
    agentMailboxMessageSchema,
    agentTaskStatusSchema,
    requestInterruptionSchema,
    sharedboardSchema
} from "../../protocol/agent-team.ts";
import { isStorageId } from "../storage-id.ts";
import { writeAtomically } from "../session/persistence/writer.ts";

const sessionIdSchema = z.string().refine(isStorageId);
const memberSchema = agentIdentitySchema.extend({
    id: sessionIdSchema,
    taskStatus: agentTaskStatusSchema,
    statusNote: z.string().optional(),
    killed: z.boolean().optional()
});

const storedTeamSchema = z.object({
    rootId: sessionIdSchema,
    archived: z.boolean(),
    members: z.array(memberSchema),
    sharedboard: sharedboardSchema,
    mailbox: z.array(agentMailboxMessageSchema)
});

const storedRequestSchema = z.object({
    id: z.string(),
    sessionId: sessionIdSchema,
    prompt: z.string(),
    promptRecordId: z.string().optional(),
    automatic: z.boolean(),
    recovery: z.object({
        noticeId: z.string(),
        interruption: requestInterruptionSchema
    }).optional(),
    interruption: requestInterruptionSchema.optional()
});

const agentStateSchema = z.object({
    version: z.literal(1),
    teams: z.array(storedTeamSchema),
    detachedMail: z.array(agentMailboxMessageSchema),
    pausedRoots: z.array(sessionIdSchema),
    requests: z.array(storedRequestSchema)
});

export type StoredMember = z.infer<typeof memberSchema>;
export type StoredTeam = z.infer<typeof storedTeamSchema>;
export type StoredRequest = z.infer<typeof storedRequestSchema>;
export type AgentState = z.infer<typeof agentStateSchema>;

export class AgentTeamStore {
    private readonly path: string;
    private state: AgentState = { version: 1, teams: [], detachedMail: [], pausedRoots: [], requests: [] };

    constructor(path: string) {
        this.path = path;
        try {
            this.state = agentStateSchema.parse(JSON.parse(readFileSync(path, "utf8")));
        } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
                throw error;
            }
        }
    }

    get current(): AgentState {
        return this.state;
    }

    update<T>(mutate: (state: AgentState) => T): T {
        const next = structuredClone(this.state);
        const result = mutate(next);
        writeAtomically(this.path, (descriptor) => writeFileSync(descriptor, JSON.stringify(next), "utf8"));
        this.state = next;
        return result;
    }
}

export function storedTeam(state: AgentState, rootId: string): StoredTeam | undefined {
    return state.teams.find((team) => team.rootId === rootId);
}
