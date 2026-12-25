import type { RpcError } from './generated.ts';

type Send<T> = (line: string, signal?: AbortSignal) => T;

export interface EventSource { sessionId: string; projectId: string }

export interface Transport {
    send: Send<void> | Send<Promise<void>>;
    listen(receive: (line: string) => void, closed: (error: Error) => void): void;
    close?(): void;
}

export interface RequestOptions {
    signal?: AbortSignal;
    timeoutMs?: number;
}

export interface ConnectionOptions {
    timeoutMs?: number;
    onListenerError?: (error: unknown, event: string) => void;
}

export function validateTimeout(timeoutMs: number | undefined) {
    if (timeoutMs !== undefined && (!Number.isInteger(timeoutMs) || timeoutMs <= 0 || timeoutMs > 2_147_483_647)) {
        throw new RangeError('Invalid RPC timeout in milliseconds');
    }
}

export class RpcFailure extends Error {
    readonly code: number;

    constructor(error: RpcError) {
        super(error.message);
        this.code = error.code;
    }
}

type Pending = {
    sending: AbortController;
    resolve: (value: unknown) => void;
    reject: (error: unknown) => void;
};

const maxLateReplies = 1024;

export class Connection<Events> {
    private readonly transport: Transport;
    private readonly options: ConnectionOptions;
    private nextId = 0n;
    private readonly pending = new Map<string, Pending>();
    private readonly lateReplies = new Set<string>();
    private readonly handlers = new Map<keyof Events, Set<(data: unknown, seq: string, source: EventSource) => Promise<void>>>();
    private closed?: Error;

    constructor(transport: Transport, options: ConnectionOptions = {}) {
        this.transport = transport;
        this.options = options;
        transport.listen(line => this.receive(line), error => this.close(error));
    }

    on<K extends keyof Events>(name: K, handler: (data: Events[K], seq: string, source: EventSource) => void) {
        let listeners = this.handlers.get(name);
        if (!listeners) {
            listeners = new Set();
            this.handlers.set(name, listeners);
        }
        const listener = async (data: unknown, seq: string, source: EventSource) => {
            try {
                await handler(data as Events[K], seq, source);
            } catch (error) {
                await this.options.onListenerError?.(error, String(name));
            }
        };
        listeners.add(listener);
        return () => listeners.delete(listener);
    }

    protected request<T>(method: string, params: object, options: RequestOptions = {}): Promise<T> {
        if (this.closed) return Promise.reject(this.closed);
        const { signal, timeoutMs = this.options.timeoutMs } = options;
        if (signal?.aborted) return Promise.reject(signal.reason);
        return new Promise<T>((resolve, reject) => {
            validateTimeout(timeoutMs);
            const id = String(++this.nextId);
            let timer: ReturnType<typeof setTimeout> | undefined;
            const cancel = (error: unknown) => {
                if (!this.pending.has(id)) return;
                if (this.lateReplies.size === maxLateReplies) {
                    this.lateReplies.delete(this.lateReplies.values().next().value!);
                }
                this.lateReplies.add(id);
                pending.reject(error);
                pending.sending.abort(error);
            };
            const abort = () => cancel(signal?.reason);
            const cleanup = () => {
                this.pending.delete(id);
                clearTimeout(timer);
                signal?.removeEventListener('abort', abort);
            };
            const pending: Pending = {
                sending: new AbortController(),
                resolve(value) {
                    cleanup();
                    resolve(value as T);
                },
                reject(error) {
                    cleanup();
                    reject(error);
                },
            };
            const sendFailed = (error: unknown) => {
                this.lateReplies.delete(id);
                if (this.pending.has(id)) pending.reject(error);
            };
            this.pending.set(id, pending);
            try {
                const line = JSON.stringify({ jsonrpc: '2.0', id, method, params });
                signal?.throwIfAborted();
                signal?.addEventListener('abort', abort, { once: true });
                if (timeoutMs !== undefined) {
                    timer = setTimeout(() => cancel(
                        new DOMException(`RPC ${method} timed out after ${timeoutMs} ms`, 'TimeoutError'),
                    ), timeoutMs);
                }
                const sent = this.transport.send(line, pending.sending.signal);
                if (sent) Promise.resolve(sent).catch(sendFailed);
            } catch (error) {
                sendFailed(error);
            }
        });
    }

    private receive(line: string) {
        if (this.closed) return;
        let frame;
        try {
            frame = JSON.parse(line);
        } catch {
            this.close(new Error('Invalid JSON from app-server'));
            return;
        }
        if (frame?.jsonrpc !== '2.0') {
            this.close(new Error('Invalid JSON-RPC version'));
            return;
        }
        if (typeof frame.method === 'string' && typeof frame.params?.seq === 'string') {
            for (const listener of [...this.handlers.get(frame.method) ?? []]) {
                listener(frame.params.data, frame.params.seq, { projectId: frame.params.projectId, sessionId: frame.params.sessionId }).catch(() => {});
            }
            return;
        }
        const { id } = frame;
        const pending = this.pending.get(id);
        const valid = frame.error || 'result' in frame;
        if (valid && this.lateReplies.delete(id)) return;
        if (!pending || !valid) {
            this.close(new Error('Unexpected JSON-RPC response'));
            return;
        }
        if (frame.error) pending.reject(new RpcFailure(frame.error));
        else pending.resolve(frame.result);
    }

    private close(error: Error) {
        if (this.closed) return;
        this.closed = error;
        for (const request of this.pending.values()) {
            request.reject(error);
            request.sending.abort(error);
        }
        this.lateReplies.clear();
        this.handlers.clear();
        this.transport.close?.();
    }
}
