import { z } from "zod";

export const PERMISSION_MODES = [
    "auto-review",
    "full-access"
] as const;

export type PermissionMode = (typeof PERMISSION_MODES)[number];

export const DEFAULT_PERMISSION_MODE: PermissionMode = "auto-review";
export const permissionModeSchema = z.enum(PERMISSION_MODES);

export type PermissionReviewOutcome = "approved" | "denied" | "failed";

export type PermissionReviewSource = "llm" | "decision";

export function permissionModeOrDefault(value: unknown): PermissionMode {
    const parsed = permissionModeSchema.safeParse(value);
    return parsed.success ? parsed.data : DEFAULT_PERMISSION_MODE;
}
