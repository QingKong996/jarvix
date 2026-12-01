import { z } from "zod";
import type { JarvixSkillSettings } from "./skill.ts";

import type { ModelSelection, ProviderConfig, ReasoningLevel } from "./providers.ts";
import type { WebSearchConfig } from "./web-search.ts";

export const MCP_SERVER_TRANSPORTS = ["stdio", "http", "sse"] as const;

export type McpServerTransport = (typeof MCP_SERVER_TRANSPORTS)[number];

/** One MCP server configured by the user. */
export type JarvixMcpServerConfig = {
    transport?: McpServerTransport;
    enabled?: boolean;
    command?: string;
    args?: string[];
    env?: Record<string, string>;
    cwd?: string;
    url?: string;
    headers?: Record<string, string>;
};

export const SUPPORTED_LANGUAGES = ["zh", "en"] as const;

export type Language = (typeof SUPPORTED_LANGUAGES)[number];

export const SUPPORTED_THEMES = ["dark", "light"] as const;

export type Theme = (typeof SUPPORTED_THEMES)[number];

export const DEFAULT_THEME: Theme = "light";

export const DECISION_MODEL_PROTOCOLS = ["typesafe-system-one"] as const;
export const DEFAULT_DECISION_MODEL_BASE_URL = "https://api.typesafe.ai";
export const DEFAULT_DECISION_MODEL = "jev-latest";

export type DecisionModelProtocol = (typeof DECISION_MODEL_PROTOCOLS)[number];

export function normalizeDecisionModelBaseUrl(value: string): string {
    const url = new URL(value.trim());
    let path = url.pathname.replace(/\/+$/, "");
    for (const suffix of ["/v1/systemone", "/v1"]) {
        if (path.endsWith(suffix)) {
            path = path.slice(0, -suffix.length);
            break;
        }
    }
    url.pathname = path || "/";
    url.hash = "";
    return url.toString().replace(/\/+$/, "");
}

export function decisionModelRequestUrl(baseUrl?: string): string {
    const normalized = baseUrl?.trim()
        ? normalizeDecisionModelBaseUrl(baseUrl)
        : DEFAULT_DECISION_MODEL_BASE_URL;
    return `${normalized}/v1/systemone`;
}

/** One decision-model provider configuration. */
export type DecisionModelConfig = {
    id: string;
    name: string;
    protocol: DecisionModelProtocol;
    baseUrl?: string;
    apiKey?: string;
    model?: string;
};

export type DecisionModelSelection = {
    kind: "decision";
    id: string;
};

export type DecisionModelTestRequest = Pick<
    DecisionModelConfig,
    "protocol" | "baseUrl" | "apiKey" | "model"
>;

export type DecisionModelTestResult =
    | { ok: true; model: string }
    | { ok: false; error: string };

/** Model that reviews tool calls before execution. */
export type PermissionReviewModel =
    | "session"
    | DecisionModelSelection
    | ModelSelection;

export const contextCompactionThresholdPercentSchema = z.number().positive().max(100);

/** Config data object shared across IPC, the core runtime and the main-process store. */
export type JarvixConfig = {
    providers?: ProviderConfig[];
    webSearch?: WebSearchConfig;
    selectedModel?: ModelSelection;
    reasoning?: ReasoningLevel;
    /** Model used for automatic permission review. Defaults to the session model. */
    permissionReviewModel?: PermissionReviewModel;
    /** Decision-model provider configurations. */
    decisionModels?: DecisionModelConfig[];
    language?: Language;
    theme?: Theme;
    /** Collapse consecutive reasoning and tool activity in the transcript. */
    conciseTranscript?: boolean;
    /** Remaining percentage of the context window that triggers local compaction. */
    contextCompactionThresholdPercent?: number;
    /** Per-skill overrides keyed by the absolute SKILL.md path. */
    skills?: JarvixSkillSettings;
    /** MCP servers keyed by the name exposed to the model. */
    mcpServers?: Record<string, JarvixMcpServerConfig>;
};
