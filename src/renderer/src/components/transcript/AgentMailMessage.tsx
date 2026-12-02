import { useState } from "react";
import { ChevronRight, Mail } from "lucide-react";
import { motion } from "motion/react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { AnimatedCollapsibleContent, Collapsible, CollapsibleTrigger } from "@/components/ui/collapsible";
import { quickTransition } from "../../motion.ts";
import { Markdown } from "./Markdown.tsx";

export type AgentMailDirection = "sent" | "received";
export type AgentMailStatus = "running" | "queued" | "interrupted" | "failed";

type AgentMailMessageProps = {
    direction: AgentMailDirection;
    content: string;
    peerName?: string;
    timestamp?: number;
    status?: AgentMailStatus;
    error?: string;
    compact?: boolean;
    embedded?: boolean;
    defaultOpen?: boolean;
    dataSlot?: string;
    dataTool?: string;
    dataStatus?: string;
};

export function AgentMailMessage({
    direction,
    content,
    peerName,
    timestamp,
    status,
    error,
    compact = false,
    embedded = false,
    defaultOpen = true,
    dataSlot = "agent-mail-message",
    dataTool,
    dataStatus
}: AgentMailMessageProps) {
    const { t, i18n } = useTranslation();
    const [open, setOpen] = useState(defaultOpen);
    const trimmedPeer = peerName?.trim();
    const title = trimmedPeer
        ? direction === "sent"
            ? t("tools.agentTeam.recipient", { name: trimmedPeer })
            : t("rightSidebar.agentTeam.mailFrom", { name: trimmedPeer })
        : direction === "sent"
            ? t("rightSidebar.agentTeam.sentMail")
            : t("rightSidebar.agentTeam.receivedMail");
    const showDirectionBadge = Boolean(trimmedPeer) && direction === "received";
    const formattedTime = timestamp
        ? new Date(timestamp).toLocaleString(i18n.language, {
            dateStyle: "short",
            timeStyle: "short"
        })
        : null;
    const statusText = status === "running"
        ? t("tools.status.running")
        : status === "queued"
            ? t("rightSidebar.agentTeam.queued")
            : status === "interrupted"
                ? t("tools.sleepDetails.interrupted")
                : status === "failed"
                    ? t("tools.agentTeam.failed")
                    : null;
    const statusTone = status === "failed"
        ? "text-destructive"
        : status === "interrupted" || status === "queued"
            ? "text-warning"
            : "text-muted-foreground";
    const active = status === "running";
    const hasBody = Boolean(content || error);
    const collapsible = !embedded && hasBody;

    const headerInner = (
        <>
            <div className="flex min-w-0 items-center gap-1.5">
                {collapsible ? (
                    <motion.span
                        aria-hidden="true"
                        animate={{ rotate: open ? 90 : 0 }}
                        transition={quickTransition}
                        className="inline-flex shrink-0 text-muted-foreground"
                    >
                        <ChevronRight className="size-3.5" />
                    </motion.span>
                ) : null}
                <Mail
                    className={cn(
                        "size-3.5 shrink-0 text-muted-foreground",
                        active && "animate-pulse text-foreground"
                    )}
                    aria-hidden="true"
                />
                <span
                    className={cn(
                        "truncate font-medium text-foreground",
                        compact ? "text-mini" : "text-xs"
                    )}
                    title={title}
                >
                    {title}
                </span>
                {showDirectionBadge ? (
                    <span className="shrink-0 rounded border border-border/80 bg-background px-1.5 py-px text-micro text-muted-foreground">
                        {t("rightSidebar.agentTeam.receivedMail")}
                    </span>
                ) : null}
            </div>
            {statusText || (formattedTime && timestamp) ? (
                <div className="flex shrink-0 items-center gap-2 text-tiny">
                    {statusText ? (
                        <span
                            role={status === "failed" ? "alert" : status === "running" ? "status" : undefined}
                            className={cn("font-medium", statusTone, active && "animate-pulse")}
                        >
                            {statusText}
                        </span>
                    ) : null}
                    {formattedTime && timestamp ? (
                        <time
                            dateTime={new Date(timestamp).toISOString()}
                            className="tabular-nums text-muted-foreground"
                        >
                            {formattedTime}
                        </time>
                    ) : null}
                </div>
            ) : null}
        </>
    );

    const body = hasBody ? (
        <>
            {content ? (
                <div className={cn("bg-background/45", compact ? "px-3 py-2.5" : "px-3.5 py-2.5")}>
                    <Markdown
                        text={content}
                        className={compact ? "text-xs leading-6 text-foreground/90" : "text-compact leading-relaxed text-foreground/90"}
                    />
                </div>
            ) : null}
            {error ? (
                <div
                    role="alert"
                    className={cn(
                        "px-3 py-2 text-xs leading-relaxed break-words whitespace-pre-wrap text-destructive",
                        content && "border-t border-border/75"
                    )}
                >
                    {error}
                </div>
            ) : null}
        </>
    ) : null;

    const card = (
        <article
            data-slot={dataSlot}
            data-direction={direction}
            data-tool={dataTool}
            data-status={dataStatus}
            className={cn(
                "min-w-0 overflow-hidden rounded-xl border border-border/85 bg-surface-subtle",
                !embedded && (compact
                    ? "w-fit min-w-[min(14rem,88%)] max-w-[88%]"
                    : "w-fit min-w-[min(18rem,82%)] max-w-[82%]")
            )}
        >
            {collapsible ? (
                <Collapsible open={open} onOpenChange={setOpen}>
                    <CollapsibleTrigger
                        type="button"
                        className={cn(
                            "group flex w-full min-w-0 items-center justify-between gap-2 bg-sidebar/55 px-3 py-1.5 text-left transition-colors outline-none select-none hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring/30",
                            open && "border-b border-border/75"
                        )}
                    >
                        {headerInner}
                    </CollapsibleTrigger>
                    <AnimatedCollapsibleContent>{body}</AnimatedCollapsibleContent>
                </Collapsible>
            ) : (
                <>
                    <header
                        className={cn(
                            "flex min-w-0 items-center justify-between gap-2 bg-sidebar/55 px-3 py-1.5",
                            hasBody && "border-b border-border/75"
                        )}
                    >
                        {headerInner}
                    </header>
                    {body}
                </>
            )}
        </article>
    );

    if (embedded) {
        return card;
    }

    return (
        <div className={cn("flex", direction === "received" ? "justify-end" : "justify-start")}>
            {card}
        </div>
    );
}
