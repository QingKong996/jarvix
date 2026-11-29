import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import {
    Archive,
    Cpu,
    LoaderCircle,
    Server,
    Settings2,
    SlidersHorizontal,
    Sparkles
} from "lucide-react";
import { useTranslation } from "react-i18next";
import {
    type DecisionModelConfig,
    DEFAULT_THEME,
    type JarvixConfig,
    type JarvixMcpServerConfig,
    type Language,
    type PermissionReviewModel,
    type Theme
} from "../../../../protocol/config.ts";
import type { ModelSelection, ProviderConfig } from "../../../../protocol/providers.ts";
import type { JarvixSessionSummary } from "../../../../protocol/session.ts";
import type { JarvixSkillSettings } from "../../../../protocol/skill.ts";
import { DialogFooter } from "../common/DialogFooter.tsx";
import { NavigationItem } from "../common/NavigationItem.tsx";
import { Button } from "../ui/button.tsx";
import {
    Dialog,
    DialogContent,
    DialogDescription,
    DialogHeader,
    DialogTitle
} from "../ui/dialog.tsx";
import { AdvancedSettings } from "./AdvancedSettings.tsx";
import { ArchivedSettings } from "./ArchivedSettings.tsx";
import { DecisionModelSettings } from "./DecisionModelSettings.tsx";
import { GeneralSettings } from "./GeneralSettings.tsx";
import { McpSettings } from "./McpSettings.tsx";
import { ProviderSettings } from "./providers/ProviderSettings.tsx";
import { SkillsSettings } from "./SkillsSettings.tsx";

type SettingsDialogProps = {
    open: boolean;
    onOpenChange: (open: boolean) => void;
    config: JarvixConfig | null;
    onSaved: (config: JarvixConfig) => void;
    archivedSessions: JarvixSessionSummary[];
    onUnarchiveSession: (sessionId: string) => Promise<boolean>;
};

type SettingsSection = "model" | "skills" | "mcp" | "archived" | "general" | "advanced";

type SettingsSnapshot = {
    providers: ProviderConfig[];
    selectedModel?: ModelSelection;
    permissionReviewModel: PermissionReviewModel;
    decisionModels: DecisionModelConfig[];
    language: Language;
    theme: Theme;
    conciseTranscript: boolean;
    compactionThreshold: string;
    skills: JarvixSkillSettings;
    mcpServers: Record<string, JarvixMcpServerConfig>;
};

const bridge = window.jarvix;

function activeLanguage(i18nLanguage: string): Language {
    return i18nLanguage === "en" ? "en" : "zh";
}

function parseCompactionThreshold(value: string): number | undefined | null {
    const trimmed = value.trim();
    if (trimmed.length === 0) {
        return undefined;
    }
    const parsed = Number(trimmed);
    return Number.isInteger(parsed) && parsed > 0 ? parsed : null;
}

function configSnapshot(
    config: JarvixConfig | null,
    i18nLanguage: string
): SettingsSnapshot {
    return {
        providers: config?.providers ?? [],
        selectedModel: config?.selectedModel,
        permissionReviewModel: config?.permissionReviewModel ?? "session",
        decisionModels: config?.decisionModels ?? [],
        language: config?.language ?? activeLanguage(i18nLanguage),
        theme: config?.theme ?? DEFAULT_THEME,
        conciseTranscript: config?.conciseTranscript ?? false,
        compactionThreshold:
            config?.contextCompactionThreshold?.toString() ?? "",
        skills: config?.skills ?? {},
        mcpServers: config?.mcpServers ?? {}
    };
}

function permissionReviewModelExists(
    model: PermissionReviewModel,
    providers: readonly ProviderConfig[],
    decisionModels: readonly DecisionModelConfig[]
): boolean {
    if (model === "session") {
        return true;
    }
    if ("kind" in model) {
        return decisionModels.some((item) => item.id === model.id);
    }
    return providers.some((provider) => (
        provider.id === model.provider
        && provider.models.some((item) => item.id === model.id)
    ));
}

export function SettingsDialog({
    open,
    onOpenChange,
    config,
    onSaved,
    archivedSessions,
    onUnarchiveSession
}: SettingsDialogProps) {
    const { t, i18n } = useTranslation();
    const [section, setSection] = useState<SettingsSection>("model");
    const [providers, setProviders] = useState<ProviderConfig[]>(config?.providers ?? []);
    const [selectedModel, setSelectedModel] = useState<ModelSelection | undefined>(config?.selectedModel);
    const [permissionReviewModel, setPermissionReviewModel] = useState<PermissionReviewModel>(
        config?.permissionReviewModel ?? "session"
    );
    const [decisionModels, setDecisionModels] = useState<DecisionModelConfig[]>(
        config?.decisionModels ?? []
    );
    const [language, setLanguage] = useState<Language>(activeLanguage(i18n.language));
    const [theme, setTheme] = useState<Theme>(config?.theme ?? DEFAULT_THEME);
    const [conciseTranscript, setConciseTranscript] = useState(
        config?.conciseTranscript ?? false
    );
    const [compactionThreshold, setCompactionThreshold] = useState("");
    const [skillSettings, setSkillSettings] = useState<JarvixSkillSettings>(
        config?.skills ?? {}
    );
    const [mcpServers, setMcpServers] = useState<Record<string, JarvixMcpServerConfig>>(
        config?.mcpServers ?? {}
    );
    const [saving, setSaving] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [confirmingClose, setConfirmingClose] = useState(false);

    useEffect(() => {
        if (!open) {
            setError(null);
            setConfirmingClose(false);
            return;
        }
        setProviders(config?.providers ?? []);
        setSelectedModel(config?.selectedModel);
        setPermissionReviewModel(config?.permissionReviewModel ?? "session");
        setDecisionModels(config?.decisionModels ?? []);
        setLanguage(config?.language ?? activeLanguage(i18n.language));
        setTheme(config?.theme ?? DEFAULT_THEME);
        setConciseTranscript(config?.conciseTranscript ?? false);
        setCompactionThreshold(
            config?.contextCompactionThreshold?.toString() ?? ""
        );
        setSkillSettings(config?.skills ?? {});
        setMcpServers(config?.mcpServers ?? {});
    }, [open, config, i18n.language]);

    const dirty = JSON.stringify({
        providers,
        selectedModel,
        permissionReviewModel,
        decisionModels,
        language,
        theme,
        conciseTranscript,
        compactionThreshold,
        skills: skillSettings,
        mcpServers
    } satisfies SettingsSnapshot) !== JSON.stringify(
        configSnapshot(config, i18n.language)
    );

    function requestClose(): void {
        if (saving) {
            return;
        }
        if (!dirty) {
            onOpenChange(false);
            return;
        }
        setConfirmingClose(true);
    }

    async function saveSettings(): Promise<void> {
        if (!bridge || !config || saving) {
            return;
        }
        const threshold = parseCompactionThreshold(compactionThreshold);
        if (threshold === null) {
            setError(t("settings.general.compactionThresholdInvalid"));
            return;
        }
        setSaving(true);
        setError(null);
        try {
            const {
                contextCompactionThreshold: _currentThreshold,
                permissionReviewModel: _currentPermissionReviewModel,
                decisionModels: _currentDecisionModels,
                ...baseConfig
            } = config;
            const next = await bridge.setConfig({
                ...baseConfig,
                language,
                theme,
                conciseTranscript,
                providers,
                selectedModel,
                ...(threshold !== undefined
                    ? { contextCompactionThreshold: threshold }
                    : {}),
                ...(permissionReviewModel !== "session"
                    ? { permissionReviewModel }
                    : {}),
                ...(decisionModels.length > 0
                    ? { decisionModels }
                    : {}),
                skills: skillSettings,
                mcpServers
            });
            onSaved(next);
            setPermissionReviewModel(next.permissionReviewModel ?? "session");
            setDecisionModels(next.decisionModels ?? []);
            setLanguage(next.language ?? language);
            setTheme(next.theme ?? DEFAULT_THEME);
            setConciseTranscript(next.conciseTranscript ?? false);
            setCompactionThreshold(
                next.contextCompactionThreshold?.toString() ?? ""
            );
            setSkillSettings(next.skills ?? {});
            setMcpServers(next.mcpServers ?? {});
            await i18n.changeLanguage(next.language ?? language);
            onOpenChange(false);
        } catch (cause) {
            setError(cause instanceof Error ? cause.message : String(cause));
        } finally {
            setSaving(false);
        }
    }

    function handleSave(event: FormEvent<HTMLFormElement>): void {
        event.preventDefault();
        void saveSettings();
    }

    const disabled = !bridge || !config || saving;

    return (
        <Dialog
            open={open}
            onOpenChange={(next) => {
                if (next) {
                    onOpenChange(true);
                } else {
                    requestClose();
                }
            }}
        >
            <DialogContent
                aria-describedby={undefined}
                data-testid="settings-dialog"
                className="h-[clamp(28rem,72dvh,46rem)] grid-rows-[auto_minmax(0,1fr)_auto] gap-0 overflow-hidden p-0 sm:max-w-5xl"
            >
                <DialogHeader className="flex h-14 justify-center border-b border-border px-6">
                    <DialogTitle>{t("settings.title")}</DialogTitle>
                </DialogHeader>

                <form id="settings-form" onSubmit={handleSave} className="flex h-full min-h-0 min-w-0">
                    <nav
                        aria-label={t("settings.title")}
                        className="flex w-48 shrink-0 flex-col gap-1 border-r border-border bg-sidebar p-3"
                    >
                        <SettingsSectionButton
                            active={section === "model"}
                            icon={<Cpu />}
                            label={t("settings.sections.model")}
                            onClick={() => setSection("model")}
                            testId="settings-section-model"
                        />
                        <SettingsSectionButton
                            active={section === "general"}
                            icon={<Settings2 />}
                            label={t("settings.sections.general")}
                            onClick={() => setSection("general")}
                            testId="settings-section-general"
                        />
                        <SettingsSectionButton
                            active={section === "advanced"}
                            icon={<SlidersHorizontal />}
                            label={t("settings.sections.advanced")}
                            onClick={() => setSection("advanced")}
                            testId="settings-section-advanced"
                        />
                        <SettingsSectionButton
                            active={section === "skills"}
                            icon={<Sparkles />}
                            label={t("settings.sections.skills")}
                            onClick={() => setSection("skills")}
                            testId="settings-section-skills"
                        />
                        <SettingsSectionButton
                            active={section === "mcp"}
                            icon={<Server />}
                            label={t("settings.sections.mcp")}
                            onClick={() => setSection("mcp")}
                            testId="settings-section-mcp"
                        />
                        <SettingsSectionButton
                            active={section === "archived"}
                            icon={<Archive />}
                            label={t("settings.sections.archived")}
                            onClick={() => setSection("archived")}
                            testId="settings-section-archived"
                        />
                    </nav>

                    <div className="min-h-0 min-w-0 flex-1 overflow-y-auto bg-card p-6">
                        <div className={section === "model" ? "flex flex-col gap-8" : "hidden"}>
                            <DecisionModelSettings
                                models={decisionModels}
                                disabled={disabled}
                                onChange={(next) => {
                                    setDecisionModels(next);
                                    setPermissionReviewModel((current) => (
                                        permissionReviewModelExists(
                                            current,
                                            providers,
                                            next
                                        )
                                            ? current
                                            : "session"
                                    ));
                                    setError(null);
                                }}
                            />
                            <ProviderSettings
                                providers={providers}
                                selectedModel={selectedModel}
                                disabled={disabled}
                                onChange={(next, selection) => {
                                    setProviders(next);
                                    setSelectedModel(selection);
                                    setPermissionReviewModel((current) => (
                                        permissionReviewModelExists(
                                            current,
                                            next,
                                            decisionModels
                                        )
                                            ? current
                                            : "session"
                                    ));
                                    setError(null);
                                }}
                            />
                        </div>
                        <div className={section === "general" ? undefined : "hidden"}>
                            <GeneralSettings
                                language={language}
                                theme={theme}
                                conciseTranscript={conciseTranscript}
                                compactionThreshold={compactionThreshold}
                                disabled={disabled}
                                onLanguageChange={(next) => {
                                    setLanguage(next);
                                    setError(null);
                                }}
                                onThemeChange={(next) => {
                                    setTheme(next);
                                    setError(null);
                                }}
                                onConciseTranscriptChange={(next) => {
                                    setConciseTranscript(next);
                                    setError(null);
                                }}
                                onCompactionThresholdChange={(next) => {
                                    setCompactionThreshold(next);
                                    setError(null);
                                }}
                            />
                        </div>
                        <div className={section === "advanced" ? undefined : "hidden"}>
                            <AdvancedSettings
                                permissionReviewModel={permissionReviewModel}
                                providers={providers}
                                decisionModels={decisionModels}
                                disabled={disabled}
                                onChange={(next) => {
                                    setPermissionReviewModel(next);
                                    setError(null);
                                }}
                            />
                        </div>
                        <div className={section === "skills" ? undefined : "hidden"}>
                            <SkillsSettings
                                scope="user"
                                settings={skillSettings}
                                disabled={disabled}
                                onChange={(next) => {
                                    setSkillSettings(next);
                                    setError(null);
                                }}
                            />
                        </div>
                        <div className={section === "mcp" ? undefined : "hidden"}>
                            <McpSettings
                                servers={mcpServers}
                                disabled={disabled}
                                onChange={(next) => {
                                    setMcpServers(next);
                                    setError(null);
                                }}
                            />
                        </div>
                        <div className={section === "archived" ? undefined : "hidden"}>
                            <ArchivedSettings
                                sessions={archivedSessions}
                                disabled={!bridge || saving}
                                onRestore={onUnarchiveSession}
                            />
                        </div>
                    </div>
                </form>

                <DialogFooter error={error} className="gap-2.5 border-t border-border bg-sidebar/50 px-6 py-3.5">
                    <Button
                        type="button"
                        variant="outline"
                        disabled={saving}
                        onClick={requestClose}
                        data-testid="settings-cancel"
                    >
                        {t("settings.cancel")}
                    </Button>
                    <Button type="submit" form="settings-form" disabled={disabled} data-testid="settings-save">
                        {saving ? <LoaderCircle className="animate-spin" /> : null}
                        {t("settings.save")}
                    </Button>
                </DialogFooter>
            </DialogContent>
            <Dialog
                open={confirmingClose}
                onOpenChange={(next) => {
                    if (!next) setConfirmingClose(false);
                }}
            >
                <DialogContent
                    aria-describedby="settings-unsaved-description"
                    className="sm:max-w-md"
                >
                    <DialogHeader>
                        <DialogTitle>{t("settings.unsaved.title")}</DialogTitle>
                        <DialogDescription id="settings-unsaved-description">
                            {t("settings.unsaved.description")}
                        </DialogDescription>
                    </DialogHeader>
                    <DialogFooter className="gap-2">
                        <Button
                            type="button"
                            variant="outline"
                            onClick={() => setConfirmingClose(false)}
                        >
                            {t("settings.cancel")}
                        </Button>
                        <Button
                            type="button"
                            variant="outline"
                            onClick={() => {
                                setConfirmingClose(false);
                                onOpenChange(false);
                            }}
                            data-testid="settings-discard"
                        >
                            {t("settings.unsaved.discard")}
                        </Button>
                        <Button
                            type="button"
                            onClick={() => {
                                setConfirmingClose(false);
                                void saveSettings();
                            }}
                            data-testid="settings-save-before-close"
                        >
                            {t("settings.save")}
                        </Button>
                    </DialogFooter>
                </DialogContent>
            </Dialog>
        </Dialog>
    );
}

type SettingsSectionButtonProps = {
    active: boolean;
    icon: ReactNode;
    label: string;
    onClick: () => void;
    testId: string;
};

function SettingsSectionButton({ active, icon, label, onClick, testId }: SettingsSectionButtonProps) {
    return (
        <NavigationItem
            active={active}
            aria-current={active ? "page" : undefined}
            onClick={onClick}
            icon={icon}
            data-testid={testId}
        >
            {label}
        </NavigationItem>
    );
}
