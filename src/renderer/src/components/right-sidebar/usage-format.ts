import type { UsageRequest } from "../../../../protocol/usage.ts";
import {
    formatBucketTooltip,
    type UsageChartPoint,
    type UsageMetric
} from "./usage-analytics.ts";

export function formatInteger(value: number, locale: string): string {
    return new Intl.NumberFormat(locale).format(value);
}

export function formatCompact(value: number, locale: string): string {
    return new Intl.NumberFormat(locale, {
        notation: "compact",
        maximumFractionDigits: 1
    }).format(value);
}

export function formatCost(value: number, locale: string): string {
    const digits = value > 0 && value < 1 ? 4 : 2;
    return new Intl.NumberFormat(locale, {
        style: "currency",
        currency: "USD",
        minimumFractionDigits: digits,
        maximumFractionDigits: digits
    }).format(value);
}

export function formatPercent(value: number, locale: string): string {
    return new Intl.NumberFormat(locale, {
        style: "percent",
        minimumFractionDigits: 0,
        maximumFractionDigits: 2
    }).format(value);
}

export function formatSeconds(ms: number, locale: string): string {
    return new Intl.NumberFormat(locale, {
        minimumFractionDigits: ms < 10_000 ? 1 : 0,
        maximumFractionDigits: ms < 10_000 ? 1 : 0
    }).format(ms / 1_000) + "s";
}

export function formatDuration(ms: number, locale: string): string {
    if (ms < 1_000) {
        return `${new Intl.NumberFormat(locale, {
            maximumFractionDigits: 0
        }).format(ms)}ms`;
    }
    return formatSeconds(ms, locale);
}

export function formatMetricValue(
    value: number,
    metric: UsageMetric,
    locale: string
): string {
    switch (metric) {
        case "tokens":
        case "traffic":
            return formatCompact(value, locale);
        case "cost":
            return formatCost(value, locale);
        case "requests":
            return formatInteger(value, locale);
        case "speed":
            return `${formatCompact(value, locale)}/s`;
    }
}

export function formatAxisValue(
    value: number,
    metric: UsageMetric,
    locale: string
): string {
    if (metric === "cost") {
        return new Intl.NumberFormat(locale, {
            style: "currency",
            currency: "USD",
            notation: "compact",
            maximumFractionDigits: 1
        }).format(value);
    }
    return formatCompact(value, locale);
}

export function formatRequestTime(ms: number, locale: string): string {
    return new Intl.DateTimeFormat(locale, {
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit"
    }).format(new Date(ms));
}

export function formatBucketPoint(point: UsageChartPoint, locale: string): string {
    return formatBucketTooltip({
        startMs: point.startMs,
        endMs: point.endMs,
        label: point.label,
        grain: point.grain
    }, locale);
}

export function outcomeDotClass(outcome: UsageRequest["outcome"]): string {
    switch (outcome) {
        case "completed":
            return "bg-success";
        case "error":
            return "bg-destructive";
        case "aborted":
            return "bg-warning";
    }
}

export function outcomeTextClass(outcome: UsageRequest["outcome"]): string {
    switch (outcome) {
        case "completed":
            return "text-success";
        case "error":
            return "text-destructive";
        case "aborted":
            return "text-warning";
    }
}

export function dateInputValue(dayOffset: number): string {
    const date = new Date();
    date.setDate(date.getDate() + dayOffset);
    const year = date.getFullYear();
    const month = String(date.getMonth() + 1).padStart(2, "0");
    const day = String(date.getDate()).padStart(2, "0");
    return `${year}-${month}-${day}`;
}

export function startOfDateInput(value: string): number {
    const [year, month, day] = value.split("-").map(Number);
    if (
        year === undefined
        || month === undefined
        || day === undefined
        || !Number.isFinite(year)
        || !Number.isFinite(month)
        || !Number.isFinite(day)
    ) {
        return Number.NaN;
    }
    return new Date(year, month - 1, day).getTime();
}

export function addLocalDays(ms: number, days: number): number {
    const date = new Date(ms);
    return new Date(
        date.getFullYear(),
        date.getMonth(),
        date.getDate() + days
    ).getTime();
}
