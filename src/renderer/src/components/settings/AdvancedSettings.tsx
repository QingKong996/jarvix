import { useTranslation } from "react-i18next";
import type {
    DecisionModelConfig,
    PermissionReviewModel
} from "../../../../protocol/config.ts";
import type { ProviderConfig } from "../../../../protocol/providers.ts";
import { Input } from "../ui/input.tsx";
import {
    Select,
    SelectContent,
    SelectItem,
    SelectTrigger,
    SelectValue
} from "../ui/select.tsx";

type AdvancedSettingsProps = {
    permissionReviewModel: PermissionReviewModel;
    providers: readonly ProviderConfig[];
    decisionModels: readonly DecisionModelConfig[];
    compactionThresholdPercent: string;
    disabled: boolean;
    onPermissionReviewModelChange: (model: PermissionReviewModel) => void;
    onCompactionThresholdChange: (value: string) => void;
};

export function AdvancedSettings({
    permissionReviewModel,
    providers,
    decisionModels,
    compactionThresholdPercent,
    disabled,
    onPermissionReviewModelChange,
    onCompactionThresholdChange
}: AdvancedSettingsProps) {
    const { t } = useTranslation();

    return (
        <div className="flex flex-col divide-y divide-border text-sm">
            <div className="flex items-start justify-between gap-4 pb-4">
                <div className="flex flex-col gap-1">
                    <label
                        htmlFor="settings-permission-review-model"
                        className="font-medium text-foreground"
                    >
                        {t("settings.advanced.permissionReviewModel")}
                    </label>
                    <p className="text-xs leading-relaxed text-muted-foreground">
                        {t("settings.advanced.permissionReviewModelDescription")}
                    </p>
                </div>
                <Select
                    value={permissionReviewModelValue(permissionReviewModel)}
                    disabled={disabled}
                    onValueChange={(value) => onPermissionReviewModelChange(
                        parsePermissionReviewModelValue(value)
                    )}
                >
                    <SelectTrigger
                        id="settings-permission-review-model"
                        className="w-64 shrink-0"
                    >
                        <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                        <SelectItem value="session">
                            {t("settings.advanced.sameAsSession")}
                        </SelectItem>
                        {decisionModels.map((model) => {
                            const selection = {
                                kind: "decision" as const,
                                id: model.id
                            };
                            return (
                                <SelectItem
                                    key={permissionReviewModelValue(selection)}
                                    value={permissionReviewModelValue(selection)}
                                >
                                    {model.name} · {t(
                                        `settings.decisionModel.protocols.${model.protocol}`
                                    )}
                                </SelectItem>
                            );
                        })}
                        {providers.flatMap((provider) => provider.models.map((model) => {
                            const selection = { provider: provider.id, id: model.id };
                            return (
                                <SelectItem
                                    key={permissionReviewModelValue(selection)}
                                    value={permissionReviewModelValue(selection)}
                                >
                                    {provider.name} · {model.name}
                                </SelectItem>
                            );
                        }))}
                    </SelectContent>
                </Select>
            </div>

            <div className="flex items-start justify-between gap-4 pt-4">
                <div className="flex flex-col gap-1">
                    <label htmlFor="settings-compaction-threshold" className="font-medium text-foreground">
                        {t("settings.advanced.compactionThreshold")}
                    </label>
                    <p id="settings-compaction-threshold-description" className="text-xs leading-relaxed text-muted-foreground">
                        {t("settings.advanced.compactionThresholdDescription")}
                    </p>
                </div>
                <div className="flex w-44 shrink-0 items-center gap-2">
                    <Input
                        id="settings-compaction-threshold"
                        aria-describedby="settings-compaction-threshold-description"
                        inputMode="decimal"
                        value={compactionThresholdPercent}
                        placeholder={t("settings.advanced.compactionThresholdPlaceholder")}
                        disabled={disabled}
                        onChange={(event) => onCompactionThresholdChange(event.target.value)}
                    />
                    <span aria-hidden="true" className="text-muted-foreground">%</span>
                </div>
            </div>
        </div>
    );
}

function permissionReviewModelValue(model: PermissionReviewModel): string {
    if (model === "session") {
        return model;
    }
    if ("kind" in model) {
        return `decision:${encodeURIComponent(model.id)}`;
    }
    return `model:${encodeURIComponent(model.provider)}/${encodeURIComponent(model.id)}`;
}

function parsePermissionReviewModelValue(value: string): PermissionReviewModel {
    if (value === "session") {
        return "session";
    }
    if (value.startsWith("decision:")) {
        const id = decodeURIComponent(value.slice("decision:".length));
        return id.length > 0 ? { kind: "decision", id } : "session";
    }
    const encodedModel = value.startsWith("model:")
        ? value.slice("model:".length)
        : value;
    const separator = encodedModel.indexOf("/");
    if (separator <= 0) {
        return "session";
    }
    return {
        provider: decodeURIComponent(encodedModel.slice(0, separator)),
        id: decodeURIComponent(encodedModel.slice(separator + 1))
    };
}
