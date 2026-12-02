import { Command } from "lucide-react";
import { ComposerSuggestions } from "./ComposerSuggestions.tsx";
import type { ComposerCommand } from "./composer-command-catalog.ts";

type ComposerCommandMenuProps = {
    commands: readonly ComposerCommand[];
    activeIndex: number;
    label: string;
    onActiveIndexChange(index: number): void;
    onSelect(command: ComposerCommand): void;
};

export function ComposerCommandMenu({
    commands,
    activeIndex,
    label,
    onActiveIndexChange,
    onSelect
}: ComposerCommandMenuProps) {
    return (
        <ComposerSuggestions
            kind="command"
            label={label}
            activeIndex={activeIndex}
            onActiveIndexChange={onActiveIndexChange}
            options={commands.map((command) => ({
                key: command.id,
                id: command.id,
                icon: command.icon ?? Command,
                label: command.label,
                description: command.description,
                hasSubmenu: command.hasSubmenu,
                select: () => onSelect(command)
            }))}
        />
    );
}
