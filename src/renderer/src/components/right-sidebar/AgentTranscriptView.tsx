import { useState } from "react";
import { Bot, ChevronRight, Flag, Info, LoaderCircle, X } from "lucide-react";
import { motion } from "motion/react";
import { cn } from "cn";
import { useTranslation } from "react-i18next";
import type { AgentActivity, AgentTaskStatus, AgentTeamMember } from "../../../../protocol/agent-team.ts";
import { AnimatedCollapsibleContent, Collapsible, CollapsibleTrigger } from "@/components/ui/collapsible";
import { quickTransition } from "../../motion.ts";
import { AgentMailMessage } from "../transcript/AgentMailMessage.tsx";
import { Markdown } from "../transcript/Markdown.tsx";
import { ThinkingBlock } from "../transcript/ThinkingBlock.tsx";
import { ToolCallBlock } from "../transcript/tools/ToolCallBlock.tsx";
import { Button } from "../ui/button.tsx";
import { ScrollArea } from "../ui/scroll-area.tsx";
import type { AgentTranscriptItem } from "./agent-team-transcript.ts";

export const AGENT_ACTIVITY_DOT: Record<AgentActivity, string> = {
    idle: "bg-muted-foreground/55",
    running: "bg-success",
    interrupted: "bg-warning",
    failed: "bg-destructive"
};

export const AGENT_TASK_TONE: Record<AgentTaskStatus, string> = {
    in_progress: "text-muted-foreground",
    blocked: "text-warning",
    completed: "text-success",
    failed: "text-destructive"
};

const AGENT_TASK_BADGE: Record<AgentTaskStatus, string> = {
    in_progress: "border-border bg-background text-muted-foreground",
    blocked: "border-warning/30 bg-warning/8 text-warning",
    completed: "border-success/25 bg-success/8 text-success",
    failed: "border-destructive/30 bg-destructive/8 text-destructive"
};

type AgentTranscriptViewProps = {
    member: AgentTeamMember;
    items: readonly AgentTranscriptItem[];
    loading: boolean;
    formatTime: (timestamp: number) => string;
    onClose: () => void;
};

export function AgentTranscriptView({
    member,
    items,
    loading,
    formatTime,
    onClose
}: AgentTranscriptViewProps) {
    const { t } = useTranslation();

    return (
        <section
            data-slot="agent-detail-pane"
            aria-label={member.name}
            className="flex min-h-0 flex-1 flex-col bg-background"
        >
            <header className="shrink-0 border-b border-border bg-sidebar/45 px-3.5 py-2.5">
                <div className="flex min-w-0 items-center gap-2">
                    <Bot className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                    <h3
                        className="min-w-0 flex-1 truncate text-compact font-semibold text-foreground"
                        title={member.name}
                    >
                        {member.name}
                    </h3>
                    <Button
                        type="button"
                        size="icon-xs"
                        variant="muted"
                        onClick={onClose}
                        aria-label={t("rightSidebar.agentTeam.closeDetail")}
                        title={t("rightSidebar.agentTeam.closeDetail")}
                    >
                        <X aria-hidden="true" />
                    </Button>
                </div>

                <div className="mt-1.5 flex flex-wrap items-center gap-2 text-mini">
                    <span className="inline-flex items-center gap-1.5 text-muted-foreground">
                        <span
                            className={cn(
                                "size-1.5 shrink-0 rounded-full",
                                AGENT_ACTIVITY_DOT[member.activity],
                                member.activity === "running" && "animate-pulse"
                            )}
                        />
                        <span>{t(`rightSidebar.agentTeam.activity.${member.activity}`)}</span>
                    </span>
                    <span
                        className={cn(
                            "inline-flex items-center rounded-md border px-1.5 py-px text-tiny font-medium",
                            AGENT_TASK_BADGE[member.taskStatus]
                        )}
                    >
                        {t(`rightSidebar.agentTeam.task.${member.taskStatus}`)}
                    </span>
                </div>
            </header>

            {member.statusNote ? (
                <div className="flex shrink-0 items-start gap-2 border-b border-border bg-surface-subtle/75 px-3.5 py-2 text-xs leading-relaxed text-muted-foreground">
                    <Flag className="mt-0.5 size-3.5 shrink-0 text-muted-foreground/80" aria-hidden="true" />
                    <p className="min-w-0 flex-1 break-words whitespace-pre-wrap">{member.statusNote}</p>
                </div>
            ) : null}

            {loading && items.length === 0 ? (
                <div className="flex min-h-0 flex-1 items-center justify-center gap-2 p-6 text-xs text-muted-foreground">
                    <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
                    <span>{t("rightSidebar.agentTeam.loadingTranscript")}</span>
                </div>
            ) : items.length === 0 ? (
                <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2.5 px-6 text-center">
                    <div className="rounded-xl border border-border/60 bg-surface-subtle p-3 text-muted-foreground">
                        <Bot className="size-4" aria-hidden="true" />
                    </div>
                    <p className="text-xs text-muted-foreground">
                        {t("rightSidebar.agentTeam.emptyTranscript")}
                    </p>
                </div>
            ) : (
                <ScrollArea className="min-h-0 flex-1 bg-background">
                    <div className="flex flex-col gap-4 p-3.5">
                        {items.map((item) => {
                            if (item.kind === "mail") {
                                return (
                                    <AgentMailMessage
                                        key={item.id}
                                        direction={item.direction}
                                        content={item.content}
                                        timestamp={item.timestamp}
                                        status={item.status}
                                        error={item.error}
                                        compact
                                    />
                                );
                            }

                            if (item.kind === "agent") {
                                return (
                                    <AgentTurnItem
                                        key={item.id}
                                        member={member}
                                        item={item}
                                        formatTime={formatTime}
                                    />
                                );
                            }

                            if (item.kind === "user") {
                                return (
                                    <article
                                        key={item.id}
                                        data-slot="agent-user-message"
                                        className="flex justify-end"
                                    >
                                        <div className="max-w-[88%] rounded-xl bg-secondary px-3 py-2 text-xs leading-relaxed whitespace-pre-wrap break-words text-secondary-foreground">
                                            {item.text}
                                        </div>
                                    </article>
                                );
                            }

                            return (
                                <AgentSystemItem
                                    key={item.id}
                                    item={item}
                                    formatTime={formatTime}
                                />
                            );
                        })}
                    </div>
                </ScrollArea>
            )}
        </section>
    );
}

function AgentTurnItem({
    member,
    item,
    formatTime
}: {
    member: AgentTeamMember;
    item: Extract<AgentTranscriptItem, { kind: "agent" }>;
    formatTime: (timestamp: number) => string;
}) {
    const [open, setOpen] = useState(true);

    return (
        <article data-slot="agent-turn" className="min-w-0 max-w-[92%]">
            <Collapsible open={open} onOpenChange={setOpen} className="flex min-w-0 flex-col gap-2">
                <CollapsibleTrigger
                    type="button"
                    className="group -ml-1.5 flex w-full min-w-0 items-center justify-between gap-2 rounded-lg px-1.5 py-0.5 text-left transition-colors outline-none select-none hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring/25"
                >
                    <div className="flex min-w-0 items-center gap-1.5">
                        <motion.span
                            aria-hidden="true"
                            animate={{ rotate: open ? 90 : 0 }}
                            transition={quickTransition}
                            className="inline-flex shrink-0 text-muted-foreground"
                        >
                            <ChevronRight className="size-3.5" />
                        </motion.span>
                        <Bot className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                        <span
                            className="truncate text-xs font-medium text-foreground"
                            title={member.name}
                        >
                            {member.name}
                        </span>
                    </div>
                    {item.timestamp ? (
                        <time
                            dateTime={new Date(item.timestamp).toISOString()}
                            className="shrink-0 text-tiny tabular-nums text-muted-foreground"
                        >
                            {formatTime(item.timestamp)}
                        </time>
                    ) : null}
                </CollapsibleTrigger>

                <AnimatedCollapsibleContent>
                    <div className="ml-1.5 flex min-w-0 flex-col gap-2.5 border-l border-border pl-3">
                        {item.blocks.map((block, index) => {
                            if (block.type === "thinking") {
                                return block.thinking.trim() ? (
                                    <ThinkingBlock
                                        key={`${item.id}:thinking:${index}`}
                                        text={block.thinking}
                                    />
                                ) : null;
                            }
                            if (block.type === "tool") {
                                const endReason = block.endReason
                                    ?? (member.activity === "running" ? null : "terminated");
                                return (
                                    <ToolCallBlock
                                        key={`${item.id}:tool:${block.toolCallId}:${index}`}
                                        toolName={block.toolName}
                                        data={block.data}
                                        endReason={endReason}
                                    />
                                );
                            }
                            return block.text.trim() ? (
                                <Markdown
                                    key={`${item.id}:text:${index}`}
                                    text={block.text}
                                    className="text-xs leading-6 text-foreground"
                                />
                            ) : null;
                        })}
                        {item.errors.map((error, index) => (
                            <p
                                key={`${item.id}:error:${index}`}
                                role="alert"
                                className="rounded-xl border border-destructive/25 bg-destructive/5 px-3 py-2 text-xs leading-relaxed text-destructive"
                            >
                                {error}
                            </p>
                        ))}
                    </div>
                </AnimatedCollapsibleContent>
            </Collapsible>
        </article>
    );
}

function AgentSystemItem({
    item,
    formatTime
}: {
    item: Extract<AgentTranscriptItem, { kind: "system" }>;
    formatTime: (timestamp: number) => string;
}) {
    const { t } = useTranslation();
    const [open, setOpen] = useState(true);

    return (
        <article
            data-slot="agent-system-message"
            className="overflow-hidden rounded-lg border border-dashed border-border bg-muted/35"
        >
            <Collapsible open={open} onOpenChange={setOpen}>
                <CollapsibleTrigger
                    type="button"
                    className="group flex w-full min-w-0 items-center justify-between gap-2 px-3 py-1.5 text-left text-tiny text-muted-foreground transition-colors outline-none select-none hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring/25"
                >
                    <span className="inline-flex items-center gap-1.5 font-medium">
                        <motion.span
                            aria-hidden="true"
                            animate={{ rotate: open ? 90 : 0 }}
                            transition={quickTransition}
                            className="inline-flex shrink-0"
                        >
                            <ChevronRight className="size-3" />
                        </motion.span>
                        <Info className="size-3 shrink-0" aria-hidden="true" />
                        {t("system.message")}
                    </span>
                    {item.timestamp ? (
                        <time
                            dateTime={new Date(item.timestamp).toISOString()}
                            className="shrink-0 tabular-nums"
                        >
                            {formatTime(item.timestamp)}
                        </time>
                    ) : null}
                </CollapsibleTrigger>
                <AnimatedCollapsibleContent>
                    <p className="border-t border-dashed border-border/80 px-3 py-2 whitespace-pre-wrap break-words text-xs leading-relaxed text-muted-foreground">
                        {item.text}
                    </p>
                </AnimatedCollapsibleContent>
            </Collapsible>
        </article>
    );
}
