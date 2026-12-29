import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { ErrorCode, protocolVersion, RpcFailure } from '../generated.ts';
import { assistantTexts, finishReply, fixture, nextEvent, startClient, workspace } from './fixtures.mjs';

function startRawServer({ cwd, env, cleanup, executable }, ...args) {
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

test('real SDK session, live interrupt, tool delegation and resume', { timeout: 30000 }, async t => {
    let delegated = false;
    const options = await fixture(t, (messages, send, res, model, tools) => {
        const worker = messages.some(m => m.role === 'system' && JSON.stringify(m.content).includes('You are subagent'));
        assert.equal(tools.some(tool => tool.function.name === 'ask_user'), !worker);
        assert.equal(tools.some(tool => tool.function.name === 'list_agent_models'), !worker);
        if (JSON.stringify(messages.at(-1)).includes('hold-open')) {
            send({ content: 'partial' });
            return;
        }
        if (!delegated) {
            delegated = true;
            send({ tool_calls: [{
                index: 0, id: 'call_worker', type: 'function',
                function: { name: 'spawn_subagent', arguments: JSON.stringify({ task: 'Inspect project', name: 'reader', model: 'mock::test' }) },
            }] });
            send({}, 'tool_calls');
        } else {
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

test('side turns stream separately, accept images, interrupt and restore after restart', { timeout: 25000 }, async t => {
    const requests = [];
    const options = await fixture(t, (messages, send, res) => {
        requests.push(messages.at(-1));
        if (requests.length > 1) return send({ content: 'waiting' });
        send({ reasoning_content: 'considering' });
        send({ content: 'side answer' });
        send({}, 'stop');
        const usage = { prompt_tokens: 15, completion_tokens: 2, total_tokens: 17, prompt_tokens_details: { cached_tokens: 3 } };
        res.end('data: ' + JSON.stringify({ choices: [], usage }) + '\n\ndata: [DONE]\n\n');
    });
    const { client, info, exited } = await startClient({ ...options, model: 'mock::test', reasoningEffort: 'high' });
    const before = await client.snapshot();
    assert.equal(before.model.effort, 'high');
    assert.equal(before.btw, null);
    assert.equal(await client.btwSnapshot(), null);
    await assert.rejects(client.sendBtwMessage({ text: 'closed' }), e => e.code === ErrorCode.OperationFailed);
    await client.saveModelDetail({ providerId: 'mock', modelId: 'test', inputModalities: ['text', 'image'] });
    const changed = nextEvent(client, 'btw/changed');
    const opened = await client.openBtw();
    await changed;
    assert.match(opened.btwId, /^\d+$/);
    assert.equal(opened.model.effort, 'high');
    assert.deepEqual(opened.history, []);
    assert.deepEqual(await client.btwSnapshot(), opened);
    const main = [];
    for (const name of ['turn/started', 'turn/textDelta', 'turn/thinkingDelta', 'usage/updated', 'turn/completed', 'state/idle']) {
        client.on(name, () => main.push(name));
    }
    const side = [];
    client.on('btw/turn', data => side.push(data));
    const completed = nextEvent(client, 'btw/turn', data => data.event.type === 'completed');
    const image = { mediaType: 'image/png', data: 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aTWQAAAAASUVORK5CYII=' };
    const first = await client.sendBtwMessage({ text: 'describe', images: [image] });
    assert.deepEqual((await completed).event, { type: 'completed', ...first, reason: { status: 'completed' } });
    assert.ok(side.every(({ btwId, event }) => btwId === opened.btwId && event.turnId === first.turnId));
    const events = side.map(data => data.event);
    assert.equal(events[0].type, 'started');
    assert.equal(events.find(event => event.type === 'thinkingDelta').delta, 'considering');
    assert.equal(events.find(event => event.type === 'textDelta').delta, 'side answer');
    assert.deepEqual(events.find(event => event.type === 'usage'), {
        type: 'usage', ...first, inputTokens: '15', outputTokens: '2', totalTokens: '17', cachedTokens: '3',
    });
    assert.ok(JSON.stringify(requests[0]).includes(image.data));
    const snapshot = await client.snapshot();
    assert.deepEqual(snapshot.history, before.history);
    assert.deepEqual(snapshot.btw, await client.btwSnapshot());
    assert.deepEqual(snapshot.btw.history[0].content, [{ type: 'text', text: 'describe' }, { type: 'image', ...image }]);
    assert.deepEqual(assistantTexts(snapshot.btw.history), ['side answer']);
    const partial = nextEvent(client, 'btw/turn', data => data.event.type === 'textDelta');
    const current = await client.sendBtwMessage({ text: 'hold', images: [] });
    await partial;
    assert.equal((await client.snapshot()).btw.activeTurnId, current.turnId);
    const target = { btwId: opened.btwId, ...current };
    const invalid = e => e instanceof RpcFailure && e.code === ErrorCode.InvalidParams;
    await assert.rejects(client.interruptBtw({ ...target, btwId: '18446744073709551616' }), invalid);
    await assert.rejects(client.interruptBtw({ ...target, turnId: '01' }), invalid);
    const ended = e => e instanceof RpcFailure && e.code === ErrorCode.TurnEnded;
    await assert.rejects(client.interruptBtw({ ...target, ...first }), ended);
    await assert.rejects(client.interruptBtw({ ...target, btwId: '9007199254740993' }), ended);
    const cancelled = nextEvent(client, 'btw/turn', data => data.event.type === 'completed');
    assert.equal(await client.interruptBtw(target), true);
    assert.deepEqual((await cancelled).event, { type: 'completed', ...current, reason: { status: 'cancelled' } });
    const saved = await client.btwSnapshot();
    assert.equal(saved.activeTurnId, null);
    assert.deepEqual(main, []);
    await client.shutdown();
    assert.equal(await exited, 0);

    const { client: resumed } = await startClient(options);
    const switched = nextEvent(resumed, 'session/changed');
    await resumed.resumeSession({ sessionId: info.sessionId });
    assert.equal((await switched).sessionId, info.sessionId);
    const restored = (await resumed.snapshot()).btw;
    assert.deepEqual(restored.history, saved.history);
    assert.deepEqual(restored.model, saved.model);
    const closed = nextEvent(resumed, 'btw/changed');
    await resumed.closeBtw();
    await closed;
    assert.equal((await resumed.snapshot()).btw, null);
    await resumed.newSession();
    await resumed.resumeSession({ sessionId: info.sessionId });
    assert.equal(await resumed.btwSnapshot(), null);
    await resumed.shutdown();
});

test('global interrupt cancels a main turn and detaches the side chat', { timeout: 15000 }, async t => {
    const options = await fixture(t, (_, send) => send({ content: 'waiting' }));
    const { client } = await startClient({ ...options, model: 'mock::test' });
    assert.equal(await client.interruptAll(), false);
    await client.openBtw();
    const side = nextEvent(client, 'btw/turn', data => data.event.type === 'textDelta');
    await client.sendBtwMessage({ text: 'side', images: [] });
    await side;
    const main = nextEvent(client, 'turn/textDelta');
    const turn = await client.sendMessage({ text: 'main', images: [] });
    await main;
    const changed = nextEvent(client, 'btw/changed');
    const completed = nextEvent(client, 'turn/completed');
    assert.equal(await client.interruptAll(), true);
    await changed;
    assert.deepEqual(await completed, { ...turn, reason: { status: 'cancelled' } });
    assert.equal(await client.btwSnapshot(), null);
    await client.shutdown();
});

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
