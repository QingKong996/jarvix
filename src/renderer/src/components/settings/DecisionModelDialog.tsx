import { Eye, EyeOff, LoaderCircle } from "lucide-react";
import { useId, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import {
    DECISION_MODEL_PROTOCOLS,
    decisionModelRequestUrl,
    normalizeDecisionModelBaseUrl,
    type DecisionModelConfig,
    type DecisionModelProtocol,
    type DecisionModelTestResult
} from "../../../../protocol/config.ts";
import { DialogFooter } from "../common/DialogFooter.tsx";
import { FormField } from "../common/FormField.tsx";
import { Button } from "../ui/button.tsx";
import {
    Dialog,
    DialogContent,
    DialogHeader,
    DialogTitle
} from "../ui/dialog.tsx";
import { Input } from "../ui/input.tsx";
import {
    Select,
    SelectContent,
    SelectItem,
    SelectTrigger,
    SelectValue
} from "../ui/select.tsx";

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
    const formId = useId();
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

    async function handleTest(): Promise<void> {
        const nextBaseUrl = baseUrl.trim();
        if (nextBaseUrl.length > 0 && !isHttpUrl(nextBaseUrl)) {
            setError(t("settings.decisionModel.baseUrlInvalid"));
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
            setTestResult(await bridge.testDecisionModel({
                protocol,
                ...(nextBaseUrl.length > 0
                    ? {
                        baseUrl: normalizeDecisionModelBaseUrl(nextBaseUrl)
                    }
                    : {}),
                ...(apiKey.trim().length > 0
                    ? { apiKey: apiKey.trim() }
                    : {}),
                ...(model.trim().length > 0
                    ? { model: model.trim() }
                    : {})
            }));
        } catch (cause) {
            setTestResult({
                ok: false,
                error: cause instanceof Error ? cause.message : String(cause)
            });
        } finally {
            setTesting(false);
        }
    }

    function handleSubmit(event: FormEvent<HTMLFormElement>): void {
        event.preventDefault();
        event.stopPropagation();
        const nextName = name.trim();
        if (nextName.length === 0) {
            setError(t("settings.decisionModel.nameRequired"));
            return;
        }
        const nextBaseUrl = baseUrl.trim();
        if (nextBaseUrl.length > 0 && !isHttpUrl(nextBaseUrl)) {
            setError(t("settings.decisionModel.baseUrlInvalid"));
            return;
        }
        const next: DecisionModelConfig = {
            id: config.id,
            name: nextName,
            protocol
        };
        if (nextBaseUrl.length > 0) {
            next.baseUrl = normalizeDecisionModelBaseUrl(nextBaseUrl);
        }
        if (apiKey.trim().length > 0) next.apiKey = apiKey.trim();
        if (model.trim().length > 0) next.model = model.trim();
        onSave(next);
    }

    return (
        <Dialog open onOpenChange={(open) => {
            if (!open) onClose();
        }}>
            <DialogContent
                aria-describedby={undefined}
                className="gap-0 overflow-hidden p-0 sm:max-w-xl"
            >
                <DialogHeader className="flex h-14 justify-center border-b border-border px-6">
                    <DialogTitle>
                        {t(editing
                            ? "settings.decisionModel.editTitle"
                            : "settings.decisionModel.addTitle")}
                    </DialogTitle>
                </DialogHeader>

                <form
                    id={formId}
                    noValidate
                    onSubmit={handleSubmit}
                    className="flex max-h-[clamp(20rem,68dvh,36rem)] flex-col gap-4 overflow-y-auto p-6 text-sm"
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
                        <div className="relative">
                            <Input
                                type={revealed ? "text" : "password"}
                                autoComplete="off"
                                value={apiKey}
                                disabled={disabled || testing}
                                placeholder={t("settings.decisionModel.apiKeyPlaceholder")}
                                onChange={(event) => {
                                    setApiKey(event.target.value);
                                    setError("");
                                    setTestResult(undefined);
                                }}
                                className="pr-10"
                            />
                            <Button
                                type="button"
                                variant="ghost"
                                size="icon-xs"
                                disabled={disabled || testing}
                                aria-label={t(revealed
                                    ? "settings.providers.hideKey"
                                    : "settings.providers.revealKey")}
                                onClick={() => setRevealed(!revealed)}
                                className="absolute top-1/2 right-1.5 -translate-y-1/2 text-muted-foreground"
                            >
                                {revealed ? <EyeOff /> : <Eye />}
                            </Button>
                        </div>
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
                                    ? "text-xs leading-relaxed text-emerald-700 dark:text-emerald-300"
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
                </form>

                <DialogFooter error={error} className="border-t border-border bg-sidebar/50 px-6 py-3.5">
                    <Button type="button" variant="outline" onClick={onClose}>
                        {t("settings.cancel")}
                    </Button>
                    <Button type="submit" form={formId} disabled={disabled || testing}>
                        {t("settings.save")}
                    </Button>
                </DialogFooter>
            </DialogContent>
        </Dialog>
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
