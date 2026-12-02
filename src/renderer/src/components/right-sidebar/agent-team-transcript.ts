import type { AgentIdentity, AgentTeam } from "../../../../protocol/agent-team.ts";
import { agentToolTargetIds } from "../../../../protocol/agent-tool.ts";
import type { LlmMessage } from "../../../../protocol/llm.ts";
import type { JarvixSession } from "../../../../protocol/session.ts";
import type { AgentMailDirection, AgentMailStatus } from "../transcript/AgentMailMessage.tsx";
import { hydrateSession } from "../transcript/state/history.ts";
import type { CommittedBlock, CommittedTurn } from "../transcript/state/types.ts";

export { parseAgentMailContent } from "../transcript/state/agent-mail.ts";

export type AgentTranscriptItem =
    | {
        kind: "mail";
        direction: AgentMailDirection;
        id: string;
        content: string;
        timestamp?: number;
        status?: AgentMailStatus;
        error?: string;
    }
    | {
        kind: "agent";
        id: string;
        blocks: CommittedBlock[];
        errors: string[];
        timestamp?: number;
    }
    | {
        kind: "user";
        id: string;
        text: string;
        timestamp?: number;
    }
    | {
        kind: "system";
        id: string;
        text: string;
        timestamp?: number;
    };

export function buildAgentTranscriptItems(
    session: JarvixSession | null,
    team: AgentTeam,
    memberId: string,
    unknownAgentLabel: string
): AgentTranscriptItem[] {
    const mailboxById = new Map(team.mailbox.map((entry) => [entry.id, entry]));
    const identities = buildIdentityMap(team);
    const memberRunning = team.members.find((member) => member.id === memberId)?.activity === "running";
    const items: AgentTranscriptItem[] = [];
    const seenMailIds = new Set<string>();

    const appendAgentBlocks = (
        id: string,
        blocks: CommittedBlock[],
        errors: string[],
        timestamp?: number
    ): void => {
        const hasContent = blocks.some((block) => (
            block.type === "tool"
            || (block.type === "text" && block.text.trim().length > 0)
            || (block.type === "thinking" && block.thinking.trim().length > 0)
        ));
        if (!hasContent && errors.length === 0) {
            return;
        }
        const previous = items.at(-1);
        if (previous?.kind === "agent") {
            previous.blocks.push(...blocks);
            previous.errors.push(...errors);
            return;
        }
        items.push({
            kind: "agent",
            id,
            blocks: [...blocks],
            errors: [...errors],
            timestamp
        });
    };

    if (session) {
        const sourceByTurnId = indexSourceMessages(session.messages, session.messageIds);
        const turns = hydrateSession(session.messages, session.messageIds);

        for (const turn of turns) {
            const source = sourceByTurnId.get(turn.id);
            if (turn.role === "mail") {
                if (turn.messageId) {
                    seenMailIds.add(turn.messageId);
                }
                const mail = turn.messageId ? mailboxById.get(turn.messageId) : undefined;
                items.push({
                    kind: "mail",
                    direction: "received",
                    id: turn.id,
                    content: mail?.content ?? turn.mail?.content ?? turn.text,
                    timestamp: mail?.sentAt ?? turn.mail?.timestamp ?? source?.timestamp
                });
                continue;
            }

            if (turn.role === "assistant") {
                const enriched = enrichAgentBlocks(turn.blocks, identities);
                let pendingBlocks: CommittedBlock[] = [];
                let segmentIndex = 0;

                for (const [blockIndex, block] of enriched.entries()) {
                    if (block.type === "tool" && block.data.kind === "agent.team" && block.data.name === "send_message") {
                        if (pendingBlocks.length > 0) {
                            appendAgentBlocks(`${turn.id}:part:${segmentIndex++}`, pendingBlocks, [], source?.timestamp);
                            pendingBlocks = [];
                        }
                        const messageArg = typeof block.data.arguments.message === "string"
                            ? block.data.arguments.message
                            : "";
                        const sentMail = block.data.result ? mailboxById.get(block.data.result.messageId) : undefined;
                        const endReason = block.endReason ?? (memberRunning ? null : "terminated");
                        const active = endReason === null && (block.data.status === "pending" || block.data.status === "running");
                        const interrupted = endReason === "terminated" && !block.data.result;
                        const failed = block.data.status === "failed" && !interrupted && !block.data.result;
                        const status: AgentMailStatus | undefined = active
                            ? "running"
                            : interrupted
                                ? "interrupted"
                                : failed
                                    ? "failed"
                                    : sentMail && sentMail.deliveredAt === undefined
                                        ? "queued"
                                        : undefined;
                        const error = failed && block.data.output
                            ? sanitizeAgentIds(block.data.output, identities, unknownAgentLabel)
                            : undefined;

                        items.push({
                            kind: "mail",
                            direction: "sent",
                            id: `${turn.id}:mail:${block.toolCallId}:${blockIndex}`,
                            content: sentMail?.content ?? messageArg,
                            timestamp: sentMail?.sentAt ?? source?.timestamp,
                            status,
                            error
                        });
                        continue;
                    }
                    pendingBlocks.push(block);
                }

                appendAgentBlocks(
                    segmentIndex === 0 ? turn.id : `${turn.id}:part:${segmentIndex}`,
                    pendingBlocks,
                    turn.error ? [turn.error] : [],
                    source?.timestamp
                );
                continue;
            }

            if (turn.role === "user") {
                if (!turn.text.trim()) {
                    continue;
                }
                items.push({
                    kind: "user",
                    id: turn.id,
                    text: turn.text,
                    timestamp: source?.timestamp
                });
                continue;
            }

            if (turn.text.trim()) {
                items.push({
                    kind: "system",
                    id: turn.id,
                    text: turn.text,
                    timestamp: source?.timestamp
                });
            }
        }
    }

    for (const entry of team.mailbox) {
        if (entry.to.id !== memberId || entry.deliveredAt !== undefined || seenMailIds.has(entry.id)) {
            continue;
        }
        items.push({
            kind: "mail",
            direction: "received",
            id: `queued:${entry.id}`,
            content: entry.content,
            timestamp: entry.sentAt,
            status: "queued"
        });
    }

    return items;
}

const UUID_PATTERN = /\b[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}\b/gi;

function sanitizeAgentIds(
    text: string,
    identities: ReadonlyMap<string, AgentIdentity>,
    unknownAgentLabel: string
): string {
    return text.replace(UUID_PATTERN, (id) => identities.get(id)?.name ?? unknownAgentLabel);
}

function indexSourceMessages(
    messages: readonly LlmMessage[],
    messageIds?: readonly string[]
): Map<string, LlmMessage> {
    const map = new Map<string, LlmMessage>();
    for (const [index, message] of messages.entries()) {
        if (message.role === "toolResult" || (message.role === "system" && message.context !== undefined)) {
            continue;
        }
        const messageId = messageIds?.[index];
        const id = messageId ? `history:${messageId}` : `history-${index}`;
        map.set(id, message);
    }
    return map;
}

function buildIdentityMap(team: AgentTeam): Map<string, AgentIdentity> {
    const map = new Map<string, AgentIdentity>();
    const add = (agent: AgentIdentity): void => {
        if (agent.name.trim()) {
            map.set(agent.id, { id: agent.id, name: agent.name.trim() });
        }
    };
    add(team.root);
    for (const member of team.members) {
        add(member);
    }
    for (const mail of team.mailbox) {
        add(mail.from);
        add(mail.to);
    }
    if (team.sharedboard.updatedBy) {
        add(team.sharedboard.updatedBy);
    }
    return map;
}

function enrichAgentBlocks(
    blocks: CommittedTurn["blocks"],
    identities: ReadonlyMap<string, AgentIdentity>
): CommittedBlock[] {
    return blocks.map((block) => {
        if (block.type !== "tool" || block.data.kind !== "agent.team") {
            return block;
        }
        const existing = block.data.targets?.filter((target) => target.name.trim()) ?? [];
        const existingIds = new Set(existing.map((target) => target.id));
        const missing = agentToolTargetIds(block.data).flatMap((id) => {
            if (existingIds.has(id)) {
                return [];
            }
            const known = identities.get(id);
            return known ? [known] : [];
        });
        if (!missing.length) {
            return block;
        }
        return {
            ...block,
            data: {
                ...block.data,
                targets: [...existing, ...missing]
            }
        };
    });
}
