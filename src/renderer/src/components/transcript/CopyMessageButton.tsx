import { useEffect, useState } from "react";
import { Check, CircleAlert, Copy } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui/button.tsx";

export function CopyMessageButton({ text }: { text: string }) {
    const { t } = useTranslation();
    const [feedback, setFeedback] = useState<{ success: boolean } | null>(null);

    useEffect(() => {
        if (!feedback) {
            return;
        }
        const timer = window.setTimeout(() => setFeedback(null), 2000);
        return () => window.clearTimeout(timer);
    }, [feedback]);

    if (text.trim().length === 0) {
        return null;
    }

    const copyMessage = async (): Promise<void> => {
        try {
            await navigator.clipboard.writeText(text);
            setFeedback({ success: true });
        } catch {
            setFeedback({ success: false });
        }
    };

    const label = t("transcript.copyMessage");
    const status = feedback
        ? t(feedback.success ? "transcript.copied" : "transcript.copyFailed")
        : "";
    const Icon = feedback ? (feedback.success ? Check : CircleAlert) : Copy;

    return (
        <>
            <Button
                type="button"
                variant="muted"
                size="icon-xs"
                aria-label={label}
                title={status || label}
                onClick={() => void copyMessage()}
            >
                <Icon aria-hidden="true" />
            </Button>
            <span role="status" className="sr-only">{status}</span>
        </>
    );
}
