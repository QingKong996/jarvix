import { z } from "zod";
import { AGENT_TASK_STATUSES, SHAREDBOARD_MAX_LENGTH, agentTaskStatusSchema } from "../../protocol/agent-team.ts";
import { agentToolTargetIds, createAgentToolView, DEFAULT_AGENT_WAIT_STATUSES, type AgentToolName } from "../../protocol/agent-tool.ts";
import type { LlmJsonValue, LlmToolCallBlock, LlmToolDefinition } from "../../protocol/llm.ts";
import { sessionNameSchema } from "../../protocol/session.ts";
import { createToolCallViewData } from "../../protocol/tool.ts";
import type { Tool, ToolExecutionContext, ToolManager } from "../../runtime/tools/tool-manager.ts";
import type { ToolExecutionResult, ToolPolicy } from "../../runtime/tools/types.ts";
import type { AgentTeamCoordinator } from "./coordinator.ts";

export const AGENT_TEAM_TOOL_MANAGER_ID = "jarvix.agent-team";
const MAX_WAIT_MS = 300_000;
const MAX_MAIL_LENGTH = 64_000;
const agentId = z.uuid();
const note = z.string().trim().min(1).max(1_000);
const text = z.string().trim().min(1).max(MAX_MAIL_LENGTH);
const empty = z.strictObject({});

function teamTool<Input>(
    schema: z.ZodType<Input>,
    description: string,
    run: (input: Input, context: ToolExecutionContext, team: AgentTeamCoordinator) => LlmJsonValue | Promise<LlmJsonValue>
) {
    return {
        description,
        parameters: z.toJSONSchema(schema, { target: "draft-7" }),
        async execute(call: LlmToolCallBlock, name: AgentToolName, context: ToolExecutionContext, team: AgentTeamCoordinator) {
            const input = schema.parse(call.arguments);
            const targetIds = agentToolTargetIds({ name, arguments: call.arguments });
            const identities = targetIds.length ? team.describeTargets(context.sessionId, targetIds) : [];
            const targetData = identities.length ? { targets: identities } : undefined;
            if (targetData) {
                context.onOutput({ kind: "agent.team", output: "", ...targetData });
            }
            try {
                const content = JSON.stringify(await run(input, context, team));
                const data = createAgentToolView(name, call.arguments, "completed", content);
                const outcome = data.name === "wait" ? data.result?.outcome : undefined;
                const status = outcome === "timeout" ? "timed_out" : outcome === "cancelled" ? "failed" : data.status;
                return {
                    content,
                    data: { ...data, ...targetData, status },
                    isError: false,
                    endReason: outcome === "cancelled" ? "terminated" : "exited"
                } satisfies ToolExecutionResult;
            } catch (error) {
                const failed = failedResult(call, error);
                return { ...failed, data: { ...failed.data, ...targetData } };
            }
        }
    };
}

const tools = {
    spawn: teamTool(
        z.strictObject({
            name: sessionNameSchema.describe("Display name for this subagent. Use the user's requested name when provided, or choose a short name that describes the assignment."),
            task: text
        }),
        "Start a subagent in a separate session with a specific assignment. Returns its agent ID immediately. Include the context it needs and ask it to send its results back. The subagent stays available until killed. Use wait with a timeout when you need a reply, and kill when the member is no longer needed.",
        ({ name, task }, { sessionId }, team) => team.spawn(sessionId, name, task)
    ),
    kill: teamTool(
        z.strictObject({ agentId, reason: note.optional(), requestedByUser: z.boolean().default(false) }),
        "Stop and archive a subagent and its background tools. The last kill clears the team and its sharedboard. Provide the reason if known. Set requestedByUser only when the user explicitly asked to stop this subagent.",
        ({ agentId, reason, requestedByUser }, { sessionId }, team) => team.kill(sessionId, agentId, { source: requestedByUser ? "user" : "system", reason })
    ),
    list_subagents: teamTool(
        empty,
        "List the main session's available subagents, their IDs, task status, and current activity.",
        (_input, { sessionId }, team) => team.snapshot(sessionId)?.members ?? []
    ),
    list_agents: teamTool(
        empty,
        "List the main agent and available teammates with their IDs and current status.",
        (_input, { sessionId }, team) => team.listAgents(sessionId)
    ),
    send_message: teamTool(
        z.strictObject({ agentId, message: text }),
        "Send a private mailbox message to a teammate by agent ID. An idle recipient starts a request unless paused. A running recipient receives it before the next model turn.",
        ({ agentId, message }, { sessionId }, team) => team.send(sessionId, agentId, message)
    ),
    fetch_sharedboard: teamTool(
        empty,
        "Read the team's current sharedboard text and revision.",
        (_input, { sessionId }, team) => team.fetchSharedboard(sessionId)
    ),
    append_sharedboard: teamTool(
        z.strictObject({
            content: z.string().max(SHAREDBOARD_MAX_LENGTH).regex(/\S/, "Content must contain non-whitespace text.")
        }),
        "Append a text or Markdown block to the current sharedboard. Use this for new notes, findings, and decisions. Blocks are separated by a blank line. Returns the new revision.",
        ({ content }, { sessionId }, team) => team.appendSharedboard(sessionId, content)
    ),
    update_sharedboard: teamTool(
        z.strictObject({ baseRevision: z.int().nonnegative(), patch: z.string().min(1).max(256_000) }),
        "Edit existing sharedboard text using the apply_patch format with one '*** Update File: sharedboard' hunk. Pass the revision from fetch_sharedboard. After a conflict, fetch again and rebuild the patch. Use append_sharedboard to add new notes.",
        ({ baseRevision, patch }, { sessionId }, team) => team.updateSharedboard(sessionId, baseRevision, patch)
    ),
    wait: teamTool(
        z.strictObject({
            agentIds: z.array(agentId).min(1),
            timeoutMs: z.int().min(1).max(MAX_WAIT_MS),
            statuses: z.array(agentTaskStatusSchema).min(1).default([...DEFAULT_AGENT_WAIT_STATUSES])
        }),
        `Wait until any listed subagent sends you mail, is killed, or has a matching task status. Specify a timeout in milliseconds (maximum ${MAX_WAIT_MS}). Statuses default to completed and failed and can be selected from ${AGENT_TASK_STATUSES.join(", ")}. A new user prompt can end the wait early.`,
        ({ agentIds, timeoutMs, statuses }, { sessionId, signal }, team) => (
            team.wait(sessionId, agentIds, timeoutMs, statuses, signal)
        )
    ),
    change_status: teamTool(
        z.strictObject({ status: agentTaskStatusSchema, note: note.optional() }),
        "Report your current task status to the team. Use send_message to communicate results or request help. A completed task leaves you available for further assignments.",
        ({ status, note }, { sessionId }, team) => team.changeStatus(sessionId, status, note)
    )
};

const COMMON_TOOLS = ["send_message", "fetch_sharedboard", "append_sharedboard", "update_sharedboard"] as const;
const ROOT_TOOLS: readonly AgentToolName[] = ["spawn", "kill", "list_subagents", ...COMMON_TOOLS, "wait"];
const CHILD_TOOLS: readonly AgentToolName[] = ["list_agents", ...COMMON_TOOLS, "change_status"];

export function createAgentTeamToolManager(team: AgentTeamCoordinator, child: boolean): ToolManager {
    const names = child ? CHILD_TOOLS : ROOT_TOOLS;
    const definitions: LlmToolDefinition[] = names.map((name) => ({
        name,
        description: tools[name].description,
        parameters: tools[name].parameters
    }));
    const policies = Object.fromEntries(names.map((name): [string, ToolPolicy] => [name, {
        category: "meta",
        isSafeCall: () => true
    }]));
    const tool: Tool = {
        definitions,
        policies,
        async execute(call, context) {
            const name = names.find((candidate) => candidate === call.name);
            if (!name) {
                return failedResult(call, `Unknown team tool: ${call.name}`);
            }
            try {
                context.signal.throwIfAborted();
                return await tools[name].execute(call, name, context, team);
            } catch (error) {
                return failedResult(call, error);
            }
        }
    };
    return { id: AGENT_TEAM_TOOL_MANAGER_ID, create: () => [tool] };
}

function failedResult(call: LlmToolCallBlock, error: unknown): ToolExecutionResult {
    const output = error instanceof z.ZodError
        ? z.prettifyError(error)
        : error instanceof Error ? error.message : String(error);
    return {
        content: output,
        data: {
            ...createToolCallViewData(call.name, call.arguments, "failed"),
            output
        },
        isError: true,
        endReason: "exited"
    };
}
