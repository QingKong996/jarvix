export type SandboxActivity =
    | {
        revision: number;
        state: "idle";
    }
    | {
        revision: number;
        state: "running";
        kind: "prewarm";
        completed: number;
        total: number;
    }
    | {
        revision: number;
        state: "running";
        kind: "prepare";
    };

export const IDLE_SANDBOX_ACTIVITY: SandboxActivity = {
    revision: 0,
    state: "idle"
};
