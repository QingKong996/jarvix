import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fixture, startClient, finishReply, nextEvent } from './fixtures.mjs';

const executionTools = ['exec_command', 'write_stdin', 'apply_patch'];

test('delegation and normal projects share a workspace and settings but isolate history', { timeout: 30000 }, async t => {
    const requests = [];
    const options = await fixture(t, (messages, send, res, model, tools) => {
        requests.push({ messages: JSON.stringify(messages), tools: tools.map(tool => tool.function.name) });
        finishReply(send, res, 'answered directly');
    });
    const home = options.env.JARVIX_HOME;
    const skill = join(home, 'skills', 'shared');
    mkdirSync(skill, { recursive: true });
    writeFileSync(join(skill, 'SKILL.md'), '---\nname: shared\ndescription: Shared skill\n---\nRead the project.\n');
    writeFileSync(join(home, 'AGENTS.md'), 'shared-instruction-marker');
    const delegation = { ...options, mode: 'delegation' };
    const normalDir = (await startClient({ ...options, directory: true })).client;
    const teamDir = (await startClient({ ...delegation, directory: true })).client;
    const normal = await normalDir.createProject({ path: options.cwd, name: 'Normal' });
    assert.deepEqual(await teamDir.listProjects(), []);
    const team = await teamDir.createProject({ path: options.cwd, name: 'Team' });
    assert.notEqual(normal.id, team.id);
    assert.equal((await normalDir.listProjects())[0].name, 'Normal');
    await assert.rejects(teamDir.getProject({ projectId: normal.id }));
    const first = await startClient({ ...options, model: 'mock::test' });
    const second = await startClient({ ...delegation, projectId: team.id, model: 'mock::test' });
    assert.equal(first.info.projectId, normal.id);
    assert.equal(second.info.projectId, team.id);
    for (const { client } of [first, second]) {
        assert.ok((await client.listSkills()).some(entry => entry.name === 'shared'));
        const idle = nextEvent(client, 'state/idle');
        await client.sendMessage({ text: 'Answer directly', images: [] });
        assert.equal((await idle).status, 'completed');
        assert.deepEqual(await client.listSubagents(), []);
        const request = requests.at(-1);
        assert.match(request.messages, /shared-instruction-marker/);
        for (const name of executionTools) {
            assert.equal(request.tools.includes(name), client === first.client, name);
        }
        assert.ok(request.tools.includes('ask_user'));
        assert.ok(request.tools.includes('spawn_subagent'));
    }
    assert.doesNotMatch(requests[0].messages, /Delegation mode/);
    assert.match(requests[1].messages, /Delegation mode/);
    const source = { sessionId: second.info.sessionId };
    assert.ok(existsSync(join(home, 'sessions', first.info.sessionId + '.jsonl')));
    const data = join(home, 'delegation');
    assert.ok(existsSync(join(data, 'sessions', source.sessionId + '.jsonl')));
    assert.ok(existsSync(join(data, 'checkpoints', team.id + '.git')));
    assert.equal(existsSync(join(home, 'checkpoints', team.id + '.git')), false);
    await assert.rejects(second.client.forkSession({ projectId: normal.id }));
    const fork = await second.client.forkSession({});
    assert.ok((await second.client.listSessions()).some(item => item.parentSessionId === source.sessionId));
    await second.client.archiveSession(source);
    assert.ok(existsSync(join(data, 'archive', source.sessionId + '.jsonl')));
    await assert.rejects(first.client.restoreSession(source));
    await second.client.restoreSession(source);
    await assert.rejects(first.client.resumeSession(source));
    await second.client.resumeSession({ sessionId: source.sessionId.slice(0, 12) });
    const page = { limit: 10, offset: 0, archived: false };
    assert.deepEqual((await normalDir.projectSessions({ ...page, projectId: normal.id })).map(s => s.sessionId),
        [first.info.sessionId]);
    const sessions = await teamDir.projectSessions({ ...page, projectId: team.id });
    assert.deepEqual(sessions.map(s => s.sessionId).sort(), [source.sessionId, fork.sessionId].sort());
});

test('delegation rejects direct execution calls from a coordinator even after resume', { timeout: 30000 }, async t => {
    const options = await fixture(t, (messages, send, res, model, tools) => {
        if (messages.at(-1).role === 'tool') return finishReply(send, res, 'done');
        if (JSON.stringify(messages.at(-1)).includes('warm up')) return finishReply(send, res, 'ready');
        assert.deepEqual(tools.map(tool => tool.function.name).sort(), [
            'ask_user', 'kill_subagent', 'list_agent_models', 'list_subagents', 'send_message',
            'spawn_subagent', 'view_image', 'wait_subagent', 'whiteboard_append', 'whiteboard_patch',
            'whiteboard_read',
        ]);
        send({ tool_calls: executionTools.map((name, index) => ({
            index, id: 'call_' + name, type: 'function', function: { name, arguments: '{}' },
        })) });
        send({}, 'tool_calls');
        res.end('data: [DONE]\n\n');
    });
    const delegation = { ...options, mode: 'delegation', model: 'mock::test' };
    const first = await startClient(delegation);
    await first.client.saveModelDetail({
        providerId: 'mock', originalModelId: 'test', modelId: 'test', inputModalities: ['text', 'image'],
    });
    const ready = nextEvent(first.client, 'state/idle');
    await first.client.sendMessage({ text: 'warm up', images: [] });
    assert.equal((await ready).status, 'completed');
    await first.client.shutdown();
    assert.equal(await first.exited, 0);
    const { client } = await startClient(delegation);
    await client.resumeSession({ sessionId: first.info.sessionId });
    const idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'Try the workspace tools', images: [] });
    assert.equal((await idle).status, 'completed');
    const results = (await client.snapshot()).history.filter(message => message.role === 'toolResult');
    assert.equal(results.length, executionTools.length);
    for (const [index, name] of executionTools.entries()) {
        assert.equal(results[index].isError, true);
        assert.equal(results[index].content[0].text, 'unknown tool: ' + name);
    }
});

test('delegation scopes the coordinator prompt, worker sessions and shared whiteboard', { timeout: 30000 }, async t => {
    let spawned = false;
    let noted = false;
    const intervened = Promise.withResolvers();
    const options = await fixture(t, (messages, send, res, model, tools) => {
        const system = JSON.stringify(messages.filter(message => message.role === 'system'));
        const worker = system.includes('You are subagent');
        assert.equal(system.includes('Delegation mode'), !worker);
        assert.ok(tools.some(tool => tool.function.name === 'spawn_subagent'));
        assert.ok(tools.some(tool => tool.function.name === 'wait_subagent'));
        for (const name of executionTools) {
            assert.equal(tools.some(tool => tool.function.name === name), worker, name);
        }
        function invoke(name, args) {
            send({ tool_calls: [{
                index: 0, id: 'call_' + name, type: 'function',
                function: { name, arguments: JSON.stringify(args) },
            }] });
            send({}, 'tool_calls');
            res.end('data: [DONE]\n\n');
        }
        if (!worker && !spawned) {
            spawned = true;
            return invoke('spawn_subagent', { task: 'Read the project', model: 'mock::test' });
        }
        if (worker && !noted) {
            noted = true;
            return invoke('whiteboard_append', { content: 'worker finding' });
        }
        if (worker && JSON.stringify(messages.at(-1)).includes('human correction')) intervened.resolve();
        finishReply(send, res, worker ? 'worker reply' : 'reviewed');
    });
    const { client, info } = await startClient({ ...options, mode: 'delegation', model: 'mock::test' });
    const idle = nextEvent(client, 'state/idle');
    await client.sendMessage({ text: 'Delegate this review', images: [] });
    assert.equal((await idle).status, 'completed');
    const [worker] = await client.listSubagents();
    assert.equal(worker.parentAgentId, 'main');
    assert.equal(worker.depth, 2);
    const home = options.env.JARVIX_HOME;
    const data = join(home, 'delegation');
    const file = info.sessionId + '--' + worker.agentId + '.jsonl';
    assert.ok(existsSync(join(data, 'sessions', file)));
    assert.equal(existsSync(join(home, 'sessions', file)), false);
    assert.match(readFileSync(join(data, 'whiteboards', info.sessionId + '.md'), 'utf8'), /worker finding/);
    await client.openBtw();
    assert.ok(existsSync(join(data, 'btw', info.sessionId + '.json')));
    await client.sendToSubagent({ agentId: worker.agentId, text: 'human correction', images: [] });
    await intervened.promise;
});

test('directory operations need no session and runtimes share leases across processes', { timeout: 30000 }, async t => {
    const options = await fixture(t, (_, send, res) => finishReply(send, res, 'done'));
    const home = options.env.JARVIX_HOME;
    const { client: directory } = await startClient({ ...options, cwd: home, directory: true });
    assert.deepEqual(await directory.listProjects(), []);
    const project = await directory.createProject({ path: options.cwd, name: 'Source' });
    const projectId = project.id;
    const extra = join(home, 'extra');
    const second = join(home, 'second');
    mkdirSync(extra);
    mkdirSync(second);
    const target = await directory.createProject({ path: second });
    const attached = await directory.addWorkspace({ projectId, path: extra });
    const workspaceId = attached.workspaces[1].id;
    await assert.rejects(directory.addWorkspace({ projectId: target.id, path: extra }));
    await directory.removeWorkspace({ projectId, workspaceId });
    const added = await directory.addWorkspace({ projectId, path: extra });
    assert.notEqual(added.workspaces[1].id, workspaceId);
    const page = { projectId, limit: 5, offset: 0, archived: false };
    assert.deepEqual(await directory.projectSessions(page), []);
    assert.equal(existsSync(join(home, 'sessions')), false);
    const first = await startClient({ ...options, cwd: extra, model: 'mock::test' });
    const sessionId = first.info.sessionId;
    assert.equal(first.info.projectId, projectId);
    assert.equal(first.info.cwd, project.workspaces[0].path);
    assert.deepEqual(await directory.projectSessions(page), []);
    const idle = nextEvent(first.client, 'state/idle');
    let source;
    first.client.on('turn/started', (_, _seq, identity) => { source = identity; });
    await first.client.sendMessage({ text: 'hello', images: [] });
    await idle;
    assert.deepEqual(source, { projectId, sessionId });
    assert.equal((await directory.projectSessions(page))[0].sessionId, sessionId);
    const other = await startClient({ ...options, cwd: second, projectId: target.id });
    await assert.rejects(other.client.resumeSession({ sessionId }), /busy/);
    await assert.rejects(other.client.archiveSession({ sessionId }));
    await first.client.shutdown();
    await first.exited;
    renameSync(options.cwd, join(home, 'moved'));
    const file = join(home, 'sessions', sessionId + '.jsonl');
    const original = readFileSync(file);
    await other.client.resumeSession({ sessionId });
    assert.ok((await other.client.snapshot()).readOnlyReason);
    await assert.rejects(other.client.sendMessage({ text: 'blocked', images: [] }));
    await assert.rejects(other.client.setGoal({ text: 'blocked' }));
    await assert.rejects(other.client.pauseGoal());
    await assert.rejects(other.client.clearGoal());
    await other.client.listCheckpoints();
    assert.deepEqual(readFileSync(file), original);
    await other.client.forkSession({ projectId: target.id });
    assert.equal((await other.client.snapshot()).projectId, target.id);
    await directory.repointPrimary({ projectId, path: join(home, 'moved') });
    await other.client.resumeSession({ sessionId });
    const restored = await other.client.snapshot();
    assert.equal(restored.readOnlyReason, null);
    assert.equal(restored.roots.length, 2);
    writeFileSync(join(extra, 'added.txt'), 'extra');
    const [cp] = await other.client.listCheckpoints();
    assert.equal(cp.included.length, 2);
    assert.equal(cp.diff.added, 1);
    await other.client.shutdown();
    await directory.shutdown();
});
