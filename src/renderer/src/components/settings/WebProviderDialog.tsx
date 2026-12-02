import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import {
    WEB_SEARCH_PROVIDER_LABELS,
    optionalWebSearchApiKeySchema,
    webProviderRequiresApiKey,
    webSearchApiKeySchema,
    type WebSearchProvider
} from "../../../../protocol/web-search.ts";
import { FormField } from "../common/FormField.tsx";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../ui/select.tsx";
import { ApiKeyInput } from "./ApiKeyInput.tsx";
import { ProviderIcon } from "./providers/ProviderIcon.tsx";
import { SettingsFormDialog } from "./SettingsFormDialog.tsx";

type WebProviderDialogProps = {
    provider?: WebSearchProvider;
    apiKey?: string;
    availableProviders: readonly WebSearchProvider[];
    disabled: boolean;
    onClose: () => void;
    onSave: (provider: WebSearchProvider, apiKey: string) => void;
};

export function WebProviderDialog({ provider, apiKey, availableProviders, disabled, onClose, onSave }: WebProviderDialogProps) {
    const { t } = useTranslation();
    const providerId = useId();
    const apiKeyHintId = useId();
    const [selectedProvider, setSelectedProvider] = useState(provider);
    const [value, setValue] = useState(apiKey ?? "");
    const [revealed, setRevealed] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const name = provider ? WEB_SEARCH_PROVIDER_LABELS[provider] : t("settings.webSearch.addProvider");
    const allowsAnonymous = selectedProvider !== undefined && !webProviderRequiresApiKey(selectedProvider);

    function selectProvider(next: string): void {
        const selected = availableProviders.find((candidate) => candidate === next);
        if (!selected || selected === selectedProvider) return;
        setSelectedProvider(selected);
        setValue("");
        setRevealed(false);
        setError(null);
    }

    function handleSubmit(): void {
        if (disabled || !selectedProvider) return;
        const schema = allowsAnonymous ? optionalWebSearchApiKeySchema : webSearchApiKeySchema;
        const parsed = schema.safeParse(value);
        if (!parsed.success) {
            setError(t("settings.webSearch.invalidApiKey"));
            return;
        }
        onSave(selectedProvider, parsed.data);
    }

    return (
        <SettingsFormDialog
            title={name}
            icon={provider ? <ProviderIcon id={provider} name={name} /> : undefined}
            onClose={onClose}
            onSubmit={handleSubmit}
            error={error}
            saveDisabled={disabled || !selectedProvider}
            compact
        >
            {!provider ? (
                <div className="flex flex-col gap-2">
                    <label htmlFor={providerId} className="font-medium text-foreground">
                        {t("settings.webSearch.provider")}
                    </label>
                    <Select value={selectedProvider ?? ""} onValueChange={selectProvider} disabled={disabled}>
                        <SelectTrigger id={providerId} className="w-full">
                            <SelectValue placeholder={t("settings.webSearch.chooseProvider")} />
                        </SelectTrigger>
                        <SelectContent>
                            {availableProviders.map((option) => (
                                <SelectItem key={option} value={option}>{WEB_SEARCH_PROVIDER_LABELS[option]}</SelectItem>
                            ))}
                        </SelectContent>
                    </Select>
                </div>
            ) : null}
            <FormField label={t("settings.providers.apiKey")}>
                <ApiKeyInput
                    revealed={revealed}
                    onRevealChange={setRevealed}
                    aria-label={t("settings.providers.apiKey")}
                    aria-describedby={allowsAnonymous ? apiKeyHintId : undefined}
                    aria-invalid={error !== null}
                    required={!allowsAnonymous}
                    value={value}
                    disabled={disabled || !selectedProvider}
                    onChange={(event) => {
                        setValue(event.target.value);
                        setError(null);
                    }}
                />
            </FormField>
            {allowsAnonymous ? (
                <p id={apiKeyHintId} className="-mt-2 text-xs text-muted-foreground">
                    {t("settings.webSearch.anonymousApiKeyHint")}
                </p>
            ) : null}
        </SettingsFormDialog>
    );
}
