import { Node, mergeAttributes } from "@tiptap/core";
import { NodeViewWrapper, ReactNodeViewRenderer, type ReactNodeViewProps } from "@tiptap/react";
import { Sparkles, X } from "lucide-react";
import type { MouseEvent } from "react";
import { Tooltip as TooltipPrimitive } from "radix-ui";
import { cn } from "cn";
import { pathIcon } from "./path-icons.ts";
import { PATH_MENTION_NODE_NAME, serializedPathMention, type SelectedPathMention } from "./composer-path-mentions.ts";
import { SKILL_MENTION_NODE_NAME, serializedSkillMention } from "./composer-skill-mentions.ts";

const mention = Node.create({
    group: "inline",
    inline: true,
    atom: true,
    selectable: true,

    addNodeView() {
        return ReactNodeViewRenderer(MentionChip);
    }
});

export const PathMention = mention.extend({
    name: PATH_MENTION_NODE_NAME,

    addAttributes() {
        return {
            token: { default: "" },
            path: { default: "" },
            name: { default: "" },
            kind: { default: "file" }
        };
    },

    parseHTML() {
        return [{
            tag: "span[data-path-mention]",
            getAttrs: (element) => {
                const { dataset, textContent } = element as HTMLElement;
                return {
                    token: dataset.token ?? "",
                    path: dataset.path ?? "",
                    name: dataset.name ?? textContent ?? "",
                    kind: dataset.kind === "directory" ? "directory" : "file"
                };
            }
        }];
    },

    renderHTML({ node, HTMLAttributes }) {
        return ["span", mergeAttributes(HTMLAttributes, {
            "data-path-mention": "",
            "data-token": node.attrs.token,
            "data-path": node.attrs.path,
            "data-name": node.attrs.name,
            "data-kind": node.attrs.kind
        }), node.attrs.name];
    },

    renderText({ node }) {
        return serializedPathMention(node.attrs.token as string);
    }
});

export const SkillMention = mention.extend({
    name: SKILL_MENTION_NODE_NAME,

    addAttributes() {
        return {
            name: { default: "" },
            description: { default: "" }
        };
    },

    parseHTML() {
        return [{
            tag: "span[data-skill-mention]",
            getAttrs: (element) => {
                const { dataset } = element as HTMLElement;
                return {
                    name: dataset.name ?? "",
                    description: dataset.description ?? ""
                };
            }
        }];
    },

    renderHTML({ node, HTMLAttributes }) {
        return ["span", mergeAttributes(HTMLAttributes, {
            "data-skill-mention": "",
            "data-name": node.attrs.name,
            "data-description": node.attrs.description
        }), serializedSkillMention(node.attrs.name)];
    },

    renderText({ node }) {
        return serializedSkillMention(node.attrs.name as string);
    }
});

function MentionChip({ node, editor, getPos, deleteNode, selected }: ReactNodeViewProps) {
    const name = node.attrs.name as string;
    const path = node.type.name === PATH_MENTION_NODE_NAME ? node.attrs as SelectedPathMention : null;
    const Icon = path ? pathIcon(path.kind, name || path.path) : Sparkles;
    const tooltip = path ? path.path : node.attrs.description as string;

    function restoreText(event: MouseEvent<HTMLSpanElement>): void {
        event.preventDefault();
        event.stopPropagation();
        const position = getPos();
        const text = path ? path.token : name && serializedSkillMention(name);
        if (typeof position !== "number" || !text) {
            return;
        }
        editor.chain().focus()
            .insertContentAt({ from: position, to: position + node.nodeSize }, { type: "text", text })
            .setTextSelection(position + text.length)
            .run();
    }

    return (
        <TooltipPrimitive.Provider delayDuration={150}>
            <TooltipPrimitive.Root>
                <TooltipPrimitive.Trigger asChild>
                    <NodeViewWrapper
                        as="span"
                        contentEditable={false}
                        data-path-mention-node={path ? "" : undefined}
                        data-skill-mention-node={path ? undefined : ""}
                        className="inline-flex max-w-full items-center align-middle"
                    >
                        <span aria-hidden="true" className="h-5 w-[0.3em] shrink-0 select-none" />
                        <span
                            onClick={restoreText}
                            className={cn(
                                "group/mention relative inline-flex min-w-0 max-w-[min(20rem,70vw)] cursor-pointer items-center gap-1",
                                "rounded-md border border-border/80 bg-background px-2 py-0.5 text-dense leading-5",
                                "text-foreground transition-colors hover:border-border-strong",
                                selected && "ring-2 ring-ring/35"
                            )}
                        >
                            <span
                                role="button"
                                tabIndex={-1}
                                aria-label={`Remove ${name}`}
                                className="-ml-0.5 flex size-4 shrink-0 cursor-pointer items-center justify-center rounded-sm hover:bg-destructive/10 hover:text-destructive"
                                onMouseDown={(event) => {
                                    event.preventDefault();
                                    event.stopPropagation();
                                }}
                                onClick={(event) => {
                                    event.preventDefault();
                                    event.stopPropagation();
                                    deleteNode();
                                }}
                            >
                                <Icon className="size-3.5 group-hover/mention:hidden" />
                                <X className="hidden size-3.5 group-hover/mention:block" />
                            </span>
                            <span className="min-w-0 truncate">{name}</span>
                        </span>
                        <span aria-hidden="true" className="h-5 w-[0.3em] shrink-0 select-none" />
                    </NodeViewWrapper>
                </TooltipPrimitive.Trigger>
                <TooltipPrimitive.Portal>
                    <TooltipPrimitive.Content
                        side="top"
                        align="start"
                        sideOffset={6}
                        collisionPadding={8}
                        className={cn(
                            "z-50 max-w-[min(32rem,80vw)] rounded-lg border border-border-strong bg-popover px-2.5 py-1",
                            "text-xs leading-5 text-popover-foreground shadow-float dark:shadow-float-dark",
                            path && "break-all"
                        )}
                    >
                        {tooltip}
                    </TooltipPrimitive.Content>
                </TooltipPrimitive.Portal>
            </TooltipPrimitive.Root>
        </TooltipPrimitive.Provider>
    );
}
