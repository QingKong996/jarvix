import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { ErrorCode, RpcFailure } from '../generated.ts';
import { assistantTexts, finishReply, fixture, followingRoles, nextEvent, startClient } from './fixtures.mjs';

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
        providerId: 'mock',
        modelId: 'initial',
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
        id: 'mock', name: 'Mock', protocol: 'openai', apiKey: 'new-key', apiKeyEnv: '',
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
