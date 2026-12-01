import { ArrowUpRight, LoaderCircle, Search } from "lucide-react";
import { cn } from "cn";
import { useTranslation } from "react-i18next";
import type { WebSearchView } from "../../../../../protocol/tool.ts";
import { parseWebUrl, WEB_SEARCH_PROVIDER_LABELS } from "../../../../../protocol/web-search.ts";

export function WebSearchToolCall({ data, active }: { data: WebSearchView; active: boolean }) {
    const { t } = useTranslation();
    const results = data.results.flatMap((result) => {
        const url = parseWebUrl(result.url);
        return url ? [{ ...result, url }] : [];
    });
    const provider = data.provider ? WEB_SEARCH_PROVIDER_LABELS[data.provider] : null;
    const failed = data.status === "failed" || data.status === "timed_out";

    return (
        <div
            data-slot="web-search-tool"
            className="min-w-0 overflow-hidden rounded-xl border border-border/80 bg-surface-subtle"
        >
            <div className="flex items-center gap-2.5 px-3 py-2.5">
                {active ? (
                    <LoaderCircle aria-hidden="true" className="size-4 shrink-0 animate-spin text-muted-foreground" />
                ) : (
                    <Search aria-hidden="true" className="size-4 shrink-0 text-muted-foreground" />
                )}
                <div className="min-w-0 flex-1">
                    <p className="text-compact font-medium wrap-anywhere text-foreground">
                        {data.query || t("tools.webSearch")}
                    </p>
                    {active ? (
                        <p role="status" className="text-xs text-muted-foreground">{t("tools.webSearchDetails.searching")}</p>
                    ) : data.status === "completed" && !data.output ? (
                        <p className="text-xs text-muted-foreground">{t("tools.webSearchDetails.results", { count: results.length })}</p>
                    ) : null}
                </div>
                {provider ? (
                    <span className="shrink-0 rounded-full border border-border/70 bg-background px-2 py-0.5 text-mini text-muted-foreground">
                        {provider}
                    </span>
                ) : null}
            </div>
            {results.length > 0 ? (
                <ul
                    aria-label={t("tools.webSearchDetails.resultList")}
                    className="divide-y divide-border/70 border-t border-border/80 bg-background"
                >
                    {results.map(({ title, url, snippet }, index) => (
                        <li key={`${url.href}:${index}`}>
                            <a
                                href={url.href}
                                target="_blank"
                                rel="noopener noreferrer"
                                title={url.href}
                                className="group flex min-w-0 items-start gap-2.5 px-3 py-2.5 transition-colors hover:bg-surface-subtle focus-visible:bg-surface-subtle focus-visible:ring-2 focus-visible:ring-ring/40 focus-visible:outline-none focus-visible:ring-inset"
                            >
                                <div className="min-w-0 flex-1">
                                    <p className="line-clamp-2 text-compact font-medium wrap-anywhere text-foreground">
                                        {title || url.hostname}
                                    </p>
                                    <p className="truncate text-mini text-muted-foreground">{url.host}</p>
                                    {snippet ? (
                                        <p className="mt-0.5 line-clamp-2 text-xs leading-relaxed wrap-anywhere text-muted-foreground">
                                            {snippet}
                                        </p>
                                    ) : null}
                                </div>
                                <ArrowUpRight aria-hidden="true" className="mt-0.5 size-3.5 shrink-0 text-muted-foreground group-hover:text-foreground" />
                            </a>
                        </li>
                    ))}
                </ul>
            ) : null}
            {data.output ? (
                <p
                    role={failed ? "alert" : undefined}
                    className={cn(
                        "border-t border-border/80 px-3 py-2.5 text-xs leading-relaxed wrap-anywhere whitespace-pre-wrap",
                        failed ? "text-destructive" : "text-muted-foreground"
                    )}
                >
                    {data.output}
                </p>
            ) : null}
        </div>
    );
}
