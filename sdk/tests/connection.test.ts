import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Client, ErrorCode, RpcFailure } from '../generated.ts';

function connection() {
    const sent: { id: string; method: string; params: unknown }[] = [];
    let receive!: (line: string) => void;
    let close!: (error: Error) => void;
    const client = new Client({
        send: line => sent.push(JSON.parse(line)),
        listen(onLine, onClose) {
            receive = onLine;
            close = onClose;
        },
    });
    return { client, sent, receive, close };
}

test('an out-of-order RPC error rejects only its own request', async () => {
    const { client, sent, receive } = connection();
    const message = client.sendMessage({ text: 'hello', images: [] });
    const interrupt = client.interrupt({ turnId: 'stale' });
    assert.deepEqual(sent.map(call => call.method), ['turn/start', 'turn/interrupt']);
    const error = { code: ErrorCode.TurnEnded, message: 'Turn ended' };
    receive(JSON.stringify({ jsonrpc: '2.0', id: sent[1].id, error }));
    receive(JSON.stringify({ jsonrpc: '2.0', id: sent[0].id, result: { turnId: '42' } }));
    await assert.rejects(interrupt, e => e instanceof RpcFailure && e.code === error.code && e.message === error.message);
    assert.equal((await message).turnId, '42');
});

test('unsubscribe removes one listener and preserves event identity across interleaved replies', async () => {
    const { client, sent, receive } = connection();
    const seen: string[] = [];
    const off = client.on('turn/textDelta', data => seen.push('first ' + data.delta));
    client.on('turn/textDelta', ({ turnId, delta }, seq) => seen.push([seq, turnId, delta].join(' ')));
    const notify = (method: string, seq: string, delta: string) => receive(JSON.stringify({
        jsonrpc: '2.0', method, params: { seq, data: { turnId: '42', delta } },
    }));
    const pending = client.interrupt({ turnId: '42' });
    notify('turn/textDelta', '9007199254740993', 'one');
    off();
    notify('turn/thinkingDelta', '9007199254740994', 'other');
    receive(JSON.stringify({ jsonrpc: '2.0', id: sent[0].id, result: false }));
    notify('turn/textDelta', '9007199254740995', 'two');
    assert.equal(await pending, false);
    assert.deepEqual(seen, ['first one', '9007199254740993 42 one', '9007199254740995 42 two']);
});

test('disconnect or an unusable response rejects all pending calls and stops writes', async () => {
    for (const failure of ['disconnect', '{', '{"jsonrpc":"1.0"}', '{"jsonrpc":"2.0","id":"unknown","result":null}']) {
        const { client, sent, receive, close } = connection();
        const pending = Promise.allSettled([client.listSkills(), client.snapshot()]);
        if (failure === 'disconnect') close(new Error('pipe closed'));
        else receive(failure);
        const [first, second] = await pending;
        assert.equal(first.status, 'rejected');
        assert.equal(second.status, 'rejected');
        assert.ok(first.reason instanceof Error);
        assert.ok(second.reason instanceof Error);
        await assert.rejects(client.listModels(), Error);
        assert.equal(sent.length, 2);
    }
});
