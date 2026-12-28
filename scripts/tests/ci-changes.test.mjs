import assert from 'node:assert/strict';
import { test } from 'node:test';
import { diffRange, docsOnly } from '../ci-changes.mjs';

test('only root Markdown, documentation, licenses, security policies and the PR template can skip checks', () => {
    assert.equal(docsOnly([
        'README.md', 'CONTRIBUTING.zh-CN.md', 'AGENTS.md', 'CLAUDE.md',
        'docs/index.md', 'docs/guide/getting started.mdx', 'docs/guide/使用.md',
        '.github/PULL_REQUEST_TEMPLATE.md', '.github/SECURITY.md', '.github/SECURITY.zh-CN.md',
        'LICENSE', 'THIRD_PARTY_LICENSES',
    ]), true);
    for (const path of [
        'crates/example/src/lib.rs', 'sdk/example.md', 'sdk/package-lock.json', 'scripts/check.mjs',
        'docs/example.js', 'docs/assets/icon.png', 'README.mdx', 'Cargo.lock', '.github/workflows/ci.yml',
    ]) {
        assert.equal(docsOnly(['README.md', path]), false, path);
    }
});

test('deletions and both sides of a rename must be documentation', () => {
    assert.equal(docsOnly(['docs/removed.md']), true);
    assert.equal(docsOnly(['removed.rs']), false);
    assert.equal(docsOnly(['old.md', 'docs/new.md']), true);
    assert.equal(docsOnly(['old.rs', 'docs/new.md']), false);
    assert.equal(docsOnly(['old.md', 'new.rs']), false);
});

test('compare the whole PR from its merge base and the exact push endpoints', () => {
    const event = {
        pull_request: { base: { sha: 'base' }, head: { sha: 'head' } },
        before: 'before', after: 'after',
    };
    assert.equal(diffRange('pull_request', event), 'base...head');
    assert.equal(diffRange('push', event), 'before..after');
});

test('an empty diff or missing range requires all checks', () => {
    assert.equal(docsOnly([]), false);
    assert.equal(diffRange('push', { before: 'before', after: 'after', created: true }), null);
    assert.equal(diffRange('push', { after: 'after' }), null);
    assert.equal(diffRange('pull_request', { pull_request: { head: { sha: 'head' } } }), null);
    assert.equal(diffRange('workflow_dispatch', {}), null);
});
