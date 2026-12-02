import { useCallback, useEffect, useEffectEvent, useMemo, useState, type CSSProperties } from "react";
import {
    Background, Controls, Handle, Position, ReactFlow, useReactFlow, useViewportStore,
    type BuiltInEdge, type Dimensions, type Node, type NodeProps, type OnNodesChange
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { ArrowRight, Bot, Mail, Network, NotebookText, ScrollText } from "lucide-react";
import { Tabs } from "radix-ui";
import { cn } from "cn";
import { useTranslation } from "react-i18next";
import type { AgentActivity, AgentTeam } from "../../../../protocol/agent-team.ts";
import type { JarvixSession } from "../../../../protocol/session.ts";
import { hydrateSession } from "../transcript/state/history.ts";
import { ToolCallBlock } from "../transcript/tools/ToolCallBlock.tsx";
import { Button } from "../ui/button.tsx";
import { ScrollArea } from "../ui/scroll-area.tsx";

type TeamNode = Node<Pick<AgentTeam["root"], "name" | "activity"> & (
    | { role: "root"; memberIds: string[] }
    | { role: "member"; taskStatus: AgentTeam["members"][number]["taskStatus"] }
), "agent">;

const activityColor: Record<AgentActivity, string> = {
    idle: "bg-muted-foreground/60",
    running: "bg-success",
    interrupted: "bg-warning",
    failed: "bg-destructive"
};

function AgentNode({ data, selected }: NodeProps<TeamNode>) {
    const { t } = useTranslation();
    const Icon = data.role === "root" ? Network : Bot;
    const taskStatus = data.role === "member" ? data.taskStatus : undefined;
    const memberIds = data.role === "root" ? data.memberIds : [];
    const middle = (memberIds.length - 1) / 2;
    const handleSpacing = Math.min(14, 60 / Math.max(1, memberIds.length - 1));
    return (
        <div className={cn(
            "flex w-36 flex-col gap-1 rounded-xl border border-border bg-popover px-2.5 py-2 text-popover-foreground shadow-sm",
            selected && "border-primary ring-2 ring-primary/20"
        )}>
            {data.role === "root" ? memberIds.map((memberId, index) => (
                <Handle
                    key={memberId}
                    id={memberId}
                    type="source"
                    position={Position.Right}
                    isConnectable={false}
                    style={{ "--agent-handle-top": `${50 + (index - middle) * handleSpacing}%` } as CSSProperties}
                    className="top-[var(--agent-handle-top)]! size-0! min-h-0! min-w-0! border-0!"
                />
            )) : (
                <Handle
                    type="target"
                    position={Position.Left}
                    isConnectable={false}
                    className="size-0! min-h-0! min-w-0! border-0!"
                />
            )}
            <button type="button" aria-pressed={data.role === "member" ? selected : undefined} className="flex min-w-0 items-center gap-1.5 rounded outline-none focus-visible:ring-1 focus-visible:ring-ring">
                <Icon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span className="truncate text-xs font-medium" title={data.name}>{data.name}</span>
            </button>
            <div className="flex items-center gap-1.5 text-tiny text-muted-foreground">
                <span className={cn("size-1.5 shrink-0 rounded-full", activityColor[data.activity])} />
                {t(`rightSidebar.agentTeam.activity.${data.activity}`)}
                {taskStatus ? <span>· {t(`rightSidebar.agentTeam.task.${taskStatus}`)}</span> : null}
            </div>
        </div>
    );
}

const nodeTypes = { agent: AgentNode };
const edgeStyle = { strokeLinecap: "round" } as const;
const minimumZoom = 0.01;
const fitOptions = { padding: "6%", maxZoom: 1, minZoom: minimumZoom } as const;
const graphStyle = {
    "--xy-edge-stroke-width": 1.5,
    "--xy-controls-button-background-color": "var(--popover)",
    "--xy-controls-button-background-color-hover": "var(--accent)",
    "--xy-controls-button-color": "var(--popover-foreground)",
    "--xy-controls-button-border-color": "var(--border)",
    "--xy-background-pattern-dots-color": "var(--border-strong)"
} as CSSProperties;

function FitTeamViewport() {
    const { fitView, viewportInitialized } = useReactFlow<TeamNode>();
    const width = useViewportStore((state) => state.width);
    const height = useViewportStore((state) => state.height);
    const refit = useEffectEvent(() => { void fitView(fitOptions); });

    useEffect(() => {
        if (!viewportInitialized || width <= 0 || height <= 0) {
            return;
        }
        const frame = requestAnimationFrame(refit);
        return () => cancelAnimationFrame(frame);
    }, [height, viewportInitialized, width]);

    return null;
}

const sections = [
    { id: "overview", icon: Network },
    { id: "sharedboard", icon: NotebookText },
    { id: "mailbox", icon: Mail }
] as const;

export function AgentTeamPanel({ sessionId }: { sessionId: string | null }) {
    const { t, i18n } = useTranslation();
    const [team, setTeam] = useState<AgentTeam | null>();
    const [teamError, setTeamError] = useState(false);
    const [agentId, setAgentId] = useState<string | null>(null);
    const [agentSession, setAgentSession] = useState<JarvixSession | null>(null);
    const [section, setSection] = useState("overview");
    const [nodeMeasurements, setNodeMeasurements] = useState<ReadonlyMap<string, Dimensions>>(() => new Map());
    const rememberNodeMeasurements = useCallback<OnNodesChange<TeamNode>>((changes) => {
        const dimensions = changes.getByType("dimensions");
        if (!dimensions.length) {
            return;
        }
        setNodeMeasurements((current) => {
            const next = new Map(current);
            for (const { id, dimensions: size } of dimensions) {
                if (size) {
                    next.set(id, size);
                }
            }
            return next;
        });
    }, []);
    const selected = team?.members.find((member) => member.id === agentId);
    const selectedId = selected?.id ?? null;
    const graphKey = team ? [team.root.id, ...team.members.map(({ id }) => id)].join(":") : "";
    const transcript = useMemo(() => agentSession && agentSession.meta.id === selectedId
        ? hydrateSession(agentSession.messages, agentSession.messageIds)
        : [], [agentSession, selectedId]);

    useEffect(() => {
        const ids = new Set(graphKey ? graphKey.split(":") : []);
        setNodeMeasurements((current) => [...current.keys()].every((id) => ids.has(id))
            ? current : new Map([...current].filter(([id]) => ids.has(id))));
    }, [graphKey]);

    useEffect(() => {
        if (!sessionId) {
            return;
        }
        let cancelled = false;
        let revision = 0;
        const refresh = (): void => {
            const request = ++revision;
            void window.jarvix.getAgentTeam(sessionId).then((snapshot) => {
                if (!cancelled && request === revision) {
                    setTeam(snapshot);
                    setTeamError(false);
                }
            }).catch(() => {
                if (!cancelled && request === revision) {
                    setTeamError(true);
                }
            });
        };
        const unsubscribe = window.jarvix.onEvents((batch) => {
            if (batch.sessionId === sessionId && batch.events.some(({ type }) => type === "agent.team.changed" || type === "session.renamed")) {
                refresh();
            }
        });
        refresh();
        return () => {
            cancelled = true;
            unsubscribe();
        };
    }, [sessionId]);

    useEffect(() => {
        if (!sessionId || !selectedId || section !== "overview") {
            return;
        }
        let cancelled = false;
        let revision = 0;
        const refresh = (): void => {
            const request = ++revision;
            void window.jarvix.openAgentSession(sessionId, selectedId).then((snapshot) => {
                if (!cancelled && request === revision) {
                    setAgentSession(snapshot);
                }
            }).catch(() => {
                if (!cancelled && request === revision) {
                    setAgentSession(null);
                }
            });
        };
        const unsubscribe = window.jarvix.onEvents((batch) => {
            if (batch.sessionId === sessionId && batch.events.some((event) => (
                event.type === "agent.session.changed" && event.agentId === selectedId
            ))) {
                refresh();
            }
        });
        refresh();
        return () => {
            cancelled = true;
            unsubscribe();
        };
    }, [section, selectedId, sessionId]);

    if (!team) {
        const label = teamError ? "error" : sessionId && team === undefined ? "loading" : "empty";
        return (
            <div data-testid="agent-team-panel" className="grid flex-1 place-items-center bg-background p-4 text-xs text-muted-foreground">
                {t(`rightSidebar.agentTeam.${label}`)}
            </div>
        );
    }

    const { members, root, mailbox, sharedboard } = team;
    const memberIds = members.map((member) => member.id);
    const nodes: TeamNode[] = [{
        id: root.id,
        type: "agent",
        measured: nodeMeasurements.get(root.id),
        position: { x: 0, y: (members.length - 1) * 42 },
        data: { name: root.name, activity: root.activity, role: "root", memberIds }
    }, ...members.map((member, index): TeamNode => ({
        id: member.id,
        type: "agent",
        measured: nodeMeasurements.get(member.id),
        position: { x: 218, y: index * 84 },
        data: { ...member, role: "member" },
        selected: member.id === selectedId
    }))];
    const edges: BuiltInEdge[] = members.map((member) => ({
        id: member.id,
        source: root.id,
        sourceHandle: member.id,
        target: member.id,
        type: "default",
        style: edgeStyle,
        selectable: false,
        interactionWidth: 0
    }));
    const mail = mailbox.filter((entry) => !selectedId || entry.from.id === selectedId || entry.to.id === selectedId);
    const time = (timestamp: number): string => new Date(timestamp).toLocaleString(i18n.language, {
        dateStyle: "short",
        timeStyle: "short"
    });

    return (
        <Tabs.Root value={section} onValueChange={setSection} data-testid="agent-team-panel" className="flex min-h-0 flex-1 flex-col bg-background">
            <Tabs.List aria-label={t("rightSidebar.tabs.agents")} className="flex shrink-0 gap-1 border-b border-border bg-sidebar/45 px-2 py-2">
                {sections.map(({ id, icon: Icon }) => (
                    <Tabs.Trigger key={id} value={id} asChild>
                        <Button variant={section === id ? "secondary" : "muted"} size="compact" className="min-w-0 flex-1" title={t(`rightSidebar.agentTeam.${id}`)}>
                            <Icon aria-hidden="true" />
                            <span className="truncate">{t(`rightSidebar.agentTeam.${id}`)}</span>
                        </Button>
                    </Tabs.Trigger>
                ))}
            </Tabs.List>
            <Tabs.Content value="overview" className="flex min-h-0 flex-1 flex-col data-[state=inactive]:hidden">
                <div className={cn("min-h-36", selected ? "h-2/5 shrink-0 border-b border-border" : "flex-1")}>
                    <ReactFlow<TeamNode>
                        key={graphKey}
                        className="[--xy-edge-stroke:color-mix(in_srgb,var(--muted-foreground)_50%,var(--border-strong))]"
                        style={graphStyle}
                        nodes={nodes}
                        onNodesChange={rememberNodeMeasurements}
                        edges={edges}
                        nodeTypes={nodeTypes}
                        nodesDraggable={false}
                        nodesConnectable={false}
                        nodesFocusable={false}
                        edgesFocusable={false}
                        deleteKeyCode={null}
                        onNodeClick={(_event, node) => {
                            setAgentSession(null);
                            setAgentId(node.id === root.id || node.id === selectedId ? null : node.id);
                        }}
                        onPaneClick={() => setAgentId(null)}
                        fitView
                        fitViewOptions={fitOptions}
                        minZoom={minimumZoom}
                        proOptions={{ hideAttribution: true }}
                        aria-label={t("rightSidebar.agentTeam.overview")}
                    >
                        <FitTeamViewport />
                        <Background gap={18} size={1} />
                        <Controls showInteractive={false} position="bottom-right" fitViewOptions={fitOptions} />
                    </ReactFlow>
                </div>
                {selected ? (
                    <div className="flex min-h-0 flex-1 flex-col">
                        <div className="flex min-w-0 items-center gap-2 border-b border-border px-3 py-2">
                            <ScrollText className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                            <span className="min-w-0 flex-1 truncate text-xs font-medium">{selected.name}</span>
                            <Button size="compact" variant="muted" onClick={() => setSection("mailbox")}>
                                {t("rightSidebar.agentTeam.mailbox")}
                            </Button>
                        </div>
                        {selected.statusNote ? <p className="border-b border-border px-3 py-2 text-xs text-muted-foreground">{selected.statusNote}</p> : null}
                        <ScrollArea className="min-h-0 flex-1">
                            <div className="space-y-3 p-3 text-xs">
                                {transcript.flatMap((turn) => turn.role === "assistant"
                                    ? turn.blocks.map((block, index) => {
                                        if (block.type === "tool" && block.data.kind === "agent.team") {
                                            const endReason = block.endReason ?? (selected.activity === "running" ? null : "terminated");
                                            return <ToolCallBlock key={`${turn.id}:${index}`} toolName={block.toolName} data={block.data} endReason={endReason} />;
                                        }
                                        return block.type === "text" && block.text
                                            ? <p key={`${turn.id}:${index}`} className="whitespace-pre-wrap break-words">{block.text}</p> : null;
                                    }) : <p key={turn.id} className="whitespace-pre-wrap break-words">{turn.text}</p>)}
                            </div>
                        </ScrollArea>
                    </div>
                ) : null}
            </Tabs.Content>
            <Tabs.Content value="sharedboard" className="flex min-h-0 flex-1 flex-col data-[state=inactive]:hidden">
                <div className="flex flex-wrap gap-x-2 gap-y-0.5 border-b border-border px-3 py-2 text-xs text-muted-foreground">
                    <span>{t("rightSidebar.agentTeam.revision", { revision: sharedboard.revision })}</span>
                    {sharedboard.updatedBy ? <span className="truncate">{sharedboard.updatedBy.name}</span> : null}
                    {sharedboard.updatedAt ? <span>{time(sharedboard.updatedAt)}</span> : null}
                </div>
                <ScrollArea className="min-h-0 flex-1">
                    <pre className="whitespace-pre-wrap break-words p-3 text-xs">{sharedboard.content || t("rightSidebar.agentTeam.emptyBoard")}</pre>
                </ScrollArea>
            </Tabs.Content>
            <Tabs.Content value="mailbox" className="flex min-h-0 flex-1 flex-col data-[state=inactive]:hidden">
                {selected ? (
                    <div className="flex min-w-0 items-center justify-between gap-2 border-b border-border px-3 py-2 text-xs">
                        <span className="truncate">{selected.name}</span>
                        <Button variant="muted" size="compact" onClick={() => setAgentId(null)}>{t("rightSidebar.agentTeam.allAgents")}</Button>
                    </div>
                ) : null}
                <ScrollArea className="min-h-0 flex-1">
                    <div className="divide-y divide-border">
                        {mail.length === 0 ? <p className="p-3 text-xs text-muted-foreground">{t("rightSidebar.agentTeam.emptyMailbox")}</p> : null}
                        {[...mail].reverse().map((item) => (
                            <article key={item.id} className="space-y-1 p-3 text-xs">
                                <div className="flex min-w-0 items-center gap-1.5 font-medium">
                                    <span className="truncate" title={item.from.name}>{item.from.name}</span>
                                    <ArrowRight className="size-3 shrink-0 text-muted-foreground" aria-hidden="true" />
                                    <span className="truncate" title={item.to.name}>{item.to.name}</span>
                                </div>
                                <div className="flex flex-wrap gap-x-2 text-tiny text-muted-foreground">
                                    <time dateTime={new Date(item.sentAt).toISOString()}>{time(item.sentAt)}</time>
                                    <span>{t(item.deliveredAt ? "rightSidebar.agentTeam.delivered" : "rightSidebar.agentTeam.queued")}</span>
                                </div>
                                <p className="whitespace-pre-wrap break-words">{item.content}</p>
                            </article>
                        ))}
                    </div>
                </ScrollArea>
            </Tabs.Content>
        </Tabs.Root>
    );
}
