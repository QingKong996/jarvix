import { randomUUID } from "node:crypto";
import {
    closeSync,
    fstatSync,
    mkdirSync,
    openSync,
    readSync,
    renameSync,
    unlinkSync,
    writeFileSync
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { z } from "zod";
import { type JarvixLogger, noopLogger } from "../../core/logger.ts";
import {
    REASONING_LEVELS,
    modelSelectionSchema,
    providerConfigSchema,
    resolveConfiguredModel,
    resolveReasoningLevel,
    type ProviderConfig
} from "../../protocol/providers.ts";
import {
    DECISION_MODEL_PROTOCOLS,
    DEFAULT_THEME,
    MCP_SERVER_TRANSPORTS,
    SUPPORTED_LANGUAGES,
    SUPPORTED_THEMES,
    contextCompactionThresholdPercentSchema,
    normalizeDecisionModelBaseUrl,
    type DecisionModelConfig,
    type DecisionModelSelection,
    type JarvixConfig,
    type Language,
    type PermissionReviewModel,
    type Theme
} from "../../protocol/config.ts";
import { webSearchConfigSchema } from "../../protocol/web-search.ts";

export type ConfigDefaults = {
    language: Language;
    theme: Theme;
};

const CONFIG_DIRECTORY_NAME = ".jarvix";
const CONFIG_FILE_NAME = "config.json";
const MAX_CONFIG_FILE_BYTES = 1024 * 1024;

const decisionSelectionSchema = z.object({
    kind: z.literal("decision"),
    id: z.string().trim().min(1)
}).strict();

const permissionReviewModelSchema = z.union([
    z.literal("session"),
    // Legacy value written before decision models became selectable instances.
    z.literal("decision"),
    decisionSelectionSchema,
    modelSelectionSchema
]);

const decisionBaseUrlSchema = z.url().refine(
    (value) => /^https?:$/.test(new URL(value).protocol),
    "Expected an HTTP URL"
);

const decisionModelSchema = z.object({
    id: z.string().trim().min(1),
    name: z.string().trim().min(1),
    protocol: z.enum(DECISION_MODEL_PROTOCOLS),
    baseUrl: decisionBaseUrlSchema.optional(),
    apiKey: z.string().trim().optional(),
    model: z.string().trim().optional()
}).strict();

const decisionModelsSchema = z.array(decisionModelSchema).refine(
    (models) => new Set(models.map((model) => model.id)).size === models.length,
    "Duplicate decision model IDs"
);

const legacyDecisionModelSchema = z.object({
    apiKey: z.string().trim().optional(),
    model: z.string().trim().optional()
}).strict();

type LegacyDecisionModelConfig = z.infer<typeof legacyDecisionModelSchema>;

export type ConfigPaths = {
    directory: string;
    file: string;
};

export function configPaths(directory = join(homedir(), CONFIG_DIRECTORY_NAME)): ConfigPaths {
    return {
        directory,
        file: join(directory, CONFIG_FILE_NAME)
    };
}

/** The complete default config set. Fields that have no sensible default stay absent. */
export function systemDefaults(locale = Intl.DateTimeFormat().resolvedOptions().locale): ConfigDefaults {
    return {
        language: detectLanguage(locale),
        theme: DEFAULT_THEME
    };
}

export function parseConfig(value: unknown, defaults: ConfigDefaults = systemDefaults()): JarvixConfig {
    const parsed = configSchema(defaults).safeParse(value);
    if (!parsed.success) {
        throw new Error(`Invalid config: ${formatConfigError(parsed.error)}`);
    }
    return parsed.data;
}

export function serializeConfig(config: JarvixConfig, defaults: ConfigDefaults = systemDefaults()): JarvixConfig {
    return configSchema(defaults).parse(config);
}

export function loadConfig(
    paths: ConfigPaths = configPaths(),
    defaults: ConfigDefaults = systemDefaults(),
    logger: JarvixLogger = noopLogger
): JarvixConfig {
    try {
        return parseConfig(JSON.parse(readConfigFile(paths.file)), defaults);
    } catch (error) {
        const code = errorCode(error);
        if (code === "ENOENT") {
            logger.debug("Config file does not exist; using defaults", {
                file: paths.file
            });
        } else {
            logger.warn("Failed to load config; using defaults", {
                file: paths.file,
                reason: error instanceof Error ? error.message : String(error)
            });
        }
        return parseConfig({}, defaults);
    }
}

function readConfigFile(file: string): string {
    const descriptor = openSync(file, "r");
    try {
        const stats = fstatSync(descriptor);
        if (!stats.isFile() || stats.size > MAX_CONFIG_FILE_BYTES) {
            throw new Error("Config file exceeds the safe size limit");
        }
        const buffer = Buffer.alloc(stats.size);
        const bytesRead = readSync(descriptor, buffer, 0, buffer.length, 0);
        if (bytesRead !== stats.size) {
            throw new Error("Config file changed while being read");
        }
        return buffer.toString("utf8");
    } finally {
        closeSync(descriptor);
    }
}

export function saveConfig(
    config: JarvixConfig,
    paths: ConfigPaths = configPaths(),
    defaults: ConfigDefaults = systemDefaults()
): void {
    const payload = serializeConfig(config, defaults);
    const contents = `${JSON.stringify(payload, null, 2)}\n`;
    if (Buffer.byteLength(contents, "utf8") > MAX_CONFIG_FILE_BYTES) {
        throw new Error(
            `Config file exceeds the safe size limit of ${MAX_CONFIG_FILE_BYTES} bytes`
        );
    }
    mkdirSync(dirname(paths.file), { recursive: true });
    const temporary = `${paths.file}.${process.pid}.${randomUUID()}.tmp`;
    try {
        writeFileSync(temporary, contents, {
            encoding: "utf8",
            mode: 0o600
        });
        renameSync(temporary, paths.file);
    } catch (error) {
        try {
            unlinkSync(temporary);
        } catch {
            // The temporary file may not have been created.
        }
        throw error;
    }
}

function configSchema(defaults: ConfigDefaults) {
    return z
        .object({
            providers: z.array(providerConfigSchema).refine(
                (providers) => new Set(providers.map((provider) => provider.id)).size === providers.length,
                "Duplicate provider IDs"
            ).optional(),
            webSearch: webSearchConfigSchema.optional(),
            selectedModel: modelSelectionSchema.optional(),
            reasoning: z.enum(REASONING_LEVELS).optional(),
            permissionReviewModel: permissionReviewModelSchema
                .optional()
                .catch(undefined),
            decisionModels: decisionModelsSchema.optional(),
            decisionModel: legacyDecisionModelSchema.optional().catch(undefined),
            language: z.enum(SUPPORTED_LANGUAGES).catch(defaults.language),
            theme: z.enum(SUPPORTED_THEMES).catch(defaults.theme),
            conciseTranscript: z.boolean().catch(false).optional(),
            contextCompactionThresholdPercent: contextCompactionThresholdPercentSchema.optional(),
            contextCompactionThreshold: z.number().int().positive().optional().catch(undefined),
            skills: z.record(z.string().min(1), z.boolean()).optional(),
            mcpServers: z.record(
                z.string().min(1),
                mcpServerConfigSchema()
            ).optional()
        })
        .superRefine((config, context) => {
            const selection = config.selectedModel;
            if (!selection) return;
            const provider = config.providers?.find((item) => item.id === selection.provider);
            if (provider?.models.some((model) => model.id === selection.id)) return;
            context.addIssue({ code: "custom", path: ["selectedModel"], message: "Selected model is not configured" });
        })
        .transform(({
            language,
            theme,
            providers,
            webSearch,
            selectedModel,
            reasoning,
            permissionReviewModel,
            decisionModels,
            decisionModel,
            conciseTranscript,
            contextCompactionThresholdPercent,
            contextCompactionThreshold,
            skills,
            mcpServers
        }) => {
            const resolved = resolveConfiguredModel(providers, selectedModel);
            const thresholdPercent = contextCompactionThresholdPercent ?? (
                contextCompactionThreshold !== undefined && resolved
                    ? Math.min(100, Math.ceil(
                        contextCompactionThreshold * 10_000 / resolved.model.contextWindow
                    ) / 100)
                    : undefined
            );
            const nextSelection = resolved?.selection ?? selectedModel;
            const nextReasoning = resolved || reasoning
                ? resolveReasoningLevel(resolved?.model, reasoning)
                : undefined;
            const nextDecisionModels = normalizeDecisionModels(
                decisionModels,
                decisionModel
            );
            const nextPermissionReviewModel = normalizePermissionReviewModel(
                providers,
                nextDecisionModels,
                permissionReviewModel
            );
            return {
                ...(providers ? { providers } : {}),
                ...(webSearch && (webSearch.searchProvider || webSearch.fetchProvider || webSearch.apiKeys)
                    ? { webSearch }
                    : {}),
                ...(nextSelection ? { selectedModel: nextSelection } : {}),
                ...(nextReasoning ? { reasoning: nextReasoning } : {}),
                ...(nextPermissionReviewModel
                    ? { permissionReviewModel: nextPermissionReviewModel }
                    : {}),
                ...(nextDecisionModels
                    ? { decisionModels: nextDecisionModels }
                    : {}),
                ...(conciseTranscript !== undefined
                    ? { conciseTranscript }
                    : {}),
                ...(thresholdPercent !== undefined
                    ? { contextCompactionThresholdPercent: thresholdPercent }
                    : {}),
                ...(skills && Object.keys(skills).length > 0
                    ? { skills }
                    : {}),
                ...(mcpServers && Object.keys(mcpServers).length > 0
                    ? { mcpServers }
                    : {}),
                language,
                theme
            };
        });
}

function normalizePermissionReviewModel(
    providers: readonly ProviderConfig[] | undefined,
    decisionModels: readonly DecisionModelConfig[] | undefined,
    model: PermissionReviewModel | "decision" | undefined
): PermissionReviewModel | undefined {
    if (model === undefined || model === "session") {
        return undefined;
    }
    if (model === "decision") {
        const first = decisionModels?.[0];
        if (!first) {
            return undefined;
        }
        const selection: DecisionModelSelection = {
            kind: "decision",
            id: first.id
        };
        return selection;
    }
    if ("kind" in model) {
        return decisionModels?.some((item) => item.id === model.id)
            ? model
            : undefined;
    }
    const provider = providers?.find((item) => item.id === model.provider);
    if (!provider?.models.some((item) => item.id === model.id)) {
        return undefined;
    }
    return model;
}

function normalizeDecisionModels(
    models: DecisionModelConfig[] | undefined,
    legacy: LegacyDecisionModelConfig | undefined
): DecisionModelConfig[] | undefined {
    const normalized = models?.map((model) => {
        const next: DecisionModelConfig = {
            id: model.id,
            name: model.name,
            protocol: model.protocol
        };
        if (model.baseUrl) {
            next.baseUrl = normalizeDecisionModelBaseUrl(model.baseUrl);
        }
        if (model.apiKey) next.apiKey = model.apiKey;
        if (model.model) next.model = model.model;
        return next;
    });
    if (normalized && normalized.length > 0) {
        return normalized;
    }
    if (!legacy?.apiKey && !legacy?.model) {
        return undefined;
    }
    return [{
        id: "typesafe",
        name: "TypeSafe",
        protocol: "typesafe-system-one",
        ...(legacy.apiKey ? { apiKey: legacy.apiKey } : {}),
        ...(legacy.model ? { model: legacy.model } : {})
    }];
}

function mcpServerConfigSchema() {
    return z
        .object({
            transport: z.enum(MCP_SERVER_TRANSPORTS).optional(),
            enabled: z.boolean().optional(),
            command: z.string().min(1).optional(),
            args: z.array(z.string()).optional(),
            env: z.record(z.string().min(1), z.string()).optional(),
            cwd: z.string().min(1).optional(),
            url: z.url().optional(),
            headers: z.record(z.string().min(1), z.string()).optional()
        })
        .strict()
        .superRefine((server, context) => {
            const isStdio = server.command !== undefined;
            const isRemote = server.url !== undefined;
            if (isStdio === isRemote) {
                context.addIssue({
                    code: "custom",
                    message: "MCP server requires exactly one of command or url"
                });
                return;
            }
            if (
                isStdio
                && server.transport !== undefined
                && server.transport !== "stdio"
            ) {
                context.addIssue({
                    code: "custom",
                    path: ["transport"],
                    message: "command requires the stdio transport"
                });
            }
            if (
                isRemote
                && server.transport === "stdio"
            ) {
                context.addIssue({
                    code: "custom",
                    path: ["transport"],
                    message: "url requires the http or sse transport"
                });
            }
            if (
                isStdio
                && (server.url !== undefined || server.headers !== undefined)
            ) {
                context.addIssue({
                    code: "custom",
                    message: "stdio MCP servers cannot use url or headers"
                });
            }
            if (
                isRemote
                && (
                    server.command !== undefined
                    || server.args !== undefined
                    || server.env !== undefined
                    || server.cwd !== undefined
                )
            ) {
                context.addIssue({
                    code: "custom",
                    message: "remote MCP servers cannot use command, args, env, or cwd"
                });
            }
        })
        .transform((server) => ({
            ...server,
            transport: server.transport ?? (server.command ? "stdio" : "http")
        }));
}

function detectLanguage(locale: string): Language {
    return locale.toLowerCase().startsWith("zh") ? "zh" : "en";
}

function errorCode(error: unknown): string | undefined {
    if (typeof error !== "object" || error === null || !("code" in error)) {
        return undefined;
    }
    const code = (error as { code?: unknown }).code;
    return typeof code === "string" ? code : undefined;
}

function formatConfigError(error: z.ZodError): string {
    return error.issues
        .map((issue) => {
            const path = issue.path.map(String).join(".");
            return path.length > 0 ? `${path}: ${issue.message}` : issue.message;
        })
        .join("; ");
}
