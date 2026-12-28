import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { validateCommits, validatePullRequest } from './contributions.mjs';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));

function checkContributions() {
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

try {
    checkContributions();
} catch (error) {
    console.error(error.message);
    process.exit(1);
}

const checks = [
    [process.execPath, ['--test', 'scripts/tests/contributions.test.mjs']],
    [process.execPath, ['scripts/check-comments.mjs']],
    [process.execPath, ['scripts/check-arch.mjs']],
    ['cargo', ['fmt', '--all', '--', '--check']],
    [process.execPath, ['scripts/generate-protocol.mjs', '--check']],
    [process.execPath, ['sdk/node_modules/typescript/bin/tsc', '-p', 'sdk']],
    ['cargo', ['clippy', '--features', 'jarvix-transport/codegen', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings']],
    ['cargo', ['test', '--workspace', '--locked']],
    [process.execPath, ['scripts/test-sdk.mjs']],
];

for (const [command, args] of checks) {
    const { error, status } = spawnSync(command, args, { cwd: repoRoot, stdio: 'inherit' });
    if (error) {
        throw error;
    }
    if (status !== 0) {
        process.exitCode = status ?? 1;
        break;
    }
}
