import {
    memo,
    type CSSProperties,
    useLayoutEffect,
    useMemo,
    useRef,
    useState
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import type { SessionMessageSelection } from "../../../../protocol/session.ts";
import { useCommitted, useInjected, useLive } from "./state/transcript-hooks.ts";
import type { CommittedTurn, LiveTurn } from "./state/types.ts";
import { CHAT_COLUMN, CONTENT_GUTTER } from "../../layout.ts";
import { ForkSessionDialog } from "../sessions/ForkSessionDialog.tsx";
import { AgentMailMessage } from "./AgentMailMessage.tsx";
import { CopyMessageButton } from "./CopyMessageButton.tsx";
import { ForkMessageButton } from "./ForkMessageButton.tsx";
import { Markdown } from "./Markdown.tsx";
import { ProcessGroup, type ProcessGroupEntry } from "./ProcessGroup.tsx";

const TRANSCRIPT_GAP_PX = 12;
const MESSAGE_ACTION_HEIGHT_PX = 28;
const VIRTUALIZATION_ENABLED = typeof window !== "undefined"
    && typeof window.ResizeObserver === "function";

type TranscriptData = {
    committed: readonly CommittedTurn[];
    live: LiveTurn | null;
    injected: readonly CommittedTurn[];
};

type ForkMessageAction = {
    disabled: boolean;
    request: (selection: SessionMessageSelection, trigger: HTMLButtonElement) => void;
};

type ForkTarget = {
    sessionId: string;
    selection: SessionMessageSelection;
};

type TranscriptItem =
    | {
        kind: "process";
        key: string;
        entries: ProcessGroupEntry[];
        durationMs?: number;
    } | {
        kind: "user";
        key: string;
        text: string;
        selection?: SessionMessageSelection;
    } | {
        kind: "mail";
        key: string;
        fromName: string;
        content: string;
        timestamp?: number;
    } | {
        kind: "text";
        key: string;
        text: string;
        streaming: boolean;
        selection?: SessionMessageSelection;
    } | {
        kind: "error";
        key: string;
        error: string;
    } | {
        kind: "generating";
        key: string;
    };

function buildTranscriptItems({
    committed,
    live,
    injected
}: TranscriptData): TranscriptItem[] {
    const items: TranscriptItem[] = [];
    let processEntries: ProcessGroupEntry[] = [];
    let processDurationMs: number | undefined;

    const addProcessDuration = (durationMs: number | undefined): void => {
        if (durationMs !== undefined && Number.isFinite(durationMs) && durationMs >= 0) {
            processDurationMs = (processDurationMs ?? 0) + durationMs;
        }
    };

    const flushProcess = (): void => {
        const first = processEntries[0];
        if (!first) {
            return;
        }
        items.push({
            kind: "process",
            key: `process:${first.key}`,
            entries: processEntries,
            durationMs: processDurationMs
        });
        processEntries = [];
        processDurationMs = undefined;
    };

    const pushUser = (turn: CommittedTurn): void => {
        flushProcess();
        items.push({
            kind: "user",
            key: `user:${turn.id}`,
            text: turn.text,
            selection: turn.messageId ? { messageId: turn.messageId } : undefined
        });
    };

    for (const turn of committed) {
        if (turn.role === "user") {
            pushUser(turn);
            continue;
        }
        if (turn.role === "mail") {
            flushProcess();
            items.push({
                kind: "mail",
                key: `mail:${turn.id}`,
                fromName: turn.mail?.fromName ?? "",
                content: turn.mail?.content ?? turn.text,
                timestamp: turn.mail?.timestamp
            });
            continue;
        }
        if (turn.role === "system") {
            processEntries.push({
                kind: "system",
                key: `system:${turn.id}`,
                text: turn.text
            });
            continue;
        }

        let processingMs = turn.processingMs;
        for (const [index, block] of turn.blocks.entries()) {
            if (block.type !== "text") {
                addProcessDuration(processingMs);
                processingMs = undefined;
            }
            if (block.type === "thinking") {
                processEntries.push({
                    kind: "thinking",
                    key: `${turn.id}:block:${index}`,
                    text: block.thinking
                });
                continue;
            }
            if (block.type === "tool") {
                addProcessDuration(block.durationMs);
                processEntries.push({
                    kind: "tool",
                    key: `tool:${block.toolCallId}`,
                    toolName: block.toolName,
                    data: block.data,
                    endReason: block.endReason
                });
                continue;
            }
            if (block.text.length === 0) {
                continue;
            }
            flushProcess();
            items.push({
                kind: "text",
                key: `text:${turn.id}:${index}`,
                text: block.text,
                streaming: false,
                selection: turn.messageId ? { messageId: turn.messageId, blockIndex: index } : undefined
            });
        }

        if (turn.error) {
            flushProcess();
            items.push({
                kind: "error",
                key: `error:${turn.id}`,
                error: turn.error
            });
        }
    }

    if (live) {
        const lastIndex = live.blocks.at(-1)?.index;
        const hasText = live.blocks.some((block) => (
            block.kind === "text" && block.text.length > 0
        ));

        for (const block of live.blocks) {
            if (block.kind === "thinking") {
                processEntries.push({
                    kind: "thinking",
                    key: `${live.id}:block:${block.index}`,
                    text: block.text,
                    streaming: block.index === lastIndex
                });
                continue;
            }
            if (block.text.length === 0) {
                continue;
            }
            flushProcess();
            items.push({
                kind: "text",
                key: `text:${live.id}:${block.index}`,
                text: block.text,
                streaming: block.index === lastIndex
            });
        }

        if (!hasText) {
            flushProcess();
            items.push({
                kind: "generating",
                key: `generating:${live.id}`
            });
        }
    }

    for (const turn of injected) {
        pushUser(turn);
    }
    flushProcess();
    return items;
}

function TranscriptMessageActions({ text, selection, fork }: {
    text: string;
    selection?: SessionMessageSelection;
    fork?: ForkMessageAction;
}) {
    if (!text.trim()) {
        return null;
    }
    return (
        <div className="flex items-center gap-1">
            <CopyMessageButton text={text} />
            {fork && selection ? (
                <ForkMessageButton disabled={fork.disabled} selection={selection} onFork={fork.request} />
            ) : null}
        </div>
    );
}

function TranscriptItemView({
    item,
    concise,
    fork
}: {
    item: TranscriptItem;
    concise: boolean;
    fork?: ForkMessageAction;
}) {
    const { t } = useTranslation();

    switch (item.kind) {
        case "process":
            return (
                <ProcessGroup
                    entries={item.entries}
                    defaultOpen={!concise}
                    durationMs={item.durationMs}
                />
            );
        case "user":
            return (
                <div className="flex flex-col items-end gap-1">
                    <p className="max-w-[82%] rounded-2xl bg-secondary px-4 py-2.5 text-sm leading-relaxed break-words whitespace-pre-wrap text-secondary-foreground">
                        {item.text}
                    </p>
                    <TranscriptMessageActions text={item.text} selection={item.selection} fork={fork} />
                </div>
            );
        case "mail":
            return (
                <AgentMailMessage
                    direction="received"
                    peerName={item.fromName || t("tools.agentTeam.unknownAgent")}
                    content={item.content}
                    timestamp={item.timestamp}
                />
            );
        case "text":
            return (
                <div className="flex flex-col gap-1">
                    <Markdown
                        text={item.text}
                        streaming={item.streaming}
                    />
                    <TranscriptMessageActions text={item.text} selection={item.selection} fork={fork} />
                </div>
            );
        case "error":
            return (
                <p
                    role="alert"
                    className="rounded-xl border border-destructive/25 bg-destructive/5 px-3.5 py-2.5 text-compact leading-relaxed text-destructive"
                >
                    {item.error}
                </p>
            );
        case "generating":
            return (
                <p className="animate-pulse text-compact text-muted-foreground">
                    {t("transcript.generating")}
                </p>
            );
    }
}

function estimateTranscriptItemSize(
    item: TranscriptItem,
    concise: boolean
): number {
    switch (item.kind) {
        case "process":
            return concise ? 28 : 160;
        case "user":
            return 64 + MESSAGE_ACTION_HEIGHT_PX;
        case "mail":
            return 96;
        case "text":
            return 200 + MESSAGE_ACTION_HEIGHT_PX;
        case "error":
            return 72;
        case "generating":
            return 24;
    }
}

function StaticTranscript({
    items,
    concise,
    fork
}: {
    items: readonly TranscriptItem[];
    concise: boolean;
    fork?: ForkMessageAction;
}) {
    return (
        <div className={cn("py-8", CONTENT_GUTTER)}>
            <div className={cn("flex flex-col gap-3", CHAT_COLUMN)}>
                {items.map((item) => (
                    <TranscriptItemView
                        key={item.key}
                        item={item}
                        concise={concise}
                        fork={fork}
                    />
                ))}
            </div>
        </div>
    );
}

function VirtualizedTranscript({
    items,
    sessionId,
    concise,
    fork,
    scrollElement
}: {
    items: readonly TranscriptItem[];
    sessionId: string | null;
    concise: boolean;
    fork?: ForkMessageAction;
    scrollElement: HTMLElement;
}) {
    const count = items.length;
    const virtualizer = useVirtualizer<HTMLElement, HTMLDivElement>({
        count,
        getScrollElement: () => scrollElement,
        estimateSize: (index) => estimateTranscriptItemSize(
            items[index]!,
            concise
        ),
        getItemKey: (index) => items[index]!.key,
        paddingStart: 32,
        paddingEnd: 32,
        gap: TRANSCRIPT_GAP_PX,
        overscan: 4,
        anchorTo: "end",
        followOnAppend: true,
        scrollEndThreshold: 80
    });
    const previousSessionId = useRef<string | null | undefined>(undefined);

    useLayoutEffect(() => {
        if (previousSessionId.current === sessionId) {
            return;
        }
        previousSessionId.current = sessionId;
        if (count > 0) {
            virtualizer.scrollToEnd();
        }
    }, [count, sessionId, virtualizer]);

    return (
        <div className={CONTENT_GUTTER}>
            <div
                className={cn("transcript-total-height relative", CHAT_COLUMN)}
                style={{
                    "--transcript-height": `${virtualizer.getTotalSize()}px`
                } as CSSProperties}
            >
                {virtualizer.getVirtualItems().map((virtualItem) => {
                    const item = items[virtualItem.index]!;
                    return (
                        <div
                            key={virtualItem.key}
                            ref={virtualizer.measureElement}
                            data-index={virtualItem.index}
                            className="transcript-item-offset absolute inset-x-0 top-0"
                            style={{
                                "--transcript-offset": `${virtualItem.start}px`
                            } as CSSProperties}
                        >
                            <TranscriptItemView
                                item={item}
                                concise={concise}
                                fork={fork}
                            />
                        </div>
                    );
                })}
            </div>
        </div>
    );
}

export const Transcript = memo(function Transcript({
    sessionId,
    concise = false,
    forkDisabled = false,
    onForkMessage
}: {
    sessionId: string | null;
    concise?: boolean;
    forkDisabled?: boolean;
    onForkMessage?: (sessionId: string, selection: SessionMessageSelection) => Promise<boolean>;
}) {
    const [scrollElement, setScrollElement] = useState<HTMLElement | null>(null);
    const [forkTarget, setForkTarget] = useState<ForkTarget | null>(null);
    const forkTriggerRef = useRef<HTMLButtonElement | null>(null);
    const committed = useCommitted();
    const live = useLive();
    const injected = useInjected();
    const items = useMemo(() => buildTranscriptItems({
        committed,
        live,
        injected
    }), [committed, live, injected]);
    const fork: ForkMessageAction | undefined = sessionId && onForkMessage ? {
        disabled: forkDisabled,
        request: (selection, trigger) => {
            forkTriggerRef.current = trigger;
            setForkTarget({ sessionId, selection });
        }
    } : undefined;
    const pendingFork = forkTarget?.sessionId === sessionId ? forkTarget : null;

    return (
        <section
            ref={setScrollElement}
            data-session-id={sessionId ?? undefined}
            className="overflow-anchor-none min-h-0 flex-1 overflow-x-hidden overflow-y-auto"
        >
            {VIRTUALIZATION_ENABLED ? (
                scrollElement ? (
                    <VirtualizedTranscript
                        items={items}
                        sessionId={sessionId}
                        concise={concise}
                        fork={fork}
                        scrollElement={scrollElement}
                    />
                ) : null
            ) : (
                <StaticTranscript items={items} concise={concise} fork={fork} />
            )}
            {onForkMessage ? (
                <ForkSessionDialog
                    open={pendingFork !== null}
                    disabled={forkDisabled}
                    trigger={forkTriggerRef}
                    onClose={() => setForkTarget(null)}
                    onConfirm={() => pendingFork
                        ? onForkMessage(pendingFork.sessionId, pendingFork.selection)
                        : Promise.resolve(false)}
                />
            ) : null}
        </section>
    );
});
