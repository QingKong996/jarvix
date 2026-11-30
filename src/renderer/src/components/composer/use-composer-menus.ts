import {
    useEffect,
    useState,
    type KeyboardEvent,
    type RefObject
} from "react";
import type { TFunction } from "i18next";
import type {
    JarvixPathCompletion,
    JarvixPathCompletionResult
} from "../../../../protocol/path-completion.ts";
import type { JarvixSessionContext } from "../../../../protocol/session.ts";
import type { JarvixSkill } from "../../../../protocol/skill.ts";
import {
    composerCommands,
    type ComposerCommand
} from "./composer-command-catalog.ts";
import {
    cycleCommandIndex,
    detectSlashCommand,
    filterSlashCommands
} from "./composer-commands.ts";
import { pathCompletionKeyAction } from "./composer-path-keyboard.ts";
import {
    completePathMentionText,
    detectPathMention,
    pathMentionFor,
    type SelectedPathMention
} from "./composer-path-mentions.ts";
import { skillMentionFor } from "./composer-skill-mentions.ts";
import type { ComposerRichInputHandle } from "./ComposerRichInput.tsx";

type PathNavigation = {
    menuKey: string;
    index: number;
    path?: string;
};

type UseComposerMenusOptions = {
    t: TFunction;
    skills: readonly JarvixSkill[];
    running: boolean;
    goalEditing: boolean;
    inputFocused: boolean;
    inputDisabled: boolean;
    value: string;
    selection: { start: number; end: number };
    pathMentions: readonly SelectedPathMention[];
    sessionContext: JarvixSessionContext;
    richInputRef: RefObject<ComposerRichInputHandle | null>;
    onPathComplete: (
        query: string,
        context: JarvixSessionContext
    ) => Promise<JarvixPathCompletionResult>;
    onEnterGoalEditing: () => void;
};

const EMPTY_COMPLETIONS = { menuKey: "", result: { entries: [] as JarvixPathCompletion[] } };

/** Manages slash-command and @path completion menus and keyboard navigation for Composer. */
export function useComposerMenus({
    t,
    skills,
    running,
    goalEditing,
    inputFocused,
    inputDisabled,
    value,
    selection,
    pathMentions,
    sessionContext,
    richInputRef,
    onPathComplete,
    onEnterGoalEditing
}: UseComposerMenusOptions) {
    const [commandNavigation, setCommandNavigation] = useState({ menuKey: "", index: 0 });
    const [pathNavigation, setPathNavigation] = useState<PathNavigation>({
        menuKey: "",
        index: 0
    });
    const [pathCompletions, setPathCompletions] = useState<{
        menuKey: string;
        result: JarvixPathCompletionResult;
    }>(EMPTY_COMPLETIONS);

    const commands = composerCommands(t, skills).filter(
        (command) => !(running && command.id === "goal")
    );
    const slashTrigger = goalEditing
        ? null
        : detectSlashCommand(value, selection.start, selection.end);
    const matchingCommands = slashTrigger
        ? filterSlashCommands(commands, slashTrigger.query)
        : [];
    const commandMenuKey = slashTrigger
        ? `${slashTrigger.tokenStart}:${slashTrigger.tokenEnd}:${slashTrigger.query}`
        : "";
    const commandMenuOpen = inputFocused && !inputDisabled && matchingCommands.length > 0;
    const activeCommandIndex = !commandMenuOpen
        ? -1
        : commandNavigation.menuKey === commandMenuKey
            ? Math.min(commandNavigation.index, matchingCommands.length - 1)
            : 0;
    const activeCommand = matchingCommands[activeCommandIndex];

    const pathTrigger = detectPathMention(value, selection.start, selection.end);
    const pathQuery = pathTrigger?.query ?? "";
    const pathMenuKey = pathTrigger
        ? `${pathTrigger.tokenStart}:${pathTrigger.tokenEnd}:${pathTrigger.query}`
        : "";
    const pathCompletionResult = pathCompletions.menuKey === pathMenuKey
        ? pathCompletions.result
        : null;
    const matchingPaths = pathCompletionResult?.entries ?? [];
    const pathCompletionPending = inputFocused
        && !inputDisabled
        && pathTrigger !== null
        && pathCompletions.menuKey !== pathMenuKey;
    const pathMenuOpen = inputFocused
        && !inputDisabled
        && pathTrigger !== null
        && pathCompletionResult !== null
        && matchingPaths.length > 0;
    const activePathIndex = !pathMenuOpen
        ? -1
        : pathNavigation.menuKey === pathMenuKey
            ? pathNavigation.path
                ? Math.max(
                    0,
                    matchingPaths.findIndex(
                        (path) => path.path === pathNavigation.path
                    )
                )
                : Math.min(pathNavigation.index, matchingPaths.length - 1)
            : 0;
    const activePath = matchingPaths[activePathIndex];

    useEffect(() => {
        if (!pathTrigger || !inputFocused || inputDisabled) {
            setPathCompletions((current) => current.menuKey === ""
                ? current
                : EMPTY_COMPLETIONS);
            return;
        }
        let cancelled = false;
        const menuKey = pathMenuKey;
        const timer = window.setTimeout(() => {
            void onPathComplete(pathQuery, sessionContext)
                .then((result) => {
                    if (!cancelled) {
                        setPathCompletions({ menuKey, result });
                    }
                })
                .catch(() => {
                    if (!cancelled) {
                        setPathCompletions({
                            menuKey,
                            result: { entries: [] }
                        });
                    }
                });
        }, 80);
        return () => {
            cancelled = true;
            window.clearTimeout(timer);
        };
    }, [
        inputDisabled,
        inputFocused,
        onPathComplete,
        pathMenuKey,
        pathQuery,
        sessionContext
    ]);

    function resetMenus(): void {
        setCommandNavigation({ menuKey: "", index: 0 });
        setPathNavigation({ menuKey: "", index: 0 });
        setPathCompletions(EMPTY_COMPLETIONS);
    }

    function clearPathMenu(): void {
        setPathNavigation({ menuKey: "", index: 0 });
        setPathCompletions(EMPTY_COMPLETIONS);
    }

    function clearCommandMenu(): void {
        setCommandNavigation({ menuKey: "", index: 0 });
    }

    function setActiveCommandIndex(index: number): void {
        setCommandNavigation({ menuKey: commandMenuKey, index });
    }

    function moveCommandSelection(delta: number): void {
        if (!commandMenuOpen) {
            return;
        }
        setActiveCommandIndex(cycleCommandIndex(
            activeCommandIndex,
            delta,
            matchingCommands.length
        ));
    }

    function setActivePathIndex(index: number): void {
        setPathNavigation({ menuKey: pathMenuKey, index });
    }

    function movePathSelection(delta: number): void {
        if (!pathMenuOpen) {
            return;
        }
        setActivePathIndex(cycleCommandIndex(
            activePathIndex,
            delta,
            matchingPaths.length
        ));
    }

    function selectPath(completion: JarvixPathCompletion): void {
        const initialMention = pathMentionFor(completion);
        const mention = pathMentions.some(
            (item) => item.token === initialMention.token
                && item.path !== initialMention.path
        )
            ? pathMentionFor(completion, true)
            : initialMention;
        if (!richInputRef.current?.insertMention(mention)) {
            return;
        }
        clearPathMenu();
    }

    function completePathText(completion: JarvixPathCompletion): void {
        if (!pathTrigger) {
            return;
        }
        const { tokenStart, tokenEnd } = pathTrigger;
        const completed = completePathMentionText(
            value,
            pathTrigger,
            completion
        );

        richInputRef.current?.replaceRange(
            tokenStart,
            tokenEnd,
            completed.token
        );

        const nextTrigger = completed.trigger;
        if (!nextTrigger) {
            setPathCompletions(EMPTY_COMPLETIONS);
            return;
        }
        const nextMenuKey = [
            nextTrigger.tokenStart,
            nextTrigger.tokenEnd,
            nextTrigger.query
        ].join(":");
        setPathCompletions({
            menuKey: nextMenuKey,
            result: { entries: [completion] }
        });
        setPathNavigation({
            menuKey: nextMenuKey,
            index: 0,
            path: completion.path
        });
    }

    function selectCommand(command: ComposerCommand): void {
        if (!slashTrigger) {
            return;
        }

        if (command.id === "goal") {
            const removalEnd = value[slashTrigger.tokenEnd] === " "
                ? slashTrigger.tokenEnd + 1
                : slashTrigger.tokenEnd;
            richInputRef.current?.replaceRange(
                slashTrigger.tokenStart,
                removalEnd,
                ""
            );
            onEnterGoalEditing();
            clearCommandMenu();
            return;
        }

        if (command.skill) {
            richInputRef.current?.replaceRangeWithSkillMention(
                slashTrigger.tokenStart,
                slashTrigger.tokenEnd,
                skillMentionFor(command.skill)
            );
            clearCommandMenu();
            return;
        }

        richInputRef.current?.replaceRange(
            slashTrigger.tokenStart,
            slashTrigger.tokenEnd,
            `/${command.id} `
        );
        clearCommandMenu();
    }

    function handleKeyDown(event: KeyboardEvent<HTMLDivElement>): void {
        if (event.nativeEvent.isComposing) {
            return;
        }

        const unmodified = !event.ctrlKey && !event.metaKey && !event.altKey;
        if (pathCompletionPending && event.key === "Enter" && !event.shiftKey && unmodified) {
            event.preventDefault();
            event.stopPropagation();
            return;
        }

        if (pathMenuOpen && unmodified) {
            const action = pathCompletionKeyAction(event.key, event.shiftKey);
            if (action === "previous" || action === "next") {
                event.preventDefault();
                event.stopPropagation();
                movePathSelection(action === "next" ? 1 : -1);
                return;
            }
            if (action === "complete" && activePath) {
                event.preventDefault();
                event.stopPropagation();
                completePathText(activePath);
                return;
            }
            if (action === "confirm") {
                event.preventDefault();
                event.stopPropagation();
                if (activePath) {
                    selectPath(activePath);
                }
                return;
            }
        }

        if (commandMenuOpen && unmodified) {
            if (event.key === "Tab") {
                event.preventDefault();
                event.stopPropagation();
                moveCommandSelection(event.shiftKey ? -1 : 1);
                return;
            }
            if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                event.stopPropagation();
                moveCommandSelection(event.key === "ArrowDown" ? 1 : -1);
                return;
            }
            if (event.key === "Enter" && !event.shiftKey && activeCommand) {
                event.preventDefault();
                event.stopPropagation();
                selectCommand(activeCommand);
                return;
            }
        }

        if (event.key !== "Enter" || event.shiftKey || !unmodified) {
            return;
        }

        event.preventDefault();
        event.stopPropagation();
        event.currentTarget.closest("form")?.requestSubmit();
    }

    return {
        commandMenuOpen,
        matchingCommands,
        activeCommandIndex,
        activeCommand,
        setActiveCommandIndex,
        selectCommand,
        clearCommandMenu,
        pathMenuOpen,
        pathQuery,
        matchingPaths,
        activePathIndex,
        activePath,
        setActivePathIndex,
        selectPath,
        clearPathMenu,
        resetMenus,
        handleKeyDown
    };
}
