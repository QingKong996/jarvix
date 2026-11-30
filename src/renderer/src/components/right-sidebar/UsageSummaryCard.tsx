import type { CSSProperties, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { UsageSummary } from "./usage-analytics.ts";
import {
    formatCompact,
    formatCost,
    formatInteger,
    formatPercent,
    formatSeconds
} from "./usage-format.ts";

export function UsageSummaryCard({
    summary,
    locale
}: {
    summary: UsageSummary;
    locale: string;
}) {
    const { t } = useTranslation();
    const speedValue = summary.averageTokensPerSecond
        ? formatCompact(summary.averageTokensPerSecond, locale)
        : "0";
    return (
        <section className="overflow-hidden rounded-xl border border-border bg-card">
            <div className="grid grid-cols-2">
                <div className="flex min-w-0 flex-col border-r border-border">
                    <SummaryCell
                        label={t("rightSidebar.usage.summary.tokens")}
                        value={formatCompact(summary.totalTokens, locale)}
                        className="border-b border-border"
                    >
                        {t("rightSidebar.usage.summary.tokenBreakdown", {
                            input: formatCompact(summary.inputTokens, locale),
                            output: formatCompact(summary.outputTokens, locale),
                            cache: formatCompact(summary.cacheTokens, locale)
                        })}
                    </SummaryCell>
                    <SummaryCell
                        label={t("rightSidebar.usage.summary.cost")}
                        value={formatCost(summary.costUsd, locale)}
                        className="border-b border-border"
                    >
                        {t("rightSidebar.usage.activePrice")}
                    </SummaryCell>
                    <SummaryCell
                        label={t("rightSidebar.usage.summary.outputSpeed")}
                        value={(
                            <span className="flex items-baseline gap-1">
                                {speedValue}
                                <span className="text-tiny font-normal text-muted-foreground">
                                    {t("rightSidebar.usage.summary.tokensPerSecond")}
                                </span>
                            </span>
                        )}
                    >
                        <span className="flex flex-wrap gap-x-2 gap-y-0.5">
                            <span>
                                {summary.speedSamples > 0
                                    ? t("rightSidebar.usage.summary.timedSamples", {
                                        count: summary.speedSamples
                                    })
                                    : t("rightSidebar.usage.summary.noTiming")}
                            </span>
                            {summary.ttftSamples > 0 ? (
                                <span>
                                    {t("rightSidebar.usage.summary.ttft", {
                                        value: formatSeconds(
                                            summary.averageTtftMs,
                                            locale
                                        ),
                                        count: summary.ttftSamples
                                    })}
                                </span>
                            ) : null}
                        </span>
                    </SummaryCell>
                </div>

                <div className="flex min-w-0 flex-col">
                    <SummaryCell
                        label={t("rightSidebar.usage.summary.requests")}
                        value={formatInteger(summary.requests, locale)}
                        className="flex-1 border-b border-border"
                    >
                        <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
                            <span className="text-destructive">
                                {t("rightSidebar.usage.summary.failed", {
                                    count: summary.failed
                                })}
                            </span>
                            <span className="text-success">
                                {t("rightSidebar.usage.summary.successRate", {
                                    rate: formatPercent(
                                        summary.successRate,
                                        locale
                                    )
                                })}
                            </span>
                        </span>
                        <span className="mt-1 flex flex-wrap gap-x-2 gap-y-0.5">
                            <span>
                                {t("rightSidebar.usage.summary.retried", {
                                    count: summary.retried
                                })}
                            </span>
                            <span>
                                {t("rightSidebar.usage.summary.cancelled", {
                                    count: summary.cancelled
                                })}
                            </span>
                        </span>
                        <span className="mt-2 flex flex-wrap gap-x-2 gap-y-0.5 border-t border-border pt-2">
                            <span>
                                {t("rightSidebar.usage.summary.responseChars", {
                                    text: formatCompact(summary.textChars, locale),
                                    thinking: formatCompact(
                                        summary.thinkingChars,
                                        locale
                                    )
                                })}
                            </span>
                            <span>
                                {t("rightSidebar.usage.summary.charRate", {
                                    value: formatCompact(
                                        summary.averageCharsPerSecond,
                                        locale
                                    )
                                })}
                            </span>
                        </span>
                    </SummaryCell>
                    <SummaryCell
                        label={t("rightSidebar.usage.summary.cacheHitRate")}
                        value={formatPercent(summary.cacheHitRate, locale)}
                    >
                        <span className="mt-1 block h-1.5 overflow-hidden rounded-full bg-surface-subtle">
                            <span
                                className="usage-bar-width block h-full rounded-full bg-success transition-width"
                                style={{
                                    "--usage-bar-width": `${Math.min(100, summary.cacheHitRate * 100)}%`
                                } as CSSProperties}
                            />
                        </span>
                    </SummaryCell>
                </div>
            </div>
        </section>
    );
}

function SummaryCell({
    label,
    value,
    className,
    children
}: {
    label: string;
    value: ReactNode;
    className?: string;
    children?: ReactNode;
}) {
    return (
        <div className={`min-w-0 px-3 py-2.5 ${className ?? ""}`}>
            <p className="text-tiny text-muted-foreground">{label}</p>
            <div className="mt-0.5 truncate text-xl font-semibold tracking-tight text-foreground tabular-nums">
                {value}
            </div>
            <div className="mt-1 flex flex-col gap-0.5 text-tiny leading-relaxed text-muted-foreground">
                {children}
            </div>
        </div>
    );
}
