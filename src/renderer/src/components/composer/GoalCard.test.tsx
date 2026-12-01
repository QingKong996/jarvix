import { renderToStaticMarkup } from "react-dom/server";
import { I18nextProvider } from "react-i18next";
import { beforeAll, expect, test, vi } from "vitest";
import { i18n } from "../../../../i18n/index.ts";
import type { JarvixGoalStatus } from "../../../../protocol/session.ts";
import { GoalCard } from "./GoalCard.tsx";

beforeAll(async () => {
    await i18n.changeLanguage("zh");
});

function renderGoal(options: {
    status: JarvixGoalStatus;
    running?: boolean;
    disabled?: boolean;
}): string {
    return renderToStaticMarkup(
        <I18nextProvider i18n={i18n}>
            <GoalCard
                goal={{
                    content: "Ship feature A",
                    status: options.status,
                    createdAt: Date.now() - 60_000,
                    updatedAt: Date.now()
                }}
                running={options.running ?? false}
                disabled={options.disabled ?? false}
                onDelete={vi.fn()}
                onPause={vi.fn()}
                onResume={vi.fn()}
                onEdit={vi.fn()}
            />
        </I18nextProvider>
    );
}

function hasDisabledAttribute(button: string | undefined): boolean {
    return /\sdisabled(?:=""|(?=[\s>]))/.test(button ?? "");
}

test("renders paused goals with resume and edit controls", () => {
    const html = renderGoal({
        status: "paused"
    });

    expect(html).toContain('data-status="paused"');
    expect(html).toContain("目标已暂停");
    expect(html).toContain("Ship feature A");
    expect(html).toContain('aria-label="继续目标"');
    expect(html).not.toContain('aria-label="暂停目标"');
    expect(html).toContain('aria-label="删除目标"');
    expect(html).toContain('aria-label="编辑目标"');

    const editButton = html.match(
        /<button[^>]*aria-label="编辑目标"[^>]*>/
    )?.[0];
    expect(hasDisabledAttribute(editButton)).toBe(false);
});

test("keeps pause available while a running goal is globally disabled", () => {
    const html = renderGoal({
        status: "in_progress",
        running: true,
        disabled: true
    });

    expect(html).toContain('data-status="in_progress"');
    expect(html).toContain("目标进行中");
    expect(html).toContain('aria-label="暂停目标"');
    expect(html).not.toContain('aria-label="继续目标"');

    const pauseButton = html.match(
        /<button[^>]*aria-label="暂停目标"[^>]*>/
    )?.[0];
    expect(hasDisabledAttribute(pauseButton)).toBe(false);
});

test("allows an unfinished goal to continue after reopening an idle session", () => {
    const html = renderGoal({ status: "in_progress" });

    expect(html).toContain('data-status="in_progress"');
    expect(html).toContain('aria-label="继续目标"');
    expect(html).not.toContain('aria-label="暂停目标"');
});

test("displays completion without pause or resume controls", () => {
    const html = renderGoal({ status: "completed" });

    expect(html).toContain('data-status="completed"');
    expect(html).toContain("目标已完成");
    expect(html).not.toContain('aria-label="暂停目标"');
    expect(html).not.toContain('aria-label="继续目标"');
});
