// @vitest-environment jsdom

import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { renderToStaticMarkup } from "react-dom/server";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, describe, expect, test, vi } from "vitest";
import { i18n } from "../../../../i18n/index.ts";
import type { AgentTeam } from "../../../../protocol/agent-team.ts";
import type { JarvixSession } from "../../../../protocol/session.ts";
import { initialTranscriptState, transcriptReducer } from "../transcript/state/transcript.ts";
import { AgentMailMessage } from "../transcript/AgentMailMessage.tsx";
import { AgentTranscriptView } from "./AgentTranscriptView.tsx";
import { buildAgentTranscriptItems, parseAgentMailContent } from "./agent-team-transcript.ts";

const ROOT_ID = "11111111-1111-4111-8111-111111111111";
const WORKER_ID = "22222222-2222-4222-8222-222222222222";

const team: AgentTeam = {
    root: { id: ROOT_ID, name: "Team Root", activity: "idle" },
    members: [
        {
            id: WORKER_ID,
            name: "Review Worker",
            activity: "idle",
            taskStatus: "completed",
            statusNote: "No findings"
        }
    ],
    sharedboard: { content: "", revision: 0 },
    mailbox: [
        {
            id: "mail-1",
            from: { id: ROOT_ID, name: "Team Root" },
            to: { id: WORKER_ID, name: "Review Worker" },
            content: "Please review the proposed changes.",
            sentAt: 1_700_000_000_000,
            deliveredAt: 1_700_000_001_000
        },
        {
            id: "reply-1",
            from: { id: WORKER_ID, name: "Review Worker" },
            to: { id: ROOT_ID, name: "Team Root" },
            content: "Looks good to me.",
            sentAt: 1_700_000_010_000,
            deliveredAt: 1_700_000_011_000
        },
        {
            id: "mail-queued",
            from: { id: ROOT_ID, name: "Team Root" },
            to: { id: WORKER_ID, name: "Review Worker" },
            content: "Check edge cases next.",
            sentAt: 1_700_000_040_000
        }
    ]
};

function createSession(): JarvixSession {
    return {
        meta: {
            type: "session",
            version: 1,
            id: WORKER_ID,
            name: "Review Worker",
            createdAt: 1_700_000_000_000,
            status: "active",
            permission: "auto-review",
            agentParentId: ROOT_ID
        },
        messageIds: ["mail-1", "turn-1", "result-1", "turn-2", "mail-fallback", "sys-1"],
        messages: [
            {
                role: "user",
                context: "agent-mail",
                content: `Mailbox message from "Team Root" (${ROOT_ID}):\nPlease review the proposed changes.`,
                timestamp: 1_700_000_000_000
            },
            {
                role: "assistant",
                content: [
                    {
                        type: "toolCall",
                        id: "call-send",
                        name: "send_message",
                        arguments: { agentId: ROOT_ID, message: "Looks good to me." }
                    }
                ],
                provider: "test",
                model: "test",
                api: "openai-completions",
                usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
                stopReason: "toolUse",
                timestamp: 1_700_000_010_000
            },
            {
                role: "toolResult",
                toolCallId: "call-send",
                toolName: "send_message",
                content: JSON.stringify({ messageId: "reply-1" }),
                isError: false,
                timestamp: 1_700_000_011_000
            },
            {
                role: "assistant",
                content: [{ type: "text", text: "Finished reviewing the diff." }],
                provider: "test",
                model: "test",
                api: "openai-completions",
                usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
                stopReason: "stop",
                timestamp: 1_700_000_012_000
            },
            {
                role: "user",
                context: "agent-mail",
                content: `Mailbox message from "Team Root" (${ROOT_ID}):\nFollow-up question.`,
                timestamp: 1_700_000_020_000
            },
            {
                role: "system",
                content: "Review is complete.",
                timestamp: 1_700_000_030_000
            }
        ]
    };
}

beforeAll(async () => {
    await i18n.changeLanguage("zh");
    Object.defineProperty(window, "scrollTo", {
        configurable: true,
        value: vi.fn()
    });
    if (typeof globalThis.ResizeObserver !== "function") {
        globalThis.ResizeObserver = class {
            observe(): void {}
            unobserve(): void {}
            disconnect(): void {}
        };
    }
});

afterEach(() => {
    cleanup();
});

describe("agent-team-transcript", () => {
    test("parses raw agent-mail headers cleanly", () => {
        const parsed = parseAgentMailContent(`Mailbox message from "Main \\"Root\\"" (${ROOT_ID}):\nLine 1\nLine 2`);
        expect(parsed).toEqual({
            fromName: 'Main "Root"',
            fromId: ROOT_ID,
            content: "Line 1\nLine 2"
        });
        expect(parseAgentMailContent("Plain text")).toBeNull();
    });

    test("unifies sent and received mail alongside agent turns, system notices, and queued mail", () => {
        const items = buildAgentTranscriptItems(createSession(), team, WORKER_ID, "未知代理");

        expect(items.map((item) => item.kind === "mail" ? `${item.kind}:${item.direction}` : item.kind)).toEqual([
            "mail:received",
            "mail:sent",
            "agent",
            "mail:received",
            "system",
            "mail:received"
        ]);

        expect(items[0]).toMatchObject({
            kind: "mail",
            direction: "received",
            content: "Please review the proposed changes."
        });

        expect(items[1]).toMatchObject({
            kind: "mail",
            direction: "sent",
            content: "Looks good to me."
        });

        const agentTurn = items[2];
        expect(agentTurn?.kind).toBe("agent");
        if (agentTurn?.kind === "agent") {
            expect(agentTurn.blocks).toEqual([{ type: "text", text: "Finished reviewing the diff." }]);
        }

        expect(items[3]).toMatchObject({
            kind: "mail",
            direction: "received",
            content: "Follow-up question."
        });

        expect(items[4]).toMatchObject({
            kind: "system",
            text: "Review is complete."
        });

        expect(items[5]).toMatchObject({
            kind: "mail",
            direction: "received",
            content: "Check edge cases next.",
            status: "queued"
        });
    });

    test("stores main-session agent.mail events as dedicated mail turns with sender attribution", () => {
        const state = transcriptReducer(initialTranscriptState, {
            type: "events.batch",
            events: [{
                type: "agent.mail",
                messageId: "main-mail-1",
                message: {
                    role: "user",
                    context: "agent-mail",
                    content: `Mailbox message from "Review Worker" (${WORKER_ID}):\nReview report ready.`,
                    timestamp: 1_700_000_050_000
                }
            }]
        });

        expect(state.committed).toHaveLength(1);
        expect(state.committed[0]).toMatchObject({
            role: "mail",
            messageId: "main-mail-1",
            mail: {
                fromName: "Review Worker",
                fromId: WORKER_ID,
                content: "Review report ready.",
                timestamp: 1_700_000_050_000
            }
        });

        const html = renderToStaticMarkup(
            <I18nextProvider i18n={i18n}>
                <AgentMailMessage
                    direction="received"
                    peerName={state.committed[0]?.mail?.fromName}
                    content={state.committed[0]?.mail?.content ?? ""}
                    timestamp={state.committed[0]?.mail?.timestamp}
                />
            </I18nextProvider>
        );
        expect(html).toContain('data-slot="agent-mail-message"');
        expect(html).toContain('data-direction="received"');
        expect(html).toContain("来自 Review Worker");
        expect(html).toContain("收到邮件");
        expect(html).toContain("Review report ready.");
        expect(html).not.toContain("Mailbox message from");
        expect(html).not.toContain(WORKER_ID);
    });

    test("renders unified sent/received mail cards in subagent view without peer names", () => {
        const items = buildAgentTranscriptItems(createSession(), team, WORKER_ID, "未知代理");
        const html = renderToStaticMarkup(
            <I18nextProvider i18n={i18n}>
                <AgentTranscriptView
                    member={team.members[0]!}
                    items={items}
                    loading={false}
                    formatTime={() => "12:00"}
                    onClose={() => undefined}
                />
            </I18nextProvider>
        );

        expect(html).toContain('data-slot="agent-mail-message"');
        expect(html).toContain('data-direction="sent"');
        expect(html).toContain('data-direction="received"');
        expect(html).toContain('data-slot="agent-turn"');
        expect(html).toContain('data-slot="agent-system-message"');
        expect(html).toContain("发送邮件");
        expect(html).toContain("收到邮件");
        expect(html).toContain("待交付");
        expect(html).toContain("Please review the proposed changes.");
        expect(html).toContain("Looks good to me.");
        expect(html).toContain("Check edge cases next.");
        expect(html).toContain("Finished reviewing the diff.");
        expect(html).toContain("Review is complete.");
        expect(html).not.toContain("发给 Team Root");
        expect(html).not.toContain("来自 Team Root");
        expect(html).not.toContain("发送代理消息");
        expect(html).not.toContain("Mailbox message from");
        expect(html).not.toContain(ROOT_ID);
    });

    test("collapses and expands mail cards, agent turns, and system notices", async () => {
        const user = userEvent.setup();
        const items = buildAgentTranscriptItems(createSession(), team, WORKER_ID, "未知代理");
        render(
            <I18nextProvider i18n={i18n}>
                <AgentTranscriptView
                    member={team.members[0]!}
                    items={items}
                    loading={false}
                    formatTime={() => "12:00"}
                    onClose={() => undefined}
                />
            </I18nextProvider>
        );

        expect(screen.getByText("Looks good to me.")).toBeTruthy();
        await user.click(screen.getByRole("button", { name: /发送邮件/ }));
        await waitFor(() => {
            expect(screen.queryByText("Looks good to me.")).toBeNull();
        });
        await user.click(screen.getByRole("button", { name: /发送邮件/ }));
        expect(await screen.findByText("Looks good to me.")).toBeTruthy();

        expect(screen.getByText("Finished reviewing the diff.")).toBeTruthy();
        await user.click(screen.getByRole("button", { name: /Review Worker/ }));
        await waitFor(() => {
            expect(screen.queryByText("Finished reviewing the diff.")).toBeNull();
        });

        expect(screen.getByText("Review is complete.")).toBeTruthy();
        await user.click(screen.getByRole("button", { name: /系统消息/ }));
        await waitFor(() => {
            expect(screen.queryByText("Review is complete.")).toBeNull();
        });
    });
});
