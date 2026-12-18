import type { RpcError } from './generated.ts';

export interface Transport {
    send(line: string): void;
    listen(receive: (line: string) => void, closed: (error: Error) => void): void;
}

export class RpcFailure extends Error {
    readonly code: number;

    constructor(error: RpcError) {
        super(error.message);
        this.code = error.code;
    }
}

type Pending = {
    resolve: (value: unknown) => void;
    reject: (error: Error) => void;
};

export class Connection<Events> {
    private readonly transport: Transport;
    private nextId = 0n;
    private readonly pending = new Map<string, Pending>();
    private readonly handlers = new Map<keyof Events, Set<(data: unknown, seq: string) => void>>();
    private closed?: Error;

    constructor(transport: Transport) {
        this.transport = transport;
        transport.listen(line => this.receive(line), error => this.close(error));
    }

    on<K extends keyof Events>(name: K, handler: (data: Events[K], seq: string) => void) {
        let listeners = this.handlers.get(name);
        if (!listeners) {
            listeners = new Set();
            this.handlers.set(name, listeners);
        }
        const listener = (data: unknown, seq: string) => handler(data as Events[K], seq);
        listeners.add(listener);
        return () => listeners.delete(listener);
    }

    protected request<T>(method: string, params: object): Promise<T> {
        if (this.closed) return Promise.reject(this.closed);
        const id = String(++this.nextId);
        return new Promise<T>((resolve, reject) => {
            this.pending.set(id, { resolve: value => resolve(value as T), reject });
            try {
                this.transport.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
            } catch (error) {
                this.pending.delete(id);
                reject(error);
            }
        });
    }

    private receive(line: string) {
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
            for (const listener of this.handlers.get(frame.method) ?? []) {
                listener(frame.params.data, frame.params.seq);
            }
            return;
        }
        const pending = this.pending.get(frame.id);
        if (!pending || (!frame.error && !('result' in frame))) {
            this.close(new Error('Unexpected JSON-RPC response'));
            return;
        }
        this.pending.delete(frame.id);
        if (frame.error) pending.reject(new RpcFailure(frame.error));
        else pending.resolve(frame.result);
    }

    private close(error: Error) {
        this.closed ??= error;
        for (const request of this.pending.values()) request.reject(error);
        this.pending.clear();
        this.handlers.clear();
    }
}
