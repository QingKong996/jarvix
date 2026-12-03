import { useId } from "react";
import { ArrowLeft } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { ModelDefinition } from "../../../../../protocol/providers.ts";
import { FormField } from "../../common/FormField.tsx";
import { ModelPricingFields } from "../../common/ModelPricingFields.tsx";
import { Button } from "../../ui/button.tsx";
import { Input } from "../../ui/input.tsx";

type ModelConfigPanelProps = {
    model: ModelDefinition;
    originalId?: string;
    error: string;
    disabled: boolean;
    onChange: (patch: Partial<ModelDefinition>) => void;
    onClose: () => void;
};

export function ModelConfigPanel({
    model,
    originalId,
    error,
    disabled,
    onChange,
    onClose
}: ModelConfigPanelProps) {
    const { t } = useTranslation();
    const titleId = useId();

    return (
        <section aria-labelledby={titleId} className="flex h-full min-h-0 flex-col">
            <div className="flex h-14 shrink-0 items-center gap-1.5 pr-6 pl-4">
                <Button
                    type="button"
                    size="icon-sm"
                    variant="muted"
                    aria-label={t("settings.providers.collapseModelEditor")}
                    onClick={onClose}
                >
                    <ArrowLeft aria-hidden="true" />
                </Button>
                <h3 id={titleId} className="text-base font-semibold tracking-tight">
                    {originalId === undefined ? t("settings.providers.addModel") : t("settings.providers.modelSettings")}
                </h3>
            </div>
            {error ? <p role="alert" className="shrink-0 px-6 pb-2 text-xs leading-relaxed text-destructive">{error}</p> : null}
            <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-6 pb-6 text-sm">
                <FormField label={t("settings.providers.modelName")}>
                    <Input
                        required
                        autoFocus
                        value={model.name}
                        disabled={disabled}
                        onChange={(event) => onChange({ name: event.target.value })}
                    />
                </FormField>
                <FormField label={t("settings.providers.modelId")}>
                    <Input
                        required
                        value={model.id}
                        disabled={disabled}
                        onChange={(event) => onChange({ id: event.target.value })}
                    />
                </FormField>
                <div className="grid grid-cols-2 gap-3">
                    <FormField label={t("settings.providers.contextWindow")}>
                        <Input
                            type="number"
                            min={1}
                            step={1}
                            required
                            value={model.contextWindow}
                            disabled={disabled}
                            onChange={(event) => onChange({ contextWindow: Number(event.target.value) })}
                        />
                    </FormField>
                    <FormField label={t("settings.providers.maxTokens")}>
                        <Input
                            type="number"
                            min={1}
                            step={1}
                            required
                            value={model.maxTokens}
                            disabled={disabled}
                            onChange={(event) => onChange({ maxTokens: Number(event.target.value) })}
                        />
                    </FormField>
                </div>
                <fieldset>
                    <legend className="mb-2 font-medium text-foreground">
                        {t("settings.providers.pricing")}
                    </legend>
                    <ModelPricingFields
                        cost={model.cost}
                        disabled={disabled}
                        onChange={(cost) => onChange({ cost })}
                    />
                </fieldset>
                <label className="flex cursor-pointer items-center gap-2 text-sm select-none">
                    <input
                        type="checkbox"
                        checked={model.reasoning}
                        disabled={disabled}
                        onChange={(event) => onChange({ reasoning: event.target.checked })}
                        className="size-4 accent-primary"
                    />
                    {t("settings.providers.reasoning")}
                </label>
            </div>
        </section>
    );
}
