import { useRef, useState, type RefObject } from "react";
import { LoaderCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { DialogFooter } from "../common/DialogFooter.tsx";
import { Button } from "../ui/button.tsx";
import { Dialog, DialogClose, DialogContent, DialogHeader, DialogTitle } from "../ui/dialog.tsx";

export function ForkSessionDialog({ open, disabled, trigger, onConfirm, onClose }: {
    open: boolean;
    disabled: boolean;
    trigger: RefObject<HTMLButtonElement | null>;
    onConfirm: () => Promise<boolean>;
    onClose: () => void;
}) {
    const { t } = useTranslation();
    const cancelRef = useRef<HTMLButtonElement>(null);
    const [creating, setCreating] = useState(false);
    const [failed, setFailed] = useState(false);

    function close(): void {
        setFailed(false);
        onClose();
    }

    async function confirm(): Promise<void> {
        if (disabled || creating) {
            return;
        }
        setCreating(true);
        setFailed(false);
        try {
            if (await onConfirm()) {
                close();
            } else {
                setFailed(true);
            }
        } catch {
            setFailed(true);
        } finally {
            setCreating(false);
        }
    }

    return (
        <Dialog
            open={open}
            onOpenChange={(open) => {
                if (!open && !creating) {
                    close();
                }
            }}
        >
            <DialogContent
                aria-describedby={undefined}
                showCloseButton={false}
                onOpenAutoFocus={(event) => {
                    event.preventDefault();
                    cancelRef.current?.focus();
                }}
                onCloseAutoFocus={(event) => {
                    const button = trigger.current;
                    if (button?.isConnected) {
                        event.preventDefault();
                        button.focus();
                    }
                }}
            >
                <DialogHeader>
                    <DialogTitle>{t("transcript.forkTitle")}</DialogTitle>
                </DialogHeader>
                <DialogFooter error={failed ? t("transcript.forkFailed") : undefined}>
                    <DialogClose asChild>
                        <Button ref={cancelRef} type="button" variant="outline" disabled={creating}>
                            {t("sessions.cancel")}
                        </Button>
                    </DialogClose>
                    <Button type="button" disabled={disabled || creating} onClick={() => void confirm()}>
                        {creating ? <LoaderCircle className="animate-spin" aria-hidden="true" /> : null}
                        {t("transcript.forkConfirm")}
                    </Button>
                </DialogFooter>
            </DialogContent>
        </Dialog>
    );
}
