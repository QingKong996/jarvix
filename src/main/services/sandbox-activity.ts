import {
    IDLE_SANDBOX_ACTIVITY,
    type SandboxActivity
} from "../../protocol/sandbox-activity.ts";

type ActivityListener = (activity: SandboxActivity) => void;

export class SandboxActivityService {
    private readonly listeners = new Set<ActivityListener>();
    private revision = 0;
    private prewarm: Extract<SandboxActivity, { kind: "prewarm" }> | null = null;
    private preparations = 0;
    private activity: SandboxActivity = IDLE_SANDBOX_ACTIVITY;

    get(): SandboxActivity {
        return this.activity;
    }

    setPrewarm(completed: number, total: number): void {
        this.prewarm = {
            revision: 0,
            state: "running",
            kind: "prewarm",
            completed,
            total
        };
        this.publish();
    }

    clearPrewarm(): void {
        if (this.prewarm === null) {
            return;
        }
        this.prewarm = null;
        this.publish();
    }

    beginPreparation(): () => void {
        this.preparations += 1;
        if (this.preparations === 1 && this.prewarm === null) {
            this.publish();
        }

        let finished = false;
        return () => {
            if (finished) {
                return;
            }
            finished = true;
            this.preparations = Math.max(0, this.preparations - 1);
            if (this.preparations === 0 && this.prewarm === null) {
                this.publish();
            }
        };
    }

    subscribe(listener: ActivityListener): () => void {
        this.listeners.add(listener);
        return () => {
            this.listeners.delete(listener);
        };
    }

    private publish(): void {
        this.revision += 1;
        const activity: SandboxActivity = this.prewarm
            ? {
                ...this.prewarm,
                revision: this.revision
            }
            : this.preparations > 0
                ? {
                    revision: this.revision,
                    state: "running",
                    kind: "prepare"
                }
                : {
                    revision: this.revision,
                    state: "idle"
                };
        this.activity = activity;
        for (const listener of this.listeners) {
            listener(activity);
        }
    }
}
