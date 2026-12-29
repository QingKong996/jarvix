import { once } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { launch } from '../node.ts';

const executable = process.env.JARVIX_TEST_BIN;

export function workspace(t) {
    const home = mkdtempSync(join(tmpdir(), 'jarvix-rpc-'));
    const cwd = join(home, 'workspace');
    mkdirSync(cwd);
    const cleanup = [];
    t.after(async () => {
        for (const action of cleanup.reverse()) await action();
        rmSync(home, { force: true, recursive: true, maxRetries: 3 });
    });
    const env = {
        ...process.env,
        JARVIX_HOME: home,
        AGENTS_HOME: join(home, 'agents'),
        JARVIX_MODELS_DEV_URL: 'http://127.0.0.1:1/catalog',
    };
    return { cwd, env, executable, cleanup };
}

export function assistantTexts(history) {
    return history.filter(message => message.role === 'assistant')
        .flatMap(message => message.content.filter(part => part.type === 'text').map(part => part.text));
}

export function followingRoles(spec, effort = null) {
    const main = { spec, effort, inherited: false };
    const following = { ...main, inherited: true };
    return { main, utility: following };
}

export function nextEvent(client, name, matches = () => true) {
    return new Promise(resolve => {
        const off = client.on(name, data => {
            if (!matches(data)) return;
            off();
            resolve(data);
        });
    });
}

export async function fixture(t, respond, get, respondTitle) {
    const options = workspace(t);
    const server = createServer(async (req, res) => {
        if (req.method === 'GET') return get ? get(req, res) : res.end('{}');
        let body = '';
        req.setEncoding('utf8');
        for await (const chunk of req) body += chunk;
        const { messages, model, tools, response_format } = JSON.parse(body);
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        const send = (delta, finish_reason) => {
            res.write('data: ' + JSON.stringify({ choices: [{ delta, finish_reason }] }) + '\n\n');
        };
        if (messages.some(message => message.role === 'system' && JSON.stringify(message.content).includes('single-line title'))) {
            if (respondTitle) return respondTitle(messages, send, res, model, tools);
            return finishReply(send, res, 'Session title');
        }
        respond(messages, send, res, model, tools, response_format);
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    if (get) options.env.JARVIX_MODELS_DEV_URL = `http://127.0.0.1:${server.address().port}/catalog`;
    options.cleanup.push(() => {
        server.close();
        server.closeAllConnections();
    });
    writeFileSync(join(options.env.JARVIX_HOME, 'config.toml'), `
[providers.mock]
protocol = "openai"
base_url = "http://127.0.0.1:${server.address().port}/v1"
api_key = "secret-marker"
[providers.mock.models.test]
context_window = 2000000
[providers.mock.models.initial]
context_window = 2000000
`);
    return options;
}

export function finishReply(send, res, text) {
    send({ content: text });
    send({}, 'stop');
    res.end('data: [DONE]\n\n');
}

export async function startClient(options) {
    const session = await launch(options);
    options.cleanup.push(async () => {
        session.terminate();
        await session.exited;
    });
    return session;
}
