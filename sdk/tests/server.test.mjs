import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { ErrorCode, protocolVersion, RpcFailure } from '../generated.ts';
import { launch } from '../node.ts';

const executable = process.env.JARVIX_TEST_BIN;

function workspace(t) {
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

function nextEvent(client, name) {
    return new Promise(resolve => {
        const off = client.on(name, data => {
            off();
            resolve(data);
        });
    });
}

function startRawServer({ cwd, env, cleanup }, ...args) {
    const child = spawn(executable, ['app-server', ...args], { cwd, env, stdio: ['pipe', 'pipe', 'inherit'] });
    const closed = once(child, 'close');
    cleanup.push(async () => {
        child.kill();
        await closed;
    });
    return { child, closed };
}

test('invalid frames, initialization, notifications and EOF', { timeout: 15000 }, async t => {
    const { child, closed } = startRawServer(workspace(t));
    let output = '';
    child.stdout.setEncoding('utf8').on('data', chunk => output += chunk);
    const request = (id, method, params) => JSON.stringify({ jsonrpc: '2.0', id, method, params });
    child.stdin.end([
        '{',
        request(1, 'state/snapshot'),
        request(2, 'initialize', { protocolVersion: protocolVersion + 1 }),
        request('ok', 'initialize', { protocolVersion }),
        request(3, 'initialize', { protocolVersion }),
        request(undefined, 'unknown'),
        request(null, 'model/switch', { spec: 42 }),
        request(undefined, 'model/switch', { spec: 'mock::test' }),
        request(4, 'unknown'),
        request(5, 'turn/start', { text: 42 }),
        request(6, 'turn/start', []),
        request(7, 'provider/save', { apiKey: 'invalid-parameter-marker' }),
        request(8, 'state/snapshot'),
    ].join('\r\n'));
    assert.equal((await closed)[0], 0);
    const frames = output.trim().split('\n').map(line => JSON.parse(line));
    assert.ok(!output.includes('invalid-parameter-marker'));
    const errors = frames.filter(frame => frame.error);
    assert.deepEqual(errors.map(f => [f.id, f.error.code]), [
        [null, -32700], [1, -32001], [2, -32004], [3, -32002],
        [null, -32602], [4, -32601], [5, -32602], [6, -32602], [7, -32602],
    ]);
    const responses = frames.filter(frame => !frame.error);
    assert.deepEqual(responses.map(f => f.method ?? f.id), ['ok', 'model/changed', 8]);
    const [initialized, changed, snapshot] = responses;
    assert.equal(initialized.result.protocolVersion, protocolVersion);
    assert.equal(snapshot.result.sessionId, initialized.result.sessionId);
    assert.equal(changed.params.data.spec, 'mock::test');
    assert.deepEqual(snapshot.result.model, changed.params.data);
});

async function fixture(t, respond) {
    const options = workspace(t);
    const server = createServer(async (req, res) => {
        if (req.method === 'GET') return res.end('{}');
        let body = '';
        req.setEncoding('utf8');
        for await (const chunk of req) body += chunk;
        const { messages, model } = JSON.parse(body);
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        const send = (delta, finish_reason) => {
            res.write('data: ' + JSON.stringify({ choices: [{ delta, finish_reason }] }) + '\n\n');
        };
        respond(messages, send, res, model);
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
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

async function startClient(options) {
    const session = await launch(options);
    options.cleanup.push(async () => {
        session.terminate();
        await session.exited;
    });
    return session;
}

function assistantTexts(history) {
    return history.filter(message => message.role === 'assistant')
        .flatMap(message => message.content.filter(part => part.type === 'text').map(part => part.text));
}

test('real SDK session, live interrupt, tool delegation and resume', { timeout: 30000 }, async t => {
    let delegated = false;
    const options = await fixture(t, (messages, send, res) => {
        if (JSON.stringify(messages.at(-1)).includes('hold-open')) {
            send({ content: 'partial' });
            return;
        }
        if (!delegated) {
            delegated = true;
            send({ tool_calls: [{
                index: 0, id: 'call_worker', type: 'function',
                function: { name: 'spawn_subagent', arguments: JSON.stringify({ task: 'Inspect project', name: 'reader' }) },
            }] });
            send({}, 'tool_calls');
        } else {
            const worker = messages.some(m => m.role === 'system' && JSON.stringify(m.content).includes('You are subagent'));
            send({ content: worker ? 'worker-done' : 'review-done' });
            send({}, 'stop');
        }
        res.end('data: [DONE]\n\n');
    });
    const { client, info, exited } = await startClient(options);
    const providers = await client.listProviders();
    assert.ok(providers.some(p => p.id === 'mock' && p.hasCredentials));
    assert.ok(providers.every(provider => !('apiKey' in provider) && !('api_key' in provider)));
    const changed = nextEvent(client, 'model/changed');
    await client.switchModel({ spec: 'mock::test' });
    assert.equal((await changed).spec, 'mock::test');
    const partial = nextEvent(client, 'turn/textDelta');
    const done = nextEvent(client, 'turn/completed');
    const cancelled = nextEvent(client, 'state/idle');
    const first = await client.sendMessage({ text: 'hold-open', images: [] });
    assert.deepEqual(await partial, { ...first, delta: 'partial' });
    assert.equal((await client.snapshot()).activeTurnId, first.turnId);
    const padded = { sessionId: ` ${info.sessionId}\t` };
    const busy = e => e instanceof RpcFailure && e.code === ErrorCode.OperationFailed && e.message === 'A turn is running';
    await assert.rejects(client.newSession(), busy);
    await assert.rejects(client.archiveSession(padded), busy);
    await assert.rejects(client.deleteSession(padded), busy);
    assert.equal(await client.interrupt(first), true);
    assert.deepEqual(await done, { ...first, reason: { status: 'cancelled' } });
    assert.equal((await cancelled).status, 'cancelled');
    const fresh = await client.newSession();
    assert.notEqual(fresh.sessionId, info.sessionId);
    const tool = nextEvent(client, 'tool/completed');
    const idle = nextEvent(client, 'state/idle');
    const second = await client.sendMessage({ text: 'delegate review', images: [] });
    const completed = await tool;
    assert.equal(completed.turnId, second.turnId);
    assert.equal(completed.isError, false, completed.summary);
    assert.equal((await idle).status, 'completed');
    assert.ok((await client.listSubagents()).some(agent => assistantTexts(agent.history).includes('worker-done')));
    await client.newSession();
    assert.ok((await client.listSessions()).some(s => s.sessionId === fresh.sessionId));
    await client.resumeSession(fresh);
    const snapshot = await client.snapshot();
    assert.equal(snapshot.sessionId, fresh.sessionId);
    assert.ok(assistantTexts(snapshot.history).includes('review-done'));
    await client.shutdown();
    assert.equal(await exited, 0);
});

test('a stalled reader detects missing events and recovers committed history', { timeout: 30000 }, async t => {
    const processed = Promise.withResolvers();
    let step = 0;
    const chunk = 'a'.repeat(256);
    const count = 3072;
    const options = await fixture(t, (_, send, res) => {
        if (++step === 1) {
            for (let i = 0; i < count; i++) send({ content: chunk });
            send({ tool_calls: [{
                index: 0, id: 'call_list', type: 'function',
                function: { name: 'list_subagents', arguments: '{}' },
            }] });
            send({}, 'tool_calls');
        } else {
            processed.resolve();
            send({ content: 'finished' });
            send({}, 'stop');
        }
        res.end('data: [DONE]\n\n');
    });
    const { child, closed } = startRawServer(options, '--model', 'mock::test');
    const request = (id, method, params = {}) => {
        child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    };
    request(1, 'initialize', { protocolVersion });
    request(2, 'turn/start', { text: 'large response' });
    // The second model request proves the first step finished while stdout was blocked.
    await processed.promise;
    let missed = 0n;
    let seq = 0n;
    let recovered = false;
    try {
        for await (const line of createInterface({ input: child.stdout })) {
            const frame = JSON.parse(line);
            assert.equal(frame.error, undefined);
            if (frame.method) {
                const gap = frame.method === 'state/lagged' ? BigInt(frame.params.data.missed) : 0n;
                missed += gap;
                seq += gap + 1n;
                assert.equal(frame.params.seq, String(seq));
                if (frame.method === 'state/idle') request(3, 'state/snapshot');
            } else if (frame.id === 3) {
                assert.equal(frame.result.seq, String(seq));
                assert.equal(frame.result.activeTurnId, null);
                const texts = assistantTexts(frame.result.history);
                assert.equal(texts[0]?.length, chunk.length * count);
                assert.ok(texts[0] === chunk.repeat(count));
                assert.equal(texts[1], 'finished');
                recovered = true;
                request(4, 'shutdown');
            }
        }
    } finally {
        if (child.exitCode === null) child.stdin.end();
    }
    assert.equal((await closed)[0], 0);
    assert.ok(missed > 0n && recovered);
});

function finishReply(send, res, text) {
    send({ content: text });
    send({}, 'stop');
    res.end('data: [DONE]\n\n');
}

test('stale commands cannot affect a new turn and steering reaches the next model step once', { timeout: 20000 }, async t => {
    const requests = [];
    const release = Promise.withResolvers();
    const options = await fixture(t, (messages, send, res) => {
        requests.push(messages);
        if (requests.length === 2) {
            send({ content: 'waiting' });
            release.promise.then(() => finishReply(send, res, ' for input'));
        } else {
            finishReply(send, res, requests.length === 1 ? 'first reply' : 'updated reply');
        }
    });
    const { client } = await startClient({ ...options, model: 'mock::test' });
    const firstIdle = nextEvent(client, 'state/idle');
    const previous = await client.sendMessage({ text: 'first', images: [] });
    assert.equal((await firstIdle).status, 'completed');

    const partial = nextEvent(client, 'turn/textDelta');
    const steered = nextEvent(client, 'turn/steered');
    const completed = nextEvent(client, 'turn/completed');
    const current = await client.sendMessage({ text: 'second', images: [] });
    assert.equal((await partial).turnId, current.turnId);
    const ended = e => e instanceof RpcFailure && e.code === ErrorCode.TurnEnded;
    await assert.rejects(client.interrupt(previous), ended);
    await assert.rejects(client.steer({ ...previous, text: 'stale input', images: [] }), ended);
    const text = '追加指令\n"quoted"';
    await client.steer({ ...current, text, images: [] });
    release.resolve();
    assert.deepEqual(await steered, { ...current, content: [{ type: 'text', text }] });
    assert.deepEqual(await completed, { ...current, reason: { status: 'completed' } });
    assert.equal(requests.length, 3);
    const users = requests[2].filter(m => m.role === 'user').map(m => m.content);
    assert.deepEqual(users, ['first', 'second', text]);
    assert.deepEqual(assistantTexts((await client.snapshot()).history), ['first reply', 'waiting for input', 'updated reply']);
    await client.shutdown();
});

test('archiving the active session rotates it and restoring preserves the transcript', { timeout: 20000 }, async t => {
    const options = await fixture(t, (_, send, res) => finishReply(send, res, 'persisted reply'));
    const { client, info } = await startClient({ ...options, model: 'mock::test' });
    const original = { sessionId: info.sessionId };
    const idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'archive me', images: [] });
    assert.equal((await idle).status, 'completed');
    const changed = nextEvent(client, 'session/changed');
    assert.equal(await client.archiveSession({ sessionId: ` ${original.sessionId} ` }), true);
    const fresh = await changed;
    assert.notEqual(fresh.sessionId, original.sessionId);
    assert.equal((await client.snapshot()).sessionId, fresh.sessionId);
    assert.deepEqual(await client.listSessions(), []);
    const archived = await client.listArchivedSessions();
    assert.deepEqual(archived.map(s => s.sessionId), [original.sessionId]);
    assert.ok(archived[0].archivedAt);
    await client.restoreSession(original);
    assert.deepEqual(await client.listArchivedSessions(), []);
    assert.equal((await client.snapshot()).sessionId, fresh.sessionId);
    await client.resumeSession(original);
    assert.deepEqual(assistantTexts((await client.snapshot()).history), ['persisted reply']);
    await client.newSession();
    assert.equal(await client.archiveSession(original), false);
    await client.deleteArchivedSession(original);
    await assert.rejects(client.restoreSession(original), e => e instanceof RpcFailure && e.code === ErrorCode.OperationFailed);
    assert.deepEqual(await client.listArchivedSessions(), []);
    await client.shutdown();
});

test('session forks preserve lineage and slice inclusively through an agent reply', { timeout: 20000 }, async t => {
    let replies = 0;
    const options = await fixture(t, (_, send, res) => finishReply(send, res, `answer ${++replies}`));
    const { client, info } = await startClient({ ...options, model: 'mock::test' });
    await assert.rejects(client.forkSession({}), e => e.code === ErrorCode.OperationFailed);
    let idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'first', images: [] });
    assert.equal((await idle).status, 'completed');
    idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'second', images: [] });
    assert.equal((await idle).status, 'completed');
    const parent = await client.snapshot();
    const changed = nextEvent(client, 'session/changed');
    const latest = await client.forkSession({});
    assert.equal((await changed).sessionId, latest.sessionId);
    assert.equal(latest.notice, '· Forked from ' + info.sessionId.slice(0, 8));
    assert.deepEqual((await client.snapshot()).history, parent.history);
    assert.deepEqual(await client.listCheckpoints(), []);
    const messageIndex = parent.history.findIndex(message => message.role === 'assistant');
    const switched = nextEvent(client, 'session/changed');
    const earlier = await client.forkSession({ messageIndex });
    assert.equal((await switched).sessionId, earlier.sessionId);
    const earlierHistory = (await client.snapshot()).history;
    assert.deepEqual(earlierHistory.slice(0, messageIndex + 1), parent.history.slice(0, messageIndex + 1));
    assert.equal(earlierHistory.length, messageIndex + 2);
    assert.equal(earlierHistory.at(-1).role, 'system');
    const sessions = await client.listSessions();
    const lineage = new Map(sessions.map(s => [s.sessionId, s.parentSessionId]));
    assert.equal(lineage.get(info.sessionId), null);
    assert.equal(lineage.get(latest.sessionId), info.sessionId);
    assert.equal(lineage.get(earlier.sessionId), latest.sessionId);
    await client.shutdown();
});

test('chat-only rewind restores the prompt and preserves later file edits', { timeout: 20000 }, async t => {
    const options = await fixture(t, (_, send, res) => finishReply(send, res, 'answer'));
    const file = join(options.cwd, 'example.txt');
    writeFileSync(file, 'baseline');
    const { client } = await startClient({ ...options, model: 'mock::test' });
    const idle = nextEvent(client, 'state/idle');
    const text = 'review the file';
    await client.sendMessage({ text, images: [] });
    assert.equal((await idle).status, 'completed');
    writeFileSync(file, 'later edit');
    const checkpoint = (await client.listCheckpoints()).find(entry => entry.label.includes(text));
    assert.ok(checkpoint?.modes.includes('chatOnly'));
    const { checkpointId } = checkpoint;
    await assert.rejects(client.rewind({ checkpointId, mode: 'typo' }),
        e => e instanceof RpcFailure && e.code === ErrorCode.InvalidParams);
    assert.deepEqual(assistantTexts((await client.snapshot()).history), ['answer']);
    const result = await client.rewind({ checkpointId, mode: 'chatOnly' });
    assert.equal(result.prefill, text);
    assert.deepEqual(assistantTexts((await client.snapshot()).history), []);
    assert.equal(readFileSync(file, 'utf8'), 'later edit');
    await client.shutdown();
});

test('resume replays model switches across processes and routes the next request to the session model', { timeout: 25000 }, async t => {
    const routed = [];
    const options = await fixture(t, (_, send, res, model) => {
        routed.push(model);
        finishReply(send, res, 'reply from ' + model);
    });
    const first = await startClient({ ...options, model: 'mock::initial' });
    const session = { sessionId: first.info.sessionId };
    const path = join(options.env.JARVIX_HOME, 'sessions', session.sessionId + '.jsonl');
    await first.client.switchModel({ spec: 'mock::test' });
    const idle = nextEvent(first.client, 'state/idle');
    await first.client.sendMessage({ text: 'first prompt', images: [] });
    assert.equal((await idle).status, 'completed');
    await first.client.switchModel({ spec: 'mock::initial' });
    await first.client.switchModel({ spec: 'mock::test' });
    await first.client.switchModel({ spec: 'mock::test' });
    await first.client.newSession();
    await first.client.switchModel({ spec: 'mock::initial' });
    await first.client.shutdown();
    assert.equal(await first.exited, 0);

    const before = readFileSync(path, 'utf8');
    const [header, ...records] = before.trim().split('\n').map(line => JSON.parse(line));
    assert.equal(header.model, 'mock::initial');
    const events = records.filter(record => record.role === 'model_changed');
    assert.deepEqual(events.map(event => event.model), ['mock::test', 'mock::initial', 'mock::test']);
    assert.ok(events.every(event => Number.isFinite(Date.parse(event.changed_at))));
    const { client } = await startClient(options);
    assert.equal((await client.snapshot()).model.spec, 'mock::initial');
    await client.resumeSession(session);
    const restored = await client.snapshot();
    assert.equal(restored.model.spec, 'mock::test');
    assert.deepEqual(assistantTexts(restored.history), ['reply from test']);
    assert.equal(readFileSync(path, 'utf8'), before);
    const finished = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'after restart', images: [] });
    assert.equal((await finished).status, 'completed');
    assert.deepEqual(routed, ['test', 'test']);
    await client.shutdown();
});

test('failed session append leaves the active and default model intact and allows retry', { timeout: 15000 }, async t => {
    const options = await fixture(t, (_, send, res) => finishReply(send, res, 'saved'));
    const { client, info } = await startClient(options);
    await client.switchModel({ spec: 'mock::initial' });
    const idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'persist session', images: [] });
    assert.equal((await idle).status, 'completed');
    const path = join(options.env.JARVIX_HOME, 'sessions', info.sessionId + '.jsonl');
    const changed = [];
    client.on('model/changed', event => changed.push(event.spec));
    renameSync(path, path + '.offline');
    await assert.rejects(client.switchModel({ spec: 'mock::test' }),
        e => e instanceof RpcFailure && e.code === ErrorCode.OperationFailed);
    assert.equal((await client.snapshot()).model.spec, 'mock::initial');
    assert.match(readFileSync(join(options.env.JARVIX_HOME, 'config.toml'), 'utf8'), /^model = "mock::initial"$/m);
    assert.deepEqual(changed, []);
    renameSync(path + '.offline', path);
    await client.switchModel({ spec: 'mock::test' });
    assert.equal((await client.snapshot()).model.spec, 'mock::test');
    assert.deepEqual(changed, ['mock::test']);
    await client.shutdown();
});
