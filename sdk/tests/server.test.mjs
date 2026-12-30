import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { ErrorCode, protocolVersion, RpcFailure } from '../generated.ts';
import { finishReply, fixture, followingRoles, nextEvent, startClient, workspace } from './fixtures.mjs';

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

function assistantTexts(history) {
    return history.filter(message => message.role === 'assistant')
        .flatMap(message => message.content.filter(part => part.type === 'text').map(part => part.text));
}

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
    await client.saveModelDetail({ providerId: 'mock', originalModelId: 'test', modelId: 'test', inputModalities: ['text', 'image'] });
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

test('skill toggles persist and control prompt injection atomically', { timeout: 20000 }, async t => {
    const invoked = [];
    const options = await fixture(t, (messages, send, res) => {
        invoked.push(JSON.stringify(messages).includes('skill-body-marker'));
        finishReply(send, res, 'ok');
    });
    const dir = join(options.env.AGENTS_HOME, 'skills', 'assist');
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'SKILL.md'), '---\nname: assist\ndescription: Help out\n---\nskill-body-marker\n');
    const first = await startClient({ ...options, model: 'mock::test' });
    const toggle = { name: 'assist', enabled: false };
    const enabled = async client => (await client.listSkills()).find(entry => entry.name === 'assist').enabled;
    assert.equal(await enabled(first.client), true);
    for (const extra of [toggle, { name: 'unknown', enabled: false }]) {
        await assert.rejects(first.client.applySkills({ entries: [toggle, extra] }), e => e.code === ErrorCode.InvalidParams);
        assert.equal(await enabled(first.client), true);
    }
    await first.client.applySkills({ entries: [toggle] });
    await first.client.shutdown();
    assert.equal(await first.exited, 0);
    const { client, exited } = await startClient({ ...options, model: 'mock::test' });
    const invoke = async () => {
        const idle = nextEvent(client, 'state/idle');
        await client.sendMessage({ text: '$assist review', images: [] });
        assert.equal((await idle).status, 'completed');
    };
    assert.equal(await enabled(client), false);
    await invoke();
    await client.applySkills({ entries: [{ name: 'assist', enabled: true }] });
    await invoke();
    assert.deepEqual(invoked, [false, true]);
    await client.shutdown();
    assert.equal(await exited, 0);
    const last = await startClient(options);
    assert.equal(await enabled(last.client), true);
    await last.client.shutdown();
});

test('model roles follow CLI and session selections until pinned, persist, rename and reset', { timeout: 20000 }, async t => {
    const options = await fixture(t);
    const { client, exited } = await startClient({ ...options, model: 'mock::initial', reasoningEffort: 'high' });
    const snapshot = async () => (await client.snapshot()).model;
    assert.deepEqual((await snapshot()).roles, followingRoles('mock::initial', 'high'));
    const events = [];
    client.on('model/changed', event => events.push(event));
    await assert.rejects(client.resetModel({ role: 'main' }), e => e.code === ErrorCode.InvalidParams);
    await assert.rejects(client.switchModel({ role: 'unknown', spec: 'mock::test' }), e => e.code === ErrorCode.InvalidParams);
    await client.switchModel({ role: 'utility', spec: 'mock::initial' });
    await client.setEffort({ role: 'utility', effort: 'low' });
    await client.setSubagentModel({ providerId: 'mock', modelId: 'initial', allowed: true });
    await client.switchModel({ spec: 'mock::test', effort: 'medium' });
    const pinned = await snapshot();
    assert.equal(events.length, 3);
    assert.deepEqual(events[2], pinned);
    assert.deepEqual(pinned.roles, {
        main: { spec: 'mock::test', effort: 'medium', inherited: false },
        utility: { spec: 'mock::initial', effort: 'low', inherited: false },
    });
    await client.saveModelDetail({ providerId: 'mock', originalModelId: 'initial', modelId: 'renamed' });
    const renamed = await snapshot();
    assert.deepEqual(events[3], renamed);
    assert.equal(renamed.roles.utility.spec, 'mock::renamed');
    assert.ok((await client.providerModels({ providerId: 'mock' })).find(m => m.modelId === 'renamed').subagent);
    await client.shutdown();
    assert.equal(await exited, 0);
    const second = await startClient(options);
    assert.deepEqual((await second.client.snapshot()).model, renamed);
    await second.client.resetModel({ role: 'utility' });
    await assert.rejects(second.client.setSubagentModel({ providerId: 'mock', modelId: 'renamed', allowed: false }), /Allowlist another/);
    assert.deepEqual((await second.client.snapshot()).model.roles, followingRoles('mock::test', 'medium'));
    const change = nextEvent(second.client, 'model/changed');
    await second.client.setEffort({ effort: null });
    assert.deepEqual((await change).roles, followingRoles('mock::test'));
    await second.client.shutdown();
});

test('provider model details round-trip and only active changes notify', { timeout: 15000 }, async t => {
    const options = await fixture(t);
    const { client } = await startClient({ ...options, model: 'mock::test' });
    const changed = [];
    client.on('model/changed', model => changed.push(model));
    const provider = { providerId: 'mock' };
    const detail = {
        ...provider, modelId: 'vision', name: 'Vision', contextWindow: '9007199254740993', maxOutputTokens: '8192',
        reasoning: true, reasoningEfforts: ['low', 'high'], inputModalities: ['text', 'image'],
        cost: { input: 1.25, output: 3, cacheRead: 0.25 },
    };
    for (const invalid of [{ providerId: 'mock::test' }, { contextWindow: '-1' }, { maxOutputTokens: '1e5' }, { maxOutputTokens: '4294967296' },
        { cost: { input: -1 } }, { apiKey: 'private' }]) {
        await assert.rejects(client.saveModelDetail({ ...detail, ...invalid }),
            e => e.code === ErrorCode.InvalidParams && !e.message.includes('private'));
    }
    assert.equal(await client.saveModelDetail({ ...provider, modelId: 'other' }), false);
    assert.equal(await client.saveModelDetail({ ...detail, originalModelId: 'test' }), true);
    const models = await client.providerModels(provider);
    assert.ok(!models.some(m => m.modelId === 'test'));
    assert.ok(models.some(m => m.modelId === 'other'));
    assert.deepEqual(models.find(m => m.modelId === 'vision'), {
        modelId: 'vision', displayName: 'Vision', spec: 'mock::vision', subagent: false,
        contextWindow: detail.contextWindow, maxOutputTokens: detail.maxOutputTokens,
        reasoning: true, reasoningEfforts: detail.reasoningEfforts, inputModalities: detail.inputModalities, cost: detail.cost,
    });
    assert.deepEqual(changed, [{
        spec: 'mock::vision', label: 'Vision', supportsImages: true, effort: null,
        roles: followingRoles('mock::vision'),
    }]);
    assert.deepEqual((await client.snapshot()).model, changed[0]);
    await client.shutdown();
});

test('updating the side chat model metadata emits btw/changed', { timeout: 15000 }, async t => {
    const options = await fixture(t);
    const { client } = await startClient({ ...options, model: 'mock::initial' });
    const opened = nextEvent(client, 'btw/changed');
    await client.openBtw();
    await opened;
    const switched = nextEvent(client, 'model/changed');
    await client.switchModel({ spec: 'mock::test' });
    await switched;
    const modelChanged = [];
    client.on('model/changed', model => modelChanged.push(model));
    const sideChanged = nextEvent(client, 'btw/changed');
    assert.equal(await client.saveModelDetail({
        providerId: 'mock', originalModelId: 'initial', modelId: 'initial',
        name: 'Side Vision',
        inputModalities: ['text', 'image'],
    }), false);
    await sideChanged;
    assert.deepEqual(modelChanged, []);
    assert.deepEqual((await client.btwSnapshot()).model, {
        spec: 'mock::initial',
        label: 'Side Vision',
        effort: null,
        supportsImages: true,
    });
    await client.shutdown();
});

test('provider listing filters non-finite TOML costs', { timeout: 15000 }, async t => {
    const options = await fixture(t);
    const path = join(options.env.JARVIX_HOME, 'config.toml');
    writeFileSync(path, readFileSync(path, 'utf8') + '\n[providers.mock.models.test.cost]\ninput = nan\noutput = 2.5\ncache_read = inf\n');
    const { client } = await startClient(options);
    const models = await client.providerModels({ providerId: 'mock' });
    assert.deepEqual(models.find(m => m.modelId === 'test').cost, { input: null, output: 2.5, cacheRead: null });
    await client.shutdown();
});

test('changing a provider during sync discards the old endpoint response', { timeout: 15000 }, async t => {
    const held = Promise.withResolvers();
    const options = await fixture(t, undefined, (req, res) => {
        if (req.url === '/v1/models') return held.resolve(res);
        res.end(JSON.stringify({ data: [{ id: 'fresh' }] }));
    });
    const { client } = await startClient({ ...options, model: 'mock::test' });
    const provider = { providerId: 'mock' };
    const syncing = client.syncProvider(provider);
    const old = await held.promise;
    const path = join(options.env.JARVIX_HOME, 'config.toml');
    const config = readFileSync(path, 'utf8').replace('[providers.mock.models.test]', '[providers.mock.models.test]\nname = "Reloaded"');
    writeFileSync(path, config);
    const changed = nextEvent(client, 'model/changed');
    await client.saveProvider({
        originalProviderId: 'mock', id: 'mock', name: 'Mock', protocol: 'openai',
        apiKey: 'new-key', apiKeyEnv: '',
        baseUrl: new URL('/replacement/v1', options.env.JARVIX_MODELS_DEV_URL).href,
    });
    assert.equal((await changed).label, 'Reloaded');
    old.end(JSON.stringify({ data: [{ id: 'obsolete' }] }));
    await assert.rejects(syncing, e => e.code === ErrorCode.OperationFailed && /configuration changed/.test(e.message));
    assert.equal(await client.syncProvider(provider), 1);
    const ids = (await client.providerModels(provider)).map(model => model.modelId);
    assert.ok(ids.includes('fresh') && !ids.includes('obsolete'));
    assert.ok(!readFileSync(path, 'utf8').includes('obsolete'));
    await client.shutdown();
});

test('shutdown settles every held request after the background job limit is reached', { timeout: 15000 }, async t => {
    const held = Promise.withResolvers();
    let count = 0;
    const options = await fixture(t, undefined, () => {
        if (++count === 4) held.resolve();
    });
    const { client, exited } = await startClient(options);
    const sync = () => client.syncProvider({ providerId: 'mock' });
    const cancelled = Promise.all([client.refreshCatalog(), sync(), sync(), sync()].map(promise =>
        assert.rejects(promise, e => e instanceof RpcFailure && e.code === ErrorCode.OperationFailed && /shutting down/.test(e.message))));
    await held.promise;
    await assert.rejects(sync(), e => e.code === ErrorCode.OperationFailed && /Too many/.test(e.message));
    await Promise.all([client.shutdown(), cancelled]);
    assert.equal(await exited, 0);
    assert.equal(count, 4);
});

test('session transitions publish side chat and model changes in order', { timeout: 15000 }, async t => {
    const options = await fixture(t);
    const { client, info } = await startClient({ ...options, model: 'mock::initial' });
    await client.openBtw();
    await client.snapshot();
    const notices = [];
    for (const name of ['session/changed', 'btw/changed', 'model/changed']) {
        client.on(name, (data, seq) => notices.push({ name, data, seq }));
    }
    await client.newSession();
    assert.equal((await client.snapshot()).btw, null);
    assert.deepEqual(notices.map(n => n.name), ['session/changed', 'btw/changed']);
    await client.switchModel({ spec: 'mock::test' });
    const before = await client.snapshot();
    notices.length = 0;
    await client.resumeSession({ sessionId: info.sessionId });
    const after = await client.snapshot();
    assert.ok(after.btw);
    assert.equal(after.model.spec, 'mock::initial');
    assert.deepEqual(notices.map(n => n.name), ['session/changed', 'btw/changed', 'model/changed']);
    assert.deepEqual(notices.map(n => n.seq), [1n, 2n, 3n].map(i => String(BigInt(before.seq) + i)));
    assert.deepEqual(notices[2].data, after.model);
    await client.shutdown();
});

test('provider sync and catalog refresh leave stdio responsive and report failures safely', { timeout: 20000 }, async t => {
    const sync = Promise.withResolvers();
    const catalog = Promise.withResolvers();
    let fail = false;
    const options = await fixture(t, (_, send, res) => finishReply(send, res, 'still streaming'), (req, res) => {
        if (fail) {
            res.writeHead(503);
            return res.end('secret-marker');
        }
        if (req.url === '/v1/models') sync.resolve(res);
        else if (req.url === '/catalog') catalog.resolve(res);
        else res.writeHead(404).end();
    });
    const { client } = await startClient({ ...options, model: 'mock::test' });
    const provider = { providerId: 'mock' };
    const syncing = client.syncProvider(provider);
    const refreshing = client.refreshCatalog();
    const [syncResponse, catalogResponse] = await Promise.all([sync.promise, catalog.promise]);
    await assert.rejects(client.refreshCatalog(), e => e.code === ErrorCode.OperationFailed && /already running/.test(e.message));
    const delta = nextEvent(client, 'turn/textDelta');
    const idle = nextEvent(client, 'state/idle');
    const turn = await client.sendMessage({ text: 'while pending', images: [] });
    assert.deepEqual(await delta, { ...turn, delta: 'still streaming' });
    assert.equal((await idle).status, 'completed');
    assert.deepEqual(assistantTexts((await client.snapshot()).history), ['still streaming']);
    const catalogUpdate = nextEvent(client, 'model/changed');
    const body = {
        mock: { models: { test: { name: 'Catalog title' } } },
        remote: { models: { entry: { name: 'Catalog model', limit: { context: 12345 } } } },
    };
    catalogResponse.end(JSON.stringify(body));
    assert.equal(await refreshing, 2);
    assert.equal((await catalogUpdate).label, 'Catalog title');
    assert.deepEqual(JSON.parse(readFileSync(join(options.env.JARVIX_HOME, 'cache', 'models-dev.json'), 'utf8')), body);
    const [entry] = await client.providerModels({ providerId: 'remote' });
    assert.equal(entry.displayName, 'Catalog model');
    assert.equal(entry.contextWindow, '12345');
    const syncUpdate = nextEvent(client, 'model/changed');
    syncResponse.end(JSON.stringify({ data: [
        { id: 'first' }, { id: 'second' }, { id: 'test', name: 'Synced title', input_modalities: ['text', 'image'] },
    ] }));
    assert.equal(await syncing, 3);
    assert.deepEqual(await syncUpdate, {
        spec: 'mock::test', label: 'Synced title', effort: null, supportsImages: true,
        roles: followingRoles('mock::test'),
    });
    const models = await client.providerModels(provider);
    assert.ok(['first', 'second'].every(id => models.some(m => m.modelId === id)));
    fail = true;
    const unavailable = e => e instanceof RpcFailure && e.code === ErrorCode.OperationFailed &&
        e.message.includes('503') && !e.message.includes('secret-marker') && !e.message.includes('127.0.0.1');
    await assert.rejects(client.syncProvider(provider), unavailable);
    await assert.rejects(client.refreshCatalog(), unavailable);
    await assert.rejects(client.syncProvider({ providerId: 'missing' }),
        e => e.code === ErrorCode.OperationFailed && e.message.includes('base URL'));
    writeFileSync(join(options.env.JARVIX_HOME, 'config.toml'), 'api_key = "secret-marker');
    await assert.rejects(client.saveModelDetail({ ...provider, modelId: 'test' }),
        e => e.code === ErrorCode.OperationFailed && e.message.includes('invalid configuration') && !e.message.includes('secret-marker'));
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

test('title notifications follow a switched session and allow explicit regeneration', { timeout: 20000 }, async t => {
    const release = Promise.withResolvers();
    let titles = 0;
    const options = await fixture(t, (_, send, res) => finishReply(send, res, 'plain response'), undefined,
        (messages, send, res, model) => {
            assert.equal(model, 'test');
            assert.equal(messages.length, 2);
            assert.equal(messages[1].content, 'User: fix parser\nAssistant: plain response');
            const title = ++titles === 1 ? '**Parser fix**' : 'Revised title';
            release.promise.then(() => finishReply(send, res, title));
        });
    const { client, info } = await startClient({ ...options, model: 'mock::test' });
    const target = { sessionId: info.sessionId };
    const started = nextEvent(client, 'session/titleChanged', data => data.titleGenerating);
    const finished = nextEvent(client, 'session/titleChanged', data => !data.titleGenerating);
    await client.sendMessage({ text: 'fix parser', images: [] });
    assert.deepEqual(await started, { ...target, title: null, titleGenerating: true });
    assert.equal((await client.listSessions())[0].titleGenerating, true);
    assert.equal(await client.generateSessionTitle(target), false);
    await client.newSession();
    release.resolve();
    assert.deepEqual(await finished, { ...target, title: 'Parser fix', titleGenerating: false });
    const changed = nextEvent(client, 'session/titleChanged', data => !data.titleGenerating);
    assert.equal(await client.generateSessionTitle({ ...target, force: true }), true);
    assert.equal((await changed).title, 'Revised title');
    await client.archiveSession(target);
    const [archived] = await client.listArchivedSessions();
    assert.equal(archived.title, 'Revised title');
    assert.equal(archived.preview, 'fix parser');
    assert.equal(archived.titleGenerating, false);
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
    assert.deepEqual(await client.listForkPoints(), []);
    await assert.rejects(client.forkSession({}), e => e.code === ErrorCode.OperationFailed);
    let idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'first', images: [] });
    assert.equal((await idle).status, 'completed');
    idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'second', images: [] });
    assert.equal((await idle).status, 'completed');
    const parent = await client.snapshot();
    const points = await client.listForkPoints();
    assert.deepEqual(points, [
        { messageIndex: parent.history.findIndex(m => m.role === 'assistant'), turnNumber: 1, preview: 'answer 1', isLatest: false },
        { messageIndex: parent.history.findLastIndex(m => m.role === 'assistant'), turnNumber: 2, preview: 'answer 2', isLatest: true },
    ]);
    const changed = nextEvent(client, 'session/changed');
    const latest = await client.forkSession({});
    assert.equal((await changed).sessionId, latest.sessionId);
    assert.equal(latest.notice, '· Forked from ' + info.sessionId.slice(0, 8));
    assert.deepEqual((await client.snapshot()).history, parent.history);
    assert.deepEqual(await client.listCheckpoints(), []);
    const { messageIndex } = points[0];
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
    assert.deepEqual(restored.model.roles, followingRoles('mock::test'));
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
    const titled = nextEvent(client, 'session/titleChanged', data => !data.titleGenerating);
    await client.sendMessage({ text: 'persist session', images: [] });
    assert.equal((await idle).status, 'completed');
    await titled;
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
