import { LoaderCircle } from "lucide-react";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import {
    DECISION_MODEL_PROTOCOLS,
    decisionModelRequestUrl,
    normalizeDecisionModelBaseUrl,
    type DecisionModelConfig,
    type DecisionModelProtocol,
    type DecisionModelTestResult
} from "../../../../protocol/config.ts";
import { FormField } from "../common/FormField.tsx";
import { Button } from "../ui/button.tsx";
import { Input } from "../ui/input.tsx";
import {
    Select,
    SelectContent,
    SelectItem,
    SelectTrigger,
    SelectValue
} from "../ui/select.tsx";
import { ApiKeyInput } from "./ApiKeyInput.tsx";
import { SettingsFormDialog } from "./SettingsFormDialog.tsx";

type DecisionModelDialogProps = {
    config: DecisionModelConfig;
    editing: boolean;
    disabled: boolean;
    onClose: () => void;
    onSave: (config: DecisionModelConfig) => void;
};

export function DecisionModelDialog({
    config,
    editing,
    disabled,
    onClose,
    onSave
}: DecisionModelDialogProps) {
    const { t } = useTranslation();
    const baseUrlInputId = useId();
    const baseUrlHintId = useId();
    const [name, setName] = useState(config.name);
    const [protocol, setProtocol] = useState<DecisionModelProtocol>(config.protocol);
    const [baseUrl, setBaseUrl] = useState(config.baseUrl ?? "");
    const [apiKey, setApiKey] = useState(config.apiKey ?? "");
    const [model, setModel] = useState(config.model ?? "");
    const [revealed, setRevealed] = useState(false);
    const [error, setError] = useState("");
    const [testing, setTesting] = useState(false);
    const [testResult, setTestResult] = useState<DecisionModelTestResult>();
    const requestUrl = requestUrlPreview(baseUrl);

    function connectionSettings() {
        const url = baseUrl.trim();
        const key = apiKey.trim();
        const modelId = model.trim();
        if (url && !isHttpUrl(url)) {
            setError(t("settings.decisionModel.baseUrlInvalid"));
            return;
        }
        return {
            protocol,
            ...(url ? { baseUrl: normalizeDecisionModelBaseUrl(url) } : {}),
            ...(key ? { apiKey: key } : {}),
            ...(modelId ? { model: modelId } : {})
        };
    }

    async function handleTest(): Promise<void> {
        const settings = connectionSettings();
        if (!settings) {
            setTestResult(undefined);
            return;
        }
        const bridge = window.jarvix;
        if (!bridge) {
            setTestResult({
                ok: false,
                error: t("settings.decisionModel.testUnavailable")
            });
            return;
        }
        setError("");
        setTestResult(undefined);
        setTesting(true);
        try {
            setTestResult(await bridge.testDecisionModel(settings));
        } catch (cause) {
            setTestResult({
                ok: false,
                error: cause instanceof Error ? cause.message : String(cause)
            });
        } finally {
            setTesting(false);
        }
    }

    function handleSubmit(): void {
        const nextName = name.trim();
        if (nextName.length === 0) {
            setError(t("settings.decisionModel.nameRequired"));
            return;
        }
        const settings = connectionSettings();
        if (settings) onSave({ id: config.id, name: nextName, ...settings });
    }

    return (
        <SettingsFormDialog
            title={t(editing ? "settings.decisionModel.editTitle" : "settings.decisionModel.addTitle")}
            onClose={onClose}
            onSubmit={handleSubmit}
            error={error}
            saveDisabled={disabled || testing}
        >
            <FormField label={t("settings.decisionModel.name")}>
                <Input
                    autoFocus
                    required
                    value={name}
                    disabled={disabled || testing}
                    placeholder={t("settings.decisionModel.namePlaceholder")}
                    onChange={(event) => {
                        setName(event.target.value);
                        setError("");
                    }}
                />
            </FormField>

            <div className="flex items-center justify-between gap-4">
                <span className="font-medium text-foreground">
                    {t("settings.decisionModel.protocol")}
                </span>
                <Select
                    value={protocol}
                    disabled={disabled || testing}
                    onValueChange={(value) => {
                        if (isDecisionModelProtocol(value)) {
                            setProtocol(value);
                            setError("");
                            setTestResult(undefined);
                        }
                    }}
                >
                    <SelectTrigger
                        aria-label={t("settings.decisionModel.protocol")}
                        className="w-64 max-w-[75%]"
                    >
                        <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                        {DECISION_MODEL_PROTOCOLS.map((item) => (
                            <SelectItem key={item} value={item}>
                                {t(`settings.decisionModel.protocols.${item}`)}
                            </SelectItem>
                        ))}
                    </SelectContent>
                </Select>
            </div>

            <div className="flex flex-col gap-2 text-sm font-medium text-foreground">
                <label htmlFor={baseUrlInputId}>
                    {t("settings.decisionModel.baseUrl")}
                </label>
                {requestUrl ? (
                    <p
                        id={baseUrlHintId}
                        className="text-xs font-normal leading-relaxed text-muted-foreground"
                    >
                        {t("settings.decisionModel.actualRequestUrl", {
                            url: requestUrl
                        })}
                    </p>
                ) : null}
                <Input
                    id={baseUrlInputId}
                    aria-describedby={requestUrl ? baseUrlHintId : undefined}
                    value={baseUrl}
                    disabled={disabled || testing}
                    placeholder={t("settings.decisionModel.baseUrlPlaceholder")}
                    onChange={(event) => {
                        setBaseUrl(event.target.value);
                        setError("");
                        setTestResult(undefined);
                    }}
                />
            </div>

            <FormField label={t("settings.decisionModel.apiKey")}>
                <ApiKeyInput
                    revealed={revealed}
                    onRevealChange={setRevealed}
                    value={apiKey}
                    disabled={disabled || testing}
                    placeholder={t("settings.decisionModel.apiKeyPlaceholder")}
                    onChange={(event) => {
                        setApiKey(event.target.value);
                        setError("");
                        setTestResult(undefined);
                    }}
                />
            </FormField>

            <FormField label={t("settings.decisionModel.model")}>
                <Input
                    value={model}
                    disabled={disabled || testing}
                    placeholder={t("settings.decisionModel.modelPlaceholder")}
                    onChange={(event) => {
                        setModel(event.target.value);
                        setError("");
                        setTestResult(undefined);
                    }}
                />
            </FormField>

            <div className="flex items-center justify-between gap-3 border-t border-border pt-4">
                <p
                    role="status"
                    aria-live="polite"
                    className={
                        testResult?.ok
                            ? "text-xs leading-relaxed text-success"
                            : testResult
                                ? "break-words text-xs leading-relaxed text-destructive"
                                : "text-xs"
                    }
                >
                    {testResult?.ok
                        ? t("settings.decisionModel.testSucceeded", {
                            model: testResult.model
                        })
                        : testResult
                            ? t("settings.decisionModel.testFailed", {
                                reason: testResult.error
                            })
                            : null}
                </p>
                <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={disabled || testing}
                    aria-busy={testing}
                    onClick={() => void handleTest()}
                >
                    {testing
                        ? <LoaderCircle className="animate-spin" />
                        : null}
                    {t(testing
                        ? "settings.decisionModel.testing"
                        : "settings.decisionModel.test")}
                </Button>
            </div>
        </SettingsFormDialog>
    );
}

function isDecisionModelProtocol(value: string): value is DecisionModelProtocol {
    return DECISION_MODEL_PROTOCOLS.some((protocol) => protocol === value);
}

function isHttpUrl(value: string): boolean {
    try {
        return /^https?:$/.test(new URL(value).protocol);
    } catch {
        return false;
    }
}

function requestUrlPreview(value: string): string | undefined {
    const trimmed = value.trim();
    if (trimmed.length > 0 && !isHttpUrl(trimmed)) {
        return undefined;
    }
    return decisionModelRequestUrl(trimmed);
}
