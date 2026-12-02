import { useEffect, useMemo, useRef, useState } from "react";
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
import { ContextMessage } from "./ContextMessage.tsx";
import { contextMessagesFor } from "./context-messages.ts";
import { PerspectiveCachePanel } from "./PerspectiveCachePanel.tsx";
import { PerspectiveContextPanel } from "./PerspectiveContextPanel.tsx";
import { PerspectivePerformancePanel } from "./PerspectivePerformancePanel.tsx";
import { PerspectiveTimingPanel } from "./PerspectiveTimingPanel.tsx";
import { perspectiveTimingFor } from "./perspective-timing.ts";

type ContextInspectorProps = {
    sessionId: string | null;
    providerContextRevision: number;
    contextUsage: JarvixContextUsage | null;
};

type LoadedContext = {
    sessionId: string;
    context: JarvixProviderContext;
};

export function ContextInspector({
    sessionId,
    providerContextRevision,
    contextUsage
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
            <ScrollArea
                className="min-h-0 flex-1"
                viewportClassName="[&>div]:!block"
            >
                <PerspectivePerformancePanel performance={context.performance} />
                <PerspectiveContextPanel
                    usage={contextUsage}
                    history={context.usageHistory ?? []}
                    breakdown={context.breakdown}
                />
                <PerspectiveCachePanel history={context.cacheHistory ?? []} />
                {timing ? <PerspectiveTimingPanel timing={timing} /> : null}
                <div
                    data-testid="context-inspector-messages"
                    className="flex flex-col"
                >
                    {entries.map((entry, index) => (
                        <ContextMessage
                            key={`${entry.kind}-${index}`}
                            entry={entry}
                        />
                    ))}
                </div>
            </ScrollArea>
        </section>
    );
}
