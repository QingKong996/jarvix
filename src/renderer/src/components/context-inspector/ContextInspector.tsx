import {
    memo,
    useEffect,
    useMemo,
    useRef,
    useState,
    type CSSProperties
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { SlidersHorizontal } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { JarvixContextUsage } from "../../../../protocol/context-usage.ts";
import {
    OBSERVATION_RANGES,
    OBSERVATION_RANGE_LIMITS,
    type JarvixObservationRange,
    type JarvixProviderContext
} from "../../../../protocol/provider-context.ts";
import { ScrollArea } from "@/components/ui/scroll-area";
import { ChartRevealProvider } from "./chart-reveal.tsx";
import { ContextMessage } from "./ContextMessage.tsx";
import {
    contextMessagesFor,
    type ContextMessageEntry
} from "./context-messages.ts";
import { PerspectiveCachePanel } from "./PerspectiveCachePanel.tsx";
import { PerspectiveContextPanel } from "./PerspectiveContextPanel.tsx";
import { PerspectivePerformancePanel } from "./PerspectivePerformancePanel.tsx";
import { PerspectiveTimingPanel } from "./PerspectiveTimingPanel.tsx";
import { perspectiveTimingFor } from "./perspective-timing.ts";

type ContextInspectorProps = {
    sessionId: string | null;
    providerContextRevision: number;
    contextUsage: JarvixContextUsage | null;
    deferCharts?: boolean;
};

type LoadedContext = {
    sessionId: string;
    context: JarvixProviderContext;
};

type ContextRow =
    | { key: "performance"; kind: "performance" }
    | { key: "context"; kind: "context" }
    | { key: "cache"; kind: "cache" }
    | { key: "timing"; kind: "timing" }
    | { key: string; kind: "message"; entry: ContextMessageEntry };

const VIRTUALIZATION_ENABLED = typeof window !== "undefined"
    && typeof window.ResizeObserver === "function";

function estimateRowSize(row: ContextRow): number {
    switch (row.kind) {
        case "performance":
            return 340;
        case "context":
            return 280;
        case "cache":
            return 220;
        case "timing":
            return 260;
        case "message":
            return 40;
    }
}

const ContextRowView = memo(function ContextRowView({
    row,
    context,
    contextUsage,
    timing
}: {
    row: ContextRow;
    context: JarvixProviderContext;
    contextUsage: JarvixContextUsage | null;
    timing: ReturnType<typeof perspectiveTimingFor> | null;
}) {
    switch (row.kind) {
        case "performance":
            return <PerspectivePerformancePanel performance={context.performance} />;
        case "context":
            return (
                <PerspectiveContextPanel
                    usage={contextUsage}
                    history={context.usageHistory ?? []}
                    breakdown={context.breakdown}
                />
            );
        case "cache":
            return <PerspectiveCachePanel history={context.cacheHistory ?? []} />;
        case "timing":
            return timing ? <PerspectiveTimingPanel timing={timing} /> : null;
        case "message":
            return <ContextMessage entry={row.entry} />;
    }
});

function StaticContextRows({
    rows,
    context,
    contextUsage,
    timing
}: {
    rows: readonly ContextRow[];
    context: JarvixProviderContext;
    contextUsage: JarvixContextUsage | null;
    timing: ReturnType<typeof perspectiveTimingFor> | null;
}) {
    return (
        <div className="flex flex-col">
            {rows.map((row) => (
                <ContextRowView
                    key={row.key}
                    row={row}
                    context={context}
                    contextUsage={contextUsage}
                    timing={timing}
                />
            ))}
        </div>
    );
}

function VirtualizedContextRows({
    rows,
    context,
    contextUsage,
    timing,
    scrollElement
}: {
    rows: readonly ContextRow[];
    context: JarvixProviderContext;
    contextUsage: JarvixContextUsage | null;
    timing: ReturnType<typeof perspectiveTimingFor> | null;
    scrollElement: HTMLDivElement;
}) {
    const virtualizer = useVirtualizer({
        count: rows.length,
        getScrollElement: () => scrollElement,
        estimateSize: (index) => estimateRowSize(rows[index]!),
        getItemKey: (index) => rows[index]!.key,
        overscan: 0
    });

    return (
        <div
            className="context-inspector-total-height relative w-full overflow-anchor-none"
            style={{
                "--context-inspector-height": `${virtualizer.getTotalSize()}px`
            } as CSSProperties}
        >
            {virtualizer.getVirtualItems().map((virtualItem) => (
                <div
                    key={virtualItem.key}
                    ref={virtualizer.measureElement}
                    data-index={virtualItem.index}
                    className="context-inspector-row-offset absolute inset-x-0 top-0"
                    style={{
                        "--context-inspector-offset": `${virtualItem.start}px`
                    } as CSSProperties}
                >
                    <ContextRowView
                        row={rows[virtualItem.index]!}
                        context={context}
                        contextUsage={contextUsage}
                        timing={timing}
                    />
                </div>
            ))}
        </div>
    );
}

export function ContextInspector({
    sessionId,
    providerContextRevision,
    contextUsage,
    deferCharts = false
}: ContextInspectorProps) {
    const { t } = useTranslation();
    const [loaded, setLoaded] = useState<LoadedContext | null>(null);
    const [failedSessionId, setFailedSessionId] = useState<string | null>(null);
    const [observationRange, setObservationRange] = useState<JarvixObservationRange>(
        "recent100"
    );
    const [customLimit, setCustomLimit] = useState(
        OBSERVATION_RANGE_LIMITS.custom
    );
    const [customLimitInput, setCustomLimitInput] = useState(
        String(OBSERVATION_RANGE_LIMITS.custom)
    );
    const [scrollElement, setScrollElement] = useState<HTMLDivElement | null>(null);
    const requestIdRef = useRef(0);
    const loadedSessionIdRef = useRef<string | null>(null);
    const observationLimit = observationRange === "custom"
        ? customLimit
        : OBSERVATION_RANGE_LIMITS[observationRange];

    useEffect(() => {
        const requestId = requestIdRef.current + 1;
        requestIdRef.current = requestId;
        const sessionChanged = loadedSessionIdRef.current !== sessionId;
        loadedSessionIdRef.current = sessionId;
        if (sessionChanged) {
            setLoaded(null);
            setFailedSessionId(null);
        }
        if (!sessionId) {
            return;
        }
        const requestedSessionId = sessionId;

        void window.jarvix.getProviderContext(
            requestedSessionId,
            observationRange,
            observationLimit
        )
            .then((next) => {
                if (requestIdRef.current !== requestId) {
                    return;
                }
                setLoaded({
                    sessionId: requestedSessionId,
                    context: next
                });
                setFailedSessionId(null);
            })
            .catch(() => {
                if (requestIdRef.current !== requestId) {
                    return;
                }
                setLoaded(null);
                setFailedSessionId(requestedSessionId);
            });
    }, [observationLimit, observationRange, providerContextRevision, sessionId]);

    const context = loaded?.sessionId === sessionId
        ? loaded.context
        : null;
    const failed = failedSessionId !== null && failedSessionId === sessionId;
    const entries = useMemo(
        () => context ? contextMessagesFor(context) : [],
        [context]
    );
    const timing = useMemo(
        () => context
            ? perspectiveTimingFor(
                context.messages,
                observationLimit
            )
            : null,
        [context, observationLimit]
    );
    const rows = useMemo<ContextRow[]>(() => {
        const next: ContextRow[] = [
            { key: "performance", kind: "performance" },
            { key: "context", kind: "context" },
            { key: "cache", kind: "cache" }
        ];
        if (timing) {
            next.push({ key: "timing", kind: "timing" });
        }
        next.push(...entries.map((entry, index) => ({
            key: `message-${index}`,
            kind: "message" as const,
            entry
        })));
        return next;
    }, [entries, timing]);

    function commitCustomLimit(): void {
        const parsed = customLimitInput.trim().length > 0
            ? Number(customLimitInput)
            : Number.NaN;
        const next = Number.isFinite(parsed)
            ? Math.max(
                1,
                Math.min(
                    OBSERVATION_RANGE_LIMITS.all,
                    Math.round(parsed)
                )
            )
            : customLimit;
        setCustomLimit(next);
        setCustomLimitInput(String(next));
    }

    if (!context) {
        const title = failed
            ? t("rightSidebar.context.failedTitle")
            : sessionId
                ? t("rightSidebar.context.loadingTitle")
                : t("rightSidebar.context.emptyTitle");
        const description = failed
            ? t("rightSidebar.context.failedDescription")
            : sessionId
                ? t("rightSidebar.context.loadingDescription")
                : t("rightSidebar.context.emptyDescription");

        return (
            <div
                data-testid="context-inspector-empty"
                className="flex h-full items-center justify-center bg-background px-8 text-center"
            >
                <div className="flex max-w-64 flex-col gap-1.5">
                    <p className="text-sm font-medium text-foreground">
                        {title}
                    </p>
                    <p className="text-xs leading-relaxed text-muted-foreground">
                        {description}
                    </p>
                </div>
            </div>
        );
    }

    return (
        <section
            data-testid="context-inspector"
            className="flex h-full min-h-0 flex-col bg-background text-foreground"
        >
            <div
                role="group"
                aria-label={t("rightSidebar.context.observationRange.label")}
                className="flex shrink-0 flex-wrap items-center justify-end gap-1 px-3 pt-2"
            >
                <div className="inline-flex h-7 items-center rounded-lg bg-surface-subtle p-0.5">
                    {OBSERVATION_RANGES.map((range) => (
                        <button
                            key={range}
                            type="button"
                            aria-pressed={observationRange === range}
                            onClick={() => setObservationRange(range)}
                            className={[
                                "inline-flex h-6 items-center gap-1 rounded-md px-2.5 text-tiny font-medium transition-colors",
                                observationRange === range
                                    ? "bg-background text-foreground shadow-sm"
                                    : "text-muted-foreground hover:text-foreground"
                            ].join(" ")}
                        >
                            {range === "custom" ? (
                                <SlidersHorizontal className="size-3" />
                            ) : null}
                            {t(
                                `rightSidebar.context.observationRange.options.${range}`
                            )}
                        </button>
                    ))}
                </div>
                {observationRange === "custom" ? (
                    <label className="inline-flex h-7 items-center gap-1 rounded-lg bg-surface-subtle px-2 text-tiny text-muted-foreground outline-none focus-within:ring-2 focus-within:ring-ring/30">
                        <input
                            type="text"
                            inputMode="numeric"
                            pattern="[0-9]*"
                            aria-label={t(
                                "rightSidebar.context.observationRange.customLimit"
                            )}
                            value={customLimitInput}
                            onChange={(event) => {
                                setCustomLimitInput(
                                    event.target.value
                                        .replace(/\D/g, "")
                                        .slice(0, 4)
                                );
                            }}
                            onBlur={commitCustomLimit}
                            onKeyDown={(event) => {
                                if (event.key !== "Enter") {
                                    return;
                                }
                                event.preventDefault();
                                commitCustomLimit();
                                event.currentTarget.blur();
                            }}
                            className="h-6 w-9 appearance-none bg-transparent text-right tabular-nums text-foreground outline-none"
                        />
                        <span>
                            {t("rightSidebar.context.observationRange.unit")}
                        </span>
                    </label>
                ) : null}
            </div>
            <ChartRevealProvider deferred={deferCharts}>
                <ScrollArea
                    className="min-h-0 flex-1"
                    viewportClassName="[&>div]:!block"
                    viewportRef={setScrollElement}
                >
                    {VIRTUALIZATION_ENABLED ? (
                        scrollElement ? (
                            <VirtualizedContextRows
                                rows={rows}
                                context={context}
                                contextUsage={contextUsage}
                                timing={timing}
                                scrollElement={scrollElement}
                            />
                        ) : null
                    ) : (
                        <StaticContextRows
                            rows={rows}
                            context={context}
                            contextUsage={contextUsage}
                            timing={timing}
                        />
                    )}
                </ScrollArea>
            </ChartRevealProvider>
        </section>
    );
}
