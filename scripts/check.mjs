import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));

async function checkContributions() {
    const { validateCommits, validatePullRequest } = await import('./contributions.mjs');
    const { GITHUB_EVENT_NAME, GITHUB_EVENT_PATH } = process.env;
    if (GITHUB_EVENT_NAME === 'pull_request') {
        const { pull_request: pr } = JSON.parse(readFileSync(GITHUB_EVENT_PATH, 'utf8'));
        validatePullRequest(pr.title, pr.body);
        validateCommits(pr.base.sha, pr.head.sha);
    } else if (GITHUB_EVENT_NAME === 'push') {
        const { before, after, created } = JSON.parse(readFileSync(GITHUB_EVENT_PATH, 'utf8'));
        if (!created) validateCommits(before, after);
    } else if (!GITHUB_EVENT_NAME) {
        const refs = execFileSync('git', [
            'for-each-ref', '--format=%(refname)', 'refs/remotes/origin/master', 'refs/heads/master',
        ], { cwd: repoRoot, encoding: 'utf8' }).trim().split('\n');
        const base = refs.includes('refs/remotes/origin/master') ? 'refs/remotes/origin/master' : refs[0];
        if (base) validateCommits(base, 'HEAD');
    }
}

function run(command, ...args) {
    const { error, status } = spawnSync(command, args, { cwd: repoRoot, stdio: 'inherit' });
    if (error) throw error;
    if (status !== 0) process.exit(status ?? 1);
}

function checkStandards() {
    run(process.execPath, 'scripts/check-comments.mjs');
    run(process.execPath, 'scripts/check-arch.mjs');
    run('cargo', 'fmt', '--all', '--', '--check');
}

function checkQuality() {
    run(process.execPath, '--test', 'scripts/tests/contributions.test.mjs', 'scripts/tests/ci-changes.test.mjs');
    checkStandards();
    run(process.execPath, 'scripts/generate-protocol.mjs', '--check');
    run(process.execPath, 'sdk/node_modules/typescript/bin/tsc', '-p', 'sdk');
}

function checkClippy() {
    run('cargo', 'clippy', '--features', 'jarvix-transport/codegen', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings');
}

function checkPlatform() {
    checkClippy();
    run('cargo', 'test', '--workspace', '--locked');
    run(process.execPath, 'scripts/test-sdk.mjs');
}

const groups = {
    local: [checkContributions, checkStandards],
    full: [checkContributions, checkQuality, checkPlatform],
    contributions: [checkContributions],
    quality: [checkQuality],
    platform: [checkPlatform],
    clippy: [checkClippy],
};

try {
    const { values: { group } } = parseArgs({ options: { group: { type: 'string', default: 'local' } } });
    if (!Object.hasOwn(groups, group)) {
        throw new Error(`Unknown check group: ${group}. Expected ${Object.keys(groups).join(', ')}.`);
    }
    for (const check of groups[group]) await check();
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
