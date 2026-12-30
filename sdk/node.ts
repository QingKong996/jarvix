import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { validateTimeout } from './connection.ts';
import { Client, type ConnectionOptions, type Effort, protocolVersion } from './generated.ts';
import { createWriter } from './stdio.ts';

function ignorePipeError() {}

export async function launch(options: ConnectionOptions & {
    cwd: string;
    mode?: 'normal' | 'delegation';
    directory?: boolean;
    projectId?: string;
    executable?: string;
    env?: NodeJS.ProcessEnv;
    model?: string;
    reasoningEffort?: Effort;
    initializeTimeoutMs?: number;
    signal?: AbortSignal;
}) {
    const { signal, initializeTimeoutMs = 30_000, timeoutMs, onListenerError } = options;
    signal?.throwIfAborted();
    validateTimeout(initializeTimeoutMs);
    validateTimeout(timeoutMs);
    const args = ['app-server'];
    if (options.mode !== undefined) args.push('--mode', options.mode);
    if (options.directory) args.push('--directory');
    if (options.projectId) args.push('--project', options.projectId);
    if (options.model) args.push('--model', options.model);
    if (options.reasoningEffort) args.push('--reasoning-effort', options.reasoningEffort);
    const child = spawn(options.executable ?? 'jarvix', args, {
        cwd: options.cwd,
        env: options.env,
        stdio: ['pipe', 'pipe', 'inherit'],
        windowsHide: true,
    });
    const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
    const writer = createWriter(child.stdin, stop);
    let disconnect: (error: Error) => void = () => {};
    let stopped = false;
    let forceKill: NodeJS.Timeout | undefined;
    const running = () => child.pid && child.exitCode === null && child.signalCode === null;
    const kill = () => {
        if (running()) child.kill('SIGKILL');
    };
    const terminate = () => stop(new Error('App server terminated'));
    const aborted = () => stop(signal?.reason instanceof Error ? signal.reason : new Error('Launch aborted'));

    function stop(error: Error) {
        if (stopped) return false;
        stopped = true;
        child.stdin.on('error', ignorePipeError);
        child.stdout.on('error', ignorePipeError);
        signal?.removeEventListener('abort', aborted);
        disconnect(error);
        writer.close(error);
        lines.close();
        lines.removeAllListeners();
        child.stdin.destroy();
        child.stdout.destroy();
        if (!running()) return false;
        forceKill = setTimeout(kill, 1_000).unref();
        return child.kill();
    }

    const client = new Client({
        send: writer.send,
        listen(receive, closed) {
            disconnect = closed;
            lines.on('line', receive);
            lines.on('error', stop);
        },
        close: terminate,
    }, { timeoutMs, onListenerError });
    const exited = new Promise<number | null>(resolve => {
        function finish(code: number | null) {
            stop(new Error('App server exited with code ' + code));
            clearTimeout(forceKill);
            process.off('exit', kill);
            child.off('error', failed);
            child.off('close', finish);
            resolve(code);
        }
        function failed(error: Error) {
            stop(error);
            if (!child.pid) finish(null);
        }
        process.once('exit', kill);
        child.on('error', failed);
        child.once('close', finish);
    });
    try {
        const info = await client.initialize({ protocolVersion }, { signal, timeoutMs: initializeTimeoutMs });
        signal?.throwIfAborted();
        if (info.protocolVersion !== protocolVersion) throw new Error('Incompatible protocol version');
        if (!stopped) signal?.addEventListener('abort', aborted, { once: true });
        return { client, info, exited, terminate };
    } catch (error) {
        stop(error instanceof Error ? error : new Error('Initialization failed'));
        await exited;
        throw error;
    }
}
