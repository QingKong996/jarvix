import assert from 'node:assert/strict';
import { EventEmitter, once } from 'node:events';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { finishReply, fixture, nextEvent, startClient } from './fixtures.mjs';

test('goal review uses main, continues on feedback and pauses on interrupt', { timeout: 30000 }, async t => {
    const calls = [];
    let reviews = 0;
    const options = await fixture(t, (messages, send, res, model, tools, format) => {
        const system = JSON.stringify(messages.filter(m => m.role === 'system'));
        const review = system.includes('Independently assess');
        calls.push({ review, model, tools, messages, format });
        if (!review) return finishReply(send, res, 'work complete');
        reviews++;
        if (reviews === 3) return send({ content: '{' });
        finishReply(send, res, JSON.stringify({ met: reviews === 2, reason: 'verify tests' }));
    });
    const { client, info } = await startClient(options);
    assert.equal(info.goal, null);
    await client.switchModel({ spec: 'mock::test' });
    await client.switchModel({ role: 'utility', spec: 'mock::initial' });
    const idle = nextEvent(client, 'state/idle');
    const verdict = nextEvent(client, 'goal/reviewed');
    const active = await client.setGoal({ text: 'run the suite' });
    assert.equal(active.goal.status, 'active');
    assert.deepEqual(await verdict, { sessionId: info.sessionId, met: false, reason: 'verify tests' });
    assert.equal((await idle).status, 'completed');
    assert.equal((await client.getGoal()).goal, null);
    assert.deepEqual(calls.map(c => c.review), [false, true, false, true]);
    assert.ok(calls.every(c => c.model === 'test'));
    for (const call of calls) {
        if (!call.review) {
            assert.equal(call.format, undefined);
            continue;
        }
        assert.ok(!call.tools?.length);
        assert.deepEqual(call.format, {
            type: 'json_schema',
            json_schema: {
                name: 'goal_verdict',
                strict: true,
                schema: {
                    type: 'object',
                    properties: { met: { type: 'boolean' }, reason: { type: 'string' } },
                    required: ['met', 'reason'],
                    additionalProperties: false,
                },
            },
        });
    }
    assert.match(JSON.stringify(calls[2].messages), /verify tests/);
    const started = nextEvent(client, 'goal/changed', state => state.reviewingTurnId !== null);
    await client.setGoal({ text: 'next task' });
    const { reviewingTurnId } = await started;
    assert.equal((await client.snapshot()).reviewingTurnId, reviewingTurnId);
    const stopped = nextEvent(client, 'state/idle');
    assert.equal(await client.interrupt({ turnId: reviewingTurnId }), true);
    assert.equal((await stopped).status, 'cancelled');
    assert.equal((await client.getGoal()).goal.status, 'paused');
    assert.equal((await client.pauseGoal()).goal.text, 'next task');
    const fresh = await client.newSession();
    assert.equal((await client.snapshot()).goal, null);
    const switched = nextEvent(client, 'session/changed', state => state.sessionId === info.sessionId);
    await client.resumeSession({ sessionId: info.sessionId });
    assert.equal((await switched).goal.status, 'paused');
    assert.notEqual(fresh.sessionId, info.sessionId);
    assert.equal((await client.clearGoal()).goal, null);
    await client.shutdown();
});

test('project switches cancel reviews and restore the selected goal across processes', { timeout: 30000 }, async t => {
    const reviews = new EventEmitter();
    const options = await fixture(t, (_, send, res, _model, _tools, format) => {
        if (!format) return finishReply(send, res, 'ready');
        send({ content: '{' });
        reviews.emit('started', once(res, 'close'));
    });
    const home = options.env.JARVIX_HOME;
    const { client: directory, info: directoryInfo } = await startClient({ ...options, cwd: home, directory: true });
    assert.equal(directoryInfo.goal, null);
    const path = join(home, 'second');
    mkdirSync(path);
    const target = await directory.createProject({ path });
    const { client, info, exited } = await startClient({ ...options, model: 'mock::test' });
    const startReview = async text => {
        const started = once(reviews, 'started');
        await client.setGoal({ text });
        const [closed] = await started;
        assert.ok((await client.snapshot()).reviewingTurnId);
        return { closed };
    };
    const sourceReview = await startReview('source goal');
    const page = { projectId: info.projectId, limit: 5, offset: 0, archived: false };
    const [row] = await directory.projectSessions(page);
    assert.equal(row.sessionId, info.sessionId);
    assert.equal(row.preview, 'source goal');
    const fork = await client.forkSession({ projectId: target.id });
    await sourceReview.closed;
    const fresh = await client.snapshot();
    assert.equal(fresh.projectId, target.id);
    assert.equal(fresh.goal, null);
    assert.equal(fresh.reviewingTurnId, null);
    await client.switchModel({ spec: 'mock::test' });
    const targetReview = await startReview('target goal');
    await client.resumeSession({ sessionId: info.sessionId });
    await targetReview.closed;
    const restored = await client.snapshot();
    assert.equal(restored.projectId, info.projectId);
    assert.equal(restored.goal.text, 'source goal');
    assert.equal(restored.goal.status, 'paused');
    assert.equal(restored.reviewingTurnId, null);
    await client.shutdown();
    await exited;

    const { client: reopened } = await startClient(options);
    await reopened.resumeSession({ sessionId: fork.sessionId });
    const resumed = await reopened.snapshot();
    assert.equal(resumed.projectId, target.id);
    assert.equal(resumed.goal.text, 'target goal');
    assert.equal(resumed.goal.status, 'paused');
    assert.equal(resumed.reviewingTurnId, null);
    await reopened.shutdown();
    await directory.shutdown();
});
