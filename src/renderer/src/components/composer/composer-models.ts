import type { JarvixConfig } from "../../../../protocol/config.ts";
import type {
    ModelDefinition,
    ModelSelection
} from "../../../../protocol/providers.ts";
import { groupModelsBySource, modelDisplayName } from "../../model-sources.ts";

export type ComposerModel = {
    selection: ModelSelection;
    name: string;
    reasoning: boolean;
    reasoningLevels?: ModelDefinition["reasoningLevels"];
};

export type ProviderGroup = {
    id: string;
    name: string;
    source?: string;
    models: ComposerModel[];
};

export function providerGroupsFor(config: JarvixConfig | null): ProviderGroup[] {
    return config?.providers?.flatMap((provider) => (
        Array.from(groupModelsBySource(provider.models), ([source, models]) => ({
            id: provider.id,
            name: provider.name,
            source,
            models: models.map((model) => ({
                selection: { provider: provider.id, id: model.id },
                name: modelDisplayName(model),
                reasoning: model.reasoning,
                reasoningLevels: model.reasoningLevels
            }))
        }))
    )) ?? [];
}
