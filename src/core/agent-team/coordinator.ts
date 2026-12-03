import { randomUUID } from "node:crypto";
import {
    SHAREDBOARD_MAX_LENGTH,
    type AgentActivity,
    type AgentIdentity,
    type AgentMailboxMessage,
    type AgentTaskStatus,
    type AgentTeam,
    type AgentWaitResult,
    type RequestInterruption,
    type Sharedboard
} from "../../protocol/agent-team.ts";
import type { JarvixConfig } from "../../protocol/config.ts";
import type { JarvixEvent } from "../../protocol/event.ts";
import type { JarvixSessionMeta } from "../../protocol/session.ts";
import { parseApplyPatch } from "../../runtime/tools/apply-patch/apply-patch-parser.ts";
import { applyUpdateToText } from "../../runtime/tools/apply-patch/source-file.ts";
import type { JarvixLogger } from "../logger.ts";
import type { SessionManager } from "../session/manager.ts";
import type { Session } from "../session/runtime/session.ts";
import type { SessionRequestOptions, SessionRequestResult, SessionRuntime } from "../session/runtime/types.ts";
import { AgentTeamStore, storedTeam, type AgentState, type StoredRequest, type StoredTeam } from "./store.ts";

type RunningRequest = {
    id: string;
    config: JarvixConfig;
    completion: Promise<void>;
    started: boolean;
    interruption?: RequestInterruption;
};

type InterruptedRequest = StoredRequest & { interruption: RequestInterruption };

type AgentTeamHost = {
    sessions: SessionManager;
    logger: JarvixLogger;
    getConfig(): JarvixConfig;
    run(
        session: Session,
        prompt: string,
        config: JarvixConfig,
        promptId: string | undefined,
        options: SessionRequestOptions,
        mailbox: NonNullable<SessionRuntime["mailbox"]>
    ): Promise<SessionRequestResult>;
    emit(sessionId: string, event: JarvixEvent): void;
};

const SHARED_BOARD_TARGET = "sharedboard";
const EXPLICIT_STOP = { source: "user" } as const;
const SESSION_ARCHIVED = { source: "user", reason: "The main session was archived." } as const;
const APP_CLOSED = { source: "system", reason: "The application closed." } as const;

export class AgentTeamCoordinator {
    private readonly host: AgentTeamHost;
    private readonly store: AgentTeamStore;
    private readonly running = new Map<string, RunningRequest>();
    private readonly activity = new Map<string, AgentActivity>();
    private readonly waiters = new Map<string, Set<() => void>>();
    private readonly scheduled = new Set<string>();
    private readonly transitions = new Set<string>();
    private closing = false;
    private recovered = false;

    constructor(path: string, host: AgentTeamHost) {
        this.host = host;
        this.store = new AgentTeamStore(path);
    }

    requestId(id: string): string | undefined {
        return this.running.get(id)?.id;
    }

    request(session: Session, prompt: string, promptId?: string, submit = false): Promise<void | "injected"> {
        this.assertAvailable(session);
        const id = session.meta.id;
        const active = this.running.get(id);
        if (active) {
            if (!submit) {
                throw new Error(`Session is busy: ${id}`);
            }
            if (!active.interruption && prompt.trim()) {
                const id = promptId ?? randomUUID();
                if (!active.started) {
                    session.queueStartingPrompt(prompt, id);
                    return Promise.resolve("injected");
                }
                if (this.injectPrompt(session, prompt, id)) {
                    return Promise.resolve("injected");
                }
            }
            if (active.interruption?.source === "user") {
                return active.completion.catch(() => undefined).then(() => this.request(session, prompt, promptId, submit));
            }
            throw new Error(`Session is busy: ${id}`);
        }
        if (!prompt.trim() && (!session.meta.goal || session.meta.goal.status === "completed")) {
            throw new Error("A request requires a prompt or an unfinished goal");
        }
        const request = this.newRequest(id, prompt, false);
        this.store.update((state) => {
            state.pausedRoots = state.pausedRoots.filter((rootId) => rootId !== id);
            state.requests = state.requests.filter((entry) => entry.sessionId !== id);
            state.requests.push(request);
        });
        for (const member of storedTeam(this.store.current, id)?.members ?? []) {
            if (!member.killed) {
                this.schedule(member.id);
            }
        }
        return this.launch(session, request, this.host.getConfig(), promptId);
    }

    injectPrompt(session: Session, prompt: string, promptId: string): boolean {
        const accepted = session.injectPrompt(prompt, promptId);
        if (accepted) {
            this.notifyWaiters(session.meta.id);
        }
        return accepted;
    }

    stop(session: Session): void {
        const id = session.meta.id;
        if (!this.store.current.pausedRoots.includes(id) || this.running.has(id)) {
            this.store.update((state) => {
                if (!state.pausedRoots.includes(id)) {
                    state.pausedRoots.push(id);
                }
                this.setInterruption(state, id, EXPLICIT_STOP);
            });
        }
        const active = this.running.get(id);
        if (active) {
            active.interruption = EXPLICIT_STOP;
        }
        session.stopRequest();
    }

    snapshot(rootId: string): AgentTeam | null {
        const team = storedTeam(this.store.current, rootId);
        const root = this.host.sessions.getMeta(rootId);
        if (!team || team.archived || root?.status !== "active") {
            return null;
        }
        return {
            root: { id: rootId, name: root.name, activity: this.activityFor(rootId) },
            members: team.members.filter((member) => !member.killed).map((member) => ({
                id: member.id,
                name: member.name,
                taskStatus: member.taskStatus,
                statusNote: member.statusNote,
                activity: this.activityFor(member.id)
            })),
            sharedboard: team.sharedboard,
            mailbox: team.mailbox
        };
    }

    openMember(rootId: string, memberId: string): Session | null {
        return this.snapshot(rootId)?.members.some(({ id }) => id === memberId)
            ? this.host.sessions.load(memberId)
            : null;
    }

    describeTargets(callerId: string, targetIds: readonly string[]): AgentIdentity[] {
        const caller = this.host.sessions.getLoaded(callerId);
        if (!caller) {
            return [];
        }
        const rootId = caller.meta.agentParentId ?? callerId;
        const team = storedTeam(this.store.current, rootId);
        if (!team || team.archived) {
            return [];
        }
        const root = targetIds.includes(rootId) ? this.host.sessions.getMeta(rootId) : null;
        const targets = new Set(targetIds);
        const agents = root ? [root, ...team.members] : team.members;
        return agents.filter(({ id }) => targets.has(id)).map(({ id, name }) => ({ id, name }));
    }

    spawn(rootId: string, name: string, task: string): AgentIdentity {
        const root = this.requireMain(rootId);
        const child = this.host.sessions.createAgent(root, name);
        const member = { id: child.meta.id, name, taskStatus: "in_progress" as const };
        try {
            this.store.update((state) => {
                let team = storedTeam(state, rootId);
                if (!team) {
                    team = { rootId, archived: false, members: [], sharedboard: { content: "", revision: 0 }, mailbox: [] };
                    state.teams.push(team);
                }
                team.members.push(member);
                team.mailbox.push(this.newMail({ id: rootId, name: root.meta.name }, member, task));
            });
        } catch (error) {
            this.host.sessions.delete(child.meta.id);
            throw error;
        }
        this.changed(rootId);
        this.schedule(child.meta.id, this.running.get(rootId)?.config);
        return { id: member.id, name: member.name };
    }

    async kill(rootId: string, agentId: string, interruption: RequestInterruption): Promise<{ agentId: string; archived: true }> {
        this.requireMain(rootId);
        const team = this.requireTeam(rootId).team;
        const member = team.members.find(({ id }) => id === agentId);
        if (!member) {
            throw new Error(`Unknown subagent: ${agentId}`);
        }
        if (!member.killed) {
            this.store.update((state) => {
                const current = storedTeam(state, rootId)!;
                current.members.find(({ id }) => id === agentId)!.killed = true;
                this.setInterruption(state, agentId, interruption);
            });
            this.changed(rootId);
        }
        try {
            await this.archiveMember(agentId, interruption);
            this.discardKilledMail(rootId, agentId);
            this.pruneKilledTeam(rootId);
        } finally {
            this.activity.delete(agentId);
            this.changed(rootId);
        }
        return { agentId, archived: true };
    }

    listAgents(callerId: string): (AgentTeam["root"] | AgentTeam["members"][number])[] {
        const { team } = this.requireTeam(callerId);
        const snapshot = this.snapshot(team.rootId)!;
        return [snapshot.root, ...snapshot.members];
    }

    send(callerId: string, recipientId: string, content: string): { messageId: string } {
        const { team, sender } = this.requireTeam(callerId);
        const recipient = recipientId === team.rootId
            ? this.host.sessions.getMeta(team.rootId)
            : team.members.find((member) => member.id === recipientId && !member.killed);
        if (!recipient || callerId === recipientId) {
            throw new Error(`Unknown teammate: ${recipientId}`);
        }
        const mail = this.newMail(sender, recipient, content);
        this.store.update((state) => storedTeam(state, team.rootId)!.mailbox.push(mail));
        this.changed(team.rootId);
        const config = recipientId === team.rootId ? undefined : this.running.get(team.rootId)?.config;
        this.schedule(recipientId, config);
        return { messageId: mail.id };
    }

    changeStatus(callerId: string, status: AgentTaskStatus, note?: string): { status: AgentTaskStatus; note?: string } {
        const { team } = this.requireTeam(callerId);
        if (callerId === team.rootId) {
            throw new Error("Only subagents can report a task status.");
        }
        this.store.update((state) => {
            const member = storedTeam(state, team.rootId)!.members.find(({ id }) => id === callerId)!;
            member.taskStatus = status;
            member.statusNote = note;
        });
        this.changed(team.rootId);
        return { status, note };
    }

    fetchSharedboard(callerId: string): Sharedboard {
        return this.requireTeam(callerId).team.sharedboard;
    }

    appendSharedboard(callerId: string, content: string): { revision: number } {
        const { team, sender } = this.requireTeam(callerId);
        const current = team.sharedboard.content;
        const separator = !current || /\r?\n\r?\n$/.test(current)
            ? ""
            : current.endsWith("\n") ? "\n" : "\n\n";
        return { revision: this.writeSharedboard(team, sender, `${current}${separator}${content}`) };
    }

    updateSharedboard(callerId: string, baseRevision: number, patch: string): { outcome: "updated" | "conflict"; revision: number } {
        const { team, sender } = this.requireTeam(callerId);
        const current = team.sharedboard;
        if (current.revision !== baseRevision) {
            return { outcome: "conflict", revision: current.revision };
        }
        const { hunks } = parseApplyPatch(patch);
        const edit = hunks[0];
        if (hunks.length !== 1 || edit?.kind !== "update" || edit.path !== SHARED_BOARD_TARGET || edit.movePath !== null) {
            throw new Error("Provide exactly one Update File hunk for sharedboard.");
        }
        const content = applyUpdateToText(current.content, SHARED_BOARD_TARGET, edit.chunks);
        return { outcome: "updated", revision: this.writeSharedboard(team, sender, content) };
    }

    wait(rootId: string, agentIds: readonly string[], timeoutMs: number, statuses: readonly AgentTaskStatus[] | undefined,
        signal: AbortSignal): Promise<AgentWaitResult> {
        const root = this.requireMain(rootId);
        const { team } = this.requireTeam(rootId);
        const targets = new Set(agentIds);
        for (const id of targets) {
            if (!team.members.some((member) => member.id === id)) {
                throw new Error(`Unknown subagent: ${id}`);
            }
        }
        const result = (): AgentWaitResult | undefined => {
            if (signal.aborted) {
                return { outcome: "cancelled" };
            }
            if (root.hasPendingPrompt) {
                return { outcome: "user_prompt" };
            }
            const mail = this.pendingMail(rootId).find((entry) => targets.has(entry.from.id));
            if (mail) {
                return { outcome: "message", agentId: mail.from.id, messageId: mail.id };
            }
            const members = storedTeam(this.store.current, rootId)?.members ?? [];
            for (const id of targets) {
                const member = members.find((entry) => entry.id === id);
                if (!member || member.killed) {
                    return { outcome: "killed", agentId: id };
                }
                if (statuses?.includes(member.taskStatus)) {
                    return { outcome: "status", agentId: id, status: member.taskStatus };
                }
            }
        };
        const ready = result();
        if (ready) {
            return Promise.resolve(ready);
        }
        return new Promise((resolve) => {
            const listeners = this.waiters.get(rootId) ?? new Set<() => void>();
            const finish = (value: AgentWaitResult): void => {
                clearTimeout(timer);
                signal.removeEventListener("abort", abort);
                listeners.delete(check);
                if (listeners.size === 0) {
                    this.waiters.delete(rootId);
                }
                resolve(value);
            };
            const abort = (): void => finish({ outcome: "cancelled" });
            const check = (): void => {
                const value = result();
                if (value) {
                    finish(value);
                }
            };
            const timer = setTimeout(() => finish({ outcome: "timeout" }), timeoutMs);
            listeners.add(check);
            this.waiters.set(rootId, listeners);
            signal.addEventListener("abort", abort, { once: true });
        });
    }

    syncLoadedMembers(root: JarvixSessionMeta): void {
        const team = storedTeam(this.store.current, root.id);
        for (const member of team?.members ?? []) {
            const session = this.host.sessions.getLoaded(member.id);
            if (!member.killed && session) {
                this.host.sessions.syncAgentContext(session, root);
            }
        }
    }

    async archive(id: string): Promise<void> {
        if (this.transitions.has(id)) {
            throw new Error("The agent team is changing state.");
        }
        this.transitions.add(id);
        try {
            await this.archiveTeam(id);
        } finally {
            this.transitions.delete(id);
        }
    }

    unarchive(id: string): void {
        if (this.transitions.has(id)) {
            throw new Error("The agent team is changing state.");
        }
        const team = storedTeam(this.store.current, id);
        this.host.sessions.updateStatus(id, "active");
        if (team?.archived) {
            this.store.update((state) => { storedTeam(state, id)!.archived = false; });
        }
        for (const member of team?.members ?? []) {
            if (!member.killed) {
                this.host.sessions.updateStatus(member.id, "active");
            }
        }
        this.changed(id);
    }

    async delete(id: string): Promise<void> {
        if (this.transitions.has(id)) {
            throw new Error("The agent team is changing state.");
        }
        this.transitions.add(id);
        try {
            await this.archiveTeam(id);
            const childIds = this.host.sessions.listSummaries()
                .filter((member) => member.agentParentId === id).map((member) => member.id);
            const removed = new Set([id, ...childIds]);
            this.store.update((state) => {
                state.teams = state.teams.filter(({ rootId }) => rootId !== id);
                state.detachedMail = state.detachedMail.filter((mail) => mail.to.id !== id);
                state.pausedRoots = state.pausedRoots.filter((rootId) => rootId !== id);
                state.requests = state.requests.filter((request) => !removed.has(request.sessionId));
            });
            for (const childId of childIds) {
                this.host.sessions.delete(childId);
                this.activity.delete(childId);
            }
            this.activity.delete(id);
            this.host.sessions.delete(id);
            this.host.emit(id, { type: "agent.team.changed" });
        } finally {
            this.transitions.delete(id);
        }
    }

    recover(): void {
        if (this.recovered || this.closing) {
            return;
        }
        this.recovered = true;
        const summaries = this.host.sessions.listSummaries();
        const byId = new Map(summaries.map((summary) => [summary.id, summary]));
        for (const team of this.store.current.teams) {
            const root = byId.get(team.rootId);
            if (!root) {
                this.store.update((state) => {
                    state.teams = state.teams.filter((entry) => entry.rootId !== team.rootId);
                });
            } else if (root.status === "archived" && !team.archived) {
                this.store.update((state) => { storedTeam(state, team.rootId)!.archived = true; });
            }
        }
        for (const { id, agentParentId, status } of summaries) {
            if (!agentParentId) {
                continue;
            }
            const team = storedTeam(this.store.current, agentParentId);
            const member = team?.members.find((entry) => entry.id === id);
            const root = byId.get(agentParentId);
            const expectedStatus = root?.status === "active" && !team?.archived && member && !member.killed
                ? "active" : "archived";
            if (status !== expectedStatus) {
                this.host.sessions.updateStatus(id, expectedStatus);
            }
            if (member?.killed) {
                this.discardKilledMail(agentParentId, id);
            }
        }
        for (const team of this.store.current.teams) {
            this.pruneKilledTeam(team.rootId);
        }
        for (const request of this.store.current.requests) {
            const summary = byId.get(request.sessionId);
            if (!summary) {
                this.removeRequest(request);
                continue;
            }
            const session = this.host.sessions.require(request.sessionId);
            const rootId = session.meta.agentParentId ?? session.meta.id;
            const team = storedTeam(this.store.current, rootId);
            const inactive = session.meta.status !== "active" || team?.archived ||
                this.store.current.pausedRoots.includes(session.meta.id);
            const interruption = request.interruption ?? (inactive ? SESSION_ARCHIVED : { source: "system" });
            if (inactive || interruption.source === "user") {
                session.recordInterruption(`${request.id}:interrupted`, interruption);
                this.removeRequest(request);
                continue;
            }
            this.activity.set(session.meta.id, "interrupted");
            this.changed(rootId);
            this.schedule(session.meta.id, undefined, { ...request, interruption });
        }
    }

    beginShutdown(): void {
        this.closing = true;
        if (this.running.size === 0) {
            return;
        }
        this.store.update((state) => {
            for (const [id, request] of this.running) {
                if (!request.interruption) {
                    this.setInterruption(state, id, APP_CLOSED);
                }
            }
        });
        for (const request of this.running.values()) {
            request.interruption ??= APP_CLOSED;
        }
    }

    private newRequest(sessionId: string, prompt: string, automatic: boolean): StoredRequest {
        return { id: randomUUID(), sessionId, prompt, automatic };
    }

    private launch(session: Session, request: StoredRequest, config: JarvixConfig, promptId?: string): Promise<void> {
        const id = session.meta.id;
        const rootId = session.meta.agentParentId ?? id;
        const completion = Promise.resolve().then(async () => {
            let result: SessionRequestResult = { outcome: "aborted" };
            try {
                if (!active.interruption) {
                    active.started = true;
                    result = await this.host.run(session, request.prompt, config, promptId, {
                        automatic: request.automatic || Boolean(request.recovery),
                        promptRecordId: request.promptRecordId ?? request.id,
                        recovery: request.recovery
                    }, {
                        pending: () => this.pendingMail(id, rootId),
                        acknowledge: (messageId) => this.acknowledgeMail(rootId, messageId)
                    });
                }
            } catch (error) {
                result = { outcome: "failed", reason: error instanceof Error ? error.message : String(error) };
                throw error;
            } finally {
                try {
                    const interruption = active.interruption ?? (result.outcome === "completed" ? undefined : {
                        source: "system" as const,
                        ...(result.reason ? { reason: result.reason } : {})
                    });
                    const resumeAfterRestart = this.closing && interruption?.source === "system";
                    if (interruption) {
                        session.recordInterruption(`${request.id}:interrupted`, interruption, resumeAfterRestart);
                    }
                    if (!resumeAfterRestart) {
                        this.removeRequest(request);
                    }
                } finally {
                    this.running.delete(id);
                    const live = !session.meta.agentParentId || storedTeam(this.store.current, rootId)?.members
                        .some((member) => member.id === id && !member.killed);
                    if (live) {
                        this.activity.set(id, result.outcome === "completed" ? "idle"
                            : result.outcome === "aborted" ? "interrupted" : "failed");
                    } else {
                        this.activity.delete(id);
                    }
                    if (id === rootId) {
                        this.host.emit(id, { type: "request.finished", requestId: request.id, aborted: result.outcome === "aborted" });
                    }
                    this.changed(rootId);
                    if (result.outcome === "completed") {
                        this.schedule(id);
                    }
                }
            }
        });
        const active: RunningRequest = { id: request.id, config, completion, started: false };
        this.running.set(id, active);
        if (id === rootId) {
            this.host.emit(id, { type: "request.started", requestId: request.id });
        }
        this.changed(rootId);
        return completion;
    }

    private schedule(sessionId: string, config?: JarvixConfig, recovery?: InterruptedRequest): void {
        if (this.closing || this.running.has(sessionId) || this.scheduled.has(sessionId) ||
            this.store.current.pausedRoots.includes(sessionId) || (!recovery && !this.hasPendingMail(sessionId))) {
            return;
        }
        this.scheduled.add(sessionId);
        queueMicrotask(() => {
            this.scheduled.delete(sessionId);
            if (this.closing || this.running.has(sessionId) || this.store.current.pausedRoots.includes(sessionId)) {
                return;
            }
            try {
                const session = this.host.sessions.load(sessionId);
                if (!session || session.meta.status !== "active") {
                    return;
                }
                const { agentParentId } = session.meta;
                const root = agentParentId ? this.host.sessions.getMeta(agentParentId) : session.meta;
                if (root?.status !== "active" || this.transitions.has(root.id)) {
                    return;
                }
                const team = storedTeam(this.store.current, root.id);
                if (team?.archived || (agentParentId && !team?.members.some(({ id, killed }) => id === sessionId && !killed))) {
                    return;
                }
                if (agentParentId) {
                    this.host.sessions.syncAgentContext(session, root);
                }
                if (!recovery && !this.hasPendingMail(sessionId)) {
                    return;
                }
                const request = recovery
                    ? {
                        ...this.newRequest(sessionId, recovery.prompt, recovery.automatic),
                        promptRecordId: recovery.promptRecordId ?? recovery.id,
                        recovery: { noticeId: `${recovery.id}:interrupted`, interruption: recovery.interruption }
                    }
                    : this.newRequest(sessionId, "", true);
                this.store.update((state) => {
                    state.requests = state.requests.filter((entry) => entry.sessionId !== sessionId);
                    state.requests.push(request);
                });
                const currentConfig = config ?? (agentParentId ? this.running.get(root.id)?.config : undefined);
                void this.launch(session, request, currentConfig ?? this.host.getConfig()).catch((error: unknown) => {
                    this.host.logger.error("Agent request failed", error, { sessionId });
                });
            } catch (error) {
                this.host.logger.error("Could not start agent request", error, { sessionId });
            }
        });
    }

    private hasPendingMail(sessionId: string): boolean {
        const state = this.store.current;
        const forAgent = (mail: AgentMailboxMessage) => isPendingMail(mail, sessionId);
        return state.detachedMail.some(forAgent) || state.teams.some((team) => !team.archived && team.mailbox.some(forAgent));
    }

    private pendingMail(sessionId: string, rootId = sessionId): AgentMailboxMessage[] {
        const state = this.store.current;
        const team = storedTeam(state, rootId);
        return [...state.detachedMail, ...(team?.mailbox ?? [])].filter((mail) => isPendingMail(mail, sessionId));
    }

    private acknowledgeMail(rootId: string, messageId: string): void {
        const team = storedTeam(this.store.current, rootId);
        if (!team?.mailbox.some(({ id }) => id === messageId) &&
            !this.store.current.detachedMail.some(({ id }) => id === messageId)) {
            return;
        }
        this.store.update((state) => {
            state.detachedMail = state.detachedMail.filter(({ id }) => id !== messageId);
            const mail = storedTeam(state, rootId)?.mailbox.find(({ id }) => id === messageId);
            if (mail) {
                mail.deliveredAt = Date.now();
            }
        });
        if (team) {
            this.changed(rootId);
        }
    }

    private newMail(from: AgentIdentity, to: AgentIdentity, content: string): AgentMailboxMessage {
        return { id: randomUUID(), from: { id: from.id, name: from.name }, to: { id: to.id, name: to.name }, content, sentAt: Date.now() };
    }

    private activityFor(id: string): AgentActivity {
        return this.running.has(id) ? "running"
            : this.store.current.pausedRoots.includes(id) ? "interrupted"
                : this.activity.get(id) ?? "idle";
    }

    private requireMain(id: string): Session {
        const session = this.host.sessions.require(id);
        this.assertAvailable(session);
        if (session.meta.agentParentId) {
            throw new Error("This operation is available only to the main agent.");
        }
        return session;
    }

    private assertAvailable(session: Session): void {
        const { id, agentParentId, status } = session.meta;
        if (this.closing || this.transitions.has(agentParentId ?? id) || status !== "active") {
            throw new Error("The agent session is not active.");
        }
    }

    private requireTeam(callerId: string): { team: StoredTeam; sender: AgentIdentity } {
        const caller = this.host.sessions.require(callerId);
        this.assertAvailable(caller);
        const rootId = caller.meta.agentParentId ?? callerId;
        const team = storedTeam(this.store.current, rootId);
        if (!team || team.archived || (callerId !== rootId && !team.members.some(({ id, killed }) => id === callerId && !killed))) {
            throw new Error("There is no active agent team for this session.");
        }
        return { team, sender: { id: callerId, name: caller.meta.name } };
    }

    private writeSharedboard(team: StoredTeam, sender: AgentIdentity, content: string): number {
        if (content.length > SHAREDBOARD_MAX_LENGTH) {
            throw new Error(`Sharedboard exceeds ${SHAREDBOARD_MAX_LENGTH} characters.`);
        }
        if (content === team.sharedboard.content) {
            return team.sharedboard.revision;
        }
        const revision = team.sharedboard.revision + 1;
        this.store.update((state) => {
            storedTeam(state, team.rootId)!.sharedboard = { content, revision, updatedBy: sender, updatedAt: Date.now() };
        });
        this.changed(team.rootId);
        return revision;
    }

    private changed(rootId: string): void {
        this.notifyWaiters(rootId);
        if (storedTeam(this.store.current, rootId)) {
            this.host.emit(rootId, { type: "agent.team.changed" });
        }
    }

    private notifyWaiters(rootId: string): void {
        for (const check of this.waiters.get(rootId) ?? []) {
            check();
        }
    }

    private setInterruption(state: AgentState, sessionId: string, interruption: RequestInterruption): void {
        const request = state.requests.find((entry) => entry.sessionId === sessionId);
        if (request) {
            request.interruption = interruption;
        }
    }

    private removeRequest(request: StoredRequest): void {
        if (this.store.current.requests.some(({ id }) => id === request.id)) {
            this.store.update((state) => {
                state.requests = state.requests.filter(({ id }) => id !== request.id);
            });
        }
    }

    private async shutdownRequest(id: string, interruption: RequestInterruption): Promise<void> {
        const active = this.running.get(id);
        if (active) {
            active.interruption ??= interruption;
        }
        await this.host.sessions.shutdownSession(id);
    }

    private async archiveMember(id: string, interruption: RequestInterruption): Promise<void> {
        try {
            this.host.sessions.updateStatus(id, "archived");
        } finally {
            await this.shutdownRequest(id, interruption);
        }
    }

    private async archiveTeam(id: string): Promise<void> {
        this.host.sessions.updateStatus(id, "archived");
        const team = storedTeam(this.store.current, id);
        const members = team?.members.filter((member) => !member.killed) ?? [];
        let results: PromiseSettledResult<void>[];
        try {
            this.store.update((state) => {
                const current = storedTeam(state, id);
                if (current) {
                    current.archived = true;
                }
                for (const sessionId of [id, ...members.map((member) => member.id)]) {
                    this.setInterruption(state, sessionId, this.running.get(sessionId)?.interruption ?? SESSION_ARCHIVED);
                }
            });
        } finally {
            this.changed(id);
            results = await Promise.allSettled([
                this.shutdownRequest(id, SESSION_ARCHIVED),
                ...members.map((member) => this.archiveMember(member.id, SESSION_ARCHIVED))
            ]);
        }
        const failed = results.find((result) => result.status === "rejected");
        if (failed) {
            throw failed.reason;
        }
    }

    private discardKilledMail(rootId: string, agentId: string): void {
        const team = storedTeam(this.store.current, rootId);
        if (team?.mailbox.some((mail) => isPendingMail(mail, agentId))) {
            this.store.update((state) => {
                const current = storedTeam(state, rootId)!;
                current.mailbox = current.mailbox.filter((mail) => !isPendingMail(mail, agentId));
            });
        }
    }

    private pruneKilledTeam(rootId: string): void {
        const team = storedTeam(this.store.current, rootId);
        if (!team?.members.every((member) => member.killed)) {
            return;
        }
        this.store.update((state) => {
            state.detachedMail.push(...team.mailbox.filter((mail) => isPendingMail(mail, rootId)));
            state.teams = state.teams.filter((entry) => entry.rootId !== rootId);
        });
        this.host.emit(rootId, { type: "agent.team.changed" });
    }
}

function isPendingMail(mail: AgentMailboxMessage, sessionId: string): boolean {
    return mail.to.id === sessionId && mail.deliveredAt === undefined;
}
