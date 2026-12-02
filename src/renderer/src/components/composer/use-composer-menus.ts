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
    const inputReady = inputFocused && !inputDisabled;
    const commandMenuOpen = inputReady && matchingCommands.length > 0;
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
    const pathCompletionPending = inputReady && pathTrigger !== null && pathCompletionResult === null;
    const pathMenuOpen = inputReady && pathTrigger !== null && matchingPaths.length > 0;
    let activePathIndex = pathMenuOpen ? 0 : -1;
    if (pathMenuOpen && pathNavigation.menuKey === pathMenuKey) {
        activePathIndex = pathNavigation.path
            ? Math.max(0, matchingPaths.findIndex((path) => path.path === pathNavigation.path))
            : Math.min(pathNavigation.index, matchingPaths.length - 1);
    }
    const activePath = matchingPaths[activePathIndex];

    useEffect(() => {
        if (!pathMenuKey || !inputReady) {
            setPathCompletions((current) => current.menuKey === ""
                ? current
                : EMPTY_COMPLETIONS);
            return;
        }
        let cancelled = false;
        const publish = (result: JarvixPathCompletionResult): void => {
            if (!cancelled) {
                setPathCompletions({ menuKey: pathMenuKey, result });
            }
        };
        const timer = window.setTimeout(() => {
            void onPathComplete(pathQuery, sessionContext).then(publish, () => publish({ entries: [] }));
        }, 80);
        return () => {
            cancelled = true;
            window.clearTimeout(timer);
        };
    }, [inputReady, onPathComplete, pathMenuKey, pathQuery, sessionContext]);

    function resetMenus(): void {
        clearCommandMenu();
        clearPathMenu();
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
        setActiveCommandIndex(cycleCommandIndex(activeCommandIndex, delta, matchingCommands.length));
    }

    function setActivePathIndex(index: number): void {
        setPathNavigation({ menuKey: pathMenuKey, index });
    }

    function movePathSelection(delta: number): void {
        setActivePathIndex(cycleCommandIndex(activePathIndex, delta, matchingPaths.length));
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
        } else if (command.skill) {
            richInputRef.current?.replaceRangeWithSkillMention(
                slashTrigger.tokenStart,
                slashTrigger.tokenEnd,
                skillMentionFor(command.skill)
            );
        } else {
            richInputRef.current?.replaceRange(slashTrigger.tokenStart, slashTrigger.tokenEnd, `/${command.id} `);
        }
        clearCommandMenu();
    }

    function handleKeyDown(event: KeyboardEvent<HTMLDivElement>): void {
        if (event.nativeEvent.isComposing || event.ctrlKey || event.metaKey || event.altKey) {
            return;
        }

        if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            event.stopPropagation();
            if (pathCompletionPending) return;
            if (pathMenuOpen) {
                if (activePath) selectPath(activePath);
            } else if (activeCommand) {
                selectCommand(activeCommand);
            } else {
                event.currentTarget.closest("form")?.requestSubmit();
            }
            return;
        }

        if (pathMenuOpen) {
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
        }

        if (commandMenuOpen && (event.key === "Tab" || event.key === "ArrowDown" || event.key === "ArrowUp")) {
            event.preventDefault();
            event.stopPropagation();
            moveCommandSelection(event.key === "ArrowUp" || (event.key === "Tab" && event.shiftKey) ? -1 : 1);
        }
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
