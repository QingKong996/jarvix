import { useCallback, useEffect, useState } from "react";
import { LoaderCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import {
    IDLE_SANDBOX_ACTIVITY,
    type SandboxActivity
} from "../../../../protocol/sandbox-activity.ts";
import { CHAT_COLUMN, CONTENT_GUTTER } from "../../layout.ts";

const bridge = window.jarvix;
const VISIBILITY_DELAY_MS = 500;

export function SandboxActivityStatus() {
    const { t } = useTranslation();
    const [activity, setActivity] = useState<SandboxActivity>(IDLE_SANDBOX_ACTIVITY);
    const [visible, setVisible] = useState(false);

    const applyActivity = useCallback((next: SandboxActivity): void => {
        setActivity((current) => (
            next.revision >= current.revision ? next : current
        ));
    }, []);

    useEffect(() => {
        if (!bridge) {
            return;
        }
        let active = true;
        const unsubscribe = bridge.onSandboxActivity((next) => {
            if (active) {
                applyActivity(next);
            }
        });
        void bridge.getSandboxActivity()
            .then((next) => {
                if (active) {
                    applyActivity(next);
                }
            })
            .catch(() => undefined);
        return () => {
            active = false;
            unsubscribe();
        };
    }, [applyActivity]);

    const running = activity.state === "running";
    useEffect(() => {
        if (!running) {
            setVisible(false);
            return;
        }
        const timer = setTimeout(() => setVisible(true), VISIBILITY_DELAY_MS);
        return () => clearTimeout(timer);
    }, [running]);

    if (activity.state !== "running" || !visible) {
        return null;
    }

    const label = activity.kind === "prewarm"
        ? t("sandbox.activity.prewarming", {
            completed: activity.completed,
            total: activity.total
        })
        : t("sandbox.activity.preparing");

    return (
        <div className={cn(CONTENT_GUTTER, "shrink-0 pt-1")}>
            <div className={cn(CHAT_COLUMN, "flex justify-center")}>
                <div
                    role="status"
                    aria-live="polite"
                    aria-atomic="true"
                    data-testid="sandbox-activity"
                    className="flex max-w-full items-center gap-2 rounded-full bg-secondary px-2.5 py-1 text-xs text-muted-foreground"
                >
                    <LoaderCircle className="size-3.5 shrink-0 animate-spin" />
                    <span className="truncate">{label}</span>
                </div>
            </div>
        </div>
    );
}
