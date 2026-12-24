import assert from 'node:assert/strict';
import { test } from 'node:test';
import { RpcFailure } from '../generated.ts';
import { fixture, nextEvent, startClient } from './fixtures.mjs';

const questions = [
    { question: 'Which color?', options: [{ label: 'Blue', description: 'Cool' }, { label: 'Red' }] },
    { question: 'Extras?', header: 'Extras', multi_select: true, options: [{ label: 'A' }, { label: 'B' }] },
];

test('question snapshots, retries, cancellation and interruption', { timeout: 30000 }, async t => {
    const options = await fixture(t, (messages, send, res) => {
        if (messages.at(-1).role === 'tool') {
            send({ content: 'continued' });
            send({}, 'stop');
        } else {
            send({ tool_calls: [{
                index: 0, id: 'question', type: 'function',
                function: { name: 'ask_user', arguments: JSON.stringify({ questions }) },
            }] });
            send({}, 'tool_calls');
        }
        res.end('data: [DONE]\n\n');
    });
    const { client, info } = await startClient(options);
    await client.switchModel({ spec: 'mock::test' });
    const start = async () => {
        const changed = nextEvent(client, 'askUser/changed', data => data.prompt);
        const turn = await client.sendMessage({ text: 'ask', images: [] });
        const { prompt, turnId } = await changed;
        assert.equal(turn.turnId, turnId);
        assert.equal(prompt.turnId, turnId);
        assert.equal(prompt.callId, 'question');
        assert.equal(prompt.questions[0].options[0].description, 'Cool');
        assert.equal(prompt.questions[0].multiSelect, false);
        assert.equal(prompt.questions[1].multiSelect, true);
        assert.deepEqual((await client.snapshot()).pendingAskUser, prompt);
        return prompt;
    };
    const finish = async (action, status) => {
        const changed = nextEvent(client, 'askUser/changed');
        const idle = nextEvent(client, 'state/idle');
        await action();
        assert.equal((await changed).prompt, null);
        assert.equal((await idle).status, status);
        const snapshot = await client.snapshot();
        assert.equal(snapshot.pendingAskUser, null);
        if (status === 'completed') {
            const result = snapshot.history.findLast(message => message.role === 'toolResult');
            assert.equal(result.isError, false);
            return JSON.parse(result.content[0].text);
        }
    };

    const { requestId } = await start();
    const answers = [{ selected: ['Blue'] }, { selected: ['A', 'B'], custom: 'extra' }];
    await assert.rejects(client.answerAskUser({ requestId, answers: [] }), RpcFailure);
    await assert.rejects(client.answerAskUser({ requestId, answers: [{ selected: ['Red', 'Blue'] }, answers[1]] }), RpcFailure);
    assert.equal((await client.snapshot()).pendingAskUser.requestId, requestId);
    const result = await finish(() => client.answerAskUser({ requestId, answers }), 'completed');
    assert.deepEqual(result, { cancelled: false, answers });

    const next = await start();
    assert.notEqual(next.requestId, requestId);
    await assert.rejects(client.cancelAskUser({ requestId }), RpcFailure);
    const skipped = await finish(() => client.cancelAskUser({ requestId: next.requestId }), 'completed');
    assert.deepEqual(skipped, { cancelled: true, answers: [] });

    const pending = await start();
    await assert.rejects(client.newSession(), /turn is running/);
    await assert.rejects(client.forkSession({}), /turn is running/);
    await assert.rejects(client.rewind({ checkpointId: 'invalid', mode: 'chatOnly' }), /turn is running/);
    await finish(() => client.interrupt({ turnId: pending.turnId }), 'cancelled');
    await client.newSession();
    await assert.rejects(client.cancelAskUser({ requestId: pending.requestId }), RpcFailure);
    await client.resumeSession({ sessionId: info.sessionId });
    const restored = await client.snapshot();
    assert.equal(restored.pendingAskUser, null);
    assert.equal(restored.history.filter(m => m.role === 'toolResult' && m.name === 'ask_user').length, 2);
    await start();
    await finish(() => client.interruptAll(), 'cancelled');
    await client.shutdown();
});
