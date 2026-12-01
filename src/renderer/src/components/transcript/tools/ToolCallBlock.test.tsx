import { renderToStaticMarkup } from "react-dom/server";
import { I18nextProvider } from "react-i18next";
import { afterEach, expect, test, vi } from "vitest";
import { i18n } from "../../../../../i18n/index.ts";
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
