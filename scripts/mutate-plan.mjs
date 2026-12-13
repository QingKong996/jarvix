import { spawnSync } from 'node:child_process';
import {
    appendFileSync,
    existsSync,
    mkdirSync,
    readFileSync,
    rmSync,
} from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const outcomeFiles = ['caught.txt', 'missed.txt', 'timeout.txt', 'unviable.txt'];
const hexShaRegex = /^[0-9a-f]{40}$/i;

function normalizeRelPath(filePath) {
    return filePath.replaceAll('\\', '/');
}

function isTestFile(relPath) {
    const posix = normalizeRelPath(relPath);
    return (
        /(?:^|\/)(?:.*_)?tests\.rs$/.test(posix) ||
        /(?:^|\/)tests\/.*\.rs$/.test(posix)
    );
}

function isInvalidatingConfig(relPath) {
    const posix = normalizeRelPath(relPath);
    return (
        /(?:^|\/)(?:Cargo\.toml|Cargo\.lock|mutants\.toml)$/.test(posix) ||
        /^\.cargo\//.test(posix) ||
        posix === '.config/mutants.toml'
    );
}

function extractFilePath(mutantLine) {
    const match = mutantLine.match(/^([^:]+\.rs):/);
    return match ? normalizeRelPath(match[1]) : 'unknown';
}

function readNonEmptyLines(filePath) {
    if (!existsSync(filePath)) {
        return [];
    }
    return readFileSync(filePath, 'utf8')
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
}

function runCapture(command, args, { allowFailure = false, env } = {}) {
    const result = spawnSync(command, args, {
        cwd: repoRoot,
        encoding: 'utf8',
        env: env ? { ...process.env, ...env } : process.env,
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

function maskRustCommentsAndStrings(src) {
    const out = [];
    const n = src.length;
    let i = 0;
    while (i < n) {
        const ch = src[i];
        if (ch === '/' && src[i + 1] === '/') {
            while (i < n && src[i] !== '\n') {
                out.push(' ');
                i++;
            }
            continue;
        }
        if (ch === '/' && src[i + 1] === '*') {
            let depth = 1;
            out.push(' ', ' ');
            i += 2;
            while (i < n && depth > 0) {
                if (src[i] === '/' && src[i + 1] === '*') {
                    depth++;
                    out.push(' ', ' ');
                    i += 2;
                } else if (src[i] === '*' && src[i + 1] === '/') {
                    depth--;
                    out.push(' ', ' ');
                    i += 2;
                } else {
                    out.push(src[i] === '\n' ? '\n' : ' ');
                    i++;
                }
            }
            continue;
        }
        if (ch === '"') {
            out.push(' ');
            i++;
            while (i < n) {
                if (src[i] === '\\' && i + 1 < n) {
                    out.push(' ', src[i + 1] === '\n' ? '\n' : ' ');
                    i += 2;
                    continue;
                }
                const end = src[i] === '"';
                out.push(src[i] === '\n' ? '\n' : ' ');
                i++;
                if (end) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
        i++;
    }
    return out.join('');
}

function findUseStatementLines(src) {
    const masked = maskRustCommentsAndStrings(src);
    const useLines = new Set();
    const regex = /\buse\s+[^;]+;/g;
    let match;
    while ((match = regex.exec(masked)) !== null) {
        const startLine = masked.slice(0, match.index).split('\n').length;
        const spanLines = match[0].split('\n').length;
        for (let line = startLine; line < startLine + spanLines; line++) {
            useLines.add(line);
        }
    }
    return useLines;
}

function extractIdentifiers(text) {
    return text.match(/[A-Za-z_][A-Za-z0-9_]*/g) ?? [];
}

function testFileDiffWeakensTests(beforeSha, headSha, relPath) {
    const diffOut = runCapture('git', [
        'diff',
        '--no-ext-diff',
        '--unified=0',
        `${beforeSha}..${headSha}`,
        '--',
        relPath,
    ]).stdout;
    if (!diffOut.trim()) {
        return false;
    }

    const beforeContent = runCapture('git', ['show', `${beforeSha}:${relPath}`]).stdout;
    const useLines = findUseStatementLines(beforeContent);

    const hunks = [];
    let current = null;
    for (const rawLine of diffOut.split(/\r?\n/)) {
        const header = rawLine.match(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/);
        if (header) {
            current = {
                oldLine: Number.parseInt(header[1], 10),
                removed: [],
                added: [],
            };
            hunks.push(current);
            continue;
        }
        if (!current) {
            continue;
        }
        if (rawLine.startsWith('-') && !rawLine.startsWith('---')) {
            current.removed.push({ lineNo: current.oldLine, text: rawLine.slice(1) });
            current.oldLine += 1;
        } else if (rawLine.startsWith('+') && !rawLine.startsWith('+++')) {
            current.added.push(rawLine.slice(1));
        }
    }

    for (const hunk of hunks) {
        if (hunk.added.some((line) => /#\[\s*ignore\b/.test(line))) {
            return true;
        }
        const addedTrimmed = new Set(hunk.added.map((line) => line.trim()).filter(Boolean));
        const addedIdents = new Set(hunk.added.flatMap(extractIdentifiers));
        for (const item of hunk.removed) {
            const trimmed = item.text.trim();
            if (!trimmed || trimmed.startsWith('//') || addedTrimmed.has(trimmed)) {
                continue;
            }
            if (useLines.has(item.lineNo)) {
                const removedIdents = extractIdentifiers(trimmed);
                if (removedIdents.every((ident) => addedIdents.has(ident))) {
                    continue;
                }
            }
            return true;
        }
    }
    return false;
}

async function githubJson(path, token) {
    const response = await fetch(`https://api.github.com${path}`, {
        headers: {
            Accept: 'application/vnd.github+json',
            Authorization: `Bearer ${token}`,
            'X-GitHub-Api-Version': '2022-11-28',
            'User-Agent': 'jarvix-mutate-plan',
        },
    });
    if (!response.ok) {
        throw new Error(`GitHub API ${path} returned HTTP ${response.status}`);
    }
    return response.json();
}

async function findPriorReportRun(repo, beforeSha, currentRunId, token) {
    const runsData = await githubJson(
        `/repos/${repo}/actions/workflows/ci.yml/runs?head_sha=${encodeURIComponent(beforeSha)}&event=pull_request&per_page=10`,
        token,
    );
    const candidates = (runsData.workflow_runs ?? []).filter(
        (run) => run.status === 'completed' && String(run.id) !== String(currentRunId ?? ''),
    );

    for (const run of candidates) {
        const jobsData = await githubJson(
            `/repos/${repo}/actions/runs/${run.id}/jobs?per_page=100`,
            token,
        );
        const jobs = jobsData.jobs ?? [];
        const planJob = jobs.find((job) => job.name === 'Plan Diff Mutants');
        const mergeJob = jobs.find((job) => job.name === 'Mutants');
        const shardJobs = jobs.filter((job) => job.name.startsWith('Mutants Shard '));
        const shardsClean = shardJobs.every((job) => job.conclusion === 'success');
        const mergeClean =
            mergeJob && (mergeJob.conclusion === 'success' || mergeJob.conclusion === 'failure');
        if (!planJob || planJob.conclusion !== 'success' || !shardsClean || !mergeClean) {
            continue;
        }

        const artifactsData = await githubJson(
            `/repos/${repo}/actions/runs/${run.id}/artifacts?per_page=100`,
            token,
        );
        const reportArtifact = (artifactsData.artifacts ?? []).find(
            (artifact) => artifact.name === 'mutants-report' && !artifact.expired,
        );
        if (reportArtifact) {
            return String(run.id);
        }
    }
    return null;
}

async function tryPlanIncremental({ eventAction, beforeSha, headSha, repo, currentRunId, token }) {
    if (eventAction !== 'synchronize') {
        return { incremental: false, reason: `PR event action is "${eventAction || 'unknown'}"` };
    }
    if (
        !hexShaRegex.test(beforeSha ?? '') ||
        /^0+$/.test(beforeSha) ||
        !hexShaRegex.test(headSha ?? '') ||
        beforeSha === headSha
    ) {
        return { incremental: false, reason: 'missing or identical before/head commit SHA' };
    }
    if (!repo || !token) {
        return { incremental: false, reason: 'missing GITHUB_REPOSITORY or GitHub token' };
    }

    const hasBefore =
        runCapture('git', ['cat-file', '-e', `${beforeSha}^{commit}`], { allowFailure: true })
            .status === 0;
    const hasHead =
        runCapture('git', ['cat-file', '-e', `${headSha}^{commit}`], { allowFailure: true })
            .status === 0;
    if (!hasBefore || !hasHead) {
        return { incremental: false, reason: 'before or head commit not present in local git history' };
    }
    const isAncestor =
        runCapture('git', ['merge-base', '--is-ancestor', beforeSha, headSha], {
            allowFailure: true,
        }).status === 0;
    if (!isAncestor) {
        return { incremental: false, reason: 'branch was force-pushed or rewritten' };
    }

    const nameStatus = runCapture('git', [
        'diff',
        '--name-status',
        '--no-renames',
        `${beforeSha}..${headSha}`,
    ]).stdout;
    const changedProdRs = new Set();
    const modifiedTestRs = [];

    for (const rawLine of nameStatus.split(/\r?\n/)) {
        const trimmed = rawLine.trim();
        if (!trimmed) {
            continue;
        }
        const [status, ...rest] = trimmed.split('\t');
        const relPath = normalizeRelPath(rest.join('\t'));
        if (!relPath) {
            continue;
        }
        if (isInvalidatingConfig(relPath)) {
            return { incremental: false, reason: `config file changed (${relPath})` };
        }
        if (!relPath.endsWith('.rs')) {
            continue;
        }
        if (isTestFile(relPath)) {
            if (status === 'D') {
                return { incremental: false, reason: `test file deleted (${relPath})` };
            }
            if (status !== 'A') {
                modifiedTestRs.push(relPath);
            }
        } else {
            changedProdRs.add(relPath);
        }
    }

    for (const testFile of modifiedTestRs) {
        if (testFileDiffWeakensTests(beforeSha, headSha, testFile)) {
            return {
                incremental: false,
                reason: `existing test lines were removed or edited (${testFile})`,
            };
        }
    }

    let previousRunId;
    try {
        previousRunId = await findPriorReportRun(repo, beforeSha, currentRunId, token);
    } catch (error) {
        return { incremental: false, reason: `failed to query prior CI run (${error.message})` };
    }
    if (!previousRunId) {
        return { incremental: false, reason: `no completed prior mutants-report for ${beforeSha.slice(0, 7)}` };
    }

    const prevDir = resolve(repoRoot, 'target', 'mutants-prev-plan');
    rmSync(prevDir, { recursive: true, force: true });
    mkdirSync(prevDir, { recursive: true });
    const download = runCapture(
        'gh',
        ['run', 'download', previousRunId, '--repo', repo, '--name', 'mutants-report', '--dir', prevDir],
        { allowFailure: true, env: { GH_TOKEN: token } },
    );
    if (download.status !== 0) {
        return {
            incremental: false,
            reason: `failed to download prior mutants-report from run ${previousRunId}`,
        };
    }

    const hasOutcomeFile = outcomeFiles.some((name) => existsSync(join(prevDir, name)));
    if (!hasOutcomeFile) {
        return {
            incremental: false,
            reason: `prior mutants-report from run ${previousRunId} contains no outcome files`,
        };
    }

    const dirtySet = new Set(changedProdRs);
    for (const name of ['missed.txt', 'timeout.txt']) {
        for (const line of readNonEmptyLines(join(prevDir, name))) {
            const file = extractFilePath(line);
            if (file !== 'unknown') {
                dirtySet.add(file);
            }
        }
    }

    const replaceFiles = [...dirtySet].sort();
    const dirtyFiles = replaceFiles.filter((file) => existsSync(resolve(repoRoot, file)));
    return {
        incremental: true,
        previousRunId,
        dirtyFiles,
        replaceFiles,
        reason: `carrying forward clean files from run ${previousRunId}`,
    };
}

function countDiffMutants(baseRef, dirtyFiles) {
    const args = ['scripts/mutate.mjs', '--base', `origin/${baseRef}`, '--head', 'HEAD', '--list'];
    if (dirtyFiles !== null) {
        if (dirtyFiles.length === 0) {
            return 0;
        }
        args.push('--files-json', JSON.stringify(dirtyFiles));
    }
    const result = runCapture(process.execPath, args);
    return result.stdout
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean).length;
}

async function main() {
    const { values } = parseArgs({
        options: {
            'base-ref': { type: 'string' },
            'event-action': { type: 'string' },
            before: { type: 'string' },
            'head-sha': { type: 'string' },
            repo: { type: 'string' },
            'current-run-id': { type: 'string' },
            'max-shards': { type: 'string', default: '16' },
            'target-per-shard': { type: 'string', default: '15' },
            'github-output': { type: 'string' },
            'summary-file': { type: 'string' },
        },
    });

    const baseRef = values['base-ref'] ?? process.env.PR_BASE_REF ?? 'master';
    const eventAction = values['event-action'] ?? process.env.PR_EVENT_ACTION ?? '';
    const beforeSha = values.before ?? process.env.PR_BEFORE_SHA ?? '';
    const headSha = values['head-sha'] ?? process.env.PR_HEAD_SHA ?? '';
    const repo = values.repo ?? process.env.GITHUB_REPOSITORY ?? '';
    const currentRunId = values['current-run-id'] ?? process.env.GITHUB_RUN_ID ?? '';
    const token = process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN ?? '';
    const maxShards = Number.parseInt(values['max-shards'], 10);
    const targetPerShard = Number.parseInt(values['target-per-shard'], 10);
    const githubOutput = values['github-output'] ?? process.env.GITHUB_OUTPUT;
    const summaryFile = values['summary-file'] ?? process.env.GITHUB_STEP_SUMMARY;

    const plan = await tryPlanIncremental({
        eventAction,
        beforeSha,
        headSha,
        repo,
        currentRunId,
        token,
    });

    const count = countDiffMutants(baseRef, plan.incremental ? plan.dirtyFiles : null);
    const shards =
        count === 0 ? 0 : Math.min(maxShards, Math.max(1, Math.ceil(count / targetPerShard)));
    const matrix = Array.from({ length: shards }, (_, idx) => idx);
    const dirtyFiles = plan.incremental ? plan.dirtyFiles : [];
    const replaceFiles = plan.incremental ? plan.replaceFiles : [];
    const previousRunId = plan.incremental ? plan.previousRunId : '';

    const modeLabel = plan.incremental
        ? `Incremental (${plan.reason}; ${dirtyFiles.length} dirty file(s))`
        : `Full PR diff (${plan.reason})`;
    console.log(`Mutation plan: ${modeLabel}`);
    if (plan.incremental && dirtyFiles.length > 0) {
        console.log(`Dirty files: ${dirtyFiles.join(', ')}`);
    }
    console.log(`Planned ${count} mutant(s) across ${shards} shard(s).`);

    if (summaryFile) {
        const lines = [
            '### Mutation Plan',
            '',
            `- Mode: **${modeLabel}**`,
            `- Mutants scheduled: **${count}** across **${shards}** shard(s)`,
        ];
        if (plan.incremental && dirtyFiles.length > 0) {
            lines.push(`- Dirty files: ${dirtyFiles.map((file) => `\`${file}\``).join(', ')}`);
        }
        appendFileSync(summaryFile, `${lines.join('\n')}\n`, 'utf8');
    }

    if (githubOutput) {
        const outputs = [
            `has_mutants=${count > 0}`,
            `shards=${shards}`,
            `matrix=${JSON.stringify(matrix)}`,
            `incremental=${plan.incremental}`,
            `previous_run_id=${previousRunId}`,
            `dirty_files=${JSON.stringify(dirtyFiles)}`,
            `replace_files=${JSON.stringify(replaceFiles)}`,
        ];
        appendFileSync(githubOutput, `${outputs.join('\n')}\n`, 'utf8');
    }
}

main().catch((error) => {
    console.error(`Error: ${error.message}`);
    process.exitCode = 1;
});
