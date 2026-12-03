import { Activity } from "lucide-react";
import { useTranslation } from "react-i18next";
import { CartesianGrid, Line, LineChart, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import type {
    JarvixSessionPerformance,
    JarvixSessionPerformancePoint
} from "../../../../protocol/provider-context.ts";
import { formatDuration, formatInteger, formatPercent } from "../right-sidebar/usage-format.ts";
import { useChartVisible } from "./chart-reveal.tsx";

type PerformanceMetric = "tokensPerSecond" | "successRate" | "ttftMs";

const TREND_COLORS: Record<PerformanceMetric, string> = {
    tokensPerSecond: "var(--timing-output)",
    successRate: "var(--success)",
    ttftMs: "var(--timing-thinking)"
};

export function PerspectivePerformancePanel({
    performance
}: {
    performance?: JarvixSessionPerformance;
}) {
    const { t, i18n } = useTranslation();
    const locale = i18n.language;
    const number = new Intl.NumberFormat(locale, { maximumFractionDigits: 2 });
    const formatTps = (value: number): string => number.format(value);
    const formatLatency = (value: number): string => formatDuration(value, locale);
    const unavailable = t("rightSidebar.context.performance.unavailable");
    const requests = performance?.requests ?? 0;
    const completed = performance?.completed ?? 0;
    const latestTps = performance?.latestTokensPerSecond ?? null;
    const averageTps = performance?.averageTokensPerSecond ?? null;
    const latestTtft = performance?.latestTtftMs ?? null;
    const averageTtft = performance?.averageTtftMs ?? null;
    const metrics = [
        {
            key: "tokensPerSecond",
            label: t("rightSidebar.context.performance.tps"),
            value: latestTps === null ? unavailable : formatTps(latestTps),
            detail: averageTps === null ? null : t("rightSidebar.context.performance.average", {
                value: formatTps(averageTps)
            }),
            format: formatTps
        },
        {
            key: "successRate",
            label: t("rightSidebar.context.performance.successRate"),
            value: requests === 0 ? unavailable : formatPercent(completed / requests, locale),
            detail: requests === 0 ? null : `${formatInteger(completed, locale)} / ${formatInteger(requests, locale)}`,
            format: (value: number) => formatPercent(value, locale)
        },
        {
            key: "ttftMs",
            label: t("rightSidebar.context.performance.firstToken"),
            value: latestTtft === null ? unavailable : formatLatency(latestTtft),
            detail: averageTtft === null ? null : t("rightSidebar.context.performance.average", {
                value: formatLatency(averageTtft)
            }),
            format: formatLatency
        }
    ] as const;
    const history = performance?.history ?? [];

    return (
        <section
            aria-label={t("rightSidebar.context.performance.title")}
            data-testid="perspective-performance"
            className="shrink-0 border-b border-border bg-sidebar/45 px-3 py-2.5"
        >
            <div className="flex items-center gap-1.5 text-foreground">
                <Activity aria-hidden="true" className="size-3.5 shrink-0 text-muted-foreground" />
                <h3 className="text-mini font-medium">
                    {t("rightSidebar.context.performance.title")}
                </h3>
            </div>
            <dl className="mt-2 grid grid-cols-3 gap-2">
                {metrics.map(({ key, label, value, detail }) => (
                    <div key={key} className="min-w-0">
                        <dt className="text-tiny text-muted-foreground">{label}</dt>
                        <dd className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">{value}</dd>
                        {detail === null ? null : (
                            <dd className="text-tiny tabular-nums text-muted-foreground">{detail}</dd>
                        )}
                    </div>
                ))}
            </dl>
            {history.length > 0 ? (
                <div className="mt-3 grid gap-2">
                    {metrics.map(({ key, label, format }, index) => (
                        <PerformanceTrend
                            key={key}
                            metric={key}
                            label={label}
                            history={history}
                            format={format}
                            slot={index}
                        />
                    ))}
                </div>
            ) : (
                <p className="mt-2 text-tiny text-muted-foreground">
                    {t("rightSidebar.context.performance.emptyTrend")}
                </p>
            )}
        </section>
    );
}

type PerformanceTrendProps = {
    metric: PerformanceMetric;
    label: string;
    history: readonly JarvixSessionPerformancePoint[];
    format: (value: number) => string;
    slot: number;
};

const AXIS_TICK = { fill: "var(--muted-foreground)", fontSize: 9 };

function PerformanceTrend({ metric, label, history, format, slot }: PerformanceTrendProps) {
    const { t, i18n } = useTranslation();
    const title = metric === "successRate"
        ? t("rightSidebar.context.performance.cumulativeSuccessRateTrend")
        : t("rightSidebar.context.performance.trend", { metric: label });
    const color = TREND_COLORS[metric];
    const hasData = history.some((point) => point[metric] !== null);
    const visible = useChartVisible(slot);

    return (
        <figure aria-label={title} className="min-w-0">
            <figcaption className="text-tiny font-medium text-muted-foreground">{title}</figcaption>
            {hasData ? (
                <div className="h-20 w-full">
                    {visible ? (
                        <ResponsiveContainer width="100%" height="100%">
                            <LineChart
                                data={history}
                                margin={{ top: 7, right: 8, bottom: 0, left: 0 }}
                            >
                                <CartesianGrid vertical={false} stroke="var(--border)" />
                                <XAxis
                                    dataKey="step"
                                    height={18}
                                    axisLine={false}
                                    tickLine={false}
                                    interval="preserveStartEnd"
                                    minTickGap={16}
                                    tick={AXIS_TICK}
                                    tickFormatter={(value: number) => `#${value}`}
                                />
                                <YAxis
                                    width={42}
                                    tickCount={3}
                                    axisLine={false}
                                    tickLine={false}
                                    domain={metric === "successRate" ? [0, 1] : [0, "auto"]}
                                    ticks={metric === "successRate" ? [0, 0.5, 1] : undefined}
                                    tick={AXIS_TICK}
                                    tickFormatter={format}
                                />
                                <Tooltip
                                    cursor={{ stroke: "var(--border-strong)" }}
                                    filterNull={false}
                                    contentStyle={{
                                        background: "var(--popover)",
                                        borderColor: "var(--border-strong)",
                                        borderRadius: 8,
                                        fontSize: 11
                                    }}
                                    labelStyle={{ color: "var(--muted-foreground)" }}
                                    itemStyle={{ color: "var(--foreground)" }}
                                    labelFormatter={(step, payload) => {
                                        const point = payload[0]?.payload as
                                            | JarvixSessionPerformancePoint
                                            | undefined;
                                        const request = t(
                                            "rightSidebar.context.performance.request",
                                            { step }
                                        );
                                        return point
                                            ? `${request} · ${new Date(point.atMs).toLocaleTimeString(i18n.language)}`
                                            : request;
                                    }}
                                    formatter={(value) => typeof value === "number"
                                        ? format(value)
                                        : t("rightSidebar.context.performance.unavailable")}
                                />
                                <Line
                                    name={label}
                                    dataKey={metric}
                                    type={metric === "successRate" ? "stepAfter" : "linear"}
                                    stroke={color}
                                    strokeWidth={1.6}
                                    dot={history.length > 60
                                        ? false
                                        : {
                                            r: history.length > 20 ? 1.25 : 2,
                                            fill: color,
                                            strokeWidth: 0
                                        }}
                                    activeDot={{ r: 3, strokeWidth: 0 }}
                                    connectNulls={false}
                                    isAnimationActive={false}
                                />
                            </LineChart>
                        </ResponsiveContainer>
                    ) : (
                        <div className="h-full w-full animate-pulse rounded-md bg-surface-subtle" />
                    )}
                </div>
            ) : (
                <p className="py-2 text-tiny text-muted-foreground">
                    {t("rightSidebar.context.performance.emptyTrend")}
                </p>
            )}
        </figure>
    );
}
