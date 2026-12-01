import { Eye, EyeOff } from "lucide-react";
import { useId, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import {
    WEB_SEARCH_PROVIDER_LABELS,
    optionalWebSearchApiKeySchema,
    webProviderRequiresApiKey,
    webSearchApiKeySchema,
    type WebSearchProvider
} from "../../../../protocol/web-search.ts";
import { DialogFooter } from "../common/DialogFooter.tsx";
import { FormField } from "../common/FormField.tsx";
import { Button } from "../ui/button.tsx";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "../ui/dialog.tsx";
import { Input } from "../ui/input.tsx";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../ui/select.tsx";
import { ProviderIcon } from "./providers/ProviderIcon.tsx";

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
    const formId = useId();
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

    function handleSubmit(event: FormEvent<HTMLFormElement>): void {
        event.preventDefault();
        event.stopPropagation();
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
        <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
            <DialogContent aria-describedby={undefined} className="gap-0 overflow-hidden p-0 sm:max-w-md">
                <DialogHeader className="flex h-14 justify-center border-b border-border px-6">
                    <DialogTitle className="flex items-center gap-2.5">
                        {provider ? <ProviderIcon id={provider} name={name} /> : null}
                        {name}
                    </DialogTitle>
                </DialogHeader>

                <form id={formId} noValidate onSubmit={handleSubmit} className="flex flex-col gap-4 p-6 text-sm">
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
                        <div className="relative">
                            <Input
                                type={revealed ? "text" : "password"}
                                autoComplete="off"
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
                                className="pr-10"
                            />
                            <Button
                                type="button"
                                variant="muted"
                                size="icon-xs"
                                disabled={disabled || !selectedProvider}
                                aria-label={t(revealed ? "settings.providers.hideKey" : "settings.providers.revealKey")}
                                onClick={() => setRevealed(!revealed)}
                                className="absolute top-1/2 right-1.5 -translate-y-1/2"
                            >
                                {revealed ? <EyeOff /> : <Eye />}
                            </Button>
                        </div>
                    </FormField>
                    {allowsAnonymous ? (
                        <p id={apiKeyHintId} className="-mt-2 text-xs text-muted-foreground">
                            {t("settings.webSearch.anonymousApiKeyHint")}
                        </p>
                    ) : null}
                </form>

                <DialogFooter error={error} className="gap-2.5 border-t border-border bg-sidebar/50 px-6 py-3.5">
                    <Button type="button" variant="outline" onClick={onClose}>{t("settings.cancel")}</Button>
                    <Button type="submit" form={formId} disabled={disabled || !selectedProvider}>{t("settings.save")}</Button>
                </DialogFooter>
            </DialogContent>
        </Dialog>
    );
}
