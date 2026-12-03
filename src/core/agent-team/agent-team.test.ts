import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, expect, test, vi } from "vitest";
import type { JarvixEvent } from "../../protocol/event.ts";
import type { LlmAssistantMessage, LlmRequest, LlmToolCallBlock } from "../../protocol/llm.ts";
import { providerConfigSchema } from "../../protocol/providers.ts";
import { Jarvix } from "../index.ts";
import { loadSession } from "../session/persistence/store.ts";

const home = vi.hoisted(() => ({ path: "" }));
vi.mock("node:os", async (importOriginal) => {
    const actual = await importOriginal<typeof import("node:os")>();
    return { ...actual, homedir: () => home.path };
});

const base = mkdtempSync(join(tmpdir(), "jarvix-agent-team-"));
afterAll(() => rmSync(base, { recursive: true, force: true }));

const model = { provider: "test", id: "test-model", name: "Test", reasoning: false, contextWindow: 100_000, maxTokens: 1_000 };
const config = {
    providers: [providerConfigSchema.parse({
        id: model.provider, name: model.name, protocol: "openai-completions", baseUrl: "http://localhost:8080/v1",
        models: [{ id: model.id, name: model.name, contextWindow: model.contextWindow, maxTokens: model.maxTokens }]
    })],
    selectedModel: { provider: model.provider, id: model.id }
};

function call(name: string, arguments_: Record<string, unknown> = {}): LlmToolCallBlock {
    return { type: "toolCall", id: `call-${name}`, name, arguments: arguments_ };
}

function reply(...calls: LlmToolCallBlock[]): LlmAssistantMessage {
    return {
        role: "assistant", provider: model.provider, model: model.id, api: "test", timestamp: Date.now(),
        usage: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, totalTokens: 0, cost: 0 },
        content: calls.length ? calls : [{ type: "text", text: "Done" }],
        stopReason: calls.length ? "toolUse" : "stop"
    };
}

function lastInput(request: LlmRequest): string {
    return request.messages.findLast((message) => message.role === "user")?.content ?? "";
}

function toolOutput(request: LlmRequest, name: string): string | undefined {
    const message = request.messages.findLast((entry) => entry.role === "toolResult" && entry.toolName === name);
    return typeof message?.content === "string" ? message.content : undefined;
}

function defer() {
    let resolve!: () => void;
    const promise = new Promise<void>((done) => { resolve = done; });
    return { promise, resolve };
}

function observe(jarvix: Jarvix, sessionId: string, type: JarvixEvent["type"]) {
    return new Promise<JarvixEvent>((resolve) => {
        const unsubscribe = jarvix.subscribe((event, id) => {
            if (sessionId === id && type === event.type) {
                unsubscribe();
                resolve(event);
            }
        });
    });
}

test("coordinates independent agents, a wait for any target, durable mail, and team cleanup", async () => {
    home.path = join(base, "team");
    const agentTeamPath = join(home.path, ".jarvix", "agent-teams.json");
    const workspace = join(home.path, "workspace");
    mkdirSync(workspace, { recursive: true });
    const releaseWorkers = defer();
    const releaseReply = defer();
    const releaseLateReply = defer();
    const requests: LlmRequest[] = [];
    let rootId = "";
    let workerA = "";
    let workerB = "";
    let waiting = false;
    let firstResult: unknown;
    const jarvix = new Jarvix({
        agentTeamPath, config,
        llm: {
            getModel: () => model,
            async *stream(request) {
                requests.push(request);
                yield { type: "start" };
                const input = lastInput(request);
                let message = reply();
                if (input === "delegate" && !toolOutput(request, "spawn")) {
                    message = reply(call("spawn", { name: "A", task: "task A" }), {
                        ...call("spawn", { name: "B", task: "task B" }), id: "call-spawn-b"
                    });
                } else if (input === "delegate" && !waiting) {
                    waiting = true;
                    const members = jarvix.getAgentTeam(rootId)!.members;
                    workerA = members[0]!.id;
                    workerB = members[1]!.id;
                    message = reply(call("wait", { agentIds: [workerA, workerB], timeoutMs: 2_000 }));
                } else if (input.endsWith("task A") && !toolOutput(request, "change_status")) {
                    await releaseWorkers.promise;
                    message = reply(
                        call("append_sharedboard", { content: "work" }),
                        call("change_status", { status: "completed" })
                    );
                } else if (input.endsWith("task B") && !toolOutput(request, "spawn")) {
                    message = reply(call("spawn", { name: "Nested", task: "Nested task" }));
                } else if (input.endsWith("send me a reply") && !toolOutput(request, "send_message")) {
                    await releaseReply.promise;
                    message = reply(call("send_message", { agentId: rootId, message: "reply from B" }));
                } else if (input === "exchange" && !toolOutput(request, "send_message")) {
                    message = reply(call("send_message", { agentId: workerB, message: "send me a reply" }));
                } else if (input === "pause the root") {
                    if (!request.signal?.aborted) {
                        await new Promise<void>((resolve) => request.signal?.addEventListener("abort", () => resolve(), { once: true }));
                    }
                    return;
                } else if (input === "arrange a late reply" && !request.messages.some((entry) => (
                    entry.role === "toolResult" && entry.toolCallId === "call-arrange-late-reply"
                ))) {
                    message = reply({ ...call("send_message", { agentId: workerB, message: "send a late reply" }), id: "call-arrange-late-reply" });
                } else if (input.endsWith("send a late reply") && !request.messages.some((entry) => (
                    entry.role === "toolResult" && entry.toolCallId === "call-send-late-reply"
                ))) {
                    await releaseLateReply.promise;
                    message = reply({ ...call("send_message", { agentId: rootId, message: "late reply from B" }), id: "call-send-late-reply" });
                } else if (input === "finish" && !toolOutput(request, "fetch_sharedboard")) {
                    message = reply(call("fetch_sharedboard"));
                } else if (input === "finish" && !toolOutput(request, "kill")) {
                    const { revision } = JSON.parse(toolOutput(request, "fetch_sharedboard")!);
                    message = reply(
                        call("update_sharedboard", {
                            baseRevision: revision,
                            patch: "*** Begin Patch\n*** Update File: sharedboard\n@@\n-work\n+reviewed work\n*** End Patch"
                        }),
                        call("append_sharedboard", { content: "    root note" }),
                        { ...call("update_sharedboard", { baseRevision: revision, patch: "unused" }), id: "call-stale-board-patch" },
                        { ...call("fetch_sharedboard"), id: "call-read-final-board" },
                        call("kill", { agentId: workerA }),
                        { ...call("kill", { agentId: workerB }), id: "call-kill-b" }
                    );
                }
                if (toolOutput(request, "wait")) {
                    firstResult ??= JSON.parse(toolOutput(request, "wait")!);
                }
                yield { type: "done", message };
            }
        }
    });
    rootId = jarvix.createSession({ workingDirectory: workspace }, "Root", "full-access").meta.id;
    try {
        const waited = new Promise<void>((resolve) => {
            const unsubscribe = jarvix.subscribe((event) => {
                if (event.type === "tool.start" && event.toolName === "wait") {
                    unsubscribe();
                    releaseWorkers.resolve();
                    resolve();
                }
            });
        });
        const liveWait = observe(jarvix, rootId, "tool.output");
        await Promise.all([jarvix.request("delegate", rootId), waited]);
        expect(await liveWait).toMatchObject({ toolName: "wait", data: {
            kind: "agent.team", targets: [{ id: workerA, name: "A" }, { id: workerB, name: "B" }]
        } });
        expect(firstResult).toEqual({ outcome: "status", agentId: workerA, status: "completed" });
        expect(jarvix.getAgentTeam(rootId)?.sharedboard).toMatchObject({
            revision: 1, content: "work", updatedBy: { id: workerA, name: "A" }
        });
        expect(jarvix.openAgentSession(rootId, workerA)?.meta).toMatchObject({
            permission: "full-access", workingDirectory: workspace, agentParentId: rootId
        });
        expect(jarvix.loadSession(workerA)).toBeNull();
        expect(jarvix.listSessions().map(({ id }) => id)).toEqual([rootId]);
        const workerRequests = requests.filter((request) => lastInput(request).endsWith("task B"));
        expect(workerRequests).toHaveLength(2);
        expect(workerRequests[0]?.tools?.map(({ name }) => name)).toEqual(expect.arrayContaining([
            "list_agents", "send_message", "fetch_sharedboard", "append_sharedboard", "update_sharedboard", "change_status"
        ]));
        expect(workerRequests[0]?.tools?.some(({ name }) => name === "spawn" || name === "kill" || name === "wait")).toBe(false);
        expect(toolOutput(workerRequests[1]!, "spawn")).toContain("Unknown tool");
        expect(workerRequests[0]?.messages.some((message) => message.role === "user" && message.content === "delegate")).toBe(false);

        await jarvix.archiveSession(rootId);
        expect(jarvix.listArchivedSessions().map(({ id }) => id)).toEqual([rootId]);
        expect(loadSession(workerA)?.meta.status).toBe("archived");
        jarvix.unarchiveSession(rootId);
        expect(jarvix.getAgentTeam(rootId)?.members).toHaveLength(2);
        expect(loadSession(workerA)?.meta.status).toBe("active");
        expect(jarvix.releaseSession(rootId)).toBe(false);

        await jarvix.request("exchange", rootId);
        const started = observe(jarvix, rootId, "start");
        const stopped = jarvix.request("pause the root", rootId);
        await started;
        jarvix.stopRequest(rootId);
        await stopped;
        releaseReply.resolve();
        await vi.waitFor(() => expect(jarvix.getAgentTeam(rootId)?.mailbox.find((entry) => entry.content === "reply from B"))
            .toMatchObject({ to: { id: rootId } }));
        expect(jarvix.loadSession(rootId)?.requestId).toBeUndefined();
        expect(jarvix.getAgentTeam(rootId)?.mailbox.find((entry) => entry.content === "reply from B")?.deliveredAt).toBeUndefined();

        const received = observe(jarvix, rootId, "agent.mail");
        await jarvix.request("resume the root", rootId);
        expect(await received).toMatchObject({ message: { context: "agent-mail", content: expect.stringContaining("reply from B") } });

        await jarvix.request("arrange a late reply", rootId);
        const autoStarted = observe(jarvix, rootId, "request.started");
        const autoReply = observe(jarvix, rootId, "agent.mail");
        const autoFinished = observe(jarvix, rootId, "request.finished");
        releaseLateReply.resolve();
        await autoStarted;
        expect(await autoReply).toMatchObject({ message: { content: expect.stringContaining("late reply from B") } });
        await autoFinished;

        await jarvix.request("finish", rootId);
        expect(jarvix.getAgentTeam(rootId)).toBeNull();
        expect(jarvix.listArchivedSessions()).toEqual([]);
        expect(loadSession(workerA)?.meta.status).toBe("archived");
        const killed = loadSession(rootId)?.messages.findLast((message) => message.role === "toolResult" && message.toolName === "kill");
        expect(killed).toMatchObject({
            details: { kind: "agent.team", name: "kill", targets: [{ id: workerB, name: "B" }], result: { archived: true } }
        });
        const afterCleanup = requests.findLast((request) => lastInput(request) === "finish")!;
        expect(toolOutput(afterCleanup, "append_sharedboard")).toBe('{"revision":3}');
        expect(toolOutput(afterCleanup, "update_sharedboard")).toBe('{"outcome":"conflict","revision":3}');
        expect(JSON.parse(toolOutput(afterCleanup, "fetch_sharedboard")!)).toMatchObject({
            revision: 3, content: "reviewed work\n\n    root note", updatedBy: { id: rootId, name: "Root" }
        });
    } finally {
        releaseWorkers.resolve();
        releaseReply.resolve();
        releaseLateReply.resolve();
        await jarvix.shutdown();
    }
});

test("persists interruption sources and resumes only the system-interrupted request on restart", async () => {
    home.path = join(base, "restart");
    const agentTeamPath = join(home.path, ".jarvix", "agent-teams.json");
    const first = new Jarvix({
        agentTeamPath, config,
        llm: {
            getModel: () => model,
            async *stream(request) {
                yield { type: "start" };
                if (!request.signal?.aborted) {
                    await new Promise<void>((resolve) => request.signal?.addEventListener("abort", () => resolve(), { once: true }));
                }
            }
        }
    });
    const stoppedId = first.createSession({}, "Stopped").meta.id;
    const rebootedId = first.createSession({}, "Rebooted").meta.id;
    const stoppedStarted = observe(first, stoppedId, "start");
    const stopped = first.request("stop this", stoppedId);
    await stoppedStarted;
    first.stopRequest(stoppedId);
    await stopped;
    const rebootedStarted = observe(first, rebootedId, "start");
    const rebooted = first.request("resume this", rebootedId);
    await rebootedStarted;
    await first.shutdown();
    await rebooted;

    const requests: LlmRequest[] = [];
    const second = new Jarvix({
        agentTeamPath, config,
        llm: {
            getModel: () => model,
            async *stream(request) {
                requests.push(request);
                yield { type: "done", message: reply() };
            }
        }
    });
    try {
        const recovered = observe(second, rebootedId, "request.finished");
        await second.recoverAgentTeams();
        await recovered;
        expect(requests).toHaveLength(1);
        expect(requests[0]?.messages.filter((message) => message.role === "user").map(({ content }) => content)).toEqual(["resume this"]);
        expect(requests[0]?.messages.at(-1)).toMatchObject({
            role: "system", notice: { kind: "request.interrupted", source: "system", reason: "The application closed." }
        });
        expect(second.loadSession(stoppedId)?.messages.at(-1)).toMatchObject({
            role: "system", notice: { kind: "request.interrupted", source: "user" }
        });
    } finally {
        await second.shutdown();
    }
});
