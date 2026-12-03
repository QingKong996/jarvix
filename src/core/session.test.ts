import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, expect, test, vi } from "vitest";
import type { LlmAdapter } from "./llm/index.ts";
import type { LlmRequest } from "./llm/adapter.ts";
import type { JarvixEvent } from "../protocol/event.ts";
import type {
    LlmAssistantMessage,
    LlmMessage,
    LlmModelInfo,
    LlmStreamEvent
} from "../protocol/llm.ts";
import { loadSession } from "./session/persistence/store.ts";
import { SESSION_NAME_TIMEOUT_MS } from "./session/naming.ts";
import { Jarvix } from "./index.ts";
import type { Language } from "../protocol/config.ts";
import { providerConfigSchema } from "../protocol/providers.ts";
import {
    noopAgentObserver,
    type AgentObserver,
    type AgentRunFinished,
    type AgentRunStarted,
    type AgentTurnFinished,
    type AgentTurnStarted
} from "./observability/index.ts";
import type { JarvixGoalStatus } from "../protocol/session.ts";
import { UPDATE_GOAL_TOOL } from "../protocol/tool.ts";
import {
    availableSkillsContext,
    SkillCatalog
} from "./skills/skill-catalog.ts";
import type { JarvixSkillSettings } from "../protocol/skill.ts";

const home = vi.hoisted(() => ({ path: "" }));

vi.mock("node:os", async (importOriginal) => {
    const actual = await importOriginal<typeof import("node:os")>();
    return { ...actual, homedir: () => home.path };
});

const base = mkdtempSync(join(tmpdir(), "jarvix-core-session-"));
const SESSION_NAME = "Untitled session";

const MODEL: LlmModelInfo = {
    provider: "test",
    id: "test-model",
    name: "Test",
    reasoning: false,
    contextWindow: 1000,
    maxTokens: 100
};
const TEST_PROVIDER = providerConfigSchema.parse({
    id: MODEL.provider, name: MODEL.name, protocol: "openai-completions", baseUrl: "http://localhost:8080/v1",
    models: [{ id: MODEL.id, name: MODEL.name }]
});
const TEST_CONFIG = {
    providers: [TEST_PROVIDER],
    selectedModel: { provider: MODEL.provider, id: MODEL.id }
};

afterAll(() => {
    rmSync(base, { recursive: true, force: true });
});

function assistantMessage(text: string): LlmAssistantMessage {
    return {
        role: "assistant",
        content: [{ type: "text", text }],
        provider: MODEL.provider,
        model: MODEL.id,
        api: "test",
        usage: {
            inputTokens: 0,
            outputTokens: 0,
            cacheReadTokens: 0,
            cacheWriteTokens: 0,
            totalTokens: 0,
            cost: 0
        },
        stopReason: "stop",
        timestamp: Date.now()
    };
}

function toolCallMessage(
    name: string,
    arguments_: Record<string, unknown>
): LlmAssistantMessage {
    return {
        ...assistantMessage(""),
        content: [{
            type: "toolCall",
            id: `call-${name}`,
            name,
            arguments: arguments_
        }],
        stopReason: "toolUse"
    };
}

function createProject(jarvix: Jarvix, name = "Test project") {
    return jarvix.createProject(name, [join(home.path, "workspace")]);
}

function fakeLlm(reply: string, seen: LlmMessage[][]): LlmAdapter {
    return {
        getModel: () => MODEL,
        stream(request) {
            seen.push([...request.messages]);
            const message = assistantMessage(reply);
            return (async function* (): AsyncIterable<LlmStreamEvent> {
                yield { type: "start" };
                yield { type: "text.start", index: 0 };
                yield { type: "text.delta", index: 0, delta: reply };
                yield { type: "text.end", index: 0, text: reply };
                yield { type: "done", message };
            })();
        }
    };
}

function gatedLlm(seen: LlmMessage[][], gate: Promise<void>, replyOverride?: string): LlmAdapter {
    return {
        getModel: () => MODEL,
        stream(request) {
            seen.push([...request.messages]);
            const question = request.messages.find((message) => (
                message.role === "user" &&
                message.context !== "system-reminder"
            ));
            const reply = replyOverride ?? (question?.role === "user" ? `reply:${question.content}` : "reply");
            const message = assistantMessage(reply);
            return (async function* (): AsyncIterable<LlmStreamEvent> {
                yield { type: "start" };
                await gate;
                yield { type: "text.start", index: 0 };
                yield { type: "text.delta", index: 0, delta: reply };
                yield { type: "text.end", index: 0, text: reply };
                yield { type: "done", message };
            })();
        }
    };
}

function stalledLlm(seen: LlmMessage[][], signals: AbortSignal[]): LlmAdapter {
    return {
        getModel: () => MODEL,
        stream(request) {
            seen.push([...request.messages]);
            if (request.signal) {
                signals.push(request.signal);
            }
            return (async function* (): AsyncIterable<LlmStreamEvent> {
                yield { type: "start" };
                await new Promise<void>(() => undefined);
            })();
        }
    };
}

test("forks at the selected message and persists the immediate parent across reloads", async () => {
    home.path = join(base, "session-branch-home");
    const llm: LlmAdapter = {
        getModel: () => MODEL,
        stream: async function* (request) {
            const prompt = request.messages.findLast((message) => message.role === "user")?.content;
            const reply = assistantMessage(prompt === "child question" ? "**Child answer**" : "same answer");
            yield {
                type: "done",
                message: {
                    ...reply,
                    content: [
                        { type: "thinking", thinking: "private reasoning" },
                        ...reply.content,
                        { type: "text", text: "extra paragraph" }
                    ]
                }
            };
        }
    };
    const jarvix = new Jarvix({ llm, config: TEST_CONFIG });
    const project = createProject(jarvix);
    const parentId = jarvix.createSession({ projectId: project.id }, "Parent", "full-access").meta.id;
    await jarvix.request("duplicate question", parentId);
    await jarvix.request("duplicate question", parentId);
    const parent = jarvix.loadSession(parentId)!;
    const branchPoint = { messageId: parent.messageIds![3]!, blockIndex: 1 };
    const child = jarvix.forkSession(parentId, branchPoint);
    const childId = child.meta.id;

    expect(child.meta).toMatchObject({ parentSessionId: parentId, projectId: project.id, permission: "full-access" });
    expect(child.meta.name).toBe("分支-Parent");
    expect(child.messages).toEqual([
        ...parent.messages.slice(0, 3),
        expect.objectContaining({ role: "assistant", content: [{ type: "text", text: "same answer" }] })
    ]);
    jarvix.renameSession(childId, "Renamed child");
    await jarvix.request("child question", childId);
    await jarvix.shutdown();

    const restarted = new Jarvix({ llm, config: TEST_CONFIG });
    try {
        const reopened = restarted.loadSession(childId)!;
        expect(reopened.meta.parentSessionId).toBe(parentId);
        expect(restarted.listSessions().find((session) => session.id === childId)?.parentSessionId).toBe(parentId);
        expect(reopened.messages.slice(0, child.messages.length)).toEqual(child.messages);
        expect(reopened.messages.at(-1)).toMatchObject({ role: "assistant", content: [
            { type: "thinking", thinking: "private reasoning" },
            { type: "text", text: "**Child answer**" },
            { type: "text", text: "extra paragraph" }
        ] });
        expect(restarted.loadSession(parentId)?.messages).toEqual(parent.messages);

        const assistantMessageId = reopened.messageIds!.at(-1)!;
        expect(() => restarted.forkSession(childId, { messageId: assistantMessageId, blockIndex: 0 }))
            .toThrow("not available");

        const nested = restarted.forkSession(childId, { messageId: reopened.messageIds![4]! });
        expect(nested.meta.parentSessionId).toBe(childId);
        expect(nested.meta.name).toBe("分支-Renamed child");
        expect(nested.messages).toEqual(reopened.messages.slice(0, -1));
        expect(loadSession(nested.meta.id)?.meta.parentSessionId).toBe(childId);
    } finally {
        await restarted.shutdown();
    }
});

test("forks from an interrupted reply and retains its text after reopening", async () => {
    home.path = join(base, "interrupted-branch-home");
    const partialText = "Already streamed";
    const llm: LlmAdapter = {
        getModel: () => MODEL,
        stream: async function* ({ signal }) {
            yield { type: "start" };
            yield { type: "thinking.delta", index: 0, delta: "unfinished reasoning" };
            yield { type: "text.delta", index: 1, delta: partialText };
            if (!signal?.aborted) {
                await new Promise<void>((resolve) => signal?.addEventListener("abort", () => resolve(), { once: true }));
            }
        }
    };
    const jarvix = new Jarvix({ llm, config: TEST_CONFIG });
    const parentId = jarvix.createSession({}, "Interrupted parent").meta.id;
    let interruptedMessageId: string | undefined;
    const unsubscribe = jarvix.subscribe((event, sessionId) => {
        if (sessionId === parentId && event.type === "text.delta") {
            jarvix.stopRequest(parentId);
        } else if (sessionId === parentId && event.type === "done") {
            interruptedMessageId = event.messageId;
        }
    });
    let selection;
    try {
        await jarvix.request("first question", parentId);
        expect(interruptedMessageId).toEqual(expect.any(String));
        selection = { messageId: interruptedMessageId!, blockIndex: 1 };
        const child = jarvix.forkSession(parentId, selection);
        expect(child.messages.at(-1)).toMatchObject({
            role: "assistant",
            stopReason: "stop",
            content: [{ type: "text", text: partialText }]
        });
    } finally {
        unsubscribe();
        await jarvix.shutdown();
    }

    const restarted = new Jarvix({ llm, config: TEST_CONFIG });
    try {
        const parent = restarted.loadSession(parentId)!;
        expect(parent.messageIds?.at(-1)).toBe(interruptedMessageId);
        expect(parent.messages.at(-1)).toMatchObject({ stopReason: "aborted" });
        expect(restarted.forkSession(parentId, selection).messages.at(-1)).toMatchObject({
            stopReason: "stop",
            content: [{ type: "text", text: partialText }]
        });
    } finally {
        await restarted.shutdown();
    }
});

test("persists each turn and resumes the stored history for the next request", async () => {
    home.path = join(base, "resume-home");
    const directory = join(home.path, ".jarvix", "sessions");
    const requests: LlmMessage[][] = [];

    const first = new Jarvix({ llm: fakeLlm("first reply", requests), config: TEST_CONFIG });
    const project = createProject(first);
    const firstSession = first.createSession({ projectId: project.id }, SESSION_NAME);
    await first.request("first question", firstSession.meta.id);

    const stored = loadSession(firstSession.meta.id, directory);
    if (!stored) {
        throw new Error("Expected the first session to be persisted");
    }
    expect(stored?.messages.map((message) => message.role)).toEqual([
        "system",
        "user",
        "assistant"
    ]);
    expect(stored?.messages[0]).toMatchObject({
        role: "system",
        context: "injected",
        contextKey: "environment"
    });
    expect(stored?.messages[1]).toMatchObject({
        role: "user",
        content: "first question"
    });

    const second = new Jarvix({ llm: fakeLlm("second reply", requests), config: TEST_CONFIG });
    expect(second.loadSession(stored.meta.id)?.messages).toHaveLength(2);
    const restored = second.getProviderContext(stored.meta.id);
    expect(restored.messages[0]).toMatchObject({
        role: "system",
        context: "injected",
        contextKey: "environment"
    });
    expect(restored.messages.filter((message) => (
        message.role === "system"
        && message.contextKey === "environment"
    ))).toHaveLength(1);
    await second.request("second question", stored.meta.id);

    expect(requests[1]?.map((message) => message.role))
        .toEqual(["system", "user", "assistant", "user"]);

    const reloaded = loadSession(stored.meta.id, directory);
    expect(reloaded?.messages.map((message) => message.role)).toEqual([
        "system",
        "user",
        "assistant",
        "user",
        "assistant"
    ]);
});

test("loads model-disabled skills manually as hidden tail context", async () => {
    home.path = join(base, "manual-skill-home");
    const workspace = join(home.path, "workspace");
    const skillDirectory = join(
        home.path,
        ".agents",
        "skills",
        "pdf-processing"
    );
    mkdirSync(skillDirectory, { recursive: true });
    writeFileSync(join(skillDirectory, "SKILL.md"), [
        "---",
        "name: pdf-processing",
        "description: Process PDF files when the task requires it.",
        "disable-model-invocation: true",
        "---",
        "",
        "# PDF processing"
    ].join("\n"), "utf8");
    const requests: LlmMessage[][] = [];
    const jarvix = new Jarvix({
        llm: fakeLlm("ok", requests),
        config: TEST_CONFIG,
        skillCatalog: new SkillCatalog({ homeDirectory: home.path })
    });
    const project = jarvix.createProject("Skill project", [workspace]);
    const session = jarvix.createSession({ projectId: project.id }, SESSION_NAME);

    expect(jarvix.listSkills([workspace])[0]).toMatchObject({
        name: "pdf-processing",
        disableModelInvocation: true,
        modelInvocable: false
    });
    expect(jarvix.loadSkill(session.meta.id, "pdf-processing"))
        .toBe("pdf-processing");
    expect(jarvix.loadSession(session.meta.id)?.messages).toEqual([]);

    await jarvix.request("Use the loaded skill", session.meta.id);

    expect(requests[0]?.some((message) => (
        message.role === "system" && message.context === "skills"
    ))).toBe(false);
    expect(requests[0]?.find((message) => (
        message.role === "system" && message.context === "injected"
        && message.content.includes("# PDF processing")
    ))).toMatchObject({
        content: expect.stringContaining("# PDF processing")
    });
    expect(jarvix.loadSession(session.meta.id)?.messages.map((message) => message.role))
        .toEqual(["user", "assistant"]);
});

test("injects environment, AGENTS.md, then available skills at session creation", async () => {
    home.path = join(base, "session-skill-home");
    const workspace = join(home.path, "workspace");
    const skillDirectory = join(
        home.path,
        ".agents",
        "skills",
        "tdd"
    );
    mkdirSync(workspace, { recursive: true });
    writeFileSync(join(workspace, "AGENTS.md"), "project rules", "utf8");
    mkdirSync(skillDirectory, { recursive: true });
    writeFileSync(join(skillDirectory, "SKILL.md"), [
        "---",
        "name: tdd",
        "description: Test-driven development",
        "---",
        "",
        "# TDD"
    ].join("\n"), "utf8");
    const catalog = new SkillCatalog({ homeDirectory: home.path });
    const discover = vi.spyOn(catalog, "discover");
    const requests: LlmMessage[][] = [];
    const jarvix = new Jarvix({
        llm: fakeLlm("ok", requests),
        config: TEST_CONFIG,
        skillCatalog: catalog
    });
    const project = jarvix.createProject("Skill project", [workspace]);
    const session = jarvix.createSession({ projectId: project.id }, SESSION_NAME);

    expect(discover).toHaveBeenCalledTimes(1);

    const context = jarvix.getProviderContext(session.meta.id);
    const prefix = context.messages.slice(0, 3);
    expect(prefix).toMatchObject([
        { role: "system", context: "injected", contextKey: "environment" },
        { role: "system", context: "injected", contextKey: "agents" },
        { role: "system", context: "injected", contextKey: "skills" }
    ]);
    expect(discover).toHaveBeenCalledTimes(1);
    await jarvix.request("hello", session.meta.id);
    expect(requests[0]?.slice(0, 3)).toEqual(prefix);
    expect(discover).toHaveBeenCalledTimes(2);
    expect(jarvix.loadSession(session.meta.id)?.messages.map((message) => (
        message.role
    ))).toEqual(["user", "assistant"]);
});

test("injects atomic skill additions and removals after settings change", async () => {
    home.path = join(base, "session-skill-change-home");
    const workspace = join(home.path, "workspace");
    const tddDirectory = join(
        home.path,
        ".agents",
        "skills",
        "tdd"
    );
    const pdfDirectory = join(
        home.path,
        ".agents",
        "skills",
        "pdf"
    );
    const imageDirectory = join(
        home.path,
        ".agents",
        "skills",
        "image"
    );
    mkdirSync(tddDirectory, { recursive: true });
    mkdirSync(pdfDirectory, { recursive: true });
    mkdirSync(imageDirectory, { recursive: true });
    writeFileSync(join(tddDirectory, "SKILL.md"), [
        "---",
        "name: tdd",
        "description: Test-driven development",
        "---",
        "",
        "# TDD"
    ].join("\n"), "utf8");
    writeFileSync(join(pdfDirectory, "SKILL.md"), [
        "---",
        "name: pdf",
        "description: PDF processing",
        "---",
        "",
        "# PDF"
    ].join("\n"), "utf8");
    writeFileSync(join(imageDirectory, "SKILL.md"), [
        "---",
        "name: image",
        "description: Image processing",
        "---",
        "",
        "# Image"
    ].join("\n"), "utf8");
    const tddLocation = join(tddDirectory, "SKILL.md");
    const pdfLocation = join(pdfDirectory, "SKILL.md");
    const imageLocation = join(imageDirectory, "SKILL.md");
    let settings: JarvixSkillSettings = {
        [pdfLocation]: false,
        [imageLocation]: false
    };
    const catalog = new SkillCatalog({
        homeDirectory: home.path,
        settings: () => settings
    });
    const requests: LlmMessage[][] = [];
    const jarvix = new Jarvix({
        llm: fakeLlm("ok", requests),
        config: TEST_CONFIG,
        skillCatalog: catalog
    });
    const project = jarvix.createProject("Skill project", [workspace]);
    const session = jarvix.createSession({ projectId: project.id }, SESSION_NAME);
    const skills = catalog.discover([workspace]);
    const tdd = skills.find((skill) => skill.name === "tdd")!;
    const pdf = skills.find((skill) => skill.name === "pdf")!;
    const image = skills.find((skill) => skill.name === "image")!;

    expect(tdd).toMatchObject({ name: "tdd", modelInvocable: true });
    expect(pdf).toMatchObject({ name: "pdf", modelInvocable: false });
    expect(image).toMatchObject({ name: "image", modelInvocable: false });

    settings = {
        [tddLocation]: false,
        [pdfLocation]: true,
        [imageLocation]: true
    };
    const enabledSkills = catalog.discover([workspace]);
    jarvix.setConfig({ ...TEST_CONFIG, skills: settings });

    const beforeRequest = jarvix.getProviderContext(session.meta.id);
    expect(beforeRequest.messages.some((message) => (
        message.role === "system"
        && (
            message.content.includes('Skill "tdd" was removed.')
            || message.content.includes('Skill "pdf" was added.')
            || message.content.includes('Skill "image" was added.')
        )
    ))).toBe(false);

    await jarvix.request("hello", session.meta.id);

    const skillChanges = (requests[0] ?? []).flatMap((message) => (
        message.role === "system"
        && message.context === "injected"
        && (
            message.content.includes('Skill "pdf" was added.')
            || message.content.includes('Skill "image" was added.')
            || message.content.includes('Skill "tdd" was removed.')
        )
            ? [message]
            : []
    ));
    expect(skillChanges).toHaveLength(3);

    const addedPdf = skillChanges.find((message) => (
        message.content.includes('Skill "pdf" was added.')
    ));
    expect(addedPdf?.content).toContain(availableSkillsContext([
        enabledSkills.find((skill) => skill.name === "pdf")!
    ]).content);
    expect(addedPdf?.content).not.toContain("tdd");
    expect(addedPdf?.content).not.toContain("image");

    const addedImage = skillChanges.find((message) => (
        message.content.includes('Skill "image" was added.')
    ));
    expect(addedImage?.content).toContain(availableSkillsContext([
        enabledSkills.find((skill) => skill.name === "image")!
    ]).content);
    expect(addedImage?.content).not.toContain("tdd");
    expect(addedImage?.content).not.toContain("pdf");

    const removed = skillChanges.find((message) => (
        message.content.includes('Skill "tdd" was removed.')
    ));
    expect(removed?.content).toContain('Removed skill: "tdd".');
    expect(removed?.content).not.toContain("pdf");
    expect(removed?.content).not.toContain("Test-driven development");
    expect(removed?.content).not.toContain("<available_skills>");

    const directory = join(home.path, ".jarvix", "sessions");
    const persisted = loadSession(session.meta.id, directory)?.messages.filter(
        (message) => message.role === "system"
            && message.contextKey === "skills"
    ) ?? [];
    expect(persisted).toHaveLength(4);

    const reloadedRequests: LlmMessage[][] = [];
    const restarted = new Jarvix({
        llm: fakeLlm("ok", reloadedRequests),
        config: TEST_CONFIG,
        skillCatalog: catalog
    });
    await restarted.request("next", session.meta.id);
    expect((reloadedRequests[0] ?? []).filter((message) => (
        message.role === "system"
        && message.contextKey === "skills"
    ))).toHaveLength(4);
});

test.each<{ language: Language; name: string }>([
    { language: "zh", name: "未命名会话" },
    { language: "en", name: "Untitled session" }
])("creates a session with the default name in $language and persists messages", async ({ language, name }) => {
    home.path = join(base, `lazy-${language}-home`);
    const directory = join(home.path, ".jarvix", "sessions");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: { ...TEST_CONFIG, language } });
    const project = createProject(jarvix);

    expect(jarvix.listSessions()).toEqual([]);

    const created = jarvix.createSession({ projectId: project.id });
    expect(created.meta.name).toBe(name);
    await jarvix.request("hello", created.meta.id);

    const session = jarvix.loadSession(created.meta.id);
    expect(loadSession(created.meta.id, directory)?.meta.name).toBe(name);
    expect(session?.messages).toHaveLength(2);
    expect(loadSession(session?.meta.id ?? "", directory)?.messages)
        .toHaveLength(3);
});

test("uses the current configured language when creating a session with a blank name", () => {
    home.path = join(base, "default-name-home");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: { language: "zh" } });
    const project = createProject(jarvix);

    expect(jarvix.createSession({ projectId: project.id }, "   ").meta.name).toBe("未命名会话");

    jarvix.setConfig({ language: "en" });

    expect(jarvix.createSession({ projectId: project.id }, "").meta.name).toBe("Untitled session");
});

test("refreshes context usage when the selected model changes", () => {
    home.path = join(base, "context-usage-config-home");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });
    jarvix.createSession();
    const windows: number[] = [];
    jarvix.subscribe((event) => {
        if (event.type === "context.usage") {
            windows.push(event.usage.contextWindow);
        }
    });

    jarvix.setConfig({
        ...TEST_CONFIG,
        providers: [providerConfigSchema.parse({
            ...TEST_PROVIDER,
            models: [{ id: MODEL.id, name: MODEL.name, contextWindow: 64_000 }]
        })]
    });

    expect(windows).toEqual([64_000]);
});

test("returns the assembled final provider context for static inspection", async () => {
    home.path = join(base, "provider-context-home");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });
    const project = createProject(jarvix);
    const session = jarvix.createSession({ projectId: project.id }, SESSION_NAME);

    await jarvix.request("hello", session.meta.id);

    const context = jarvix.getProviderContext(session.meta.id);
    expect(context).toMatchObject({
        systemPrompt: expect.any(String)
    });
    expect(context.messages.map((message) => message.role)).toEqual([
        "system",
        "user",
        "assistant"
    ]);
    expect(context.messages[0]).toMatchObject({
        role: "system",
        context: "injected",
        content: expect.stringContaining(join(home.path, "workspace"))
    });

    jarvix.setPermission(session.meta.id, "full-access");
    const updated = jarvix.getProviderContext(session.meta.id);
    expect(updated.messages.at(-1)).toMatchObject({
        role: "assistant"
    });
    expect(jarvix.loadSession(session.meta.id)?.messages.map((message) => message.role))
        .toEqual(["user", "assistant"]);
});

test("runs separate sessions in parallel with isolated histories", async () => {
    home.path = join(base, "parallel-home");
    const directory = join(home.path, ".jarvix", "sessions");
    const requests: LlmMessage[][] = [];
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
        release = resolve;
    });
    const jarvix = new Jarvix({ llm: gatedLlm(requests, gate), config: TEST_CONFIG });
    const project = createProject(jarvix);
    const first = jarvix.createSession({ projectId: project.id }, "First session");
    const second = jarvix.createSession({ projectId: project.id }, "Second session");
    expect(jarvix.listSessions()).toHaveLength(2);
    const eventSessions = new Set<string>();
    jarvix.subscribe((_event, sessionId) => {
        eventSessions.add(sessionId);
    });

    const firstRequest = jarvix.request("first", first.meta.id);
    const secondRequest = jarvix.request("second", second.meta.id);

    await vi.waitFor(() => expect(requests).toHaveLength(2));
    expect(requests.map((messages) => messages.find((message) => (
        message.role === "user" && message.context !== "system-reminder"
    ))?.content).sort()).toEqual(["first", "second"]);
    expect(jarvix.loadSession(first.meta.id)?.messages).toHaveLength(1);
    expect(jarvix.loadSession(second.meta.id)?.messages).toHaveLength(1);

    release();
    await Promise.all([firstRequest, secondRequest]);

    const firstSession = jarvix.loadSession(first.meta.id);
    const secondSession = jarvix.loadSession(second.meta.id);
    expect(firstSession?.messages.map((message) => message.role)).toEqual(["user", "assistant"]);
    expect(secondSession?.messages.map((message) => message.role)).toEqual(["user", "assistant"]);
    expect(firstSession?.messages[0]).toMatchObject({ role: "user", content: "first" });
    expect(secondSession?.messages[0]).toMatchObject({ role: "user", content: "second" });
    expect([...eventSessions].sort()).toEqual([first.meta.id, second.meta.id].sort());
    expect(loadSession(first.meta.id, directory)?.messages).toHaveLength(3);
    expect(loadSession(second.meta.id, directory)?.messages).toHaveLength(3);
    const summaries = jarvix.listSessions();
    expect(summaries.map((session) => session.name).sort()).toEqual(["First session", "Second session"]);
});

test("rejects a second request in the same session", async () => {
    home.path = join(base, "busy-home");
    const requests: LlmMessage[][] = [];
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
        release = resolve;
    });
    const jarvix = new Jarvix({ llm: gatedLlm(requests, gate), config: TEST_CONFIG });
    const project = createProject(jarvix);
    const session = jarvix.createSession({ projectId: project.id }, SESSION_NAME);

    const firstRequest = jarvix.request("first", session.meta.id);
    await vi.waitFor(() => expect(requests).toHaveLength(1));

    await expect(jarvix.request("second", session.meta.id))
        .rejects.toThrow(`Session is busy: ${session.meta.id}`);

    release();
    await firstRequest;
    expect(jarvix.loadSession(session.meta.id)?.messages).toHaveLength(2);
});

test("renames sessions manually and from the first user prompt", async () => {
    home.path = join(base, "rename-home");
    const directory = join(home.path, ".jarvix", "sessions");
    const requests: LlmMessage[][] = [];
    const jarvix = new Jarvix({
        llm: fakeLlm('{"title":"Focused title"}', requests),
        config: TEST_CONFIG
    });
    const session = jarvix.createSession({}, SESSION_NAME);
    await jarvix.request("Explain the session naming flow", session.meta.id);

    const renamed: string[] = [];
    jarvix.subscribe((event) => {
        if (event.type === "session.renamed") {
            renamed.push(event.name);
        }
    });

    expect(jarvix.renameSession(session.meta.id, "  Manual title  ")).toBe("Manual title");
    expect(loadSession(session.meta.id, directory)?.meta.name).toBe("Manual title");

    expect(await jarvix.autoNameSession(session.meta.id)).toBe("Focused title");
    expect(requests.at(-1)?.[0]).toMatchObject({
        role: "user",
        content: "Explain the session naming flow"
    });
    expect(loadSession(session.meta.id, directory)?.meta.name).toBe("Focused title");
    expect(renamed).toEqual(["Manual title", "Focused title"]);
});

test("records automatic naming as a separate observed run", async () => {
    home.path = join(base, "naming-observability-home");
    const runsStarted: AgentRunStarted[] = [];
    const runsFinished: AgentRunFinished[] = [];
    const turnsStarted: AgentTurnStarted[] = [];
    const turnsFinished: AgentTurnFinished[] = [];
    const observer: AgentObserver = {
        ...noopAgentObserver,
        runStarted: (run) => {
            runsStarted.push(run);
        },
        runFinished: (_runId, run) => {
            runsFinished.push(run);
        },
        turnStarted: (turn) => {
            turnsStarted.push(turn);
        },
        turnFinished: (_turnId, turn) => {
            turnsFinished.push(turn);
        }
    };
    const jarvix = new Jarvix({
        llm: {
            getModel: () => MODEL,
            stream: () => (async function* (): AsyncIterable<LlmStreamEvent> {
                const reply = '{"title":"Naming run"}';
                yield { type: "text.delta", index: 0, delta: reply };
                await new Promise((resolve) => setTimeout(resolve, 3));
                yield {
                    type: "done",
                    message: {
                        ...assistantMessage(reply),
                        usage: {
                            inputTokens: 3,
                            outputTokens: 5,
                            cacheReadTokens: 1,
                            cacheWriteTokens: 0,
                            totalTokens: 9,
                            cost: 0.0001
                        }
                    }
                };
            })()
        },
        config: TEST_CONFIG,
        observer
    });
    const session = jarvix.createSession({}, SESSION_NAME);

    expect(await jarvix.autoNameSession(session.meta.id, "Name this session"))
        .toBe("Naming run");
    expect(runsStarted).toHaveLength(1);
    expect(runsStarted[0]).toMatchObject({
        sessionId: session.meta.id,
        runType: "naming",
        promptChars: "Name this session".length
    });
    expect(turnsStarted).toHaveLength(1);
    expect(turnsStarted[0]).toMatchObject({
        runId: runsStarted[0]?.runId,
        turnKind: "naming",
        turnIndex: 0
    });
    expect(turnsFinished[0]).toMatchObject({
        outcome: "completed",
        firstTokenKind: "text",
        inputTokens: 3,
        outputTokens: 5
    });
    expect(runsFinished[0]).toMatchObject({
        outcome: "completed",
        llmTurns: 1,
        toolCalls: 0,
        agentSteps: 0,
        inputTokens: 3,
        outputTokens: 5,
        finalStopReason: "stop"
    });
});

test.each([false, true])("names released sessions without loading their full history (agent teams: %s)", async (agentTeams) => {
    home.path = join(base, `rename-released-home-${agentTeams}`);
    const directory = join(home.path, ".jarvix", "sessions");
    const requests: LlmMessage[][] = [];
    const jarvix = new Jarvix({
        llm: fakeLlm('{"title":"Stored prompt title"}', requests),
        config: TEST_CONFIG,
        agentTeamPath: agentTeams ? join(home.path, ".jarvix", "agent-teams.json") : undefined
    });
    const session = jarvix.createSession({}, SESSION_NAME);
    await jarvix.request("Persisted prompt", session.meta.id);

    expect(jarvix.releaseSession(session.meta.id)).toBe(true);
    expect(await jarvix.autoNameSession(session.meta.id)).toBe("Stored prompt title");
    expect(requests.at(-1)?.[0]).toMatchObject({
        role: "user",
        content: "Persisted prompt"
    });
    expect(loadSession(session.meta.id, directory)?.meta.name).toBe("Stored prompt title");
    expect(jarvix.releaseSession(session.meta.id)).toBe(false);
});

test("does not overwrite a title changed while automatic naming is in flight", async () => {
    home.path = join(base, "naming-race-home");
    const directory = join(home.path, ".jarvix", "sessions");
    const requests: LlmMessage[][] = [];
    let releaseName!: () => void;
    const nameGate = new Promise<void>((resolve) => {
        releaseName = resolve;
    });
    const jarvix = new Jarvix({
        llm: gatedLlm(requests, nameGate, '{"title":"Generated title"}'),
        config: TEST_CONFIG
    });
    const session = jarvix.createSession({}, SESSION_NAME);

    const naming = jarvix.autoNameSession(session.meta.id, "Name this session");
    await vi.waitFor(() => expect(requests).toHaveLength(1));

    expect(jarvix.releaseSession(session.meta.id)).toBe(true);
    expect(jarvix.renameSession(session.meta.id, "Manual title")).toBe("Manual title");
    const reloaded = jarvix.loadSession(session.meta.id);
    const events: string[] = [];
    jarvix.subscribe((event) => {
        if (event.type === "session.renamed") {
            events.push(event.name);
        }
    });

    releaseName();

    expect(await naming).toBe("Manual title");
    expect(events).toEqual([]);
    expect(reloaded?.meta.name).toBe("Manual title");
    expect(loadSession(session.meta.id, directory)?.meta.name).toBe("Manual title");
});

test("times out session auto-naming when the provider stream stalls", async () => {
    home.path = join(base, "naming-timeout-home");
    const requests: LlmMessage[][] = [];
    const signals: AbortSignal[] = [];
    const jarvix = new Jarvix({
        llm: stalledLlm(requests, signals),
        config: TEST_CONFIG
    });
    const session = jarvix.createSession({}, SESSION_NAME);
    vi.useFakeTimers();

    try {
        const naming = expect(jarvix.autoNameSession(session.meta.id, "Stalled prompt"))
            .rejects.toThrow("Session naming timed out");
        await vi.advanceTimersByTimeAsync(SESSION_NAME_TIMEOUT_MS);
        await naming;
    } finally {
        vi.useRealTimers();
    }

    expect(requests).toHaveLength(1);
    expect(signals[0]?.aborted).toBe(true);
    expect(jarvix.loadSession(session.meta.id)?.meta.name).toBe(SESSION_NAME);
});

test("preserves the saved session name when automatic naming returns invalid JSON", async () => {
    home.path = join(base, "naming-output-bound-home");
    const requests: LlmMessage[][] = [];
    const jarvix = new Jarvix({
        llm: fakeLlm(JSON.stringify({ title: "x".repeat(100_000) }), requests),
        config: TEST_CONFIG
    });
    const session = jarvix.createSession({}, SESSION_NAME);
    const renamed = vi.fn();
    jarvix.subscribe((event) => {
        if (event.type === "session.renamed") renamed(event.name);
    });

    await expect(jarvix.autoNameSession(session.meta.id, "Name this session"))
        .rejects.toThrow("The model returned an invalid session name");
    expect(jarvix.loadSession(session.meta.id)?.meta.name).toBe(SESSION_NAME);
    expect(loadSession(session.meta.id)?.meta.name).toBe(SESSION_NAME);
    expect(renamed).not.toHaveBeenCalled();
    expect(requests).toHaveLength(1);
});

test("creates temporary sessions by default and validates explicit project context", () => {
    home.path = join(base, "project-required-home");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });

    expect(() => jarvix.createSession({ projectId: "30000000-0000-4000-8000-000000000003" }))
        .toThrow("Project not found");

    const temporary = jarvix.createSession();
    expect(temporary.meta.projectId).toBeUndefined();
    expect(jarvix.listSessions().find((item) => item.id === temporary.meta.id)?.projectId).toBeUndefined();

    const project = createProject(jarvix);
    const session = jarvix.createSession({ projectId: project.id }, SESSION_NAME);
    expect(session.meta.projectId).toBe(project.id);
    expect(jarvix.listSessions().find((item) => item.id === session.meta.id)?.projectId).toBe(project.id);

    jarvix.updateSessionContext(session.meta.id, {});
    expect(jarvix.loadSession(session.meta.id)?.meta.projectId).toBeUndefined();
    expect(jarvix.listSessions().find((item) => item.id === session.meta.id)?.projectId).toBeUndefined();
});

test("updates a session to a custom working directory", () => {
    home.path = join(base, "custom-context-home");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });
    const session = jarvix.createSession();
    const workspace = join(home.path, "custom-workspace");

    jarvix.updateSessionContext(session.meta.id, { workingDirectory: workspace });

    expect(jarvix.loadSession(session.meta.id)?.meta.workingDirectory).toBe(workspace);
    const summary = jarvix.listSessions()[0];
    expect(summary?.projectId).toBeUndefined();
    expect(summary?.workingDirectory).toBe(workspace);
});

test("uses the updated working directory on the next turn of an active standalone request", async () => {
    home.path = join(base, "active-directory-home");
    const nextDirectory = join(home.path, "next-workspace");
    const requests: LlmRequest[] = [];
    const jarvix = new Jarvix({
        config: TEST_CONFIG,
        llm: {
            getModel: () => MODEL,
            async *stream(request) {
                requests.push(request);
                const message = requests.length === 1
                    ? toolCallMessage("get_local_time", {})
                    : assistantMessage("Done");
                yield { type: "done", message };
            }
        }
    });
    const id = jarvix.createSession({ workingDirectory: join(home.path, "first-workspace") }).meta.id;
    const unsubscribe = jarvix.subscribe((event, sessionId) => {
        if (event.type === "done" && event.message.stopReason === "toolUse" && sessionId === id) {
            jarvix.updateSessionContext(id, { workingDirectory: nextDirectory });
        }
    });
    try {
        await jarvix.request("What time is it?", id);

        expect(requests).toHaveLength(2);
        const updatedEnvironment = requests[1]?.messages.findLast((message) => (
            message.role === "system" && message.contextKey === "environment"
        ));
        expect(updatedEnvironment).toMatchObject({ content: expect.stringContaining(nextDirectory) });
    } finally {
        unsubscribe();
        await jarvix.shutdown();
    }
});

test("hides archived sessions from the active list and restores them", () => {
    home.path = join(base, "archive-home");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });
    const first = jarvix.createSession({}, "First session");
    const second = jarvix.createSession({}, "Second session");

    jarvix.archiveSession(first.meta.id);

    expect(jarvix.listSessions().map((session) => session.id)).toEqual([second.meta.id]);
    expect(jarvix.listArchivedSessions()).toMatchObject([{
        id: first.meta.id,
        status: "archived",
        archivedAt: expect.any(Number)
    }]);
    expect(jarvix.loadSession(first.meta.id)?.meta.status).toBe("archived");

    jarvix.unarchiveSession(first.meta.id);

    expect(jarvix.listArchivedSessions()).toEqual([]);
    expect(jarvix.listSessions().map((session) => session.id).sort())
        .toEqual([first.meta.id, second.meta.id].sort());
    expect(jarvix.loadSession(first.meta.id)?.meta.status).toBe("active");
});

test("permanently deletes a session", () => {
    home.path = join(base, "delete-home");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });
    const session = jarvix.createSession({}, "Delete me");

    jarvix.deleteSession(session.meta.id);

    expect(jarvix.listSessions()).toEqual([]);
    expect(jarvix.loadSession(session.meta.id)).toBeNull();
    expect(() => jarvix.deleteSession(session.meta.id)).toThrow("Session not found");
});

test("persists permissions in session metadata", () => {
    home.path = join(base, "permission-home");
    const sessionDirectory = join(home.path, ".jarvix", "sessions");
    const jarvix = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });
    const session = jarvix.createSession({}, "Permission session", "auto-review");

    expect(jarvix.getPermission(session.meta.id)).toBe("auto-review");
    expect(loadSession(session.meta.id, sessionDirectory)?.meta.permission)
        .toBe("auto-review");

    const reloaded = new Jarvix({ llm: fakeLlm("ok", []), config: TEST_CONFIG });
    expect(reloaded.getPermission(session.meta.id)).toBe("auto-review");
    reloaded.setPermission(session.meta.id, "full-access");
    expect(reloaded.getPermission(session.meta.id)).toBe("full-access");
    expect(loadSession(session.meta.id, sessionDirectory)?.meta.permission)
        .toBe("full-access");
});

test("emits each goal change and context refresh exactly once", async () => {
    home.path = join(base, "goal-events-home");
    const jarvix = new Jarvix({
        llm: fakeLlm("ok", []),
        config: TEST_CONFIG
    });
    const session = jarvix.createSession({}, SESSION_NAME);
    await jarvix.request("warm the session", session.meta.id);

    const goalEvents: Array<unknown> = [];
    let contextUsageEvents = 0;
    jarvix.subscribe((event) => {
        if (event.type === "goal.updated") {
            goalEvents.push(event.goal);
        } else if (event.type === "context.usage") {
            contextUsageEvents += 1;
        }
    });

    const first = jarvix.setGoal(session.meta.id, "First goal");
    expect(jarvix.getProviderContext(session.meta.id).messages.at(-1)).toMatchObject({
        role: "system",
        context: "injected",
        content: expect.stringContaining(
            "An active goal was set for this session."
        )
    });
    const second = jarvix.setGoal(session.meta.id, "Second goal");
    expect(jarvix.getProviderContext(session.meta.id).messages.at(-1)).toMatchObject({
        role: "system",
        context: "injected",
        content: expect.stringContaining(
            "The session goal was replaced."
        )
    });
    jarvix.clearGoal(session.meta.id);
    expect(jarvix.getProviderContext(session.meta.id).messages.at(-1)).toMatchObject({
        role: "system",
        context: "injected",
        content: expect.stringContaining(
            "The session goal was cleared.\n\nNo goal is active."
        )
    });

    expect(goalEvents).toEqual([first, second, null]);
    expect(contextUsageEvents).toBe(3);
});

test("pauses, restores, resumes, and completes a goal directly through update_goal", async () => {
    home.path = join(base, "goal-home");
    const requests: LlmRequest[] = [];
    const replies = [
        assistantMessage("Still working."),
        toolCallMessage(UPDATE_GOAL_TOOL, { status: "paused" }),
        assistantMessage("The goal is paused."),
        toolCallMessage(UPDATE_GOAL_TOOL, { status: "in_progress" }),
        toolCallMessage(UPDATE_GOAL_TOOL, { status: "completed" })
    ];
    const llm: LlmAdapter = {
        getModel: () => MODEL,
        async *stream(request) {
            requests.push({
                ...request,
                messages: [...request.messages]
            });
            const message = replies.shift();
            if (!message) {
                throw new Error("Unexpected model turn");
            }
            yield { type: "done", message };
        }
    };
    const jarvix = new Jarvix({ llm, config: TEST_CONFIG });
    const sessionId = jarvix.createSession({}, SESSION_NAME).meta.id;
    const goal = jarvix.setGoal(sessionId, "Ship feature A");
    const statuses: Array<JarvixGoalStatus | undefined> = [];
    const trackStatus = (event: JarvixEvent) => {
        if (event.type === "goal.updated") {
            statuses.push(event.goal?.status);
        }
    };
    jarvix.subscribe(trackStatus);

    await jarvix.request("", sessionId);
    expect(requests).toHaveLength(2);
    expect(requests[0]?.tools?.map((tool) => tool.name)).toContain(UPDATE_GOAL_TOOL);
    expect(requests[0]?.messages.at(-1)).toMatchObject({
        role: "system",
        content: expect.stringContaining("<goal>\nShip feature A\n</goal>")
    });
    expect(requests[1]?.messages).toContainEqual(expect.objectContaining({
        role: "system",
        content: expect.stringContaining('call update_goal with status "completed"')
    }));
    expect(jarvix.loadSession(sessionId)?.meta.goal?.status).toBe("paused");
    await jarvix.shutdown();

    const restarted = new Jarvix({ llm, config: TEST_CONFIG });
    restarted.subscribe(trackStatus);
    expect(restarted.loadSession(sessionId)?.meta.goal).toMatchObject({
        content: goal.content,
        status: "paused"
    });
    expect(requests).toHaveLength(2);

    await restarted.request("What's the current status?", sessionId);
    expect(requests).toHaveLength(3);
    expect(requests[2]?.messages.findLast((message) => (
        message.role === "system" && message.contextKey === "goal"
    ))).toMatchObject({
        role: "system",
        content: expect.stringContaining("The session goal is paused.")
    });

    await restarted.request("Resume the goal.", sessionId);
    expect(requests).toHaveLength(5);
    expect(requests[3]?.tools?.map((tool) => tool.name)).toContain(UPDATE_GOAL_TOOL);
    expect(requests[4]?.messages.findLast((message) => (
        message.role === "system" && message.contextKey === "goal"
    ))).toMatchObject({
        role: "system",
        content: expect.stringContaining("The session goal is in progress.")
    });
    expect(restarted.listSessions()[0]?.goal).toMatchObject({
        content: goal.content,
        status: "completed",
        createdAt: goal.createdAt
    });
    expect(statuses).toEqual(["paused", "in_progress", "completed"]);
    await expect(restarted.request("", sessionId)).rejects.toThrow("unfinished goal");
    await restarted.shutdown();
});

test("persists a user stop as a pause and resumes on an empty request", async () => {
    home.path = join(base, "goal-stop-home");
    let markStarted!: () => void;
    const started = new Promise<void>((resolve) => {
        markStarted = resolve;
    });
    const llm: LlmAdapter = {
        getModel: () => MODEL,
        stream: vi.fn<LlmAdapter["stream"]>()
            .mockImplementationOnce(async function* (request) {
                const stopped = new Promise<void>((resolve) => {
                    request.signal?.addEventListener("abort", () => resolve(), { once: true });
                });
                markStarted();
                yield { type: "start" };
                await stopped;
            })
            .mockImplementationOnce(async function* () {
                yield { type: "done", message: toolCallMessage(UPDATE_GOAL_TOOL, { status: "completed" }) };
            })
    };
    const jarvix = new Jarvix({ llm, config: TEST_CONFIG });
    const sessionId = jarvix.createSession({}, SESSION_NAME).meta.id;
    jarvix.setGoal(sessionId, "Ship feature A");

    const request = jarvix.request("", sessionId);
    await started;
    jarvix.stopRequest(sessionId);
    await request;
    expect(jarvix.listSessions()[0]?.goal?.status).toBe("paused");

    await jarvix.request("", sessionId);
    expect(llm.stream).toHaveBeenCalledTimes(2);
    expect(jarvix.listSessions()[0]?.goal?.status).toBe("completed");
    await jarvix.shutdown();
});

test("continues an injected prompt normally after the agent completes the goal", async () => {
    home.path = join(base, "goal-injected-prompt-home");
    const requests: LlmRequest[] = [];
    let releaseTurn!: () => void;
    let turnStarted!: () => void;
    const turnGate = new Promise<void>((resolve) => {
        releaseTurn = resolve;
    });
    const firstTurnReady = new Promise<void>((resolve) => {
        turnStarted = resolve;
    });
    const llm: LlmAdapter = {
        getModel: () => MODEL,
        async *stream(request) {
            requests.push({
                ...request,
                messages: [...request.messages]
            });
            const turn = requests.length;
            if (turn === 1) {
                turnStarted();
                await turnGate;
            }

            const message = turn === 1
                ? toolCallMessage(UPDATE_GOAL_TOOL, { status: "completed" })
                : turn === 2
                    ? toolCallMessage("get_local_time", {})
                    : assistantMessage("Follow-up complete.");
            yield { type: "done", message };
        }
    };
    const jarvix = new Jarvix({ llm, config: TEST_CONFIG });
    const session = jarvix.createSession({}, SESSION_NAME);
    jarvix.setGoal(session.meta.id, "Ship feature A");

    const request = jarvix.request("", session.meta.id);
    await firstTurnReady;
    const injected = jarvix.injectPrompt(
        "Now explain the result",
        session.meta.id,
        "prompt-after-completion"
    );
    releaseTurn();
    await request;

    expect(injected).toBe(true);
    expect(requests).toHaveLength(3);
    expect(requests[1]?.messages.some((message) => (
        message.role === "user" &&
        message.content === "Now explain the result"
    ))).toBe(true);
    expect(jarvix.loadSession(session.meta.id)?.messages.at(-1)).toMatchObject({
        role: "assistant",
        content: [{ type: "text", text: "Follow-up complete." }]
    });
});
