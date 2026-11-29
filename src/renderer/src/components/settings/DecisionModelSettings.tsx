import { Pencil, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import {
    DECISION_MODEL_PROTOCOLS,
    DEFAULT_DECISION_MODEL_BASE_URL,
    type DecisionModelConfig
} from "../../../../protocol/config.ts";
import { Button } from "../ui/button.tsx";
import { ProviderIcon } from "./providers/ProviderIcon.tsx";
import { DecisionModelDialog } from "./DecisionModelDialog.tsx";

type DecisionModelSettingsProps = {
    models: DecisionModelConfig[];
    disabled: boolean;
    onChange: (models: DecisionModelConfig[]) => void;
};

type EditorState = {
    config: DecisionModelConfig;
    editing: boolean;
};

export function DecisionModelSettings({
    models,
    disabled,
    onChange
}: DecisionModelSettingsProps) {
    const { t } = useTranslation();
    const [editor, setEditor] = useState<EditorState>();

    function add(): void {
        setEditor({
            editing: false,
            config: {
                id: crypto.randomUUID(),
                name: "",
                protocol: DECISION_MODEL_PROTOCOLS[0]
            }
        });
    }

    function save(config: DecisionModelConfig): void {
        if (!editor) return;
        onChange(editor.editing
            ? models.map((model) => model.id === config.id ? config : model)
            : [...models, config]);
        setEditor(undefined);
    }

    function remove(config: DecisionModelConfig): void {
        onChange(models.filter((model) => model.id !== config.id));
    }

    return (
        <section aria-labelledby="decision-models-title" className="flex flex-col gap-3">
            <div className="flex items-center justify-between gap-3">
                <div className="flex flex-col gap-1">
                    <h3 id="decision-models-title" className="font-medium text-foreground">
                        {t("settings.decisionModel.title")}
                    </h3>
                    <p className="text-xs leading-relaxed text-muted-foreground">
                        {t("settings.decisionModel.description")}
                    </p>
                </div>
                <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={disabled}
                    onClick={add}
                >
                    <Plus />
                    {t("settings.decisionModel.add")}
                </Button>
            </div>

            {models.length > 0 ? (
                <ul className="divide-y divide-border/80 overflow-hidden rounded-xl border border-border/80 bg-background">
                    {models.map((model) => (
                        <li key={model.id} className="flex items-center gap-3 px-3.5 py-2.5">
                            <ProviderIcon
                                id={model.id}
                                name={model.name}
                                endpoint={model.baseUrl ?? DEFAULT_DECISION_MODEL_BASE_URL}
                            />
                            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                                <span className="truncate font-medium text-foreground">
                                    {model.name}
                                </span>
                                <span className="truncate text-xs text-muted-foreground">
                                    {decisionModelSummary(model, t)}
                                </span>
                            </div>
                            <Button
                                type="button"
                                variant="ghost"
                                size="icon-sm"
                                disabled={disabled}
                                aria-label={t("settings.decisionModel.editNamed", {
                                    name: model.name
                                })}
                                onClick={() => setEditor({ config: model, editing: true })}
                                className="text-muted-foreground hover:text-foreground"
                            >
                                <Pencil />
                            </Button>
                            <Button
                                type="button"
                                variant="ghost"
                                size="icon-sm"
                                disabled={disabled}
                                aria-label={t("settings.decisionModel.removeNamed", {
                                    name: model.name
                                })}
                                onClick={() => remove(model)}
                                className="text-muted-foreground hover:text-destructive"
                            >
                                <Trash2 />
                            </Button>
                        </li>
                    ))}
                </ul>
            ) : (
                <p className="rounded-xl border border-dashed border-border bg-surface-subtle/60 px-3 py-5 text-center text-xs text-muted-foreground">
                    {t("settings.decisionModel.empty")}
                </p>
            )}

            {editor ? (
                <DecisionModelDialog
                    config={editor.config}
                    editing={editor.editing}
                    disabled={disabled}
                    onClose={() => setEditor(undefined)}
                    onSave={save}
                />
            ) : null}
        </section>
    );
}

function decisionModelSummary(
    model: DecisionModelConfig,
    t: TFunction
): string {
    return [
        t(`settings.decisionModel.protocols.${model.protocol}`),
        model.model,
        model.baseUrl
    ].filter(Boolean).join(" · ");
}
