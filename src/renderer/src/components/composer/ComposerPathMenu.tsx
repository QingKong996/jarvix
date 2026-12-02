import type { JarvixPathCompletion } from "../../../../protocol/path-completion.ts";
import { ComposerSuggestions } from "./ComposerSuggestions.tsx";
import { pathIcon } from "./path-icons.ts";

type ComposerPathMenuProps = {
    paths: readonly JarvixPathCompletion[];
    query: string;
    activeIndex: number;
    label: string;
    onActiveIndexChange(index: number): void;
    onSelect(path: JarvixPathCompletion): void;
};

export function ComposerPathMenu({
    paths,
    query,
    activeIndex,
    label,
    onActiveIndexChange,
    onSelect
}: ComposerPathMenuProps) {
    const nameQuery = querySegment(query);

    return (
        <ComposerSuggestions
            kind="path"
            label={label}
            activeIndex={activeIndex}
            onActiveIndexChange={onActiveIndexChange}
            options={paths.map((path, index) => ({
                key: path.path,
                id: String(index),
                icon: pathIcon(path.kind, path.name),
                label: <HighlightedPath value={path.name} query={nameQuery} />,
                description: <HighlightedPath value={path.relativePath} absoluteValue={path.path} query={query} />,
                select: () => onSelect(path)
            }))}
        />
    );
}

function HighlightedPath({
    value,
    absoluteValue,
    query
}: {
    value: string;
    absoluteValue?: string;
    query: string;
}) {
    const match = pathMatch(value, query, absoluteValue);
    if (!match) {
        return value;
    }

    const { start, end } = match;
    return (
        <>
            {value.slice(0, start)}
            <mark className="rounded-xs bg-foreground/12 px-0 text-inherit">{value.slice(start, end)}</mark>
            {value.slice(end)}
        </>
    );
}

function pathMatch(
    value: string,
    query: string,
    absoluteValue = value
): { start: number; end: number } | null {
    const absoluteMatch = /^(?:[A-Za-z]:[\\/]|[\\/])/u.test(query)
        && comparablePathText(absoluteValue).startsWith(comparablePathText(query));
    const matchQuery = absoluteMatch ? query : relativeQueryText(query);
    const valueSegments = pathSegments(value);
    const querySegments = pathSegments(matchQuery);
    const exact = /[\\/]$/u.test(matchQuery);

    // Prefer the longest query suffix, then its rightmost match in the displayed path.
    for (let queryStart = 0; queryStart < querySegments.length; queryStart += 1) {
        const suffix = querySegments.slice(queryStart);
        for (let start = valueSegments.length - suffix.length; start >= 0; start -= 1) {
            const matches = suffix.every((segment, index) => {
                const candidate = valueSegments[start + index]!.text;
                return !exact && index === suffix.length - 1
                    ? candidate.startsWith(segment.text)
                    : candidate === segment.text;
            });
            if (matches) {
                const last = valueSegments[start + suffix.length - 1]!;
                const end = last.start + suffix.at(-1)!.text.length;
                return {
                    start: valueSegments[start]!.start,
                    end: exact && /[\\/]/u.test(value[end] ?? "") ? end + 1 : end
                };
            }
        }
    }
    return null;
}

function querySegment(query: string): string {
    const normalized = comparablePathText(query);
    return normalized.slice(normalized.lastIndexOf("/") + 1);
}

function comparablePathText(value: string): string {
    return value.replace(/\\/gu, "/").toLowerCase();
}

function relativeQueryText(query: string): string {
    const value = query.replace(/\\/gu, "/").replace(/^(?:\.?\/)+/u, "");
    return value === "." ? "" : value;
}

function pathSegments(value: string) {
    return Array.from(value.matchAll(/[^\\/]+/gu), (match) => ({
        text: match[0].toLowerCase(),
        start: match.index
    }));
}
