import { useId, type ReactNode } from "react";
import { cn } from "cn";
import { useTranslation } from "react-i18next";
import { DialogFooter } from "../common/DialogFooter.tsx";
import { Button } from "../ui/button.tsx";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "../ui/dialog.tsx";

export function SettingsFormDialog({ title, icon, children, onClose, onSubmit, error, compact, saveDisabled }: {
    title: ReactNode;
    icon?: ReactNode;
    children: ReactNode;
    onClose: () => void;
    onSubmit: () => void;
    error: string | null;
    compact?: boolean;
    saveDisabled?: boolean;
}) {
    const { t } = useTranslation();
    const formId = useId();
    return (
        <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
            <DialogContent
                aria-describedby={undefined}
                className={cn("gap-0 overflow-hidden p-0", compact ? "sm:max-w-md" : "sm:max-w-xl")}
            >
                <DialogHeader className="flex h-14 justify-center border-b border-border px-6">
                    <DialogTitle className={compact ? "flex items-center gap-2.5" : undefined}>
                        {icon}
                        {title}
                    </DialogTitle>
                </DialogHeader>
                <form
                    id={formId}
                    noValidate
                    onSubmit={(event) => {
                        event.preventDefault();
                        event.stopPropagation();
                        if (!saveDisabled) onSubmit();
                    }}
                    className={cn(
                        "flex flex-col gap-4 p-6 text-sm",
                        !compact && "max-h-[clamp(20rem,68dvh,36rem)] overflow-y-auto"
                    )}
                >
                    {children}
                </form>
                <DialogFooter error={error} className="gap-2.5 border-t border-border bg-sidebar/50 px-6 py-3.5">
                    <Button type="button" variant="outline" onClick={onClose}>{t("settings.cancel")}</Button>
                    <Button type="submit" form={formId} disabled={saveDisabled}>{t("settings.save")}</Button>
                </DialogFooter>
            </DialogContent>
        </Dialog>
    );
}
