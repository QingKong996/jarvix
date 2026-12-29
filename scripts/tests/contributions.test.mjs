import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { validateCommits, validatePullRequest, validateTitle } from '../contributions.mjs';

const title = 'fix(cli): restore the cursor';
const feature = 'feat(cli): add a progress bar';
const template = readFileSync(new URL('../../.github/PULL_REQUEST_TEMPLATE.md', import.meta.url), 'utf8');
const body = `## Why
Users lose the cursor.
## What
Restore the cursor.
## How
Exit the app and check the cursor.
## Tests
None
## Performance
None
## Breaking Changes
None`;

test('commit and PR titles require an allowed type, scope and subject', () => {
    for (const invalid of ['fix: cursor', 'fix(): cursor', 'other(cli): cursor', 'fix(cli):  ', 'fix(cli): 恢复']) {
        assert.throws(() => validateTitle(invalid));
    }
    assert.deepEqual(validateTitle('feat(cli/api)!: change syntax'), { type: 'feat', breaking: true });
    validateTitle(title.repeat(100));
});

test('template comments are empty and Performance requires an explicit entry', () => {
    assert.throws(() => validatePullRequest(title, template), /Why/);
    const filled = template
        .replace('## Why', '## Why\nA bug.')
        .replace('## What', '## What\nA fix.')
        .replace('## How', '## How\nRun the app.');
    assert.throws(() => validatePullRequest(title, filled), /Performance/);
    validatePullRequest(title, filled.replace('## Performance', '## Performance\nNone'));
    for (const section of ['Why', 'What', 'How', 'Tests', 'Performance', 'Breaking Changes']) {
        const empty = body.replace(new RegExp(`## ${section}\\n[^\\n]+`), `## ${section}\n  <!-- hint --> \n`);
        assert.throws(() => validatePullRequest(title, empty), new RegExp(section));
    }
    for (const section of ['Why', 'What', 'How']) {
        const none = body.replace(new RegExp(`## ${section}\\n[^\\n]+`), `## ${section}\nNone`);
        assert.throws(() => validatePullRequest(title, none), new RegExp(section));
    }
});

test('perf PRs reject None in Performance', () => {
    const perf = 'perf(cli): speed up rendering long sessions';
    assert.throws(() => validatePullRequest(perf, body), /Performance/);
    const measured = body.replace(
        '## Performance\nNone',
        '## Performance\nRendering 1,000 lines took 12 ms before and 8 ms after.',
    );
    validatePullRequest(perf, measured);
});

test('sections can be reordered, use any heading level and omit screenshots', () => {
    const reordered = `###### Tests
None

### Performance
None

What
----
A fix.

#### How
Verify the cursor.
# Breaking Changes
None
### Why
A bug.`;
    validatePullRequest(title, reordered.replaceAll('\n', '\r\n'));
    assert.throws(() => validatePullRequest(title, '~~~md\n' + body + '\n~~~'), /Why/);
    assert.throws(() => validatePullRequest(title, body.replace('## What', '## Screenshots')), /What/);
});

test('only feature PRs require an issue reference in the rendered description', () => {
    validatePullRequest(title, body);
    for (const reference of ['Closes #123', 'GH-123', 'Refs org/repo#5', '[issue](https://github.com/org/repo/issues/1)']) {
        validatePullRequest(feature, reference + '\n\n' + body);
    }
    for (const invalid of ['', '<!-- #123 -->', '`#123`', '~~~\n#123\n~~~', 'item#123', 'https://github.com/org/repo/pull/4']) {
        assert.throws(() => validatePullRequest(feature, invalid + '\n\n' + body), /issue/);
    }
});

test('a breaking title and the migration section must agree in both directions', () => {
    const breaking = 'fix(cli)!: change the output format';
    const migration = body.replace(/None$/, 'Update the parser to read JSON.');
    validatePullRequest(title, body);
    validatePullRequest(breaking, migration);
    assert.throws(() => validatePullRequest(title, migration), /Breaking Changes/);
    assert.throws(() => validatePullRequest(breaking, body), /Breaking Changes/);
});

test('check the full PR range, excluding base history and generated merges', t => {
    const cwd = mkdtempSync(join(tmpdir(), 'jarvix-commits-'));
    t.after(() => rmSync(cwd, { recursive: true, force: true }));
    const git = (...args) => execFileSync('git', [
        '-c', 'user.name=Contributor', '-c', 'user.email=contributor@example.com', '-c', 'commit.gpgSign=false', ...args,
    ], { cwd, encoding: 'utf8' }).trim();
    git('init', '--quiet');
    const tree = git('mktree');
    const commit = (message, ...parents) => git('commit-tree', tree, '-m', message, ...parents.flatMap(id => ['-p', id]));
    const base = commit('old unscoped title');
    const left = commit(title, base);
    const right = commit(feature, base);
    const merged = commit("Merge branch 'topic'", left, right);
    validateCommits(base, merged, cwd);
    const invalid = commit('fix: missing scope', merged);
    const fakeMerge = commit("Merge branch 'fake'", invalid);
    const missingSubject = commit('docs(repo):\nfill in the body only', fakeMerge);
    const head = commit(title, missingSubject);
    assert.throws(() => validateCommits(base, head, cwd), error => {
        assert.match(error.message, new RegExp(invalid.slice(0, 7)));
        assert.match(error.message, new RegExp(fakeMerge.slice(0, 7)));
        assert.match(error.message, new RegExp(missingSubject.slice(0, 7)));
        return true;
    });
});
