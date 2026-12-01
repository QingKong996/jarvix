import { useEffect, useState } from "react";
import { Pause, Pencil, Play, Target, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import type { JarvixGoal } from "../../../../protocol/session.ts";
import { Button } from "../ui/button.tsx";

type GoalCardProps = {
    goal: JarvixGoal;
    running: boolean;
    disabled: boolean;
    onDelete(): void;
    onPause(): void;
    onResume(): void;
    onEdit(): void;
};

export function GoalCard({
    goal,
    running,
    disabled,
    onDelete,
    onPause,
    onResume,
    onEdit
}: GoalCardProps) {
    const { t } = useTranslation();
    const [now, setNow] = useState(() => Date.now());
    const completed = goal.status === "completed";
    const inProgress = goal.status === "in_progress";
    const canPause = inProgress && running;
    const action = canPause ? t("composer.goal.pause") : t("composer.goal.resume");

    useEffect(() => {
        if (!inProgress) {
            return;
        }
        const tick = () => setNow(Date.now());
        const timer = setInterval(tick, 1_000);
        tick();
        return () => clearInterval(timer);
    }, [inProgress, goal.createdAt]);

    return (
        <div
            data-testid="goal-card"
            data-status={goal.status}
            className={cn(
                "flex min-w-0 items-center gap-2 rounded-xl border border-border/80",
                "bg-surface-subtle px-3 py-2 text-foreground"
            )}
        >
            <Target
                aria-hidden="true"
                className={cn(
                    "size-4 shrink-0",
                    inProgress ? "text-foreground" : "text-muted-foreground"
                )}
            />
            <span className="shrink-0 text-xs font-medium">
                {t(`composer.goal.${goal.status}`)}
            </span>
            <span
                className="min-w-0 flex-1 truncate text-xs text-muted-foreground"
                title={goal.content}
            >
                {goal.content}
            </span>
            <span className="shrink-0 text-mini tabular-nums text-muted-foreground">
                {formatDuration((inProgress ? now : goal.updatedAt) - goal.createdAt)}
            </span>
            <div className="flex shrink-0 items-center">
                <Button
                    type="button"
                    variant="muted-accent"
                    size="icon-xs"
                    aria-label={t("composer.goal.delete")}
                    title={t("composer.goal.delete")}
                    disabled={disabled}
                    onClick={onDelete}
                >
                    <Trash2 />
                </Button>
                {!completed ? (
                    <Button
                        type="button"
                        variant="muted-accent"
                        size="icon-xs"
                        aria-label={action}
                        title={action}
                        disabled={!canPause && (disabled || running)}
                        onClick={canPause ? onPause : onResume}
                    >
                        {canPause ? <Pause /> : <Play />}
                    </Button>
                ) : null}
                <Button
                    type="button"
                    variant="muted-accent"
                    size="icon-xs"
                    aria-label={t("composer.goal.edit")}
                    title={t("composer.goal.edit")}
                    disabled={disabled || running}
                    onClick={onEdit}
                >
                    <Pencil />
                </Button>
            </div>
        </div>
    );
}

function formatDuration(milliseconds: number): string {
    const totalSeconds = Math.max(0, Math.floor(milliseconds / 1_000));
    const hours = Math.floor(totalSeconds / 3_600);
    const minutes = Math.floor((totalSeconds % 3_600) / 60);
    const seconds = totalSeconds % 60;
    if (hours > 0) {
        return `${hours}h ${minutes}m`;
    }
    if (minutes > 0) {
        return `${minutes}m ${seconds}s`;
    }
    return `${seconds}s`;
}
