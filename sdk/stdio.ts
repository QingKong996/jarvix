import type { Writable } from 'node:stream';

type QueuedWrite = {
    line: string;
    resolve: () => void;
    reject: (error: unknown) => void;
    signal?: AbortSignal;
    abort: () => void;
};

export function createWriter(input: Writable, closed: (error: Error) => void) {
    const queue = new Set<QueuedWrite>();
    let blocked = false;
    let failure: Error | undefined;

    function remove(entry: QueuedWrite) {
        queue.delete(entry);
        entry.signal?.removeEventListener('abort', entry.abort);
    }

    function close(error: Error) {
        if (failure) return;
        failure = error;
        input.off('drain', drain);
        input.off('error', close);
        input.off('close', disconnected);
        for (const entry of queue) {
            remove(entry);
            entry.reject(error);
        }
        closed(error);
    }

    function disconnected() {
        close(new Error('App server stdin closed'));
    }

    function write(line: string) {
        const ok = input.write(line + '\n');
        if (failure) throw failure;
        if (!ok) {
            blocked = true;
            input.once('drain', drain);
        }
    }

    function drain() {
        blocked = false;
        for (const entry of queue) {
            remove(entry);
            try {
                write(entry.line);
                entry.resolve();
            } catch (error) {
                entry.reject(error);
                close(error instanceof Error ? error : new Error(String(error)));
            }
            if (blocked || failure) break;
        }
    }

    function send(line: string, signal?: AbortSignal) {
        if (failure) throw failure;
        signal?.throwIfAborted();
        if (!input.writable) {
            disconnected();
            throw failure;
        }
        if (!blocked) return write(line);
        return new Promise<void>((resolve, reject) => {
            const entry: QueuedWrite = {
                line, resolve, reject, signal,
                abort() {
                    remove(entry);
                    reject(signal?.reason);
                },
            };
            queue.add(entry);
            signal?.addEventListener('abort', entry.abort, { once: true });
        });
    }

    input.on('error', close);
    input.on('close', disconnected);
    return { send, close };
}
