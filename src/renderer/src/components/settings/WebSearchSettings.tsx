import { Pencil, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
    WEB_FETCH_PROVIDERS,
    WEB_SEARCH_PROVIDER_LABELS,
    WEB_SEARCH_PROVIDERS,
    type WebSearchConfig,
    type WebSearchProvider
} from "../../../../protocol/web-search.ts";
import { Button } from "../ui/button.tsx";
import { Switch } from "../ui/switch.tsx";
import { ProviderIcon } from "./providers/ProviderIcon.tsx";
import { WebProviderDialog } from "./WebProviderDialog.tsx";

type WebSearchSettingsProps = {
    config: WebSearchConfig;
    disabled: boolean;
    onChange: (config: WebSearchConfig) => void;
};

export function WebSearchSettings({ config, disabled, onChange }: WebSearchSettingsProps) {
    const { t } = useTranslation();
    const [editor, setEditor] = useState<"add" | WebSearchProvider>();
    const configured = WEB_SEARCH_PROVIDERS.filter((provider) => config.apiKeys?.[provider] !== undefined);
    const available = WEB_SEARCH_PROVIDERS.filter((provider) => !configured.includes(provider));

    function saveProvider(provider: WebSearchProvider, apiKey: string): void {
        onChange({ ...config, apiKeys: { ...config.apiKeys, [provider]: apiKey } });
        setEditor(undefined);
    }

    function removeProvider(provider: WebSearchProvider): void {
        const apiKeys = { ...config.apiKeys };
        delete apiKeys[provider];
        onChange({
            ...config,
            apiKeys: Object.keys(apiKeys).length > 0 ? apiKeys : undefined,
            searchProvider: config.searchProvider === provider ? undefined : config.searchProvider,
            fetchProvider: config.fetchProvider === provider ? undefined : config.fetchProvider
        });
    }

    return (
        <section aria-label={t("settings.sections.webSearch")} className="flex flex-col gap-4 text-sm">
            <section aria-labelledby="web-configured-providers-title" className="flex flex-col gap-3">
                <div className="flex items-center justify-between gap-3">
                    <h3 id="web-configured-providers-title" className="font-medium text-foreground">
                        {t("settings.providers.configured")}
                    </h3>
                    <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={disabled || available.length === 0}
                        onClick={() => setEditor("add")}
                    >
                        <Plus />
                        {t("settings.webSearch.addProvider")}
                    </Button>
                </div>
                {configured.length > 0 ? (
                    <div className="overflow-hidden rounded-xl border border-border/80 bg-background">
                        <table aria-labelledby="web-configured-providers-title" className="w-full table-fixed text-left">
                            <thead className="border-b border-border/80 bg-surface-subtle text-xs text-muted-foreground">
                                <tr>
                                    <th scope="col" className="px-3.5 py-2 font-medium">{t("settings.webSearch.provider")}</th>
                                    <th scope="col" className="w-20 text-center font-medium">{t("settings.webSearch.search")}</th>
                                    <th scope="col" className="w-20 text-center font-medium">{t("settings.webSearch.fetch")}</th>
                                    <th scope="col" className="w-24">
                                        <span className="sr-only">{t("settings.webSearch.actions")}</span>
                                    </th>
                                </tr>
                            </thead>
                            <tbody className="divide-y divide-border/80">
                                {configured.map((provider) => {
                                    const name = WEB_SEARCH_PROVIDER_LABELS[provider];
                                    const fetchProvider = WEB_FETCH_PROVIDERS.find((candidate) => candidate === provider);
                                    return (
                                        <tr key={provider}>
                                            <th scope="row" className="px-3.5 py-2.5 font-medium text-foreground">
                                                <div className="flex items-center gap-3">
                                                    <ProviderIcon id={provider} name={name} />
                                                    <span className="truncate" title={name}>{name}</span>
                                                </div>
                                            </th>
                                            <td>
                                                <div className="flex justify-center">
                                                    <Switch
                                                        aria-label={t("settings.webSearch.searchNamed", { name })}
                                                        checked={config.searchProvider === provider}
                                                        disabled={disabled}
                                                        onCheckedChange={(checked) => onChange({
                                                            ...config,
                                                            searchProvider: checked ? provider : undefined
                                                        })}
                                                    />
                                                </div>
                                            </td>
                                            <td>
                                                {fetchProvider ? (
                                                    <div className="flex justify-center">
                                                        <Switch
                                                            aria-label={t("settings.webSearch.fetchNamed", { name })}
                                                            checked={config.fetchProvider === fetchProvider}
                                                            disabled={disabled}
                                                            onCheckedChange={(checked) => onChange({
                                                                ...config,
                                                                fetchProvider: checked ? fetchProvider : undefined
                                                            })}
                                                        />
                                                    </div>
                                                ) : null}
                                            </td>
                                            <td>
                                                <div className="flex justify-end gap-1 pr-2.5">
                                                    <Button
                                                        type="button"
                                                        variant="muted"
                                                        size="icon-sm"
                                                        disabled={disabled}
                                                        aria-label={t("settings.providers.editNamed", { name })}
                                                        onClick={() => setEditor(provider)}
                                                    >
                                                        <Pencil />
                                                    </Button>
                                                    <Button
                                                        type="button"
                                                        variant="danger"
                                                        size="icon-sm"
                                                        disabled={disabled}
                                                        aria-label={t("settings.providers.removeNamed", { name })}
                                                        onClick={() => removeProvider(provider)}
                                                    >
                                                        <Trash2 />
                                                    </Button>
                                                </div>
                                            </td>
                                        </tr>
                                    );
                                })}
                            </tbody>
                        </table>
                    </div>
                ) : (
                    <p className="rounded-xl border border-dashed border-border bg-surface-subtle/60 px-3 py-5 text-center text-xs text-muted-foreground">
                        {t("settings.providers.empty")}
                    </p>
                )}
            </section>

            {editor ? (
                <WebProviderDialog
                    key={editor}
                    provider={editor === "add" ? undefined : editor}
                    apiKey={editor === "add" ? undefined : config.apiKeys?.[editor]}
                    availableProviders={available}
                    disabled={disabled}
                    onClose={() => setEditor(undefined)}
                    onSave={saveProvider}
                />
            ) : null}
        </section>
    );
}
