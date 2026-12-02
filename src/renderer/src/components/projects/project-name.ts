export function projectNameFromPath(path: string): string {
    const normalized = path.trim().replace(/[\\/]+$/, "");
    if (!normalized) {
        return "";
    }
    const separator = Math.max(
        normalized.lastIndexOf("\\"),
        normalized.lastIndexOf("/")
    );
    return normalized.slice(separator + 1) || normalized;
}
