import type { ComponentProps } from "react";
import { Eye, EyeOff } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui/button.tsx";
import { Input } from "../ui/input.tsx";

type ApiKeyInputProps = Omit<ComponentProps<typeof Input>, "type" | "autoComplete" | "className"> & {
    revealed: boolean;
    onRevealChange: (revealed: boolean) => void;
};

export function ApiKeyInput({ disabled, revealed, onRevealChange, ...input }: ApiKeyInputProps) {
    const { t } = useTranslation();
    return (
        <div className="relative">
            <Input {...input} type={revealed ? "text" : "password"} disabled={disabled} autoComplete="off" className="pr-10" />
            <Button
                type="button"
                variant="muted"
                size="icon-xs"
                disabled={disabled}
                aria-label={t(revealed ? "settings.providers.hideKey" : "settings.providers.revealKey")}
                onClick={() => onRevealChange(!revealed)}
                className="absolute top-1/2 right-1.5 -translate-y-1/2"
            >
                {revealed ? <EyeOff /> : <Eye />}
            </Button>
        </div>
    );
}
