import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ErrorCode } from '../generated.ts';
import { finishReply, fixture, nextEvent, startClient } from './fixtures.mjs';

test('prompt prediction reuses the main request prefix without adding a turn', { timeout: 20000 }, async t => {
    const requests = [];
    const options = await fixture(t, (messages, send, res, model, tools) => {
        requests.push({ messages, model, tools });
        if (messages.at(-1).role !== 'system') return finishReply(send, res, '已修复');
        send({ content: '运行测试' });
        send({}, 'stop');
        const usage = { prompt_tokens: 1100, completion_tokens: 4, total_tokens: 1104, prompt_tokens_details: { cached_tokens: 1024 } };
        res.end('data: ' + JSON.stringify({ choices: [], usage }) + '\n\ndata: [DONE]\n\n');
    });
    const { client, info } = await startClient(options);
    const session = { sessionId: info.sessionId };
    await client.switchModel({ spec: 'mock::test' });
    await client.switchModel({ role: 'utility', spec: 'mock::initial' });
    assert.equal((await client.predictPrompt(session)).text, null);
    assert.equal(requests.length, 0);
    await assert.rejects(client.predictPrompt({ ...session, prompt: 'arbitrary prompt' }),
        error => error.code === ErrorCode.InvalidParams);

    const send = async text => {
        const idle = nextEvent(client, 'state/idle');
        await client.sendMessage({ text, images: [] });
        await idle;
    };
    await send('修复一下');
    const before = await client.snapshot();
    const suggestion = await client.predictPrompt(session);
    assert.deepEqual(suggestion, {
        text: '运行测试',
        usage: { inputTokens: '1100', outputTokens: '4', totalTokens: '1104', cachedTokens: '1024' },
    });
    const after = await client.snapshot();
    assert.deepEqual(after.history, before.history);
    assert.equal(after.contextTokens, before.contextTokens);
    assert.equal(after.activeTurnId, null);
    await send('看下差异');
    assert.equal(requests.length, 3);
    const [, prediction, next] = requests;
    assert.equal(prediction.model, 'test');
    assert.equal(prediction.model, next.model);
    assert.ok(prediction.tools.length);
    assert.deepEqual(prediction.tools, next.tools);
    assert.equal(prediction.messages.at(-1).role, 'system');
    assert.equal(next.messages.at(-1).role, 'user');
    assert.deepEqual(prediction.messages.slice(0, -1), next.messages.slice(0, -1));

    const saved = await client.snapshot();
    await client.newSession();
    await assert.rejects(client.predictPrompt(session), error => error.code === ErrorCode.InvalidParams);
    await client.resumeSession(session);
    assert.deepEqual(await client.predictPrompt(session), suggestion);
    assert.equal(requests.length, 4);
    assert.equal(requests.at(-1).model, next.model);
    assert.deepEqual((await client.snapshot()).history, saved.history);
});
