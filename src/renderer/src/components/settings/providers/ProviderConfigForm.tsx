import { Minus, Plus, RefreshCw } from "lucide-react";
import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import {
    PROVIDER_PROTOCOLS,
    type ModelDefinition,
    type ProviderConfig
} from "../../../../../protocol/providers.ts";
import { groupModelsBySource, modelDisplayName } from "../../../model-sources.ts";
import { FormField } from "../../common/FormField.tsx";
import { Button } from "../../ui/button.tsx";
import { Input } from "../../ui/input.tsx";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../../ui/select.tsx";
import { ApiKeyInput } from "../ApiKeyInput.tsx";

type ProviderConfigFormProps = {
    formId: string;
    draft: ProviderConfig;
    disabled: boolean;
    syncingModels: boolean;
    modelPanelOpen: boolean;
    editingModelId?: string;
    modelDirty: boolean;
    query: string;
    onQueryChange(value: string): void;
    onUpdate(patch: Partial<ProviderConfig>): void;
    onAddModel(): void;
    onSyncModels(): void;
    onOpenModel(model: ModelDefinition): void;
    onRemoveModel(model: ModelDefinition): void;
    onSubmit(event: FormEvent<HTMLFormElement>): void;
};

export function ProviderConfigForm({
    formId,
    draft,
    disabled,
    syncingModels,
    modelPanelOpen,
    editingModelId,
    modelDirty,
    query,
    onQueryChange,
    onUpdate,
    onAddModel,
    onSyncModels,
    onOpenModel,
    onRemoveModel,
    onSubmit
}: ProviderConfigFormProps) {
    const { t } = useTranslation();
    const [revealed, setRevealed] = useState(false);
    const search = query.trim().toLowerCase();
    const visibleModels = draft.models.filter((model) => `${model.name} ${model.id}`.toLowerCase().includes(search));
    const modelGroups = groupModelsBySource(visibleModels);
    const showGroupLabels = modelGroups.size > 1 || !modelGroups.has(undefined);
    const fieldsDisabled = disabled || syncingModels;
    const modelsTitleId = `${formId}-models`;

    return (
        <form
            id={formId}
            onSubmit={onSubmit}
            className="@container flex min-h-0 flex-col gap-3 overflow-y-auto px-6 py-4 text-sm"
        >
            <FormField label={t("settings.providers.name")} className="shrink-0">
                <Input
                    value={draft.name}
                    required
                    aria-label={t("settings.providers.name")}
                    disabled={fieldsDisabled}
                    onChange={(event) => onUpdate({ name: event.target.value })}
                />
            </FormField>

            <div className="flex shrink-0 items-center justify-between gap-4">
                <span className="font-medium">{t("settings.providers.protocol")}</span>
                <Select
                    value={draft.protocol}
                    disabled={fieldsDisabled}
                    onValueChange={(value) => {
                        const protocol = PROVIDER_PROTOCOLS.find((item) => item === value);
                        if (protocol) onUpdate({ protocol });
                    }}
                >
                    <SelectTrigger
                        aria-label={t("settings.providers.protocol")}
                        className="w-64 max-w-[75%]"
                    >
                        <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                        {PROVIDER_PROTOCOLS.map((protocol) => (
                            <SelectItem key={protocol} value={protocol}>{protocol}</SelectItem>
                        ))}
                    </SelectContent>
                </Select>
            </div>

            <FormField label="Base URL" className="shrink-0">
                <Input
                    required
                    value={draft.baseUrl}
                    aria-label="Base URL"
                    disabled={fieldsDisabled}
                    onChange={(event) => onUpdate({ baseUrl: event.target.value })}
                    data-testid="provider-base-url"
                />
            </FormField>

            <FormField label={t("settings.providers.apiKey")} className="shrink-0">
                <ApiKeyInput
                    revealed={revealed}
                    onRevealChange={setRevealed}
                    value={draft.apiKey ?? ""}
                    aria-label={t("settings.providers.apiKey")}
                    placeholder={draft.env.join(" / ")}
                    disabled={fieldsDisabled}
                    onChange={(event) => onUpdate({ apiKey: event.target.value })}
                />
            </FormField>

            <section aria-labelledby={modelsTitleId} className="flex min-h-0 flex-col gap-2.5">
                <h3 id={modelsTitleId} className="flex shrink-0 items-center gap-2 font-medium after:flex-1 after:border-t after:border-border">
                    {t("settings.providers.models")}
                </h3>
                <div className="flex shrink-0 flex-col gap-2.5 @min-[22rem]:flex-row @min-[22rem]:items-center">
                    <div className="flex shrink-0 items-center justify-between gap-2">
                        <Button type="button" variant="outline" size="sm" disabled={fieldsDisabled} onClick={onAddModel}>
                            <Plus />
                            {t("settings.providers.addModel")}
                        </Button>
                        <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            disabled={fieldsDisabled}
                            aria-busy={syncingModels}
                            onClick={onSyncModels}
                        >
                            <RefreshCw className={syncingModels ? "animate-spin" : undefined} />
                            {t(syncingModels ? "settings.providers.syncingModels" : "settings.providers.syncModels")}
                        </Button>
                    </div>
                    <Input
                        aria-label={t("settings.providers.search")}
                        placeholder={t("settings.providers.search")}
                        value={query}
                        onChange={(event) => onQueryChange(event.target.value)}
                        className="@min-[22rem]:flex-1"
                    />
                </div>
                <div className="min-h-20 max-h-64 overflow-y-auto rounded-xl border border-border/80 bg-background p-1.5">
                    {Array.from(modelGroups, ([source, models], index) => {
                        const labelId = showGroupLabels ? `${modelsTitleId}-source-${index}` : undefined;
                        return (
                            <div key={source ?? ""}>
                                {labelId ? (
                                    <h4 id={labelId} title={source} className="truncate px-2.5 py-1 text-xs font-medium text-muted-foreground">
                                        {source ?? t("settings.providers.otherModels")}
                                    </h4>
                                ) : null}
                                <ul aria-labelledby={labelId}>
                                    {models.map((model) => (
                                        <ModelListItem
                                            key={model.id}
                                            model={model}
                                            active={modelPanelOpen && editingModelId === model.id}
                                            disabled={fieldsDisabled}
                                            removeDisabled={fieldsDisabled || (modelDirty && editingModelId === model.id)}
                                            onSelect={() => onOpenModel(model)}
                                            onRemove={() => onRemoveModel(model)}
                                        />
                                    ))}
                                </ul>
                            </div>
                        );
                    })}
                    {modelGroups.size === 0 ? (
                        <p role="status" className="flex min-h-24 items-center justify-center px-4 text-center text-xs text-muted-foreground">
                            {t("settings.providers.noModels")}
                        </p>
                    ) : null}
                </div>
            </section>
        </form>
    );
}

type ModelListItemProps = {
    model: ModelDefinition;
    active: boolean;
    disabled: boolean;
    removeDisabled: boolean;
    onSelect: () => void;
    onRemove: () => void;
};

function ModelListItem({ model, active, disabled, removeDisabled, onSelect, onRemove }: ModelListItemProps) {
    const { t } = useTranslation();

    return (
        <li
            data-state={active ? "open" : "closed"}
            className="group flex items-center gap-1 rounded-lg px-1 py-0.5 transition-colors data-[state=closed]:hover:bg-accent/65 data-[state=open]:bg-accent data-[state=open]:text-accent-foreground"
        >
            <button
                type="button"
                disabled={disabled}
                aria-pressed={active}
                title={model.id}
                onClick={onSelect}
                className="min-w-0 flex-1 rounded-sm px-2 py-1.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/30 disabled:cursor-not-allowed"
            >
                <span className="block truncate">{modelDisplayName(model)}</span>
            </button>
            <Button
                type="button"
                size="icon-xs"
                variant="danger"
                disabled={removeDisabled}
                aria-label={t("settings.providers.removeModel")}
                onClick={onRemove}
                className="mr-0.5"
            >
                <Minus />
            </Button>
        </li>
    );
}
