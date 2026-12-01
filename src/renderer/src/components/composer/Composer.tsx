import {
    forwardRef,
    useImperativeHandle,
    useRef,
    useState,
    type FormEvent
} from "react";
import {
    ArrowUp,
    ChevronUp,
    Folder,
    Square,
    Target,
    X
} from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { Button } from "@/components/ui/button";
import type { JarvixConfig } from "../../../../protocol/config.ts";
import type { JarvixContextUsage } from "../../../../protocol/context-usage.ts";
import type {
    JarvixPathCompletion,
    JarvixPathCompletionResult
} from "../../../../protocol/path-completion.ts";
import type { PermissionMode } from "../../../../protocol/permission.ts";
import type { JarvixProject } from "../../../../protocol/project.ts";
import {
    isValidSkillName,
    type JarvixSkill
} from "../../../../protocol/skill.ts";
import type {
    JarvixGoal,
    JarvixSessionContext
} from "../../../../protocol/session.ts";
import { CHAT_COLUMN, CONTENT_GUTTER } from "../../layout.ts";
import { quickTransition } from "../../motion.ts";
import { SessionContextDialog } from "../sessions/SessionContextDialog.tsx";
import { ComposerCommandMenu } from "./composer-command-menu.tsx";
import {
    parseGoalCommand,
    parseSkillCommand
} from "./composer-commands.ts";
import {
    pathMentionFor,
    resolvePathMentions,
    type SelectedPathMention
} from "./composer-path-mentions.ts";
import { ComposerModelMenu } from "./ComposerModelMenu.tsx";
import { ComposerPathMenu } from "./ComposerPathMenu.tsx";
import { ComposerPermissionMenu } from "./ComposerPermissionMenu.tsx";
import {
    ComposerRichInput,
    type ComposerRichInputHandle,
    type EditorSnapshot
} from "./ComposerRichInput.tsx";
import { ContextUsageRing } from "./ContextUsageRing.tsx";
import { GoalCard } from "./GoalCard.tsx";
import { useComposerMenus } from "./use-composer-menus.ts";

type ComposerProps = {
    sessionId: string | null;
    disabled: boolean;
    running: boolean;
    projects: JarvixProject[];
    sessionContext: JarvixSessionContext;
    sessionPermission: PermissionMode;
    contextUsage: JarvixContextUsage | null;
    goal: JarvixGoal | null;
    skills: readonly JarvixSkill[];
    onSubmit: (question: string) => void;
    onGoalSubmit: (content: string) => void;
    onSkillLoad: (name: string) => Promise<void>;
    onGoalClear: () => void;
    onStop: () => void;
    config: JarvixConfig | null;
    onConfigChange: (config: JarvixConfig) => Promise<void>;
    onContextChange: (context: JarvixSessionContext) => Promise<void>;
    onPermissionChange: (permission: PermissionMode) => Promise<void>;
    onPathComplete: (
        query: string,
        context: JarvixSessionContext
    ) => Promise<JarvixPathCompletionResult>;
};

export type ComposerHandle = {
    addPathMentions(completions: readonly JarvixPathCompletion[]): void;
};

export const Composer = forwardRef<ComposerHandle, ComposerProps>(function Composer({
    sessionId,
    disabled,
    running,
    projects,
    sessionContext,
    sessionPermission,
    contextUsage,
    goal,
    skills,
    onSubmit,
    onGoalSubmit,
    onSkillLoad,
    onGoalClear,
    onStop,
    config,
    onConfigChange,
    onContextChange,
    onPermissionChange,
    onPathComplete
}, ref) {
    const { t } = useTranslation();
    const [value, setValue] = useState("");
    const hasUnfinishedGoal = goal !== null && goal.status !== "completed";
    const [goalEditing, setGoalEditing] = useState(false);
    const [saving, setSaving] = useState(false);
    const [permissionSaving, setPermissionSaving] = useState(false);
    const [error, setError] = useState("");
    const [contextOpen, setContextOpen] = useState(false);
    const [inputFocused, setInputFocused] = useState(false);
    const [selection, setSelection] = useState({ start: 0, end: 0 });
    const [pathMentions, setPathMentions] = useState<SelectedPathMention[]>([]);
    const richInputRef = useRef<ComposerRichInputHandle>(null);

    const selectedProject = projects.find((project) => project.id === sessionContext.projectId);
    const workingDirectoryName = sessionContext.workingDirectory
        ? sessionContext.workingDirectory.split(/[\\/]/).filter(Boolean).at(-1) ?? sessionContext.workingDirectory
        : null;
    const contextLabel = selectedProject?.name ?? workingDirectoryName ?? t("projects.temporary");
    const inputDisabled = disabled || saving || permissionSaving;

    const menus = useComposerMenus({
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
        onEnterGoalEditing: () => setGoalEditing(true)
    });

    useImperativeHandle(ref, () => ({
        addPathMentions(completions) {
            if (inputDisabled || completions.length === 0) {
                return;
            }
            const existing = new Set(pathMentions.map((mention) => mention.path));
            const mentions = completions
                .filter((completion) => !existing.has(completion.path))
                .map((completion) => pathMentionFor(completion));
            if (
                mentions.length === 0
                || !richInputRef.current?.insertPathMentions(mentions)
            ) {
                return;
            }
            menus.clearPathMenu();
        }
    }), [inputDisabled, menus, pathMentions]);

    async function saveConfig(next: JarvixConfig): Promise<boolean> {
        setSaving(true);
        setError("");
        try {
            await onConfigChange(next);
            return true;
        } catch (cause) {
            setError(String(cause));
            return false;
        } finally {
            setSaving(false);
        }
    }

    async function savePermission(next: PermissionMode): Promise<boolean> {
        setPermissionSaving(true);
        setError("");
        try {
            await onPermissionChange(next);
            return true;
        } catch {
            setError(t("composer.permissions.updateFailed"));
            return false;
        } finally {
            setPermissionSaving(false);
        }
    }

    async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
        event.preventDefault();
        if (inputDisabled) {
            return;
        }
        const text = value.trim();
        if (goalEditing) {
            const resolved = resolvePathMentions(text, pathMentions);
            if (!resolved.text || running) {
                return;
            }
            setGoalEditing(false);
            resetInput();
            onGoalSubmit(resolved.text);
            return;
        }
        const skillCommand = parseSkillCommand(value);
        if (skillCommand) {
            if (!skillCommand.name) {
                setError(t("composer.commands.skill.nameRequired"));
                return;
            }
            if (!isValidSkillName(skillCommand.name)) {
                setError(t("composer.commands.skill.invalidName"));
                return;
            }
            if (running) {
                setError(t("composer.commands.skill.running"));
                return;
            }
            setSaving(true);
            setError("");
            try {
                await onSkillLoad(skillCommand.name);
                resetInput();
            } catch (cause) {
                setError(cause instanceof Error ? cause.message : String(cause));
            } finally {
                setSaving(false);
            }
            return;
        }
        const goalCommand = running ? null : parseGoalCommand(value);
        if (goalCommand) {
            const resolved = resolvePathMentions(goalCommand.content, pathMentions);
            resetInput();
            if (resolved.text) {
                setGoalEditing(false);
                onGoalSubmit(resolved.text);
            } else {
                setGoalEditing(true);
            }
            return;
        }
        const resolved = resolvePathMentions(text, pathMentions);
        if (!resolved.text && !hasUnfinishedGoal) {
            return;
        }
        if (!resolved.text && running) {
            return;
        }
        resetInput();
        onSubmit(resolved.text);
    }

    function resetInput(): void {
        setValue("");
        setSelection({ start: 0, end: 0 });
        setPathMentions([]);
        menus.resetMenus();
        richInputRef.current?.clear();
    }

    function handleEditorChange(snapshot: EditorSnapshot): void {
        setValue(snapshot.value);
        setSelection(snapshot.selection);
        setPathMentions(snapshot.mentions);
    }

    function beginGoalEdit(content: string): void {
        setGoalEditing(true);
        menus.clearCommandMenu();
        richInputRef.current?.setPlainText(content);
    }

    function toggleGoalEditing(): void {
        if (goalEditing) {
            setGoalEditing(false);
            resetInput();
            return;
        }
        beginGoalEdit(goal?.content ?? "");
    }

    return (
        <>
            <div className={cn(CONTENT_GUTTER, "py-4")}>
                <AnimatePresence initial={false}>
                    {menus.pathMenuOpen ? (
                        <ComposerPathMenu
                            paths={menus.matchingPaths}
                            query={menus.pathQuery}
                            activeIndex={menus.activePathIndex}
                            label={t("composer.paths.label")}
                            onActiveIndexChange={menus.setActivePathIndex}
                            onSelect={menus.selectPath}
                        />
                    ) : menus.commandMenuOpen ? (
                        <ComposerCommandMenu
                            commands={menus.matchingCommands}
                            activeIndex={menus.activeCommandIndex}
                            label={t("composer.commands.label")}
                            onActiveIndexChange={menus.setActiveCommandIndex}
                            onSelect={menus.selectCommand}
                        />
                    ) : null}
                </AnimatePresence>
                <form data-testid="composer-form" onSubmit={handleSubmit}>
                    {goal ? (
                        <div className={cn(CHAT_COLUMN, "mb-2")}>
                            <GoalCard
                                goal={goal}
                                running={running}
                                disabled={inputDisabled}
                                onDelete={onGoalClear}
                                onPause={onStop}
                                onResume={() => onSubmit("")}
                                onEdit={() => beginGoalEdit(goal.content)}
                            />
                        </div>
                    ) : null}
                    <div className={cn(CHAT_COLUMN, "flex flex-col gap-2 rounded-2xl border border-border-strong bg-composer px-3.5 pt-3 pb-2.5 shadow-soft transition-colors focus-within:border-foreground/35 dark:shadow-none")}>
                        <ComposerRichInput
                            ref={richInputRef}
                            disabled={inputDisabled}
                            placeholder={goalEditing
                                ? t("composer.goal.placeholder")
                                : t("composer.placeholder")}
                            ariaLabel={goalEditing
                                ? t("composer.goal.placeholder")
                                : t("composer.placeholder")}
                            ariaExpanded={menus.commandMenuOpen || menus.pathMenuOpen}
                            ariaControls={menus.pathMenuOpen
                                ? "composer-path-menu"
                                : menus.commandMenuOpen
                                    ? "composer-command-menu"
                                    : undefined}
                            ariaActiveDescendant={menus.pathMenuOpen && menus.activePath
                                ? `composer-path-${menus.activePathIndex}`
                                : menus.activeCommand
                                    ? `composer-command-${menus.activeCommand.id}`
                                    : undefined}
                            onChange={handleEditorChange}
                            onSelectionChange={setSelection}
                            onFocus={() => setInputFocused(true)}
                            onBlur={() => setInputFocused(false)}
                            onKeyDown={menus.handleKeyDown}
                        />

                        <div className="flex min-w-0 items-center gap-1">
                            <Button
                                type="button"
                                variant="muted"
                                size="menu"
                                onClick={() => setContextOpen(true)}
                                disabled={disabled || running || saving || permissionSaving}
                                aria-haspopup="dialog"
                                aria-expanded={contextOpen}
                                data-testid="session-context-trigger"
                                data-project-id={sessionContext.projectId}
                                data-working-directory={sessionContext.workingDirectory}
                                className="min-w-0 max-w-[45%] shrink justify-start"
                                title={contextLabel}
                            >
                                <Folder className="size-3.5 shrink-0" />
                                <span className="truncate">{contextLabel}</span>
                                <ChevronUp className="size-3.5 shrink-0 opacity-60" />
                            </Button>

                            <ComposerPermissionMenu
                                permission={sessionPermission}
                                disabled={disabled}
                                saving={saving || permissionSaving}
                                onChange={savePermission}
                            />

                            <AnimatePresence initial={false}>
                                {goalEditing ? (
                                    <motion.div
                                        key="goal-mode"
                                        initial={{ opacity: 0, scale: 0.95 }}
                                        animate={{ opacity: 1, scale: 1 }}
                                        exit={{ opacity: 0, scale: 0.95 }}
                                        transition={quickTransition}
                                        data-testid="composer-goal-mode"
                                        className="group inline-flex h-8 shrink-0 items-center gap-1 rounded-full border border-border bg-secondary pl-1 text-compact font-medium text-foreground transition-colors hover:border-border-strong"
                                    >
                                        <Button
                                            type="button"
                                            variant="muted-plain"
                                            size="icon-xs-round"
                                            onClick={toggleGoalEditing}
                                            disabled={inputDisabled || running}
                                            aria-label={t("composer.goal.exitEdit")}
                                            title={t("composer.goal.exitEdit")}
                                            data-testid="composer-goal-exit"
                                        >
                                            <Target className="size-3.5 shrink-0 text-foreground group-hover:hidden" />
                                            <X className="hidden size-3.5 shrink-0 group-hover:block" />
                                        </Button>
                                        <span className="cursor-default pr-3 select-none">
                                            {t("composer.goal.button")}
                                        </span>
                                    </motion.div>
                                ) : null}
                            </AnimatePresence>

                            <div className="ml-auto flex min-w-0 items-center justify-end gap-1.5">
                                <ContextUsageRing
                                    key={sessionId ?? "new"}
                                    usage={contextUsage}
                                />
                                <ComposerModelMenu
                                    config={config}
                                    disabled={disabled || running}
                                    saving={saving || permissionSaving}
                                    onSave={saveConfig}
                                />

                                <div className="shrink-0">
                                    {running && !goalEditing && value.trim().length === 0 ? (
                                        <Button
                                            type="button"
                                            variant="default"
                                            size="icon-sm-round"
                                            aria-label={t("composer.stop")}
                                            title={t("composer.stop")}
                                            onClick={onStop}
                                            data-testid="composer-stop"
                                        >
                                            <Square aria-hidden="true" className="size-3 fill-current" />
                                        </Button>
                                    ) : (
                                        <Button
                                            type="submit"
                                            variant="default"
                                            size="icon-sm-round"
                                            aria-label={t("composer.send")}
                                            disabled={inputDisabled || (
                                                goalEditing
                                                    ? running || value.trim().length === 0
                                                    : value.trim().length === 0 && !hasUnfinishedGoal
                                            )}
                                            data-testid="composer-send"
                                        >
                                            <ArrowUp aria-hidden="true" className="size-4" />
                                        </Button>
                                    )}
                                </div>
                            </div>
                        </div>
                    </div>
                    <AnimatePresence initial={false}>
                        {error ? (
                            <motion.p
                                role="alert"
                                initial={{ opacity: 0, height: 0 }}
                                animate={{ opacity: 1, height: "auto" }}
                                exit={{ opacity: 0, height: 0 }}
                                transition={quickTransition}
                                className={cn(CHAT_COLUMN, "mt-1 overflow-hidden text-xs text-destructive")}
                            >
                                {error}
                            </motion.p>
                        ) : null}
                    </AnimatePresence>
                </form>
            </div>

            <SessionContextDialog
                open={contextOpen}
                projects={projects}
                context={sessionContext}
                onOpenChange={setContextOpen}
                onSelect={onContextChange}
            />
        </>
    );
});
