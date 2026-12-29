import assert from 'node:assert/strict';
import { readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { ErrorCode, RpcFailure } from '../generated.ts';
import { assistantTexts, finishReply, fixture, followingRoles, nextEvent, startClient } from './fixtures.mjs';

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
