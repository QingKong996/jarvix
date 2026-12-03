// @vitest-environment jsdom

import { cleanup, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, expect, test } from "vitest";
import { i18n } from "../../../../i18n/index.ts";
import {
    clearPermissionReviews,
    ingestPermissionReviews
} from "../../permission-reviews/store.ts";
import { PermissionReviewPanel } from "./PermissionReviewPanel.tsx";

beforeAll(async () => {
    await i18n.changeLanguage("zh");
});

afterEach(() => {
    cleanup();
    clearPermissionReviews("session");
});

test("renders arguments from a started permission review", () => {
    ingestPermissionReviews("session", [{
        type: "permission.review.start",
        reviewId: "review-1",
        toolCallId: "call-1",
        toolName: "exec_command",
        arguments: { command: "npm test" },
        model: "Test",
        source: "llm",
        startedAt: 1_000
    }]);

    render(
        <I18nextProvider i18n={i18n}>
            <PermissionReviewPanel sessionId="session" />
        </I18nextProvider>
    );

    const argumentsPanel = screen.getByTestId("permission-review-arguments");
    expect(argumentsPanel.textContent).toContain("command");
    expect(argumentsPanel.textContent).toContain("npm test");
});
