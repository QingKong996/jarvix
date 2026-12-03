import type { ReactNode } from "react";
import { Bot, Flag, Hourglass, List, ListPlus, NotebookText, PencilLine, UserMinus, UserPlus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { agentTaskStatusSchema, type AgentTaskStatus } from "../../../../../protocol/agent-team.ts";
import { agentToolTargetIds, type AgentToolName, type AgentToolView, type AgentToolViewFor } from "../../../../../protocol/agent-tool.ts";
import type { ToolCallEndReason } from "../../../../../protocol/tool.ts";
import { AgentMailMessage, type AgentMailStatus } from "../AgentMailMessage.tsx";
import { ApplyPatchDiff } from "./ApplyPatchDiff.tsx";

const icons = {
    spawn: UserPlus,
    kill: UserMinus,
    list_subagents: List,
    list_agents: List,
    fetch_sharedboard: NotebookText,
    append_sharedboard: ListPlus,
    update_sharedboard: PencilLine,
    change_status: Flag
} satisfies Record<Exclude<AgentToolName, "wait" | "send_message">, typeof Bot>;

const uuidPattern = /\b[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}\b/gi;

type AgentToolCallProps<View extends AgentToolView> = {
    data: View;
    endReason: ToolCallEndReason | null;
    active: boolean;
};

export function AgentToolCall({ data, endReason, active }: AgentToolCallProps<AgentToolView>) {
    if (data.name === "wait") {
        return <AgentWaitToolCall data={data} endReason={endReason} active={active} />;
    }
    if (data.name === "send_message") {
        return <AgentSendMailToolCall data={data} endReason={endReason} active={active} />;
    }
    return <AgentToolCard data={data} endReason={endReason} active={active} />;
}

function AgentSendMailToolCall({ data, endReason, active }: AgentToolCallProps<AgentToolViewFor<"send_message">>) {
    const { t } = useTranslation();
    const unknownAgent = t("tools.agentTeam.unknownAgent");
    const agentName = (id: string): string => data.targets?.find((agent) => agent.id === id)?.name.trim() || unknownAgent;
    const recipientId = typeof data.arguments.agentId === "string" && data.arguments.agentId.trim()
        ? data.arguments.agentId
        : undefined;
    const content = typeof data.arguments.message === "string" ? data.arguments.message : "";
    const targetIds = agentToolTargetIds(data);
    const interrupted = endReason === "terminated" && !data.result;
    const failed = data.status === "failed" && !interrupted && !data.result;
    const status: AgentMailStatus | undefined = active
        ? "running"
        : interrupted
            ? "interrupted"
            : failed
                ? "failed"
                : data.result
                    ? "queued"
                    : undefined;
    const error = failed && data.output
        ? targetIds.reduce((text, id) => text.replaceAll(id, () => agentName(id)), data.output)
            .replace(uuidPattern, agentName)
        : undefined;

    return (
        <AgentMailMessage
            direction="sent"
            peerName={recipientId ? agentName(recipientId) : undefined}
            content={content}
            status={status}
            error={error}
            embedded
            dataSlot="agent-tool"
            dataTool="send_message"
            dataStatus={data.status}
        />
    );
}

function AgentToolCard({ data, endReason, active }: AgentToolCallProps<Exclude<AgentToolView, AgentToolViewFor<"wait"> | AgentToolViewFor<"send_message">>>) {
    const { t } = useTranslation();
    const Icon = icons[data.name];
    const stringArg = (key: string): string | undefined => {
        const value = data.arguments[key];
        return typeof value === "string" && value.trim() ? value : undefined;
    };
    const unknownAgent = t("tools.agentTeam.unknownAgent");
    const agentName = (id: string): string => data.targets?.find((agent) => agent.id === id)?.name.trim() || unknownAgent;
    const targetIds = agentToolTargetIds(data);
    const revision = (value: number): string => t("rightSidebar.agentTeam.revision", { revision: value });
    const taskStatus = (status: AgentTaskStatus): string => t(`rightSidebar.agentTeam.task.${status}`);

    let summary: ReactNode;
    let body: ReactNode;
    let footer: ReactNode;
    let tone = "text-muted-foreground";

    switch (data.name) {
        case "spawn": {
            summary = data.result?.name.trim() || stringArg("name");
            body = stringArg("task");
            break;
        }
        case "kill": {
            const id = data.result?.agentId ?? stringArg("agentId");
            summary = id ? agentName(id) : null;
            footer = data.result?.archived ? t("tools.agentTeam.archived") : null;
            break;
        }
        case "list_subagents":
        case "list_agents": {
            const agents = data.result;
            if (!agents) {
                break;
            }
            summary = t("tools.agentTeam.agentCount", { count: agents.length });
            body = agents.length ? (
                <ul className="flex flex-col gap-1.5">
                    {agents.map((agent) => (
                        <li key={agent.id} className="flex min-w-0 items-start gap-2">
                            <div className="min-w-0 flex-1">
                                <p className="truncate text-xs font-medium" title={agent.name}>{agent.name.trim() || unknownAgent}</p>
                                {agent.statusNote ? <p className="mt-1 wrap-anywhere text-xs text-muted-foreground">{agent.statusNote}</p> : null}
                            </div>
                            <div className="shrink-0 text-right text-mini text-muted-foreground">
                                <p>{t(`rightSidebar.agentTeam.activity.${agent.activity}`)}</p>
                                {agent.taskStatus ? <p>{taskStatus(agent.taskStatus)}</p> : null}
                            </div>
                        </li>
                    ))}
                </ul>
            ) : null;
            break;
        }
        case "append_sharedboard":
            body = stringArg("content");
            summary = data.result ? revision(data.result.revision) : null;
            break;
        case "update_sharedboard": {
            const { baseRevision } = data.arguments;
            summary = typeof baseRevision === "number" && Number.isSafeInteger(baseRevision) && baseRevision >= 0
                ? t("tools.agentTeam.baseRevision", { revision: baseRevision }) : null;
            const patch = stringArg("patch");
            body = patch ? <ApplyPatchDiff patch={patch} /> : null;
            if (data.result) {
                const conflict = data.result.outcome === "conflict";
                footer = conflict ? t("tools.agentTeam.conflict", { revision: data.result.revision }) : revision(data.result.revision);
                tone = conflict ? "text-warning" : "text-success";
            }
            break;
        }
        case "fetch_sharedboard":
            if (data.result) {
                summary = revision(data.result.revision);
                body = data.result.content || t("rightSidebar.agentTeam.emptyBoard");
                footer = data.result.updatedBy
                    ? t("tools.agentTeam.updatedBy", { name: data.result.updatedBy.name.trim() || unknownAgent }) : null;
            }
            break;
        case "change_status": {
            const parsed = agentTaskStatusSchema.safeParse(data.result?.status ?? data.arguments.status);
            summary = parsed.success ? taskStatus(parsed.data) : null;
            body = data.result?.note ?? stringArg("note");
            break;
        }
    }

    const interrupted = endReason === "terminated" && !footer;
    if (interrupted) {
        footer = t("tools.sleepDetails.interrupted");
        tone = "text-warning";
    }
    const failed = data.status === "failed" && !interrupted && !data.result;
    const hasHeader = summary || footer || active || (failed && !data.output);
    const output = targetIds.reduce((text, id) => text.replaceAll(id, () => agentName(id)), data.output)
        .replace(uuidPattern, agentName);

    return (
        <div data-slot="agent-tool" data-tool={data.name} data-status={data.status}
            className="min-w-0 overflow-hidden rounded-xl border border-border/80 bg-surface-subtle">
            <div className="flex min-w-0 flex-col gap-1.5 px-3 py-2.5">
                {hasHeader ? (
                    <div className="flex min-w-0 items-start gap-2 text-compact">
                        <Icon aria-hidden="true" className={cn("mt-0.5 size-3.5 shrink-0 text-muted-foreground", active && "animate-pulse text-foreground")} />
                        <div className="min-w-0 flex-1">
                            <p className="wrap-anywhere">
                                {summary ? <span className="font-medium text-foreground">{summary}</span> : null}
                                {summary && footer ? <span aria-hidden="true" className="mx-1.5 text-muted-foreground">·</span> : null}
                                {footer ? <span className={cn("text-xs", tone)}>{footer}</span> : null}
                            </p>
                            {active ? <p role="status" className="text-xs text-muted-foreground">{t("tools.status.running")}</p> : null}
                            {failed && !data.output ? <p role="alert" className="text-xs font-medium text-destructive">{t("tools.agentTeam.failed")}</p> : null}
                        </div>
                    </div>
                ) : null}
                {body ? (typeof body === "string" ? <AgentText text={body} /> : body) : null}
                {data.output ? (
                    <p role={failed ? "alert" : undefined}
                        className={cn("max-h-64 overflow-y-auto text-xs leading-relaxed wrap-anywhere whitespace-pre-wrap", failed && "text-destructive")}>
                        {output}
                    </p>
                ) : null}
            </div>
        </div>
    );
}

function AgentWaitToolCall({ data, endReason, active }: AgentToolCallProps<AgentToolViewFor<"wait">>) {
    const { t, i18n } = useTranslation();
    const unknownAgent = t("tools.agentTeam.unknownAgent");
    const agentName = (id: string): string => data.targets?.find((agent) => agent.id === id)?.name.trim() || unknownAgent;
    const targetIds = agentToolTargetIds(data);
    const names = targetIds.map(agentName);
    const locale = i18n.resolvedLanguage ?? i18n.language;
    const agents = names.length > 1 && names.every((name) => name === unknownAgent)
        ? t("tools.agentTeam.agentCount", { count: names.length })
        : new Intl.ListFormat(locale, { type: "unit", style: "short" }).format(names);
    const label = agents ? t("tools.agentTeam.waitFor", { agents }) : t("tools.agentTeam.actions.wait");
    const { result } = data;
    const timeout = data.arguments.timeoutMs;
    let detail: string | undefined;
    let tone = "text-muted-foreground";
    let role: "status" | "alert" | undefined;

    if (result) {
        detail = t(`tools.agentTeam.waitResult.${result.outcome}`, {
            name: "agentId" in result ? agentName(result.agentId) : "",
            status: "status" in result ? t(`rightSidebar.agentTeam.task.${result.status}`) : ""
        });
        if (result.outcome === "timeout" || result.outcome === "cancelled") {
            tone = "text-warning";
        }
    } else if (data.status === "timed_out" || endReason === "terminated") {
        detail = t(data.status === "timed_out" ? "tools.agentTeam.waitResult.timeout" : "tools.agentTeam.waitResult.cancelled");
        tone = "text-warning";
    } else if (data.status === "failed") {
        detail = targetIds.reduce((text, id) => text.replaceAll(id, () => agentName(id)), data.output)
            .replace(uuidPattern, agentName) || t("tools.agentTeam.failed");
        tone = "text-destructive";
        role = "alert";
    } else if (active) {
        detail = typeof timeout === "number" && Number.isFinite(timeout) && timeout > 0
            ? t("tools.agentTeam.timeout", { seconds: new Intl.NumberFormat(locale).format(timeout / 1000) })
            : t("tools.status.running");
        role = "status";
    }

    return (
        <div data-slot="agent-tool" data-tool="wait" data-status={data.status} className="flex min-w-0 items-start gap-1.5 text-compact">
            <Hourglass aria-hidden="true" className={cn("size-3.5 shrink-0 text-muted-foreground", active && "animate-pulse")} />
            <p className="min-w-0 wrap-anywhere">
                <span className="font-medium text-foreground">{label}</span>
                {detail ? <> <span aria-hidden="true" className="text-muted-foreground">·</span>{" "}<span role={role} className={tone}>{detail}</span></> : null}
            </p>
        </div>
    );
}

function AgentText({ text }: { text: string }) {
    return <p className="max-h-64 overflow-y-auto text-xs leading-relaxed wrap-anywhere whitespace-pre-wrap">{text}</p>;
}
