import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { Client, protocolVersion } from './generated.ts';

export async function launch(options: {
    cwd: string;
    executable?: string;
    env?: NodeJS.ProcessEnv;
    model?: string;
}) {
    const args = ['app-server'];
    if (options.model) args.push('--model', options.model);
    const child = spawn(options.executable ?? 'jarvix', args, {
        cwd: options.cwd,
        env: options.env,
        stdio: ['pipe', 'pipe', 'inherit'],
        windowsHide: true,
    });
    const exited = new Promise<number | null>(resolve => child.once('close', resolve));
    const client = new Client({
        send(line) {
            child.stdin.write(line + '\n');
        },
        listen(receive, closed) {
            const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
            lines.on('line', receive);
            lines.on('error', closed);
            child.stdin.on('error', closed);
            child.on('error', closed);
            child.once('close', code => closed(new Error('App server exited with code ' + code)));
        },
    });
    try {
        const info = await client.initialize({ protocolVersion });
        if (info.protocolVersion !== protocolVersion) throw new Error('Incompatible protocol version');
        return { client, info, exited, terminate: () => child.kill() };
    } catch (error) {
        child.kill();
        throw error;
    }
}
