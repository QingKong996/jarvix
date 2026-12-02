import { renderToStaticMarkup } from "react-dom/server";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, test, vi } from "vitest";
import { i18n } from "../../../../../i18n/index.ts";
import { createAgentToolView, type AgentToolName } from "../../../../../protocol/agent-tool.ts";
import {
    WEB_SEARCH_TOOL,
    type ToolCallEndReason,
    type ToolCallViewData,
    type WebSearchView
} from "../../../../../protocol/tool.ts";
import { ToolCallBlock } from "./ToolCallBlock.tsx";

afterEach(() => {
    vi.restoreAllMocks();
});

function renderTool(
    data: ToolCallViewData,
    endReason: ToolCallEndReason | null = null,
    toolName = "write_file"
): string {
    return renderToStaticMarkup(
        <I18nextProvider i18n={i18n}>
            <ToolCallBlock
                toolName={toolName}
                data={data}
                endReason={endReason}
            />
        </I18nextProvider>
    );
}

test("does not serialize collapsed generic tool arguments", () => {
    const value = vi.fn(() => "x".repeat(256 * 1024));
    const arguments_: Record<string, unknown> = {};
    Object.defineProperty(arguments_, "content", {
        enumerable: true,
        get: value
    });

    const html = renderTool({
        kind: "generic",
        name: "write_file",
        arguments: arguments_,
        output: "",
        status: "completed"
    });

    expect(value).not.toHaveBeenCalled();
    expect(html).not.toContain("x".repeat(1024));
});

test("renders active generic tool arguments while the call is expanded", () => {
    const html = renderTool({
        kind: "generic",
        name: "write_file",
        arguments: { path: "notes.txt", content: "hello" },
        output: "",
        status: "running"
    });

    expect(html).toContain("notes.txt");
    expect(html).toContain("hello");
});

test.each([
    ["failed", "failed", null],
    ["completed", "completed", null],
    ["running", "running", null],
    ["terminated", "completed", "terminated"],
    ["background", "completed", "background"],
    ["timed out", "timed_out", null]
] as const)(
    "does not render tool outcome status for %s",
    (_label, status, endReason) => {
        const html = renderTool({
            kind: "generic",
            name: "write_file",
            arguments: {},
            output: "",
            status
        }, endReason);

        expect(html).not.toContain("失败");
        expect(html).not.toContain("已完成");
        expect(html).not.toContain("运行中");
        expect(html).not.toContain("已结束");
        expect(html).not.toContain("后台运行中");
    }
);

test.each([
    ["update_goal", "更新目标"],
    ["finish_goal", "结束目标"]
] as const)("labels the %s goal tool", (toolName, label) => {
    const html = renderTool({
        kind: "generic",
        name: toolName,
        arguments: {},
        output: "",
        status: "completed"
    }, null, toolName);

    expect(html).toContain(label);
});

test("keeps completed image results expanded", () => {
    const html = renderTool({
        kind: "image.view_image",
        path: "shot.png",
        mimeType: "image/png",
        imageUrl: "data:image/png;base64,AAAA",
        output: "",
        status: "completed"
    });

    expect(html).toContain("shot.png");
    expect(html).toContain("data:image/png;base64,AAAA");
});

const searchView: WebSearchView = {
    kind: "web.search",
    query: "Jarvix release notes",
    provider: null,
    results: [],
    output: "",
    status: "running"
};

test("renders a completed web search as a list of safe, clickable results", () => {
    const html = renderTool({
        ...searchView,
        provider: "deepseek",
        results: [
            { title: "Release notes", url: "https://example.com/releases", snippet: "New search tools" },
            { title: "Unsafe result", url: "javascript:void(0)", snippet: "" }
        ],
        status: "completed"
    }, "exited", WEB_SEARCH_TOOL);

    expect(html).toContain('data-slot="web-search-tool"');
    expect(html).toContain("Jarvix release notes");
    expect(html).toContain("DeepSeek");
    expect(html).toContain("1 条结果");
    expect(html).toContain("Release notes");
    expect(html).toContain("New search tools");
    expect(html).toContain('href="https://example.com/releases" target="_blank" rel="noopener noreferrer"');
    expect(html).not.toContain("Unsafe result");
    expect(html).not.toContain("<pre");
});

test("shows running, empty and failed searches without generic JSON output", () => {
    const running = renderTool(searchView, null, WEB_SEARCH_TOOL);
    const empty = renderTool({ ...searchView, status: "completed" }, "exited", WEB_SEARCH_TOOL);
    const failed = renderTool({ ...searchView, status: "failed", output: "Provider unavailable" }, "exited", WEB_SEARCH_TOOL);

    expect(running).toContain('role="status"');
    expect(running).toContain("搜索中…");
    expect(empty).toContain("未找到结果");
    expect(failed).toContain('role="alert"');
    expect(failed).toContain("Provider unavailable");
});

test.each<{
    name: AgentToolName;
    arguments: Record<string, unknown>;
    result: unknown;
    expected: string[];
}>([
    { name: "spawn", arguments: { name: "Reviewer", task: "Check the patch" }, result: { id: "worker", name: "Reviewer" }, expected: ["启动子代理", "Reviewer", "Check the patch"] },
    { name: "kill", arguments: { agentId: "worker", reason: "Task is done" }, result: { agentId: "worker", archived: true }, expected: ["终止子代理", "Reviewer", "子代理已归档", "Task is done"] },
    { name: "list_subagents", arguments: {}, result: [{ id: "worker", name: "Reviewer", activity: "idle", taskStatus: "blocked" }], expected: ["查看子代理", "1 位成员", "Reviewer", "受阻"] },
    { name: "list_agents", arguments: {}, result: [], expected: ["查看团队成员", "暂无成员"] },
    { name: "send_message", arguments: { agentId: "worker", message: "Review this" }, result: { messageId: "mail" }, expected: ["发给 Reviewer", "Review this", "待交付"] },
    { name: "fetch_sharedboard", arguments: {}, result: { revision: 2, content: "Review findings", updatedBy: { id: "worker", name: "Reviewer" } }, expected: ["版本 2", "Review findings", "由 Reviewer 更新"] },
    { name: "append_sharedboard", arguments: { content: "Review findings" }, result: { revision: 3 }, expected: ["追加到共享白板", "版本 3", "Review findings"] },
    { name: "update_sharedboard", arguments: { baseRevision: 1, patch: "+Review findings" }, result: { outcome: "conflict", revision: 2 }, expected: ["应用白板补丁", "基于版本 1", "版本冲突 · 当前版本 2", 'data-kind="add"', "+Review findings"] },
    { name: "wait", arguments: { agentIds: ["worker"], timeoutMs: 5000 }, result: { outcome: "message", agentId: "worker", messageId: "mail" }, expected: ["等待 Reviewer", "收到 Reviewer 的消息"] },
    { name: "change_status", arguments: {}, result: { status: "completed", note: "No issues" }, expected: ["更新任务状态", "已完成", "No issues"] }
])("renders a dedicated $name card", ({ name, arguments: args, result, expected }) => {
    const data = createAgentToolView(name, args, "completed", JSON.stringify(result));
    const html = renderTool({ ...data, targets: [{ id: "worker", name: "Reviewer" }] }, "exited", name);
    expect(html).toContain('data-slot="agent-tool"');
    for (const text of expected) {
        expect(html).toContain(text);
    }
    expect(html).not.toContain("&quot;");
    expect(html).not.toContain("worker");
});

test("distinguishes an active wait, timeout, cancellation and a failed tool", () => {
    const agentId = "94bd6447-2cb4-46de-8978-530964d0b091";
    const args = { agentIds: [agentId], timeoutMs: 1000 };
    const running = createAgentToolView("wait", args, "running");
    const timedOut = createAgentToolView("wait", args, "timed_out", '{"outcome":"timeout"}');
    const cancelled = createAgentToolView("wait", args, "completed", '{"outcome":"cancelled"}');
    const failed = createAgentToolView("kill", { agentId }, "failed", `Unknown subagent: ${agentId}`);

    const active = renderTool(running, null, "wait");
    expect(active).toContain('role="status"');
    expect(active).toContain("等待 未知代理");
    expect(active).toContain("超时上限 1 秒");
    expect(active).not.toContain(agentId);
    const timedOutRow = renderTool(timedOut, "exited", "wait");
    expect(timedOutRow).toContain("等待超时");
    expect(timedOutRow).not.toContain("超时上限");
    expect(renderTool({ ...cancelled, status: "failed" }, "terminated", "wait")).toContain("等待中断");
    const failure = renderTool(failed, "exited", "kill");
    expect(failure).toContain('role="alert"');
    expect(failure).toContain("Unknown subagent");
    expect(failure).not.toContain(agentId);
});

test("shows wait targets before the timeout in a compact row", () => {
    const targets = ["alpha", "delta", "epsilon"].map((name, index) => ({ id: String(index), name }));
    const args = { agentIds: targets.map(({ id }) => id), timeoutMs: 120_000, statuses: ["blocked"] };
    const html = renderTool({ ...createAgentToolView("wait", args, "running"), targets }, null, "wait");

    expect(html).toMatch(/等待 alpha[^<]*delta[^<]*epsilon<\/span>.*超时上限 120 秒/);
    expect(html).not.toContain("受阻");
    expect(html).not.toContain("collapsible-trigger");
});
