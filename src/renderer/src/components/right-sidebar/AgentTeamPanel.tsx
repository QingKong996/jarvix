import { useCallback, useEffect, useEffectEvent, useMemo, useRef, useState, type CSSProperties } from "react";
import {
    Background, Controls, Handle, Position, ReactFlow, useReactFlow, useViewportStore,
    type BuiltInEdge, type Dimensions, type Node, type NodeProps, type OnNodesChange
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { Bot, Network, NotebookText } from "lucide-react";
import { Tabs } from "radix-ui";
import { cn } from "cn";
import { useTranslation } from "react-i18next";
import type { AgentTeam } from "../../../../protocol/agent-team.ts";
import type { JarvixSession } from "../../../../protocol/session.ts";
import { Markdown } from "../transcript/Markdown.tsx";
import { Button } from "../ui/button.tsx";
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from "../ui/resizable.tsx";
import { ScrollArea } from "../ui/scroll-area.tsx";
import {
    AGENT_ACTIVITY_DOT,
    AGENT_TASK_TONE,
    AgentTranscriptView
} from "./AgentTranscriptView.tsx";
import { buildAgentTranscriptItems } from "./agent-team-transcript.ts";

type TeamNode = Node<Pick<AgentTeam["root"], "name" | "activity"> & (
    | { role: "root"; memberIds: string[] }
    | { role: "member"; taskStatus: AgentTeam["members"][number]["taskStatus"] }
), "agent">;

type LoadedAgentSession = {
    agentId: string;
    session: JarvixSession | null;
};

const SIDE_BY_SIDE_MIN_WIDTH = 460;

function AgentNode({ data, selected }: NodeProps<TeamNode>) {
    const { t } = useTranslation();
    const isRoot = data.role === "root";
    const Icon = isRoot ? Network : Bot;
    const taskStatus = data.role === "member" ? data.taskStatus : undefined;
    const memberIds = data.role === "root" ? data.memberIds : [];
    const middle = (memberIds.length - 1) / 2;
    const handleSpacing = Math.min(14, 60 / Math.max(1, memberIds.length - 1));
    return (
        <div
            className={cn(
                "flex w-40 flex-col gap-1.5 rounded-xl border px-3 py-2 text-popover-foreground shadow-soft transition-colors",
                isRoot
                    ? "border-border-strong/80 bg-sidebar"
                    : "cursor-pointer border-border bg-popover hover:border-border-strong",
                selected && "border-foreground/45 ring-2 ring-ring/20"
            )}
        >
            {isRoot ? memberIds.map((memberId, index) => (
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
            <button
                type="button"
                aria-pressed={data.role === "member" ? selected : undefined}
                className="flex min-w-0 items-center gap-1.5 rounded text-left outline-none focus-visible:ring-1 focus-visible:ring-ring"
            >
                <Icon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span className="truncate text-xs font-medium text-foreground" title={data.name}>
                    {data.name}
                </span>
            </button>
            <div className="flex min-w-0 items-center gap-1.5 text-tiny text-muted-foreground">
                <span
                    className={cn(
                        "size-1.5 shrink-0 rounded-full",
                        AGENT_ACTIVITY_DOT[data.activity],
                        data.activity === "running" && "animate-pulse"
                    )}
                />
                <span className="shrink-0">{t(`rightSidebar.agentTeam.activity.${data.activity}`)}</span>
                {taskStatus ? (
                    <>
                        <span aria-hidden="true" className="opacity-50">·</span>
                        <span className={cn("truncate", AGENT_TASK_TONE[taskStatus])}>
                            {t(`rightSidebar.agentTeam.task.${taskStatus}`)}
                        </span>
                    </>
                ) : null}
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
    { id: "sharedboard", icon: NotebookText }
] as const;

export function AgentTeamPanel({ sessionId }: { sessionId: string | null }) {
    const { t, i18n } = useTranslation();
    const [team, setTeam] = useState<AgentTeam | null>();
    const [teamError, setTeamError] = useState(false);
    const [agentId, setAgentId] = useState<string | null>(null);
    const [loadedSession, setLoadedSession] = useState<LoadedAgentSession | null>(null);
    const [section, setSection] = useState("overview");
    const [overviewWidth, setOverviewWidth] = useState(0);
    const overviewRef = useRef<HTMLDivElement>(null);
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
    const activeSession = loadedSession && loadedSession.agentId === selectedId ? loadedSession.session : null;
    const loadingTranscript = Boolean(selectedId) && loadedSession?.agentId !== selectedId;
    const unknownAgent = t("tools.agentTeam.unknownAgent");
    const transcriptItems = useMemo(
        () => team && selectedId ? buildAgentTranscriptItems(activeSession, team, selectedId, unknownAgent) : [],
        [activeSession, selectedId, team, unknownAgent]
    );

    useEffect(() => {
        const ids = new Set(graphKey ? graphKey.split(":") : []);
        setNodeMeasurements((current) => [...current.keys()].every((id) => ids.has(id))
            ? current : new Map([...current].filter(([id]) => ids.has(id))));
    }, [graphKey]);

    const hasTeam = Boolean(team);

    useEffect(() => {
        const element = overviewRef.current;
        if (!hasTeam || !element || typeof ResizeObserver !== "function") {
            return;
        }
        const update = (): void => {
            const width = element.getBoundingClientRect().width;
            if (width > 0) {
                setOverviewWidth(width);
            }
        };
        update();
        const observer = new ResizeObserver(update);
        observer.observe(element);
        return () => observer.disconnect();
    }, [hasTeam]);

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
                    setLoadedSession({ agentId: selectedId, session: snapshot });
                }
            }).catch(() => {
                if (!cancelled && request === revision) {
                    setLoadedSession({ agentId: selectedId, session: null });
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
            <div
                data-testid="agent-team-panel"
                className="flex flex-1 flex-col items-center justify-center gap-2.5 bg-background px-8 text-center"
            >
                <div className="rounded-xl border border-border/60 bg-surface-subtle p-3 text-muted-foreground">
                    <Network className="size-4" aria-hidden="true" />
                </div>
                <p className="text-xs text-muted-foreground">{t(`rightSidebar.agentTeam.${label}`)}</p>
            </div>
        );
    }

    const { members, root, sharedboard } = team;
    const memberIds = members.map((member) => member.id);
    const nodes: TeamNode[] = [{
        id: root.id,
        type: "agent",
        measured: nodeMeasurements.get(root.id),
        position: { x: 0, y: (members.length - 1) * 44 },
        data: { name: root.name, activity: root.activity, role: "root", memberIds }
    }, ...members.map((member, index): TeamNode => ({
        id: member.id,
        type: "agent",
        measured: nodeMeasurements.get(member.id),
        position: { x: 228, y: index * 88 },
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
    const splitOrientation = overviewWidth > 0 && overviewWidth < SIDE_BY_SIDE_MIN_WIDTH
        ? "vertical"
        : "horizontal";
    const sectionCounts: Record<(typeof sections)[number]["id"], number | null> = {
        overview: members.length,
        sharedboard: sharedboard.revision > 0 ? sharedboard.revision : null
    };
    const formatTime = (timestamp: number): string => new Date(timestamp).toLocaleString(i18n.language, {
        dateStyle: "short",
        timeStyle: "short"
    });

    return (
        <Tabs.Root
            value={section}
            onValueChange={setSection}
            data-testid="agent-team-panel"
            className="flex min-h-0 flex-1 flex-col bg-background"
        >
            <Tabs.List
                aria-label={t("rightSidebar.tabs.agents")}
                className="flex shrink-0 gap-1 border-b border-border bg-sidebar/45 px-2.5 py-2"
            >
                {sections.map(({ id, icon: Icon }) => {
                    const count = sectionCounts[id];
                    return (
                        <Tabs.Trigger key={id} value={id} asChild>
                            <Button
                                variant={section === id ? "secondary" : "muted"}
                                size="compact"
                                className="min-w-0 flex-1"
                                title={t(`rightSidebar.agentTeam.${id}`)}
                            >
                                <Icon aria-hidden="true" />
                                <span className="truncate">{t(`rightSidebar.agentTeam.${id}`)}</span>
                                {count !== null && count > 0 ? (
                                    <span
                                        aria-hidden="true"
                                        className="shrink-0 text-tiny tabular-nums text-muted-foreground"
                                    >
                                        {id === "sharedboard" ? `v${count}` : count}
                                    </span>
                                ) : null}
                            </Button>
                        </Tabs.Trigger>
                    );
                })}
            </Tabs.List>

            <Tabs.Content
                value="overview"
                className="flex min-h-0 flex-1 flex-col data-[state=inactive]:hidden"
            >
                <div
                    ref={overviewRef}
                    data-slot="agent-team-overview"
                    data-layout={splitOrientation}
                    className="flex min-h-0 flex-1"
                >
                    <ResizablePanelGroup orientation={splitOrientation} className="min-h-0 min-w-0 flex-1">
                        <ResizablePanel
                            id="agent-team-graph"
                            minSize="28%"
                            className="flex min-h-0 min-w-0 flex-col overflow-hidden"
                        >
                            <div className="min-h-36 min-w-0 flex-1 bg-background">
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
                                        const nextId = node.id === root.id || node.id === selectedId ? null : node.id;
                                        setAgentId(nextId);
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
                        </ResizablePanel>

                        {selected ? (
                            <>
                                <ResizableHandle />
                                <ResizablePanel
                                    id="agent-team-detail"
                                    defaultSize="58%"
                                    minSize="34%"
                                    maxSize="72%"
                                    className="flex min-h-0 min-w-0 flex-col overflow-hidden"
                                >
                                    <AgentTranscriptView
                                        member={selected}
                                        items={transcriptItems}
                                        loading={loadingTranscript}
                                        formatTime={formatTime}
                                        onClose={() => setAgentId(null)}
                                    />
                                </ResizablePanel>
                            </>
                        ) : null}
                    </ResizablePanelGroup>
                </div>
            </Tabs.Content>

            <Tabs.Content
                value="sharedboard"
                className="flex min-h-0 flex-1 flex-col data-[state=inactive]:hidden"
            >
                <header className="flex shrink-0 flex-wrap items-center gap-x-2.5 gap-y-1 border-b border-border bg-sidebar/45 px-3.5 py-2 text-mini text-muted-foreground">
                    <span className="rounded-md border border-border bg-background px-1.5 py-0.5 font-mono text-tiny text-foreground">
                        {t("rightSidebar.agentTeam.revision", { revision: sharedboard.revision })}
                    </span>
                    {sharedboard.updatedBy ? (
                        <span className="truncate font-medium text-foreground/85">
                            {sharedboard.updatedBy.name}
                        </span>
                    ) : null}
                    {sharedboard.updatedAt ? (
                        <time
                            dateTime={new Date(sharedboard.updatedAt).toISOString()}
                            className="ml-auto tabular-nums text-tiny"
                        >
                            {formatTime(sharedboard.updatedAt)}
                        </time>
                    ) : null}
                </header>
                {sharedboard.content.trim() ? (
                    <ScrollArea className="min-h-0 flex-1 bg-background">
                        <div className="p-4">
                            <Markdown text={sharedboard.content} className="text-xs leading-6" />
                        </div>
                    </ScrollArea>
                ) : (
                    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2.5 px-8 text-center">
                        <div className="rounded-xl border border-border/60 bg-surface-subtle p-3 text-muted-foreground">
                            <NotebookText className="size-4" aria-hidden="true" />
                        </div>
                        <p className="text-xs text-muted-foreground">
                            {t("rightSidebar.agentTeam.emptyBoard")}
                        </p>
                    </div>
                )}
            </Tabs.Content>
        </Tabs.Root>
    );
}
