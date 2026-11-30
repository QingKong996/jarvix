import { useEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { motion } from "motion/react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { AnimatedCollapsibleContent, Collapsible, CollapsibleTrigger } from "@/components/ui/collapsible";
import { quickTransition } from "../../motion.ts";

type ThinkingBlockProps = {
    text: string;
    streaming?: boolean;
    label?: string | null;
};

export function ThinkingBlock({ text, streaming = false, label }: ThinkingBlockProps) {
    const { t } = useTranslation();
    const [open, setOpen] = useState(streaming);
    const defaultLabel = streaming ? t("thinking.streaming") : t("thinking.label");
    const displayLabel = label === undefined ? defaultLabel : label;

    useEffect(() => {
        if (!streaming) {
            setOpen(false);
        }
    }, [streaming]);

    return (
        <Collapsible open={open} onOpenChange={setOpen} className="flex flex-col gap-1.5">
            <CollapsibleTrigger
                type="button"
                aria-label={displayLabel ?? t("system.message")}
                className="group -ml-2 flex w-fit items-center gap-1.5 rounded-lg px-2 py-0 text-compact text-muted-foreground transition-colors outline-none select-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/25"
            >
                <motion.span
                    aria-hidden="true"
                    animate={{ rotate: open ? 90 : 0 }}
                    transition={quickTransition}
                    className="inline-flex shrink-0"
                >
                    <ChevronRight className="size-3.5" />
                </motion.span>
                {displayLabel ? (
                    <span className={cn("font-medium", streaming && "animate-pulse")}>{displayLabel}</span>
                ) : null}
            </CollapsibleTrigger>

            <AnimatedCollapsibleContent>
                <p className="ml-1.5 border-l border-border pl-3.5 text-compact leading-relaxed whitespace-pre-wrap text-muted-foreground">
                    {text}
                </p>
            </AnimatedCollapsibleContent>
        </Collapsible>
    );
}
