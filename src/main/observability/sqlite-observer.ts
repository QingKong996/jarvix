import { randomUUID } from "node:crypto";
import { chmodSync, mkdirSync } from "node:fs";
import { dirname } from "node:path";
import { DatabaseSync, type StatementSync } from "node:sqlite";
import { type JarvixLogger, noopLogger } from "../../core/logger.ts";
import {
    noopAgentObserver,
    type AgentEvent,
    type AgentLlmAttemptFinished,
    type AgentLlmAttemptStarted,
    type AgentObserver,
    type AgentObserverStats,
    type AgentRunFinished,
    type AgentRunStarted,
    type AgentToolFinished,
    type AgentToolStarted,
    type AgentTurnFinished,
    type AgentTurnStarted
} from "../../core/observability/index.ts";
import { AGENT_DATABASE_VERSION, migrateAgentDatabase } from "./schema.ts";

const ERROR_MESSAGE_MAX_LENGTH = 500;

const SQL = {
    updateHeartbeat: `
        UPDATE runs
        SET last_heartbeat_ms = MAX(last_heartbeat_ms, :ts_ms)
        WHERE run_id = :run_id
    `,
    insertEvent: `
        INSERT INTO events (
            app_instance_id, session_id, run_id, turn_id, tool_span_id,
            ts_ms, event, detail_json
        ) VALUES (
            :app_instance_id, :session_id, :run_id, :turn_id, :tool_span_id,
            :ts_ms, :event, :detail_json
        )
    `,
    upsertMeta: `
        INSERT INTO meta (key, value) VALUES (:key, :value)
        ON CONFLICT(key) DO UPDATE SET value = excluded.value
    `,
    insertCreatedMeta: `
        INSERT INTO meta (key, value) VALUES ('created_at_ms', :value)
        ON CONFLICT(key) DO NOTHING
    `,
    insertMetaDefault: `
        INSERT INTO meta (key, value) VALUES (:key, :value)
        ON CONFLICT(key) DO NOTHING
    `,
    incrementMetaCounter: `
        INSERT INTO meta (key, value) VALUES (:key, '1')
        ON CONFLICT(key) DO UPDATE SET
            value = CAST(CAST(meta.value AS INTEGER) + 1 AS TEXT)
    `,
    selectRunningRuns: `
        SELECT run_id, app_instance_id, session_id, started_at_ms, last_heartbeat_ms
        FROM runs
        WHERE outcome = 'running'
    `,
    recoverTurn: `
        UPDATE turns SET
            ended_at_ms = :now,
            duration_ms = MAX(0, :now - started_at_ms),
            outcome = 'error',
            error_code = 'app_crashed',
            error_message = 'Jarvix exited before this turn completed.'
        WHERE outcome = 'running'
    `,
    recoverTool: `
        UPDATE tools SET
            ended_at_ms = :now,
            duration_ms = MAX(0, :now - started_at_ms),
            outcome = 'error',
            execution_ms = MAX(0, :now - started_at_ms - permission_wait_ms),
            error_code = 'app_crashed',
            error_message = 'Jarvix exited before this tool call completed.'
        WHERE outcome = 'running'
    `,
    recoverRun: `
        UPDATE runs SET
            ended_at_ms = :now,
            last_heartbeat_ms = :now,
            duration_ms = MAX(0, :now - started_at_ms),
            outcome = 'crashed',
            error_stage = 'runtime',
            error_code = 'app_crashed',
            error_message = 'Jarvix exited before this run completed.'
        WHERE run_id = :run_id AND outcome = 'running'
    `
} as const;

type SqlParameter = string | number | bigint | null | Uint8Array;
type SpanTable = "runs" | "turns" | "llm_attempts" | "tools";
type Columns = Record<string, SqlParameter>;

type RunningRunRow = {
    run_id: string;
    app_instance_id: string;
    session_id: string;
    started_at_ms: number;
    last_heartbeat_ms: number;
};

export type SqliteObserverOptions = {
    databasePath: string;
    appVersion: string;
    buildId?: string;
    appInstanceId?: string;
    logger?: JarvixLogger;
    now?: () => number;
};

export class SqliteAgentObserver implements AgentObserver {
    private readonly database: DatabaseSync;
    private readonly databasePath: string;
    private readonly appVersion: string;
    private readonly buildId: string;
    private readonly appInstanceId: string;
    private readonly logger: JarvixLogger;
    private readonly now: () => number;
    private readonly statements = new Map<string, StatementSync>();
    private closed = false;
    private writeErrors = 0;
    private droppedWrites = 0;
    private lastWarningAt = 0;

    constructor(options: SqliteObserverOptions) {
        this.databasePath = options.databasePath;
        this.appVersion = options.appVersion;
        this.buildId = options.buildId ?? options.appVersion;
        this.appInstanceId = options.appInstanceId ?? randomUUID();
        this.logger = options.logger ?? noopLogger;
        this.now = options.now ?? Date.now;

        if (this.databasePath !== ":memory:") {
            mkdirSync(dirname(this.databasePath), { recursive: true, mode: 0o700 });
        }

        this.database = new DatabaseSync(this.databasePath, {
            enableForeignKeyConstraints: true
        });
        if (this.databasePath !== ":memory:") {
            try {
                chmodSync(this.databasePath, 0o600);
            } catch {
                // Best effort on platforms that do not support POSIX modes.
            }
        }

        this.database.exec(`
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 1000;
            PRAGMA temp_store = MEMORY;
            PRAGMA auto_vacuum = INCREMENTAL;
        `);
        migrateAgentDatabase(this.database);
        this.writeMeta(options.appVersion);
        this.recoverInterruptedRuns();
    }

    runStarted(run: AgentRunStarted): void {
        this.startSpan("run.started", "runs", "run_id", {
            run_id: run.runId,
            app_instance_id: this.appInstanceId,
            session_id: run.sessionId,
            run_type: run.runType,
            started_at_ms: Math.round(run.startedAtMs),
            last_heartbeat_ms: Math.round(run.lastHeartbeatMs ?? run.startedAtMs)
        }, {
            provider: nullable(run.provider),
            model: nullable(run.model),
            permission: nullable(run.permission),
            prompt_chars: nullableInteger(run.promptChars),
            prompt_hash: nullable(run.promptHash),
            history_messages_at_start: nullableInteger(run.historyMessagesAtStart),
            context_window: nullableInteger(run.contextWindow),
            context_tokens_start: nullableInteger(run.contextTokensStart),
            max_rounds: nullableInteger(run.maxRounds),
            app_version: this.appVersion,
            build_id: this.buildId,
            reasoning_level: nullable(run.reasoningLevel),
            system_prompt_hash: nullable(run.systemPromptHash),
            toolset_hash: nullable(run.toolsetHash),
            tool_count: nullableInteger(run.toolCount)
        }, ["last_heartbeat_ms = MAX(last_heartbeat_ms, excluded.last_heartbeat_ms)"]);
    }

    runFinished(runId: string, run: AgentRunFinished): void {
        const permissionWaitMs = run.permissionWaitMs ?? 0;
        this.finishSpan("run.finished", "runs", "run_id", runId, run, {
            last_heartbeat_ms: Math.round(run.lastHeartbeatMs ?? run.endedAtMs),
            active_duration_ms: run.activeDurationMs !== undefined
                ? Math.round(run.activeDurationMs)
                : Math.round(Math.max(0, run.durationMs - permissionWaitMs)),
            llm_turns: run.llmTurns,
            tool_calls: run.toolCalls,
            agent_steps: run.agentSteps,
            max_rounds_hit: toInteger(run.maxRoundsHit),
            injected_prompts: run.injectedPrompts ?? 0,
            tool_errors: run.toolErrors ?? 0,
            repeat_tool_calls: run.repeatToolCalls ?? 0,
            permission_requests: run.permissionRequests ?? 0,
            permission_wait_ms: Math.round(permissionWaitMs),
            compactions: run.compactions ?? 0,
            compaction_duration_ms: Math.round(run.compactionDurationMs ?? 0),
            llm_duration_ms: Math.round(run.llmDurationMs ?? 0),
            tool_duration_ms: Math.round(run.toolDurationMs ?? 0),
            tool_execution_ms: Math.round(run.toolExecutionMs ?? 0),
            ...providerCounters(run)
        }, {
            provider: nullable(run.provider),
            model: nullable(run.model),
            error_stage: nullable(run.errorStage),
            error_code: nullable(run.errorCode),
            error_message: sanitizeError(run.errorMessage),
            context_tokens_end: nullableInteger(run.contextTokensEnd),
            context_utilization_end: nullableNumber(run.contextUtilizationEnd),
            compaction_input_tokens: nullableInteger(run.compactionInputTokens),
            compaction_output_tokens: nullableInteger(run.compactionOutputTokens),
            unaccounted_ms: nullableInteger(run.unaccountedMs),
            ttft_ms: nullableInteger(run.ttftMs),
            ...usageColumns(run),
            final_stop_reason: nullable(run.finalStopReason),
            tool_sequence_json: jsonText(run.toolSequenceJson),
            submit_to_first_token_ms: nullableInteger(run.submitToFirstTokenMs),
            provider_http_status: nullableInteger(run.providerHttpStatus)
        });
    }

    turnStarted(turn: AgentTurnStarted): void {
        this.startSpan("turn.started", "turns", "turn_id", {
            turn_id: turn.turnId,
            app_instance_id: this.appInstanceId,
            session_id: turn.sessionId,
            run_id: turn.runId,
            turn_kind: turn.turnKind,
            started_at_ms: Math.round(turn.startedAtMs)
        }, {
            turn_index: nullableInteger(turn.turnIndex),
            provider: nullable(turn.provider),
            model: nullable(turn.model),
            message_count: nullableInteger(turn.messageCount),
            context_tokens_before: nullableInteger(turn.contextTokensBefore)
        });
    }

    turnFinished(turnId: string, turn: AgentTurnFinished): void {
        this.finishSpan("turn.finished", "turns", "turn_id", turnId, turn, {
            tool_calls: turn.toolCalls ?? 0,
            ...providerCounters(turn)
        }, {
            ttft_ms: nullableInteger(turn.ttftMs),
            first_token_kind: nullable(turn.firstTokenKind),
            generation_ms: nullableInteger(turn.generationMs),
            ...usageColumns(turn),
            stop_reason: nullable(turn.stopReason),
            response_id: nullable(turn.responseId),
            response_model: nullable(turn.responseModel),
            context_tokens_after: nullableInteger(turn.contextTokensAfter),
            received_text_chars: nullableInteger(turn.receivedTextChars),
            received_thinking_chars: nullableInteger(turn.receivedThinkingChars),
            provider_http_status: nullableInteger(turn.providerHttpStatus),
            error_code: nullable(turn.errorCode),
            error_message: sanitizeError(turn.errorMessage)
        });
    }

    llmAttemptStarted(attempt: AgentLlmAttemptStarted): void {
        this.startSpan("llm.attempt.started", "llm_attempts", "attempt_id", {
            attempt_id: attempt.attemptId,
            app_instance_id: this.appInstanceId,
            session_id: attempt.sessionId,
            run_id: attempt.runId,
            turn_id: attempt.turnId,
            attempt_index: Math.round(attempt.attemptIndex),
            started_at_ms: Math.round(attempt.startedAtMs)
        }, {}, [
            "attempt_index = excluded.attempt_index",
            "started_at_ms = MIN(started_at_ms, excluded.started_at_ms)"
        ]);
    }

    llmAttemptFinished(
        attemptId: string,
        attempt: AgentLlmAttemptFinished
    ): void {
        this.finishSpan("llm.attempt.finished", "llm_attempts", "attempt_id", attemptId, attempt, {}, {
            http_status: nullableInteger(attempt.httpStatus),
            retry_after_ms: nullableInteger(attempt.retryAfterMs),
            error_code: nullable(attempt.errorCode)
        });
    }

    toolStarted(tool: AgentToolStarted): void {
        this.startSpan("tool.started", "tools", "tool_span_id", {
            tool_span_id: tool.toolSpanId,
            app_instance_id: this.appInstanceId,
            session_id: tool.sessionId,
            run_id: tool.runId,
            step_index: Math.round(tool.stepIndex),
            tool_name: tool.toolName,
            tool_category: tool.toolCategory,
            started_at_ms: Math.round(tool.startedAtMs)
        }, {
            turn_id: nullable(tool.turnId),
            turn_index: nullableInteger(tool.turnIndex),
            tool_call_id: nullable(tool.toolCallId),
            args_bytes: nullableInteger(tool.argsBytes),
            args_hash: nullable(tool.argsHash),
            detail_json: jsonDetail(tool.detail)
        }, [
            "step_index = excluded.step_index",
            "tool_name = excluded.tool_name",
            "tool_category = excluded.tool_category"
        ]);
    }

    toolFinished(toolSpanId: string, tool: AgentToolFinished): void {
        const permissionWaitMs = tool.permissionWaitMs ?? 0;
        this.finishSpan("tool.finished", "tools", "tool_span_id", toolSpanId, tool, {
            permission_requests: tool.permissionRequests ?? 0,
            permission_wait_ms: Math.round(permissionWaitMs),
            execution_ms: tool.executionMs !== undefined
                ? Math.round(tool.executionMs)
                : Math.round(Math.max(0, tool.durationMs - permissionWaitMs)),
            is_error: toInteger(tool.isError),
            truncated: toInteger(tool.truncated),
            image_count: Math.round(tool.imageCount ?? 0),
            repeat_index: Math.round(tool.repeatIndex ?? 0),
            repeat_group_size: Math.round(tool.repeatGroupSize ?? 1)
        }, {
            end_reason: nullable(tool.endReason),
            error_code: nullable(tool.errorCode),
            error_message: sanitizeError(tool.errorMessage),
            output_chars: nullableInteger(tool.outputChars),
            output_bytes: nullableInteger(tool.outputBytes),
            exit_code: nullableInteger(tool.exitCode ?? undefined),
            detail_json: jsonDetail(tool.detail)
        });
    }

    heartbeat(runId: string, tsMs: number): void {
        this.write("run.heartbeat", SQL.updateHeartbeat, {
            run_id: runId,
            ts_ms: Math.round(tsMs)
        });
    }

    event(event: AgentEvent): void {
        this.write("event", SQL.insertEvent, {
            app_instance_id: this.appInstanceId,
            session_id: nullable(event.sessionId),
            run_id: nullable(event.runId),
            turn_id: nullable(event.turnId),
            tool_span_id: nullable(event.toolSpanId),
            ts_ms: Math.round(event.tsMs),
            event: event.event,
            detail_json: jsonDetail(event.detail)
        });
    }

    flush(_timeoutMs?: number): Promise<void> {
        return Promise.resolve();
    }

    close(): void {
        if (this.closed) {
            return;
        }
        this.closed = true;
        this.statements.clear();
        try {
            this.database.close();
        } catch (error) {
            this.recordFailure("close", error);
        }
    }

    stats(): AgentObserverStats {
        return {
            writeErrors: this.writeErrors,
            droppedWrites: this.droppedWrites
        };
    }

    private startSpan(
        event: string,
        table: SpanTable,
        idColumn: string,
        fields: Columns,
        merge: Columns,
        extraUpdates: readonly string[] = []
    ): void {
        const values = { ...fields, ...merge, outcome: "running" };
        this.write(event, () => {
            const columns = Object.keys(values);
            const updates = [
                ...Object.keys(merge).map((column) => `${column} = COALESCE(excluded.${column}, ${column})`),
                ...extraUpdates
            ];
            return `INSERT INTO ${table} (${columns.join(", ")})
                VALUES (${columns.map((column) => `:${column}`).join(", ")})
                ON CONFLICT(${idColumn}) DO UPDATE SET ${updates.join(", ")}`;
        }, values);
    }

    private finishSpan(
        event: string,
        table: SpanTable,
        idColumn: string,
        id: string,
        span: { endedAtMs: number; durationMs: number; outcome: string },
        fields: Columns,
        merge: Columns
    ): void {
        const updates = {
            ended_at_ms: Math.round(span.endedAtMs),
            duration_ms: Math.round(span.durationMs),
            outcome: span.outcome,
            ...fields
        };
        this.write(event, () => {
            const assignments = [
                ...Object.keys(updates).map((column) => `${column} = :${column}`),
                ...Object.keys(merge).map((column) => `${column} = COALESCE(:${column}, ${column})`)
            ];
            return `UPDATE ${table} SET ${assignments.join(", ")} WHERE ${idColumn} = :${idColumn}`;
        }, { ...updates, ...merge, [idColumn]: id });
    }

    private writeMeta(appVersion: string): void {
        this.statement(SQL.upsertMeta).run({
            key: "schema_version",
            value: String(AGENT_DATABASE_VERSION)
        });
        this.statement(SQL.upsertMeta).run({
            key: "app_version",
            value: appVersion
        });
        this.statement(SQL.insertCreatedMeta).run({
            value: String(this.now())
        });
        for (const key of [
            "observer_write_errors",
            "observer_dropped_writes"
        ]) {
            this.statement(SQL.insertMetaDefault).run({
                key,
                value: "0"
            });
        }
    }

    private recoverInterruptedRuns(): void {
        try {
            const now = this.now();
            const running = this.statement(SQL.selectRunningRuns)
                .all() as unknown as RunningRunRow[];

            this.database.exec("BEGIN IMMEDIATE");
            try {
                for (const run of running) {
                    this.statement(SQL.recoverRun).run({
                        run_id: run.run_id,
                        now
                    });
                    this.statement(SQL.insertEvent).run({
                        app_instance_id: this.appInstanceId,
                        session_id: run.session_id,
                        run_id: run.run_id,
                        turn_id: null,
                        tool_span_id: null,
                        ts_ms: now,
                        event: "run.crashed",
                        detail_json: jsonDetail({
                            previousAppInstanceId: run.app_instance_id,
                            startedAtMs: Number(run.started_at_ms),
                            lastHeartbeatMs: Number(run.last_heartbeat_ms)
                        })
                    });
                }
                this.statement(SQL.recoverTurn).run({ now });
                this.statement(SQL.recoverTool).run({ now });
                this.database.exec("COMMIT");
            } catch (error) {
                this.database.exec("ROLLBACK");
                throw error;
            }

            this.database.exec("PRAGMA optimize");
        } catch (error) {
            this.recordFailure("recovery", error);
        }
    }

    private write(
        event: string,
        sql: string | (() => string),
        parameters: Columns
    ): void {
        if (this.closed) {
            this.recordFailure(event, new Error("Observability database is closed"));
            return;
        }
        try {
            const statement = typeof sql === "string" ? this.statement(sql) : this.prepareStatement(event, sql);
            statement.run(parameters);
        } catch (error) {
            this.recordFailure(event, error);
        }
    }

    private statement(sql: string): StatementSync {
        return this.prepareStatement(sql, () => sql);
    }

    // Statement names and identifiers are local constants. SQLite binds the values separately.
    private prepareStatement(key: string, sql: () => string): StatementSync {
        let statement = this.statements.get(key);
        if (!statement) {
            statement = this.database.prepare(sql());
            statement.setAllowBareNamedParameters(true);
            this.statements.set(key, statement);
        }
        return statement;
    }

    private recordFailure(event: string, error: unknown): void {
        this.writeErrors += 1;
        this.droppedWrites += 1;
        this.persistHealthCounters();
        const now = this.now();
        if (now - this.lastWarningAt < 60_000) {
            return;
        }
        this.lastWarningAt = now;
        this.logger.warn("Observability database write failed", {
            event,
            reason: error instanceof Error ? error.message : String(error)
        });
    }

    private persistHealthCounters(): void {
        for (const key of [
            "observer_write_errors",
            "observer_dropped_writes"
        ]) {
            try {
                this.statement(SQL.incrementMetaCounter).run({ key });
            } catch {
                // A broken database cannot persist its own failure counters.
            }
        }
    }
}

export function createSqliteAgentObserver(
    options: SqliteObserverOptions
): AgentObserver {
    try {
        return new SqliteAgentObserver(options);
    } catch (error) {
        options.logger?.warn("Observability database unavailable", {
            databasePath: options.databasePath,
            reason: error instanceof Error ? error.message : String(error)
        });
        return noopAgentObserver;
    }
}

function nullable<T>(value: T | undefined): T | null {
    return value ?? null;
}

function nullableNumber(value: number | undefined): number | null {
    return value === undefined || !Number.isFinite(value) ? null : value;
}

function nullableInteger(value: number | undefined): number | null {
    if (value === undefined || !Number.isFinite(value)) {
        return null;
    }
    return Math.round(value);
}

function toInteger(value: boolean | undefined): number {
    return value === true ? 1 : 0;
}

function usageColumns(usage: AgentRunFinished | AgentTurnFinished): Columns {
    return {
        input_tokens: nullableInteger(usage.inputTokens),
        output_tokens: nullableInteger(usage.outputTokens),
        cache_read_tokens: nullableInteger(usage.cacheReadTokens),
        cache_write_tokens: nullableInteger(usage.cacheWriteTokens),
        reasoning_tokens: nullableInteger(usage.reasoningTokens),
        cost_usd: nullableNumber(usage.costUsd),
        tokens_per_second: nullableNumber(usage.tokensPerSecond),
        wall_tokens_per_second: nullableNumber(usage.wallTokensPerSecond)
    };
}

function providerCounters(metrics: AgentRunFinished | AgentTurnFinished): Columns {
    return {
        llm_http_attempts: Math.round(metrics.llmHttpAttempts ?? 0),
        llm_retries: Math.round(metrics.llmRetries ?? 0),
        rate_limit_responses: Math.round(metrics.rateLimitResponses ?? 0),
        retry_after_ms: Math.round(metrics.retryAfterMs ?? 0)
    };
}

function jsonDetail(value: Record<string, unknown> | undefined): string | null {
    if (value === undefined) {
        return null;
    }
    try {
        const serialized = JSON.stringify(value);
        return serialized === undefined ? null : serialized;
    } catch {
        return null;
    }
}

function jsonText(value: string | undefined): string | null {
    if (value === undefined) {
        return null;
    }
    try {
        JSON.parse(value);
        return value;
    } catch {
        return null;
    }
}

function sanitizeError(value: string | undefined): string | null {
    if (value === undefined || value.length === 0) {
        return null;
    }
    const sanitized = value
        .slice(0, ERROR_MESSAGE_MAX_LENGTH)
        .replace(/https?:\/\/[^\s"'<>]+/gi, "[url]")
        .replace(/\b[A-Za-z]:\\[^\s"'<>]+/g, "[path]")
        .replace(/\\\\[^\s"'<>]+/g, "[path]")
        .replace(/\/(?:Users|home|var|tmp)\/[^\s"'<>]+/g, "[path]")
        .replace(/\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b/gi, "[email]")
        .replace(
            /\b(api[_-]?key|access[_-]?token|refresh[_-]?token|authorization|x-api-key|password|secret)\b\s*[:=]\s*[^\s,;]+/gi,
            "$1=[redacted]"
        )
        .replace(/\b(?:sk|pk|api)[-_][A-Za-z0-9_-]{8,}\b/gi, "[redacted]")
        .replace(/Bearer\s+[A-Za-z0-9._~+/=-]+/gi, "Bearer [redacted]");
    return sanitized;
}
