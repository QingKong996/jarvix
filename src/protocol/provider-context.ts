import type { LlmMessage } from "./llm.ts";

export const OBSERVATION_RANGES = ["recent100", "all", "custom"] as const;
export type JarvixObservationRange = (typeof OBSERVATION_RANGES)[number];

export const OBSERVATION_RANGE_LIMITS: Record<JarvixObservationRange, number> = {
    recent100: 100,
    all: 1_000,
    custom: 100
};

export type JarvixContextUsagePoint = {
    step: number;
    atMs: number;
    estimatedTokens: number;
    current?: true;
};

export type JarvixCacheUsagePoint = {
    step: number;
    atMs: number;
    inputTokens: number;
    cacheReadTokens: number;
    cacheWriteTokens: number;
};

export type JarvixSessionPerformancePoint = {
    step: number;
    atMs: number;
    tokensPerSecond: number | null;
    successRate: number;
    ttftMs: number | null;
};

export type JarvixSessionPerformance = {
    requests: number;
    completed: number;
    latestTokensPerSecond: number | null;
    averageTokensPerSecond: number | null;
    latestTtftMs: number | null;
    averageTtftMs: number | null;
    history: readonly JarvixSessionPerformancePoint[];
};

export type JarvixContextBreakdown = {
    systemPrompt: number;
    tools: number;
    user: number;
    injected: number;
    assistant: number;
    tool: number;
};

export type JarvixProviderContext = {
    systemPrompt: string;
    messages: readonly LlmMessage[];
    breakdown?: JarvixContextBreakdown;
    usageHistory?: readonly JarvixContextUsagePoint[];
    cacheHistory?: readonly JarvixCacheUsagePoint[];
    performance?: JarvixSessionPerformance;
};
