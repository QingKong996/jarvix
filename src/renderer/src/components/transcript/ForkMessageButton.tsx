import { GitFork } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { SessionMessageSelection } from "../../../../protocol/session.ts";
import { Button } from "../ui/button.tsx";

export function ForkMessageButton({ disabled, selection, onFork }: {
    disabled: boolean;
    selection: SessionMessageSelection;
    onFork: (selection: SessionMessageSelection, trigger: HTMLButtonElement) => void;
}) {
    const { t } = useTranslation();
    const label = t("transcript.forkMessage");

    return (
        <Button
            type="button"
            variant="muted"
            size="icon-xs"
            disabled={disabled}
            aria-haspopup="dialog"
            aria-label={label}
            title={label}
            onClick={(event) => onFork(selection, event.currentTarget)}
        >
            <GitFork aria-hidden="true" />
        </Button>
    );
}
