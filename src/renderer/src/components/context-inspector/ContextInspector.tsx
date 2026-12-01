import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { JarvixContextUsage } from "../../../../protocol/context-usage.ts";
import type { JarvixProviderContext } from "../../../../protocol/provider-context.ts";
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

        void window.jarvix.getProviderContext(requestedSessionId)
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
    }, [providerContextRevision, sessionId]);

    const context = loaded?.sessionId === sessionId
        ? loaded.context
        : null;
    const failed = failedSessionId !== null && failedSessionId === sessionId;
    const entries = useMemo(
        () => context ? contextMessagesFor(context) : [],
        [context]
    );
    const timing = useMemo(
        () => context ? perspectiveTimingFor(context.messages) : null,
        [context]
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
