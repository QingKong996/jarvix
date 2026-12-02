import { useEffect, useRef, useState } from "react";
import { ChevronRight } from "lucide-react";
import { motion } from "motion/react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { createAgentToolView, isAgentToolName } from "../../../../../protocol/agent-tool.ts";
import {
    UPDATE_GOAL_TOOL,
    WEB_FETCH_TOOL,
    WEB_SEARCH_TOOL,
    type ToolCallEndReason,
    type ToolCallViewData
} from "../../../../../protocol/tool.ts";
import { ApplyPatchDiff } from "./ApplyPatchDiff.tsx";
import { AgentToolCall } from "./AgentToolCall.tsx";
import { ShellToolCall } from "./ShellToolCall.tsx";
import { LocalTimeToolCall, SleepToolCall } from "./TimeToolCall.tsx";
import { ViewImageToolCall } from "./ViewImageToolCall.tsx";
import { WebSearchToolCall } from "./WebSearchToolCall.tsx";
import { AnimatedCollapsibleContent, Collapsible, CollapsibleTrigger } from "@/components/ui/collapsible";
import { ScrollArea } from "@/components/ui/scroll-area";
import { quickTransition } from "../../../motion.ts";

type ToolCallBlockProps = {
    toolName: string;
    data: ToolCallViewData;
    endReason: ToolCallEndReason | null;
};

export function ToolCallBlock({ toolName, data: view, endReason }: ToolCallBlockProps) {
    const data = view.kind === "generic" && isAgentToolName(toolName)
        ? createAgentToolView(toolName, view.arguments, view.status, view.output)
        : view;
    const active = endReason === null
        && (data.status === "pending" || data.status === "running");
    return data.kind === "agent.team" && data.name === "wait"
        ? <AgentToolCall data={data} endReason={endReason} active={active} />
        : <ExpandableToolCall toolName={toolName} data={data} endReason={endReason} active={active} />;
}

function ExpandableToolCall({ toolName, data, endReason, active }: ToolCallBlockProps & { active: boolean }) {
    const { t } = useTranslation();
    const streaming = active;
    const staysExpanded = data.kind === "image.view_image" || data.kind === "web.search" || data.kind === "agent.team";
    const [open, setOpen] = useState(active || staysExpanded);

    useEffect(() => {
        if (!active && !staysExpanded) {
            setOpen(false);
        }
    }, [active, staysExpanded]);

    return (
        <Collapsible open={open} onOpenChange={setOpen} className="flex flex-col gap-1.5">
            <CollapsibleTrigger
                type="button"
                className="group -ml-2 flex w-fit items-center gap-1.5 rounded-lg px-2 py-0 text-compact text-muted-foreground transition-colors outline-none select-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/25"
            >
                <motion.span
                    aria-hidden="true"
                    animate={{ rotate: open ? 90 : 0 }}
                    transition={quickTransition}
                    className="inline-flex shrink-0"
                >
                    <ChevronRight className="size-3.5" />
                </motion.span>
                <span className={cn("font-medium", active && "animate-pulse")}>
                    {toolLabel(toolName, data, t)}
                </span>
            </CollapsibleTrigger>

            <AnimatedCollapsibleContent>
                <div className="ml-1.5 flex flex-col gap-2 border-l border-border pl-3.5">
                    {data.kind === "apply_patch" ? (
                        <ApplyPatchDiff patch={data.patch} />
                    ) : data.kind === "time.local_time" ? (
                        <LocalTimeToolCall data={data} />
                    ) : data.kind === "time.sleep" ? (
                        <SleepToolCall data={data} />
                    ) : data.kind === "image.view_image" ? (
                        <ViewImageToolCall data={data} />
                    ) : data.kind === "web.search" ? (
                        <WebSearchToolCall data={data} active={active} />
                    ) : data.kind === "agent.team" ? (
                        open ? <AgentToolCall data={data} endReason={endReason} active={active} /> : null
                    ) : data.kind === "generic" ? (
                        open ? (
                            <pre className="overflow-x-auto rounded-xl border border-border/80 bg-surface-subtle p-3.5 font-mono text-xs leading-relaxed whitespace-pre-wrap text-muted-foreground">
                                {JSON.stringify(data.arguments, null, 2)}
                            </pre>
                        ) : null
                    ) : (
                        <ShellToolCall
                            data={data}
                            streaming={streaming}
                        />
                    )}
                    {data.kind === "generic" && data.output.length > 0 ? (
                        <ToolOutput text={data.output} streaming={streaming} />
                    ) : null}
                </div>
            </AnimatedCollapsibleContent>
        </Collapsible>
    );
}

function ToolOutput({ text, streaming }: { text: string; streaming: boolean }) {
    const ref = useRef<HTMLDivElement>(null);

    useEffect(() => {
        if (streaming && ref.current) {
            ref.current.scrollTop = ref.current.scrollHeight;
        }
    }, [streaming, text]);

    return (
        <ScrollArea
            viewportRef={ref}
            className="max-h-80 overflow-hidden rounded-xl border border-border/80 bg-surface-subtle"
            viewportClassName="h-auto max-h-[inherit]"
        >
            <pre className="px-3 py-2.5 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words text-muted-foreground">
                {text}
            </pre>
        </ScrollArea>
    );
}

function toolLabel(toolName: string, data: ToolCallViewData, t: TFunction<"translation">): string {
    if (data.kind === "agent.team") {
        return t(`tools.agentTeam.actions.${data.name}`);
    }
    if (data.kind === "shell.exec_command") {
        return t("tools.execCommand");
    }
    if (data.kind === "shell.write_stdin") {
        return t("tools.writeStdin");
    }
    if (data.kind === "apply_patch") {
        return t("tools.applyPatch");
    }
    if (data.kind === "time.local_time") {
        return t("tools.localTime");
    }
    if (data.kind === "time.sleep") {
        return t("tools.sleep");
    }
    if (data.kind === "image.view_image") {
        return t("tools.viewImage");
    }
    if (toolName === UPDATE_GOAL_TOOL) {
        return t("tools.updateGoal");
    }
    if (toolName === "finish_goal") {
        return t("tools.finishGoal");
    }
    if (toolName === WEB_SEARCH_TOOL) {
        return t("tools.webSearch");
    }
    if (toolName === WEB_FETCH_TOOL) {
        return t("tools.webFetch");
    }
    return `${t("tools.generic")} · ${toolName}`;
}
