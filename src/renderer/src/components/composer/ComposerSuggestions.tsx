import { useEffect, useRef, type ReactNode } from "react";
import { ChevronRight, type LucideIcon } from "lucide-react";
import { motion } from "motion/react";
import { cn } from "cn";
import { CHAT_COLUMN } from "../../layout.ts";
import { quickTransition } from "../../motion.ts";

type Suggestion = {
    key: string;
    id: string;
    icon: LucideIcon;
    label: ReactNode;
    description: ReactNode;
    hasSubmenu?: boolean;
    select(): void;
};

type ComposerSuggestionsProps = {
    kind: "path" | "command";
    label: string;
    options: readonly Suggestion[];
    activeIndex: number;
    onActiveIndexChange(index: number): void;
};

export function ComposerSuggestions({ kind, label, options, activeIndex, onActiveIndexChange }: ComposerSuggestionsProps) {
    const activeOption = useRef<HTMLButtonElement>(null);
    const activeKey = options[activeIndex]?.key;

    useEffect(() => {
        if (activeKey) {
            activeOption.current?.scrollIntoView({ block: "nearest" });
        }
    }, [activeKey]);

    return (
        <motion.div
            id={`composer-${kind}-menu`}
            role="listbox"
            aria-label={label}
            initial={{ opacity: 0, y: 6, scale: 0.99 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 4, scale: 0.99 }}
            transition={quickTransition}
            className={cn(
                CHAT_COLUMN,
                "mb-2 overflow-hidden rounded-2xl border border-border-strong bg-popover p-1.5 shadow-popover-strong dark:shadow-popover-strong-dark"
            )}
        >
            <div className="max-h-[min(24rem,50vh)] overflow-y-auto">
                {options.map(({ key, id, icon: Icon, label, description, hasSubmenu, select }, index) => {
                    const active = index === activeIndex;
                    return (
                        <button
                            key={key}
                            ref={active ? activeOption : undefined}
                            id={`composer-${kind}-${id}`}
                            type="button"
                            role="option"
                            aria-selected={active}
                            tabIndex={-1}
                            onMouseDown={(event) => event.preventDefault()}
                            onMouseEnter={() => onActiveIndexChange(index)}
                            onClick={select}
                            className={cn(
                                "flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left outline-none transition-colors",
                                active ? "bg-accent text-accent-foreground" : "hover:bg-accent/60"
                            )}
                        >
                            <Icon aria-hidden="true" className={cn(
                                "size-4 shrink-0",
                                active ? "text-foreground" : "text-muted-foreground"
                            )} />
                            <span className="shrink-0 text-sm font-medium">{label}</span>
                            <span className="min-w-0 truncate text-xs text-muted-foreground">{description}</span>
                            {hasSubmenu ? (
                                <ChevronRight aria-hidden="true" className="ml-auto size-3.5 shrink-0 text-muted-foreground opacity-70" />
                            ) : null}
                        </button>
                    );
                })}
            </div>
        </motion.div>
    );
}
