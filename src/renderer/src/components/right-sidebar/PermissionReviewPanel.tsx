import { useMemo } from "react";
import {
    AlertTriangle,
    CheckCircle2,
    LoaderCircle,
    ShieldCheck,
    XCircle
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { ScrollArea } from "@/components/ui/scroll-area";
import {
    summarizePermissionReviews,
    usePermissionReviews,
    type PermissionReviewEntry
} from "../../permission-reviews/store.ts";

type PermissionReviewPanelProps = {
    sessionId: string | null;
};

export function PermissionReviewPanel({
    sessionId
}: PermissionReviewPanelProps) {
    const { t, i18n } = useTranslation();
    const reviews = usePermissionReviews(sessionId);
    const summary = useMemo(
        () => summarizePermissionReviews(reviews),
        [reviews]
    );

    return (
        <section
            data-testid="permission-review-panel"
            className="flex h-full min-h-0 flex-col bg-background"
        >
            <header className="shrink-0 border-b border-border bg-sidebar/45 px-3 py-2.5">
                <div className="flex min-w-0 items-center gap-2">
                    <p className="min-w-0 flex-1 truncate text-mini text-muted-foreground">
                        <span className="text-foreground">
                            {t("rightSidebar.reviews.breadcrumb.observe")}
                        </span>
                        <span aria-hidden="true"> / </span>
                        {t("rightSidebar.reviews.breadcrumb.review")}
                    </p>
                    <span className="shrink-0 text-sm font-semibold tabular-nums text-foreground">
                        {formatInteger(summary.total, i18n.language)}
                    </span>
                </div>

                <div className="mt-2 grid grid-cols-4 gap-1.5">
                    <SummaryCount
                        label={t("rightSidebar.reviews.summary.approved")}
                        value={summary.approved}
                        tone="text-success"
                    />
                    <SummaryCount
                        label={t("rightSidebar.reviews.summary.denied")}
                        value={summary.denied}
                        tone="text-destructive"
                    />
                    <SummaryCount
                        label={t("rightSidebar.reviews.summary.failed")}
                        value={summary.failed}
                        tone="text-warning"
                    />
                    <SummaryCount
                        label={t("rightSidebar.reviews.summary.reviewing")}
                        value={summary.reviewing}
                        tone="text-foreground"
                    />
                </div>

                {summary.total > 0 ? (
                    <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-tiny text-muted-foreground">
                        <span>
                            {t("rightSidebar.reviews.approvalRate", {
                                value: formatPercent(
                                    summary.approvalRate,
                                    i18n.language
                                )
                            })}
                        </span>
                        {summary.averageDurationMs === null ? null : (
                            <span>
                                {t("rightSidebar.reviews.averageDuration", {
                                    value: formatDuration(
                                        summary.averageDurationMs,
                                        i18n.language
                                    )
                                })}
                            </span>
                        )}
                    </div>
                ) : null}
            </header>

            {reviews.length === 0 ? (
                <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2.5 px-8 text-center">
                    <div className="rounded-xl border border-border/60 bg-surface-subtle p-3 text-muted-foreground">
                        <ShieldCheck className="size-4" />
                    </div>
                    <p className="text-xs text-muted-foreground">
                        {t("rightSidebar.reviews.empty")}
                    </p>
                </div>
            ) : (
                <ScrollArea className="min-h-0 flex-1 bg-background">
                    <div className="flex flex-col gap-2 p-3">
                        {reviews.map((review) => (
                            <ReviewItem
                                key={review.id}
                                review={review}
                                locale={i18n.language}
                            />
                        ))}
                    </div>
                </ScrollArea>
            )}
        </section>
    );
}

function SummaryCount({
    label,
    value,
    tone
}: {
    label: string;
    value: number;
    tone: string;
}) {
    return (
        <div className="min-w-0 rounded-lg border border-border/70 bg-surface-subtle px-2 py-1.5">
            <p className="truncate text-micro text-muted-foreground">
                {label}
            </p>
            <p className={cn(
                "mt-0.5 text-lg font-semibold tabular-nums",
                tone
            )}>
                {value}
            </p>
        </div>
    );
}

function ReviewItem({
    review,
    locale
}: {
    review: PermissionReviewEntry;
    locale: string;
}) {
    const { t } = useTranslation();
    const reviewing = review.outcome === "reviewing";

    return (
        <article
            data-testid={`permission-review-${review.id}`}
            className="overflow-hidden rounded-xl border border-border/75 bg-surface-subtle p-2.5"
        >
            <div className="flex min-w-0 items-start gap-2">
                <ReviewStatusIcon outcome={review.outcome} />
                <div className="min-w-0 flex-1">
                    <div className="flex min-w-0 items-center gap-1.5">
                        <code className="min-w-0 flex-1 truncate font-mono text-mini text-foreground">
                            {review.toolName}
                        </code>
                        <span className={cn(
                            "shrink-0 text-micro font-medium",
                            outcomeTextClass(review.outcome)
                        )}>
                            {t(`rightSidebar.reviews.status.${review.outcome}`)}
                        </span>
                    </div>
                    <p className="mt-0.5 truncate text-micro text-muted-foreground">
                        {review.model || t("rightSidebar.reviews.unknownModel")}
                        {review.source ? (
                            <>
                                <span aria-hidden="true"> · </span>
                                {t(`rightSidebar.reviews.sources.${review.source}`)}
                            </>
                        ) : null}
                    </p>
                    {review.arguments && Object.keys(review.arguments).length > 0 ? (
                        <dl
                            data-testid="permission-review-arguments"
                            className="mt-2 flex max-h-40 flex-col gap-1 overflow-y-auto rounded-lg border border-border/60 bg-background/50 px-2 py-1.5 font-mono text-micro leading-relaxed"
                        >
                            {Object.entries(review.arguments).map(([key, value]) => (
                                <div key={key} className="flex min-w-0 gap-1.5">
                                    <dt className="shrink-0 text-muted-foreground">{key}</dt>
                                    <dd className="min-w-0 flex-1 wrap-anywhere whitespace-pre-wrap text-foreground/90">
                                        {formatArgument(value)}
                                    </dd>
                                </div>
                            ))}
                        </dl>
                    ) : null}
                </div>
            </div>

            {review.reason ? (
                <p className="mt-2 text-mini leading-relaxed break-words whitespace-pre-wrap text-muted-foreground">
                    {review.reason}
                </p>
            ) : null}

            <div className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-micro text-muted-foreground">
                <span>{formatTime(review.startedAt, locale)}</span>
                {review.durationMs === undefined ? null : (
                    <span>{formatDuration(review.durationMs, locale)}</span>
                )}
                {review.confidence === undefined ? null : (
                    <span>
                        {t("rightSidebar.reviews.confidence", {
                            value: review.confidence.toFixed(2)
                        })}
                    </span>
                )}
                {reviewing ? (
                    <LoaderCircle className="size-3 animate-spin" />
                ) : null}
            </div>
        </article>
    );
}

function ReviewStatusIcon({
    outcome
}: {
    outcome: PermissionReviewEntry["outcome"];
}) {
    const className = cn("mt-0.5 size-3.5 shrink-0", outcomeTextClass(outcome));
    switch (outcome) {
        case "approved":
            return <CheckCircle2 aria-hidden="true" className={className} />;
        case "denied":
            return <XCircle aria-hidden="true" className={className} />;
        case "failed":
            return <AlertTriangle aria-hidden="true" className={className} />;
        case "reviewing":
            return <LoaderCircle aria-hidden="true" className={cn(
                className,
                "animate-spin"
            )} />;
    }
}

function outcomeTextClass(outcome: PermissionReviewEntry["outcome"]): string {
    switch (outcome) {
        case "approved":
            return "text-success";
        case "denied":
            return "text-destructive";
        case "failed":
            return "text-warning";
        case "reviewing":
            return "text-muted-foreground";
    }
}

function formatInteger(value: number, locale: string): string {
    return new Intl.NumberFormat(locale).format(value);
}

function formatPercent(value: number, locale: string): string {
    return new Intl.NumberFormat(locale, {
        style: "percent",
        maximumFractionDigits: 0
    }).format(value);
}

function formatDuration(ms: number, locale: string): string {
    if (ms < 1_000) {
        return `${new Intl.NumberFormat(locale, {
            maximumFractionDigits: 0
        }).format(ms)} ms`;
    }
    return `${new Intl.NumberFormat(locale, {
        maximumFractionDigits: 1
    }).format(ms / 1_000)} s`;
}

function formatTime(ms: number, locale: string): string {
    return new Intl.DateTimeFormat(locale, {
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit"
    }).format(new Date(ms));
}

function formatArgument(value: unknown): string {
    if (typeof value === "string") {
        return value;
    }
    if (value === undefined || value === null) {
        return "";
    }
    try {
        return JSON.stringify(value) ?? "";
    } catch {
        return String(value);
    }
}
