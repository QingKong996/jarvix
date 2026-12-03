import { useId, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { AnimatePresence, motion } from "motion/react";
import {
    modelDefinitionSchema,
    providerConfigSchema,
    type ModelDefinition,
    type ModelSelection,
    type ProviderConfig
} from "../../../../../protocol/providers.ts";
import { DialogFooter } from "../../common/DialogFooter.tsx";
import { ModelConfigPanel } from "./ModelConfigPanel.tsx";
import { ProviderConfigForm } from "./ProviderConfigForm.tsx";
import { ProviderIcon } from "./ProviderIcon.tsx";
import { mergeSyncedModels } from "./model-merge.ts";
import { Button } from "../../ui/button.tsx";
import {
    Dialog,
    DialogContent,
    DialogDescription,
    DialogHeader,
    DialogTitle
} from "../../ui/dialog.tsx";
import { quickTransition } from "../../../motion.ts";

type ProviderConfigDialogProps = {
    provider: ProviderConfig;
    selectedModel?: ModelSelection;
    disabled: boolean;
    onClose: () => void;
    onSave: (provider: ProviderConfig, selection?: ModelSelection) => void;
};

type ModelEditorState = {
    model: ModelDefinition;
    originalId?: string;
};

type ProviderDraft = {
    provider: ProviderConfig;
    selection?: ModelSelection;
};

export function ProviderConfigDialog({ provider, selectedModel, disabled, onClose, onSave }: ProviderConfigDialogProps) {
    const { t } = useTranslation();
    const formId = useId();
    const [draft, setDraft] = useState(provider);
    const [selection, setSelection] = useState(selectedModel);
    const [editingModel, setEditingModel] = useState<ModelEditorState>();
    const [modelChanges, setModelChanges] = useState<Partial<ModelDefinition>>({});
    const [modelError, setModelError] = useState("");
    const [pendingModel, setPendingModel] = useState<ModelEditorState>();
    const [switchDialogOpen, setSwitchDialogOpen] = useState(false);
    const [modelPanelOpen, setModelPanelOpen] = useState(false);
    const [query, setQuery] = useState("");
    const [syncingModels, setSyncingModels] = useState(false);
    const [error, setError] = useState("");
    const currentModel = draft.models.find((candidate) => candidate.id === editingModel?.originalId) ?? editingModel?.model;
    const modelDraft = currentModel && { ...currentModel, ...modelChanges };
    const modelDirty = JSON.stringify(currentModel) !== JSON.stringify(modelDraft);

    function update(patch: Partial<ProviderConfig>): void {
        setDraft((current) => ({ ...current, ...patch }));
        setError("");
    }

    function activateModelPanel(model: ModelEditorState): void {
        setEditingModel(model);
        setModelChanges({});
        setModelError("");
        setModelPanelOpen(true);
    }

    function openModelPanel(model: ModelEditorState): void {
        if (editingModel && editingModel.originalId === model.originalId) {
            setModelPanelOpen((open) => !open);
            return;
        }
        if (modelDirty) {
            setPendingModel(model);
            setSwitchDialogOpen(true);
            return;
        }
        activateModelPanel(model);
    }

    function closeSwitchDialog(): void {
        setSwitchDialogOpen(false);
        setPendingModel(undefined);
    }

    function addModel(): void {
        const defaults = modelDefinitionSchema.parse({ id: "_", name: "_" });
        openModelPanel({ model: { ...defaults, id: "", name: "" } });
    }

    function updateModelDraft(patch: Partial<ModelDefinition>): void {
        setModelChanges((current) => {
            const next = { ...current, ...patch };
            for (const key of Object.keys(patch) as Array<keyof ModelDefinition>) {
                if (JSON.stringify(next[key]) === JSON.stringify(currentModel?.[key])) delete next[key];
            }
            return next;
        });
        setModelError("");
    }

    function draftWithModel(): ProviderDraft | undefined {
        if (!editingModel || !modelDraft) return undefined;
        const next = { ...modelDraft, id: modelDraft.id.trim(), name: modelDraft.name.trim() };
        const parsed = modelDefinitionSchema.safeParse(next);
        if (!parsed.success) {
            setModelError(t("settings.providers.invalidModel"));
            return undefined;
        }
        if (draft.models.some((candidate) =>
            candidate.id === parsed.data.id && candidate.id !== editingModel.originalId
        )) {
            setModelError(t("settings.providers.duplicateModelId"));
            return undefined;
        }
        const model = parsed.data;
        const models = editingModel.originalId === undefined
            ? [...draft.models, model]
            : draft.models.map((item) => item.id === editingModel.originalId ? model : item);
        return {
            provider: { ...draft, models },
            selection: selection?.provider === draft.id && selection.id === editingModel.originalId
                ? { provider: draft.id, id: model.id }
                : selection
        };
    }

    function saveAndSwitch(): void {
        const next = pendingModel;
        const updated = draftWithModel();
        closeSwitchDialog();
        if (!updated) {
            setModelPanelOpen(true);
            return;
        }
        update({ models: updated.provider.models });
        setSelection(updated.selection);
        if (next) activateModelPanel(next);
    }

    function discardAndSwitch(): void {
        const next = pendingModel;
        closeSwitchDialog();
        if (next) activateModelPanel(next);
    }

    function removeModel(model: ModelDefinition): void {
        const editing = editingModel?.originalId === model.id;
        if (editing && modelDirty) return;
        update({ models: draft.models.filter((item) => item.id !== model.id) });
        if (selection?.provider === draft.id && selection.id === model.id) setSelection(undefined);
        if (editing) {
            setModelPanelOpen(false);
            setEditingModel(undefined);
        }
    }

    async function syncModels(): Promise<void> {
        if (!window.jarvix || syncingModels) return;
        setSyncingModels(true);
        setError("");
        try {
            const remoteModels = await window.jarvix.syncProviderModels({
                baseUrl: draft.baseUrl,
                apiKey: draft.apiKey,
                env: draft.env
            });
            if (remoteModels.length === 0) {
                setError(t("settings.providers.syncEmpty"));
                return;
            }
            setDraft((current) => ({ ...current, models: mergeSyncedModels(current.models, remoteModels) }));
        } catch {
            setError(t("settings.providers.syncFailed"));
        } finally {
            setSyncingModels(false);
        }
    }

    function handleSubmit(event: FormEvent<HTMLFormElement>): void {
        event.preventDefault();
        event.stopPropagation();
        if (disabled || syncingModels) return;
        const next = modelDirty ? draftWithModel() : { provider: draft, selection };
        if (!next) {
            setModelPanelOpen(true);
            return;
        }
        const parsed = providerConfigSchema.safeParse(next.provider);
        if (!parsed.success) {
            setError(t("settings.providers.invalidConfig"));
            return;
        }
        onSave(parsed.data, next.selection);
    }

    return (
        <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
            <DialogContent
                aria-describedby={undefined}
                onEscapeKeyDown={(event) => {
                    if (switchDialogOpen) {
                        event.preventDefault();
                        return;
                    }
                    if (!modelPanelOpen) return;
                    event.preventDefault();
                    setModelPanelOpen(false);
                }}
                onPointerDownOutside={(event) => {
                    if (switchDialogOpen) {
                        event.preventDefault();
                        return;
                    }
                    if (!modelPanelOpen) return;
                    event.preventDefault();
                    setModelPanelOpen(false);
                }}
                className={`provider-dialog-size top-[calc(50%+0.75rem)] max-h-[calc(100dvh-3rem)] grid-rows-[auto_minmax(0,1fr)_auto] gap-0 overflow-hidden p-0 sm:box-content sm:max-w-none ${
                    modelPanelOpen
                        ? "sm:w-[calc(var(--provider-form-width)+var(--model-panel-width))]"
                        : "sm:w-(--provider-form-width)"
                }`}
            >
                <DialogHeader className="flex h-14 justify-center border-b border-border px-6">
                    <DialogTitle className="flex items-center gap-2.5">
                        <ProviderIcon id={draft.id} name={draft.name} />
                        {provider.name}
                    </DialogTitle>
                </DialogHeader>

                <div className="relative min-h-0 min-w-0 overflow-x-hidden overflow-y-auto sm:overflow-clip">
                    <div className="flex min-w-0 flex-col sm:max-h-full sm:w-(--provider-form-width)">
                        <ProviderConfigForm
                            formId={formId}
                            draft={draft}
                            disabled={disabled}
                            syncingModels={syncingModels}
                            modelPanelOpen={modelPanelOpen}
                            editingModelId={editingModel?.originalId}
                            modelDirty={modelDirty}
                            query={query}
                            onQueryChange={setQuery}
                            onUpdate={update}
                            onAddModel={addModel}
                            onSyncModels={() => void syncModels()}
                            onOpenModel={(model) => openModelPanel({ model, originalId: model.id })}
                            onRemoveModel={removeModel}
                            onSubmit={handleSubmit}
                        />
                    </div>

                    <AnimatePresence>
                        {modelPanelOpen && editingModel && modelDraft ? (
                            <motion.aside
                                initial={{ opacity: 0 }}
                                animate={{ opacity: 1 }}
                                exit={{ opacity: 0 }}
                                transition={quickTransition}
                                className="bg-card sm:absolute sm:inset-y-0 sm:left-(--provider-form-width) sm:w-(--model-panel-width)"
                            >
                                <ModelConfigPanel
                                    key={editingModel.originalId ?? ""}
                                    model={modelDraft}
                                    originalId={editingModel.originalId}
                                    error={modelError}
                                    disabled={disabled || syncingModels}
                                    onChange={updateModelDraft}
                                    onClose={() => setModelPanelOpen(false)}
                                />
                            </motion.aside>
                        ) : null}
                    </AnimatePresence>
                </div>

                <DialogFooter error={error} className="gap-2.5 bg-sidebar/50 px-6 py-3.5">
                    <Button type="button" variant="outline" onClick={onClose}>{t("settings.cancel")}</Button>
                    <Button type="submit" form={formId} disabled={disabled || syncingModels}>
                        {t("settings.save")}
                    </Button>
                </DialogFooter>
            </DialogContent>

            <Dialog open={switchDialogOpen} onOpenChange={(open) => { if (!open) closeSwitchDialog(); }}>
                <DialogContent className="gap-0 overflow-hidden p-0 sm:max-w-md">
                    <DialogHeader className="flex h-14 justify-center border-b border-border px-6">
                        <DialogTitle>{t("settings.providers.unsavedModelTitle")}</DialogTitle>
                    </DialogHeader>
                    <DialogDescription className="px-6 py-5">
                        {t("settings.providers.unsavedModelDescription", { name: pendingModel?.model.name ?? "" })}
                    </DialogDescription>
                    <DialogFooter className="gap-2.5 border-t border-border bg-sidebar/50 px-6 py-3.5">
                        <Button type="button" variant="outline" onClick={discardAndSwitch}>
                            {t("settings.providers.discardChanges")}
                        </Button>
                        <Button type="button" onClick={saveAndSwitch}>
                            {t("settings.save")}
                        </Button>
                    </DialogFooter>
                </DialogContent>
            </Dialog>
        </Dialog>
    );
}
