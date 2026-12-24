import assert from 'node:assert/strict';
import { ChildProcess } from 'node:child_process';
import { getEventListeners } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Writable } from 'node:stream';
import { test, type TestContext } from 'node:test';
import { setImmediate, setTimeout } from 'node:timers/promises';
import { Client, type ConnectionOptions, RpcFailure, type Transport } from '../generated.ts';
import { launch } from '../node.ts';
import { createWriter } from '../stdio.ts';

function connection(options?: ConnectionOptions, send?: Transport['send']) {
    const sent: { id: string; method: string; params: unknown }[] = [];
    let receive!: (line: string) => void;
    let close!: (error: Error) => void;
    const client = new Client({
        send(line, signal) {
            sent.push(JSON.parse(line));
            return send?.(line, signal);
        },
        listen(onLine, onClose) {
            receive = onLine;
            close = onClose;
        },
    }, options);
    const frame = (data: object) => receive(JSON.stringify({ jsonrpc: '2.0', ...data }));
    const reply = (index: number, data: object) => frame({ id: sent[index].id, ...data });
    return { client, sent, frame, reply, close };
}

const rpcError = { error: { code: -32603, message: 'failed' } };

test('per-call and default deadlines expire independently and ignore one late result or error', async t => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const { client, reply, sent } = connection({ timeoutMs: 20 });
    const { signal } = new AbortController();
    const params = { turnId: 'one' };
    const first = client.interrupt(params, { timeoutMs: 5, signal });
    const second = client.snapshot();
    const survivor = client.listSkills({ timeoutMs: 50 });
    assert.deepEqual(sent[0].params, params);
    assert.deepEqual(sent[1].params, {});
    t.mock.timers.tick(5);
    await assert.rejects(first, { name: 'TimeoutError', message: /turn\/interrupt.*5 ms/ });
    assert.equal(getEventListeners(signal, 'abort').length, 0);
    reply(0, { result: true });
    t.mock.timers.tick(15);
    await assert.rejects(second, { name: 'TimeoutError', message: /state\/snapshot.*20 ms/ });
    reply(1, rpcError);
    reply(2, { result: [] });
    assert.deepEqual(await survivor, []);
    const next = client.interruptAll();
    reply(3, { result: false });
    assert.equal(await next, false);
});

test('invalid deadlines and pre-aborted signals reject before sending', async () => {
    const { client, sent } = connection();
    for (const timeoutMs of [0, -1, Infinity, NaN, 0.5, 2 ** 31]) {
        await assert.rejects(client.snapshot({ timeoutMs }), RangeError);
    }
    const signal = AbortSignal.abort();
    await assert.rejects(client.snapshot({ signal }), { name: 'AbortError' });
    assert.equal(sent.length, 0);
    await assert.rejects(connection({ timeoutMs: 0 }).client.listSkills(), RangeError);
});

test('abort preserves the caller reason and only cancels its own RPC', async () => {
    const { client, reply } = connection();
    const controller = new AbortController();
    const cancelled = client.snapshot({ signal: controller.signal, timeoutMs: 1000 });
    const active = client.interruptAll();
    const reason = new Error('user cancelled');
    controller.abort(reason);
    await assert.rejects(cancelled, error => error === reason);
    reply(0, rpcError);
    reply(1, { result: true });
    assert.equal(await active, true);
});

test('duplicate, unknown and malformed responses still close the connection', async () => {
    for (const failure of ['duplicate', 'unknown', 'malformed', 'completed']) {
        const { client, frame, reply } = connection();
        const controller = new AbortController();
        const request = client.interruptAll({ signal: controller.signal });
        if (failure === 'completed') {
            reply(0, { result: true });
            await request;
        } else {
            controller.abort();
            await assert.rejects(request, { name: 'AbortError' });
        }
        const active = client.listSkills();
        if (failure === 'duplicate') reply(0, rpcError);
        if (failure === 'unknown') frame({ id: '999', result: null });
        else reply(0, failure === 'malformed' ? {} : { result: true });
        await assert.rejects(active, /Unexpected JSON-RPC response/);
        await assert.rejects(client.listSkills(), /Unexpected JSON-RPC response/);
    }
});

test('success, RPC failure, send failures and disconnect release deadlines and shared signals', async t => {
    const cleared = t.mock.method(globalThis, 'clearTimeout');
    const options = { signal: new AbortController().signal, timeoutMs: 60_000 };
    const { client, reply, close } = connection();
    for (let index = 0; index < 25; index++) {
        const request = client.interruptAll(options);
        reply(index, { result: true });
        await request;
        assert.equal(getEventListeners(options.signal, 'abort').length, 0);
    }
    const failure = client.listSkills(options);
    reply(25, rpcError);
    await assert.rejects(failure, RpcFailure);
    for (const send of [() => { throw new Error('sync'); }, async () => { throw new Error('async'); }]) {
        await assert.rejects(connection({}, send).client.snapshot(options), /sync/);
        assert.equal(getEventListeners(options.signal, 'abort').length, 0);
    }
    const active = Promise.allSettled([client.listSkills(options), client.snapshot(options)]);
    close(new Error('lost'));
    assert.deepEqual((await active).map(result => result.status), ['rejected', 'rejected']);
    assert.equal(getEventListeners(options.signal, 'abort').length, 0);
    assert.equal(cleared.mock.callCount(), 30);
});

test('a rejected write after cancellation stays handled and does not hide an unsent ID', async () => {
    let fail!: (error: Error) => void;
    const { client, reply } = connection({}, () => new Promise<void>((_, reject) => { fail = reject; }));
    const controller = new AbortController();
    const pending = client.snapshot({ signal: controller.signal });
    controller.abort();
    fail(new Error('broken pipe'));
    await assert.rejects(pending, { name: 'AbortError' });
    reply(0, { result: null });
    await assert.rejects(client.snapshot(), /Unexpected JSON-RPC response/);
});

test('disconnect aborts an asynchronous send even without request options or transport.close', async () => {
    let sending: AbortSignal | undefined;
    const { client, close } = connection({}, (_, signal) => {
        sending = signal;
        return new Promise<void>((_, reject) => {
            signal?.addEventListener('abort', () => reject(signal.reason), { once: true });
        });
    });
    const request = client.snapshot();
    const failure = new Error('connection lost');
    close(failure);
    await assert.rejects(request, error => error === failure);
    assert.equal(sending?.aborted, true);
    assert.equal(sending?.reason, failure);
});

test('sync and async listener failures are isolated even when reporting throws or subscriptions change', async () => {
    const errors: string[] = [];
    const { client, frame, reply } = connection({
        onListenerError(error, event) {
            errors.push(event + ' ' + error);
            throw new Error('report failed');
        },
    });
    const seen: string[] = [];
    const name = 'turn/textDelta';
    const off = client.on(name, () => {
        off();
        client.on(name, (_, seq) => seen.push('new ' + seq));
        throw new Error('sync');
    });
    client.on(name, async () => { throw new Error('async'); });
    client.on(name, (_, seq) => seen.push('other ' + seq));
    const pending = client.interruptAll();
    for (const seq of ['1', '2']) frame({ method: name, params: { seq, data: {} } });
    assert.deepEqual(seen, ['other 1', 'other 2', 'new 2']);
    reply(0, { result: true });
    assert.equal(await pending, true);
    await setImmediate();
    assert.deepEqual(errors, ['turn/textDelta Error: sync', 'turn/textDelta Error: async', 'turn/textDelta Error: async']);
    const next = client.listSkills();
    reply(1, { result: [] });
    assert.deepEqual(await next, []);
});

function slowPipe() {
    const frames: string[] = [];
    let release!: () => void;
    const input = new Writable({
        highWaterMark: 1,
        write(chunk, _, callback) {
            frames.push(chunk.toString());
            release = callback;
        },
    });
    const errors: Error[] = [];
    const writer = createWriter(input, error => errors.push(error));
    return { input, frames, writer, errors, drain: () => release() };
}

test('a blocked client receives replies and skips aborted and expired writes before drain', async t => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const { input, frames, writer, drain } = slowPipe();
    const { client, reply, sent } = connection({}, writer.send);
    const controller = new AbortController();
    const first = client.interruptAll();
    const aborted = client.snapshot({ signal: controller.signal });
    const expired = client.listModels({ timeoutMs: 5 });
    const next = client.listSkills();
    const last = client.interrupt({ turnId: 'active' });
    reply(0, { result: true });
    assert.equal(await first, true);
    controller.abort();
    t.mock.timers.tick(5);
    await assert.rejects(aborted, { name: 'AbortError' });
    await assert.rejects(expired, { name: 'TimeoutError' });
    assert.equal(frames.length, 1);
    drain();
    reply(3, { result: [] });
    assert.deepEqual(await next, []);
    drain();
    reply(4, { result: false });
    assert.equal(await last, false);
    drain();
    assert.deepEqual(frames.map(line => JSON.parse(line)), [sent[0], sent[3], sent[4]]);
    assert.equal(input.listenerCount('drain'), 0);
    input.destroy();
});

test('synchronous pipe errors reject the current write without reinstalling drain listeners', async t => {
    for (const queued of [false, true]) {
        const { input, writer, drain, errors } = slowPipe();
        if (queued) writer.send('blocked');
        const failure = new Error('pipe failed during write');
        t.mock.method(input, 'write', () => {
            input.emit('error', failure);
            return false;
        });
        if (queued) {
            const pending = writer.send('queued');
            drain();
            await assert.rejects(Promise.resolve(pending), error => error === failure);
        } else {
            assert.throws(() => writer.send('first'), error => error === failure);
        }
        assert.deepEqual(errors, [failure]);
        for (const event of ['drain', 'close', 'error']) assert.equal(input.listenerCount(event), 0);
        input.destroy();
    }
});

test('one drain listener resumes queued stdin frames in FIFO order and skips cancelled writes', async () => {
    const { input, frames, writer, errors, drain } = slowPipe();
    const controller = new AbortController();
    const expected = Array.from({ length: 32 }, (_, i) => 'frame ' + i);
    const writes = expected.map(line => writer.send(line));
    const skipped = writer.send('cancelled', controller.signal);
    controller.abort();
    await assert.rejects(Promise.resolve(skipped), { name: 'AbortError' });
    for (const [index, line] of expected.entries()) {
        assert.equal(input.listenerCount('drain'), 1);
        assert.equal(input.writableLength, line.length + 1);
        assert.equal(frames.length, index + 1);
        drain();
    }
    await Promise.all(writes);
    assert.deepEqual(frames, expected.map(line => line + '\n'));
    assert.equal(input.listenerCount('drain'), 0);
    assert.deepEqual(errors, []);
    input.destroy();
});

test('pipe error, close and explicit teardown reject queued writes and detach listeners', async () => {
    for (const failure of ['error', 'close', 'stop']) {
        const { input, writer, errors } = slowPipe();
        writer.send('blocked');
        const queued = Promise.allSettled([writer.send('one'), writer.send('two')]);
        const error = new Error('broken pipe');
        if (failure === 'stop') writer.close(error);
        else input.destroy(failure === 'error' ? error : undefined);
        for (const result of await queued) {
            assert.equal(result.status, 'rejected');
            assert.equal(result.reason, errors[0]);
        }
        assert.equal(errors.length, 1);
        assert.throws(() => writer.send('later'), /broken pipe|stdin closed/);
        for (const event of ['drain', 'close', 'error']) assert.equal(input.listenerCount(event), 0);
        input.destroy();
    }
});

function server(t: TestContext, mode: string) {
    const cwd = mkdtempSync(join(tmpdir(), 'jarvix-sdk-'));
    const pidPath = join(cwd, 'pid');
    const exitListeners = process.listenerCount('exit');
    t.after(() => {
        rmSync(cwd, { recursive: true, force: true, maxRetries: 3 });
        assert.equal(process.listenerCount('exit'), exitListeners);
    });
    writeFileSync(join(cwd, 'app-server'), `
        const mode = process.env.TEST_MODE;
        process.on('SIGTERM', () => {});
        require('node:fs').writeFileSync('pid', String(process.pid));
        setTimeout(() => process.exit(2), 10000);
        require('node:readline').createInterface({ input: process.stdin }).on('line', line => {
            const { id, method, params } = JSON.parse(line);
            if (method === 'initialize') {
                if (mode === 'silent') return;
                if (mode === 'exit') process.exit(5);
                const protocolVersion = mode === 'mismatch' ? -1 : params.protocolVersion;
                const result = { protocolVersion, cwd: process.cwd(), sessionId: 'test' };
                const response = JSON.stringify({ jsonrpc: '2.0', id, result }) + '\\n';
                if (mode === 'immediate-exit') process.stdout.write(response, () => process.exit(0));
                else if (mode === 'invalid-after-init') process.stdout.write(response + '{\\n');
                else process.stdout.write(response);
            } else if (method === 'shutdown') {
                process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result: null }) + '\\n', () => process.exit(0));
            } else if (mode === 'invalid') {
                process.stdout.write('{\\n');
            }
        });
    `);
    const options = { cwd, executable: process.execPath, env: { ...process.env, TEST_MODE: mode } };
    function assertExited() {
        const pid = Number(readFileSync(pidPath, 'utf8'));
        assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
    }
    return { options, pidPath, assertExited };
}

test('launch rejects a pre-aborted signal before spawn and handles missing executables', { timeout: 5000 }, async t => {
    const { options, pidPath } = server(t, 'silent');
    const missing = { ...options, executable: join(options.cwd, 'missing') };
    await assert.rejects(launch({ ...missing, signal: AbortSignal.abort() }), { name: 'AbortError' });
    await assert.rejects(launch(missing), { code: 'ENOENT' });
    assert.equal(existsSync(pidPath), false);
});

test('launch validates both timeouts before spawn can reject an empty executable', async () => {
    const options = { cwd: process.cwd(), executable: '' };
    for (const timeoutMs of [0, -1, Infinity, NaN, 0.5, 2 ** 31]) {
        await assert.rejects(launch({ ...options, initializeTimeoutMs: timeoutMs }), RangeError);
        await assert.rejects(launch({ ...options, timeoutMs }), RangeError);
    }
});

test('closing immediately after the initialization reply releases the launch signal', { timeout: 6000 }, async t => {
    for (const mode of ['immediate-exit', 'invalid-after-init']) {
        const { options, assertExited } = server(t, mode);
        const { signal } = new AbortController();
        const session = await launch({ ...options, signal });
        await session.exited;
        assertExited();
        assert.equal(getEventListeners(signal, 'abort').length, 0);
    }
});

test('late stdin and stdout errors during child termination are handled', { timeout: 5000 }, async t => {
    const { options, assertExited } = server(t, 'ready');
    const kill = t.mock.method(ChildProcess.prototype, 'kill');
    const session = await launch(options);
    session.terminate();
    const child = kill.mock.calls[0].this;
    assert.ok(child instanceof ChildProcess);
    assert.ok(child.stdin && child.stdout);
    child.stdin.emit('error', new Error('late EPIPE'));
    child.stdout.emit('error', new Error('late EOF'));
    await session.exited;
    assertExited();
});

test('initialization timeout waits for process cleanup', { timeout: 7000 }, async t => {
    const { options, assertExited } = server(t, 'silent');
    await assert.rejects(launch({ ...options, initializeTimeoutMs: 1500 }), {
        name: 'TimeoutError', message: /initialize.*1500 ms/,
    });
    assertExited();
});

test('abort during initialization reaps the child and releases the signal', { timeout: 7000 }, async t => {
    const { options, pidPath, assertExited } = server(t, 'silent');
    const controller = new AbortController();
    const startup = launch({ ...options, signal: controller.signal });
    const reason = new Error('cancel launch');
    const rejected = assert.rejects(startup, error => error === reason);
    for (let i = 0; i < 200 && !existsSync(pidPath); i++) await setTimeout(10);
    controller.abort(reason);
    await rejected;
    assertExited();
    assert.equal(getEventListeners(controller.signal, 'abort').length, 0);
});

test('launch handles early child exit and protocol mismatch', { timeout: 7000 }, async t => {
    for (const mode of ['exit', 'mismatch']) {
        const { options, assertExited } = server(t, mode);
        await assert.rejects(launch(options), mode === 'exit' ? /exited|stdin closed/ : /Incompatible protocol/);
        assertExited();
    }
});

test('explicit termination, signal abort and invalid output each close a live session', { timeout: 10000 }, async t => {
    for (const mode of ['terminate', 'abort', 'invalid']) {
        const { options, assertExited } = server(t, mode);
        const controller = new AbortController();
        const session = await launch({ ...options, signal: controller.signal });
        const pending = session.client.snapshot();
        if (mode === 'terminate') session.terminate();
        if (mode === 'abort') controller.abort();
        await assert.rejects(pending, /terminated|aborted|Invalid JSON/);
        assert.equal(session.terminate(), false);
        await session.exited;
        assertExited();
        await assert.rejects(session.client.listSkills(), /terminated|aborted|Invalid JSON/);
        assert.equal(getEventListeners(controller.signal, 'abort').length, 0);
    }
});

test('default RPC timeout is independent from initialization and graceful shutdown', { timeout: 5000 }, async t => {
    const { options, assertExited } = server(t, 'ready');
    const session = await launch({ ...options, timeoutMs: 5 });
    t.after(() => session.terminate());
    await assert.rejects(session.client.snapshot(), { name: 'TimeoutError' });
    assert.equal(await session.client.shutdown({ timeoutMs: 2000 }), null);
    assert.equal(await session.exited, 0);
    assertExited();
    assert.equal(session.terminate(), false);
});
