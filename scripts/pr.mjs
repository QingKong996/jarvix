import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const conventionalTitle =
    /^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)(?:\([a-z0-9._/-]+\))?!?: [^\s].*$/;
const cjkPattern = /[\u3400-\u9fff]/;
const requiredBodySections = ['Why', 'What', 'How', 'Tests'];

const usage = `Usage: node scripts/pr.mjs [options]

Automate local checks, branch/commit, PR creation, CI wait, squash merge, and cleanup.

Options:
  --title <title>      Conventional Commit PR title in English
  --body <markdown>    PR body in English (must include Why, What, How, Tests)
  --body-file <path>   Read PR body from a file
  --branch <name>      Feature branch name (auto-derived from --title when on base branch)
  --base <branch>      Target base branch (default: master)
  --no-merge           Stop after CI passes without merging or cleaning up
  --skip-checks        Skip local node scripts/check.mjs preflight
  --dry-run            Validate inputs and print planned actions without mutating git/GitHub
  -h, --help           Show this help message`;

function runCapture(command, args, { input, allowFailure = false } = {}) {
    const result = spawnSync(command, args, {
        cwd: repoRoot,
        encoding: 'utf8',
        input,
    });
    if (result.error) {
        throw result.error;
    }
    if (result.status !== 0 && !allowFailure) {
        const detail = (result.stderr || result.stdout || '').trim();
        throw new Error(`${command} ${args.join(' ')} failed${detail ? `: ${detail}` : ''}`);
    }
    return result;
}

function runInherit(command, args, { input } = {}) {
    const result = spawnSync(command, args, {
        cwd: repoRoot,
        stdio: input === undefined ? 'inherit' : ['pipe', 'inherit', 'inherit'],
        input,
    });
    if (result.error) {
        throw result.error;
    }
    if (result.status !== 0) {
        throw new Error(`${command} ${args.join(' ')} exited with code ${result.status ?? 1}`);
    }
}

function git(args, options) {
    return runCapture('git', args, options).stdout.trim();
}

function ghJson(args) {
    const stdout = runCapture('gh', args).stdout.trim();
    return stdout ? JSON.parse(stdout) : null;
}

function deriveBranchName(title) {
    const match = title.match(/^([a-z]+)(?:\([^)]+\))?!?: (.+)$/);
    const type = match ? match[1] : 'chore';
    const raw = match ? match[2] : title;
    const slug = raw
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-+|-+$/g, '')
        .slice(0, 48)
        .replace(/-+$/g, '');
    return `${type}/${slug || 'changes'}`;
}

function validateTitle(title) {
    if (!title || !conventionalTitle.test(title)) {
        throw new Error(
            `PR title must follow Conventional Commits (e.g. "feat(cli): add markdown support"), got: ${JSON.stringify(title)}`,
        );
    }
    if (cjkPattern.test(title)) {
        throw new Error('PR title must be written in English.');
    }
}

function validateBody(body) {
    if (!body || !body.trim()) {
        throw new Error('PR body is required (--body or --body-file).');
    }
    if (cjkPattern.test(body)) {
        throw new Error('PR body must be written in English.');
    }
    for (const section of requiredBodySections) {
        const pattern = new RegExp(`^#{1,3}\\s+${section}\\b`, 'im');
        if (!pattern.test(body)) {
            throw new Error(`PR body must include a "## ${section}" section.`);
        }
    }
}

function findPrByState(branch, base, state) {
    const list = ghJson([
        'pr', 'list',
        '--head', branch,
        '--base', base,
        '--state', state,
        '--limit', '1',
        '--json', 'number,url,title,body,headRefOid',
    ]);
    return list && list.length > 0 ? list[0] : null;
}

async function waitForChecks(prNumber, headSha) {
    console.log(`\n==> Waiting for CI checks on PR #${prNumber} (${headSha.slice(0, 7)})...`);
    const deadline = Date.now() + 90_000;
    while (Date.now() < deadline) {
        const view = ghJson(['pr', 'view', String(prNumber), '--json', 'headRefOid,statusCheckRollup']);
        if (view?.headRefOid === headSha && Array.isArray(view.statusCheckRollup) && view.statusCheckRollup.length > 0) {
            break;
        }
        await sleep(3_000);
    }
    runInherit('gh', ['pr', 'checks', String(prNumber), '--watch', '--interval', '5']);
}

function branchExistsLocal(name) {
    return runCapture('git', ['show-ref', '--verify', '--quiet', `refs/heads/${name}`], {
        allowFailure: true,
    }).status === 0;
}

function branchExistsRemote(name) {
    return git(['ls-remote', '--heads', 'origin', name]).length > 0;
}

function cleanupAfterMerge(prNumber, branch, base) {
    console.log(`\n==> Cleaning up branch ${branch} and syncing ${base}...`);
    const pr = ghJson(['pr', 'view', String(prNumber), '--json', 'state']);
    if (!pr || pr.state !== 'MERGED') {
        throw new Error(`PR #${prNumber} is not merged (state: ${pr?.state ?? 'unknown'}); skipping cleanup.`);
    }

    if (branch !== base && branchExistsRemote(branch)) {
        runInherit('git', ['push', 'origin', '--delete', branch]);
    }
    runInherit('git', ['fetch', 'origin', '--prune']);
    if (git(['branch', '--show-current']) !== base) {
        runInherit('git', ['checkout', base]);
    }
    runInherit('git', ['merge', '--ff-only', `origin/${base}`]);

    if (branch !== base && branchExistsLocal(branch)) {
        runInherit('git', ['branch', '-D', branch]);
    }

    const version = execFileSync(process.execPath, ['scripts/version.mjs'], {
        cwd: repoRoot,
        encoding: 'utf8',
    }).trim();
    console.log(`\nDone. Merged PR #${prNumber} into ${base} (current version: ${version}).`);
}

async function main() {
    const { values } = parseArgs({
        options: {
            title: { type: 'string' },
            body: { type: 'string' },
            'body-file': { type: 'string' },
            branch: { type: 'string' },
            base: { type: 'string', default: 'master' },
            'no-merge': { type: 'boolean', default: false },
            'skip-checks': { type: 'boolean', default: false },
            'dry-run': { type: 'boolean', default: false },
            help: { type: 'boolean', short: 'h', default: false },
        },
    });

    if (values.help) {
        console.log(usage);
        return;
    }
    if (values.body !== undefined && values['body-file'] !== undefined) {
        throw new Error('Specify either --body or --body-file, not both.');
    }

    const base = values.base;
    const dryRun = values['dry-run'];
    const currentBranch = git(['branch', '--show-current']);
    if (!currentBranch) {
        throw new Error('Detached HEAD is not supported. Checkout a branch first.');
    }

    const dirty = git(['status', '--porcelain']).length > 0;
    const explicitBody =
        values['body-file'] !== undefined
            ? readFileSync(values['body-file'], 'utf8')
            : values.body;

    if (values.title !== undefined) {
        validateTitle(values.title);
    }
    if (explicitBody !== undefined) {
        validateBody(explicitBody);
    }

    let targetBranch = currentBranch;
    if (currentBranch === base) {
        if (!dirty && !values.branch) {
            throw new Error(`Currently on ${base} with no uncommitted changes.`);
        }
        targetBranch = values.branch || (values.title ? deriveBranchName(values.title) : '');
        if (!targetBranch) {
            throw new Error(`On ${base}: pass --title (to auto-name branch) or --branch <name>.`);
        }
        if (targetBranch === base) {
            throw new Error(`Feature branch must not be ${base}.`);
        }
        runCapture('git', ['check-ref-format', '--branch', targetBranch]);
        if (!values.branch && branchExistsLocal(targetBranch)) {
            throw new Error(
                `Auto-derived branch "${targetBranch}" already exists locally; pass --branch <name> explicitly.`,
            );
        }
    } else if (values.branch && values.branch !== currentBranch) {
        throw new Error(
            `Already on branch "${currentBranch}", which differs from --branch "${values.branch}".`,
        );
    }

    if (!dryRun) {
        runCapture('gh', ['auth', 'status']);
    }

    const existingPr =
        targetBranch === currentBranch && (!dryRun || values.title === undefined || explicitBody === undefined)
            ? findPrByState(targetBranch, base, 'open')
            : null;
    if (!existingPr && !dirty && currentBranch !== base) {
        const mergedPr = findPrByState(currentBranch, base, 'merged');
        if (mergedPr && mergedPr.headRefOid === git(['rev-parse', 'HEAD'])) {
            if (dryRun) {
                console.log(`[dry-run] PR #${mergedPr.number} is already merged; would clean up ${currentBranch} and sync ${base}.`);
                return;
            }
            cleanupAfterMerge(mergedPr.number, currentBranch, base);
            return;
        }
    }
    const title =
        values.title ??
        existingPr?.title ??
        (!dirty && currentBranch !== base ? git(['log', '-1', '--format=%s']) : undefined);
    validateTitle(title);

    const body = explicitBody ?? existingPr?.body;
    if (!existingPr || explicitBody !== undefined) {
        validateBody(body);
    }

    if (dryRun) {
        console.log('[dry-run] Plan:');
        if (!values['skip-checks']) {
            console.log('  1. Run node scripts/check.mjs');
        }
        if (currentBranch === base) {
            const action = branchExistsLocal(targetBranch) ? 'Checkout' : 'Create and checkout';
            console.log(`  2. ${action} branch ${targetBranch}`);
        }
        if (dirty) {
            console.log(`  3. Stage all changes and commit: ${title}`);
        }
        console.log(`  4. Push origin/${targetBranch}`);
        console.log(
            existingPr
                ? `  5. Reuse PR #${existingPr.number} (${existingPr.url})`
                : `  5. Create PR -> ${base}: ${title}`,
        );
        console.log('  6. Wait for GitHub Actions CI checks to pass');
        if (!values['no-merge']) {
            console.log(`  7. Squash merge into ${base} with subject "${title}"`);
            console.log(`  8. Delete remote/local ${targetBranch} and fast-forward ${base}`);
        }
        return;
    }

    if (!values['skip-checks']) {
        console.log('==> Running local checks (node scripts/check.mjs)...');
        runInherit(process.execPath, ['scripts/check.mjs']);
    }

    if (currentBranch === base) {
        if (branchExistsLocal(targetBranch)) {
            runInherit('git', ['checkout', targetBranch]);
        } else {
            runInherit('git', ['checkout', '-b', targetBranch]);
        }
    }

    if (git(['status', '--porcelain']).length > 0) {
        console.log(`\n==> Committing changes on ${targetBranch}...`);
        runInherit('git', ['add', '-A']);
        runInherit('git', ['commit', '-m', title]);
    }

    runInherit('git', ['fetch', 'origin', base]);
    const ahead = Number(git(['rev-list', '--count', `origin/${base}..HEAD`]));
    if (!ahead) {
        throw new Error(`Branch ${targetBranch} has no commits ahead of origin/${base}.`);
    }

    console.log(`\n==> Pushing ${targetBranch} to origin...`);
    runInherit('git', ['push', '-u', 'origin', targetBranch]);
    const headSha = git(['rev-parse', 'HEAD']);

    let pr = findPrByState(targetBranch, base, 'open');
    if (pr) {
        console.log(`\n==> Reusing open PR #${pr.number}: ${pr.url}`);
        if (values.title !== undefined || explicitBody !== undefined) {
            const editArgs = ['pr', 'edit', String(pr.number)];
            if (values.title !== undefined) {
                editArgs.push('--title', title);
            }
            if (explicitBody !== undefined) {
                editArgs.push('--body-file', '-');
            }
            runInherit('gh', editArgs, { input: explicitBody });
        }
    } else {
        console.log(`\n==> Creating PR against ${base}...`);
        const url = runCapture(
            'gh',
            ['pr', 'create', '--base', base, '--head', targetBranch, '--title', title, '--body-file', '-'],
            { input: body },
        ).stdout.trim();
        console.log(url);
        pr = findPrByState(targetBranch, base, 'open');
        if (!pr) {
            throw new Error('PR was created but could not be queried back.');
        }
    }

    await waitForChecks(pr.number, headSha);

    if (values['no-merge']) {
        console.log(`\nCI passed for PR #${pr.number}: ${pr.url}`);
        return;
    }

    console.log(`\n==> Squash merging PR #${pr.number}...`);
    runInherit('gh', ['pr', 'merge', String(pr.number), '--squash', '--subject', title]);

    cleanupAfterMerge(pr.number, targetBranch, base);
}

main().catch((error) => {
    console.error(`Error: ${error.message}`);
    process.exitCode = 1;
});
