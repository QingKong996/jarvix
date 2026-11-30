import { Pencil } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { UsageRequest } from "../../../../protocol/usage.ts";
import { Button } from "../ui/button.tsx";
import {
    usageModelKey,
    type UsageLabels
} from "./usage-analytics.ts";
import {
    formatCompact,
    formatCost,
    formatDuration,
    formatRequestTime,
    formatSeconds,
    outcomeDotClass,
    outcomeTextClass
} from "./usage-format.ts";

export function UsageRequestRow({
    request,
    locale,
    labels,
    editable,
    onEdit
}: {
    request: UsageRequest;
    locale: string;
    labels: UsageLabels;
    editable: boolean;
    onEdit: () => void;
}) {
    const { t } = useTranslation();
    const modelName = labels.modelNames.get(
        usageModelKey(request.provider, request.model)
    ) ?? (request.model || labels.unknownModel);
    const providerName = labels.providerNames.get(request.provider)
        ?? (request.provider || labels.unknownProvider);
    const sessionName = labels.sessionNames.get(request.sessionId)
        ?? (request.sessionId || labels.unknownAgent);
    const speed = request.generationMs > 0
        ? request.outputTokens / (request.generationMs / 1_000)
        : request.tokensPerSecond;
    return (
        <article className="px-3 py-2.5">
            <div className="flex min-w-0 items-start gap-2">
                <span className={`mt-1.5 size-1.5 shrink-0 rounded-full ${
                    outcomeDotClass(request.outcome)
                }`} />
                <div className="min-w-0 flex-1">
                    <div className="flex min-w-0 items-center gap-1.5">
                        <p className="truncate text-mini font-medium text-foreground">
                            {modelName}
                        </p>
                        <span className="shrink-0 rounded bg-surface-subtle px-1 py-0.5 text-micro text-muted-foreground">
                            {t(`rightSidebar.usage.kinds.${request.turnKind}`)}
                        </span>
                        {request.retries > 0 ? (
                            <span className="shrink-0 rounded bg-warning/10 px-1 py-0.5 text-micro text-warning">
                                {t("rightSidebar.usage.retryCount", {
                                    count: request.retries
                                })}
                            </span>
                        ) : null}
                    </div>
                    <p className="mt-0.5 truncate text-micro text-muted-foreground">
                        {providerName}
                        <span aria-hidden="true"> · </span>
                        {sessionName}
                    </p>
                </div>
                <div className="flex shrink-0 items-start gap-1">
                    <div className="text-right">
                        <p className="text-mini font-medium tabular-nums text-foreground">
                            {formatCost(request.costUsd, locale)}
                        </p>
                        <p className="mt-0.5 text-micro tabular-nums text-muted-foreground">
                            {formatRequestTime(request.startedAtMs, locale)}
                        </p>
                    </div>
                    {editable ? (
                        <Button
                            type="button"
                            variant="muted"
                            size="icon-xs"
                            aria-label={t("rightSidebar.usage.editPrice")}
                            title={t("rightSidebar.usage.editPrice")}
                            onClick={onEdit}
                            className="-mt-1 -mr-1"
                        >
                            <Pencil />
                        </Button>
                    ) : null}
                </div>
            </div>
            <div className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1 pl-3.5 text-micro text-muted-foreground">
                <span className={outcomeTextClass(request.outcome)}>
                    {t(`rightSidebar.usage.outcomes.${request.outcome}`)}
                </span>
                <span>
                    {t("rightSidebar.usage.requestTokens", {
                        input: formatCompact(request.inputTokens, locale),
                        output: formatCompact(request.outputTokens, locale),
                        cache: formatCompact(
                            request.cacheReadTokens + request.cacheWriteTokens,
                            locale
                        )
                    })}
                </span>
                {speed > 0 ? (
                    <span>
                        {t("rightSidebar.usage.summary.speed", {
                            value: formatCompact(speed, locale)
                        })}
                    </span>
                ) : null}
                {request.ttftMs > 0 ? (
                    <span>
                        {t("rightSidebar.usage.summary.firstToken", {
                            value: formatSeconds(request.ttftMs, locale)
                        })}
                    </span>
                ) : null}
                <span>
                    {formatDuration(request.durationMs, locale)}
                </span>
                {request.httpAttempts > 1 ? (
                    <span>
                        {t("rightSidebar.usage.attemptCount", {
                            count: request.httpAttempts
                        })}
                    </span>
                ) : null}
                {request.errorCode ? (
                    <span className="text-destructive">
                        {request.errorCode}
                    </span>
                ) : null}
            </div>
        </article>
    );
}
