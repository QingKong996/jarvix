import type { ModelDefinition } from "../../protocol/providers.ts";

export function modelSource(id: string): string | undefined {
    const separator = id.indexOf("/");
    return separator > 0 && separator < id.length - 1 ? id.slice(0, separator).trim() || undefined : undefined;
}

export function groupModelsBySource(models: readonly ModelDefinition[]): Map<string | undefined, ModelDefinition[]> {
    return Map.groupBy(models, (model) => modelSource(model.id));
}

export function modelDisplayName({ id, name }: Pick<ModelDefinition, "id" | "name">): string {
    const source = modelSource(id);
    return source && name === id ? id.slice(id.indexOf("/") + 1) : name;
}
