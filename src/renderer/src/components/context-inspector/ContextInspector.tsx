import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { JarvixContextUsage } from "../../../../protocol/context-usage.ts";
import {
    OBSERVATION_RANGES,
    OBSERVATION_RANGE_LIMITS,
    type JarvixObservationRange,
    type JarvixProviderContext
} from "../../../../protocol/provider-context.ts";
import { ScrollArea } from "@/components/ui/scroll-area";
import {
    Select,
    SelectContent,
    SelectItem,
    SelectTrigger,
    SelectValue
} from "../ui/select.tsx";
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
    const requestIdRef = useRef(0);
    const loadedSessionIdRef = useRef<string | null>(null);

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

        void window.jarvix.getProviderContext(requestedSessionId, observationRange)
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
    }, [observationRange, providerContextRevision, sessionId]);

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
                OBSERVATION_RANGE_LIMITS[observationRange]
            )
            : null,
        [context, observationRange]
    );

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
            <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-border bg-sidebar/45 px-3">
                <span className="text-tiny text-muted-foreground">
                    {t("rightSidebar.context.observationRange.label")}
                </span>
                <Select
                    value={observationRange}
                    onValueChange={(value) => {
                        setObservationRange(value as JarvixObservationRange);
                    }}
                >
                    <SelectTrigger
                        size="sm"
                        aria-label={t("rightSidebar.context.observationRange.label")}
                        className="h-7 gap-1 rounded-lg px-2 text-mini text-muted-foreground"
                    >
                        <SelectValue />
                    </SelectTrigger>
                    <SelectContent align="end" className="min-w-32">
                        {OBSERVATION_RANGES.map((range) => (
                            <SelectItem
                                key={range}
                                value={range}
                                className="py-1.5 text-mini"
                            >
                                {t(`rightSidebar.context.observationRange.options.${range}`)}
                            </SelectItem>
                        ))}
                    </SelectContent>
                </Select>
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
