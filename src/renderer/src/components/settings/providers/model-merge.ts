import { modelDefinitionSchema, type ModelDefinition, type SyncedProviderModel } from "../../../../../protocol/providers.ts";

const defaultContextWindow = modelDefinitionSchema.shape.contextWindow.parse(undefined);
const defaultOutputTokens = modelDefinitionSchema.shape.maxTokens.parse(undefined);

function fillDefaultLimits(local: ModelDefinition, remote: SyncedProviderModel): ModelDefinition {
    const contextWindow = local.contextWindow === defaultContextWindow
        ? remote.reportedLimits.contextWindow ?? local.contextWindow
        : local.contextWindow;
    let maxTokens = local.maxTokens;
    if (maxTokens === defaultOutputTokens) {
        const reportedOutput = remote.reportedLimits.maxTokens;
        if (reportedOutput !== undefined && reportedOutput < contextWindow) {
            maxTokens = reportedOutput;
        } else if (maxTokens >= contextWindow) {
            maxTokens = remote.maxTokens;
        }
    }
    return maxTokens < contextWindow ? { ...local, contextWindow, maxTokens } : local;
}

export function mergeSyncedModels(
    current: readonly ModelDefinition[],
    remote: readonly SyncedProviderModel[]
): ModelDefinition[] {
    const incoming = new Map<string, SyncedProviderModel>();
    for (const model of remote) {
        if (!incoming.has(model.id)) incoming.set(model.id, model);
    }
    const merged = current.map((model) => {
        const synced = incoming.get(model.id);
        if (!synced) return model;
        incoming.delete(model.id);
        return fillDefaultLimits(model, synced);
    });
    return [...merged, ...Array.from(incoming.values(), ({ reportedLimits: _reportedLimits, ...model }) => model)];
}
