import { spawnSync } from 'node:child_process';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const maxIssueBodyChars = 60_000;
const maxListedCommits = 30;
const usage = `Usage: node scripts/mutate-daily.mjs <--plan | --report> [options]

Plan daily diff mutation shards from the last audited master commit and file GitHub issues on problems.

Modes:
  --plan                        Resolve baseline commit, count diff mutants, and emit shard matrix
  --report                      Merge shard results and open a GitHub issue when problems are found

Plan options:
  --workflow <file>             Workflow file name for prior run lookup (default: mutants-daily.yml)
  --branch <name>               Target branch for prior run lookup (default: master)
  --base-ref <ref>              Explicit base git ref/SHA override
  --head-ref <ref>              Head git ref/SHA (default: HEAD)
  --fallback-hours <n>          Window in hours when no prior audit run exists (default: 24)
  --max-shards <n>              Maximum shard count (default: 16)
  --target-per-shard <n>        Target mutants per shard (default: 15)
  --github-output <path>        Path to GITHUB_OUTPUT file

Report options:
  --base-sha <sha>              Resolved baseline commit SHA
  --head-sha <sha>              Audited head commit SHA
  --base-source <text>          Human-readable explanation of baseline selection
  --plan-result <status>        Result of the plan job (default: success)
  --shard-result <status>       Result of the shard matrix job (default: success)
  --has-mutants <true|false>    Whether shards were scheduled (default: false)
  --merge <dir>                 Directory containing downloaded shard artifacts
  --output <dir>                Output directory for merged report (default: target/mutants-merged)
  --expected-shards <n>         Expected shard count when merging
  --open-issue <true|false>     Whether to create a GitHub issue on findings (default: true)
  --dry-run                     Print issue payload without calling the GitHub API

Shared options:
  --repo <owner/repo>           GitHub repository (default: $GITHUB_REPOSITORY)
  --current-run-id <id>         Current workflow run ID (default: $GITHUB_RUN_ID)
  --server-url <url>            GitHub server URL (default: $GITHUB_SERVER_URL or https://github.com)
  --summary-file <path>         Path to GITHUB_STEP_SUMMARY file
  -h, --help                    Show this help message`;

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

function readNonEmptyLines(filePath) {
    if (!existsSync(filePath)) {
        return [];
    }
    return readFileSync(filePath, 'utf8')
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
}

function appendSummary(summaryFile, markdown) {
    if (!summaryFile) {
        return;
    }
    appendFileSync(summaryFile, `${markdown.trimEnd()}\n\n`, 'utf8');
}

function parseBool(raw, defaultValue = false) {
    if (raw === undefined || raw === '') {
        return defaultValue;
    }
    return raw === 'true' || raw === '1';
}

function parsePositiveInt(raw, flagName) {
    const parsed = Number.parseInt(raw, 10);
    if (!Number.isInteger(parsed) || parsed < 1) {
        throw new Error(`${flagName} must be a positive integer, got: ${JSON.stringify(raw)}`);
    }
    return parsed;
}

function shortSha(sha) {
    return sha ? sha.slice(0, 7) : 'unknown';
}

function beijingDateString(nowMs = Date.now()) {
    return new Date(nowMs + 8 * 3600_000).toISOString().slice(0, 10);
}

function commitExists(sha) {
    return (
        Boolean(sha) &&
        runCapture('git', ['cat-file', '-e', `${sha}^{commit}`], { allowFailure: true }).status === 0
    );
}

function isAncestor(ancestor, descendant) {
    return (
        runCapture('git', ['merge-base', '--is-ancestor', ancestor, descendant], {
            allowFailure: true,
        }).status === 0
    );
}

async function githubRequest(path, token, { method = 'GET', body } = {}) {
    const headers = {
        Accept: 'application/vnd.github+json',
        Authorization: `Bearer ${token}`,
        'X-GitHub-Api-Version': '2022-11-28',
        'User-Agent': 'jarvix-mutate-daily',
    };
    if (body !== undefined) {
        headers['Content-Type'] = 'application/json';
    }
    const response = await fetch(`https://api.github.com${path}`, {
        method,
        headers,
        body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    if (!response.ok) {
        const detail = (await response.text()).trim();
        throw new Error(
            `GitHub API ${method} ${path} returned HTTP ${response.status}${detail ? `: ${detail}` : ''}`,
        );
    }
    return response.json();
}

async function findLastAuditedRun({ repo, workflow, branch, headSha, currentRunId, token }) {
    if (!repo || !token) {
        return null;
    }
    const data = await githubRequest(
        `/repos/${repo}/actions/workflows/${encodeURIComponent(workflow)}/runs?branch=${encodeURIComponent(branch)}&status=completed&per_page=25`,
        token,
    );
    const runs = (data.workflow_runs ?? []).filter(
        (run) =>
            run.conclusion === 'success' &&
            String(run.id) !== String(currentRunId ?? '') &&
            !(run.display_title ?? '').endsWith('(dry-run)'),
    );
    for (const run of runs) {
        if (commitExists(run.head_sha) && isAncestor(run.head_sha, headSha)) {
            return { runId: String(run.id), sha: run.head_sha };
        }
    }
    return null;
}

async function resolveBaseline({
    baseRef,
    headSha,
    fallbackHours,
    repo,
    workflow,
    branch,
    currentRunId,
    token,
}) {
    if (baseRef) {
        const cleanRef = baseRef.replace(/\r?\n/g, ' ');
        const sha = runCapture('git', ['rev-parse', '--verify', `${cleanRef}^{commit}`]).stdout.trim();
        return { baseSha: sha, source: `manual input (${cleanRef})` };
    }

    try {
        const prior = await findLastAuditedRun({
            repo,
            workflow,
            branch,
            headSha,
            currentRunId,
            token,
        });
        if (prior) {
            return {
                baseSha: prior.sha,
                source: `last completed audit run #${prior.runId} (${shortSha(prior.sha)})`,
            };
        }
    } catch (error) {
        console.warn(`Could not query prior audit runs (${error.message}); falling back to time window.`);
    }

    const cutoffIso = new Date(Date.now() - fallbackHours * 3600_000).toISOString();
    const beforeCutoff = runCapture('git', [
        'rev-list',
        '-n',
        '1',
        `--before=${cutoffIso}`,
        headSha,
    ]).stdout.trim();
    if (beforeCutoff) {
        return {
            baseSha: beforeCutoff,
            source: `fallback (${fallbackHours}h window before ${cutoffIso})`,
        };
    }

    const roots = runCapture('git', ['rev-list', '--max-parents=0', headSha])
        .stdout.split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
    const rootSha = roots[0] ?? headSha;
    return { baseSha: rootSha, source: 'fallback (repository root commit)' };
}

function countDiffMutants(baseSha, headSha) {
    const result = runCapture(process.execPath, [
        'scripts/mutate.mjs',
        '--base',
        baseSha,
        '--head',
        headSha,
        '--list',
    ]);
    return result.stdout
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean).length;
}

function listCommits(baseSha, headSha) {
    if (!commitExists(baseSha) || !commitExists(headSha) || baseSha === headSha) {
        return [];
    }
    return runCapture('git', ['log', '--oneline', `${baseSha}..${headSha}`])
        .stdout.split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
}

function formatCommitSection(commits) {
    if (commits.length === 0) {
        return '';
    }
    const shown = commits.slice(0, maxListedCommits).map((line) => `- \`${line}\``);
    if (commits.length > maxListedCommits) {
        shown.push(`- ... and ${commits.length - maxListedCommits} more commit(s)`);
    }
    return `### Commits Included (${commits.length})\n\n${shown.join('\n')}`;
}

function truncateIssueBody(body) {
    if (body.length <= maxIssueBodyChars) {
        return body;
    }
    const suffix = '\n\n_(Truncated to fit GitHub issue limit; see the uploaded `mutants-daily-report` artifact for the complete list.)_';
    return `${body.slice(0, maxIssueBodyChars - suffix.length)}${suffix}`;
}

async function runPlan(values) {
    const headRef = values['head-ref'] ?? 'HEAD';
    const baseRef = (values['base-ref'] ?? '').trim();
    const workflow = values.workflow ?? 'mutants-daily.yml';
    const branch = values.branch ?? 'master';
    const fallbackHours = parsePositiveInt(values['fallback-hours'] ?? '24', '--fallback-hours');
    const maxShards = parsePositiveInt(values['max-shards'] ?? '16', '--max-shards');
    const targetPerShard = parsePositiveInt(values['target-per-shard'] ?? '15', '--target-per-shard');
    const repo = values.repo ?? process.env.GITHUB_REPOSITORY ?? '';
    const currentRunId = values['current-run-id'] ?? process.env.GITHUB_RUN_ID ?? '';
    const token = process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN ?? '';
    const githubOutput = values['github-output'] ?? process.env.GITHUB_OUTPUT;
    const summaryFile = values['summary-file'] ?? process.env.GITHUB_STEP_SUMMARY;

    const headSha = runCapture('git', ['rev-parse', '--verify', `${headRef}^{commit}`]).stdout.trim();
    const { baseSha, source } = await resolveBaseline({
        baseRef,
        headSha,
        fallbackHours,
        repo,
        workflow,
        branch,
        currentRunId,
        token,
    });

    const commits = listCommits(baseSha, headSha);
    const mutantCount = baseSha === headSha ? 0 : countDiffMutants(baseSha, headSha);
    const shards =
        mutantCount === 0
            ? 0
            : Math.min(maxShards, Math.max(1, Math.ceil(mutantCount / targetPerShard)));
    const matrix = Array.from({ length: shards }, (_, idx) => idx);
    const hasMutants = mutantCount > 0;

    console.log(`Baseline: ${baseSha} (${source})`);
    console.log(`Head:     ${headSha}`);
    console.log(`Commits:  ${commits.length}`);
    console.log(`Mutants:  ${mutantCount} across ${shards} shard(s)`);

    const summaryLines = [
        '### Daily Mutation Plan',
        '',
        `- Baseline: \`${shortSha(baseSha)}\` (${source})`,
        `- Head: \`${shortSha(headSha)}\``,
        `- Commits in range: **${commits.length}**`,
        `- Mutants scheduled: **${mutantCount}** across **${shards}** shard(s)`,
    ];
    appendSummary(summaryFile, summaryLines.join('\n'));

    if (githubOutput) {
        const outputs = [
            `base_sha=${baseSha}`,
            `head_sha=${headSha}`,
            `base_source=${source}`,
            `commit_count=${commits.length}`,
            `mutant_count=${mutantCount}`,
            `has_mutants=${hasMutants}`,
            `shards=${shards}`,
            `matrix=${JSON.stringify(matrix)}`,
        ];
        appendFileSync(githubOutput, `${outputs.join('\n')}\n`, 'utf8');
    }
}

async function openIssue({ repo, token, title, body, dryRun, summaryFile }) {
    const trimmedBody = truncateIssueBody(body);
    if (dryRun) {
        console.log(`\n[dry-run] Would open issue:\nTitle: ${title}\n\n${trimmedBody}`);
        return null;
    }
    if (!repo || !token) {
        throw new Error('GITHUB_REPOSITORY and GH_TOKEN/GITHUB_TOKEN are required to open an issue.');
    }
    const created = await githubRequest(`/repos/${repo}/issues`, token, {
        method: 'POST',
        body: {
            title,
            body: trimmedBody,
            labels: ['bug'],
        },
    });
    console.log(`Opened issue #${created.number}: ${created.html_url}`);
    appendSummary(summaryFile, `Opened issue [#${created.number}](${created.html_url}).`);
    return created;
}

function buildMetadataLines({ auditDate, baseSha, headSha, baseSource, repo, serverUrl, runUrl }) {
    const lines = [`- Audit date (CST): \`${auditDate}\``];
    if (baseSha && headSha) {
        const rangeText = `\`${shortSha(baseSha)}..${shortSha(headSha)}\``;
        const rangeLink = repo
            ? `[${rangeText}](${serverUrl}/${repo}/compare/${baseSha}...${headSha})`
            : rangeText;
        lines.push(`- Commit range: ${rangeLink}`);
    }
    if (baseSource) {
        lines.push(`- Baseline source: ${baseSource}`);
    }
    if (runUrl) {
        lines.push(`- Workflow run: ${runUrl}`);
    }
    return lines;
}

async function runReport(values) {
    const baseSha = (values['base-sha'] ?? '').trim();
    const headSha = (values['head-sha'] ?? '').trim();
    const baseSource = (values['base-source'] ?? '').trim();
    const planResult = values['plan-result'] ?? 'success';
    const shardResult = values['shard-result'] ?? 'success';
    const hasMutants = parseBool(values['has-mutants'], false);
    const shouldOpenIssue = parseBool(values['open-issue'], true);
    const dryRun = Boolean(values['dry-run']);
    const repo = values.repo ?? process.env.GITHUB_REPOSITORY ?? '';
    const runId = values['current-run-id'] ?? process.env.GITHUB_RUN_ID ?? '';
    const serverUrl = values['server-url'] ?? process.env.GITHUB_SERVER_URL ?? 'https://github.com';
    const token = process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN ?? '';
    const summaryFile = values['summary-file'] ?? process.env.GITHUB_STEP_SUMMARY;
    const outputDir = resolve(repoRoot, values.output ?? 'target/mutants-merged');
    const auditDate = beijingDateString();
    const runUrl = repo && runId ? `${serverUrl}/${repo}/actions/runs/${runId}` : '';
    const commits = listCommits(baseSha, headSha);
    const metadataLines = buildMetadataLines({
        auditDate,
        baseSha,
        headSha,
        baseSource,
        repo,
        serverUrl,
        runUrl,
    });

    const workflowFailed = planResult !== 'success' || (hasMutants && shardResult !== 'success');
    if (workflowFailed) {
        const rangeSuffix = baseSha && headSha ? ` (${shortSha(baseSha)}..${shortSha(headSha)})` : '';
        const title = `Daily mutation audit (${auditDate}): workflow failed${rangeSuffix}`;
        const body = [
            'The scheduled daily diff mutation audit did not complete cleanly, so the baseline was **not** advanced and the next run will re-audit this range.',
            '',
            ...metadataLines,
            `- Plan job status: \`${planResult}\``,
            `- Shard jobs status: \`${shardResult}\``,
            '',
            formatCommitSection(commits),
        ]
            .filter((part, idx, arr) => part !== '' || (idx > 0 && arr[idx - 1] !== ''))
            .join('\n');

        appendSummary(
            summaryFile,
            `### Daily Mutation Audit\n\nAudit failed (plan: \`${planResult}\`, shard: \`${shardResult}\`). Baseline was not advanced.`,
        );
        if (shouldOpenIssue) {
            await openIssue({ repo, token, title, body, dryRun, summaryFile });
        }
        process.exitCode = 1;
        return;
    }

    if (!hasMutants) {
        const message =
            baseSha && headSha
                ? `No Rust diff mutants matched \`${shortSha(baseSha)}..${shortSha(headSha)}\` — nothing to report.`
                : 'No Rust diff mutants matched — nothing to report.';
        console.log(message);
        appendSummary(summaryFile, `### Daily Mutation Audit\n\n${message}`);
        return;
    }

    const mergeDir = values.merge;
    if (!mergeDir) {
        throw new Error('--merge <dir> is required when --has-mutants is true.');
    }
    const mergeArgs = ['scripts/mutate.mjs', '--merge', mergeDir, '--output', outputDir];
    if (values['expected-shards'] !== undefined && values['expected-shards'] !== '') {
        mergeArgs.push('--expected-shards', String(parsePositiveInt(values['expected-shards'], '--expected-shards')));
    }
    if (summaryFile) {
        mergeArgs.push('--summary-file', summaryFile);
    }
    const mergeResult = runCapture(process.execPath, mergeArgs);
    if (mergeResult.stdout.trim()) {
        console.log(mergeResult.stdout.trimEnd());
    }

    const missed = readNonEmptyLines(join(outputDir, 'missed.txt'));
    const timeout = readNonEmptyLines(join(outputDir, 'timeout.txt'));
    const summaryMarkdown = existsSync(join(outputDir, 'summary.md'))
        ? readFileSync(join(outputDir, 'summary.md'), 'utf8').trim()
        : '';

    if (missed.length === 0 && timeout.length === 0) {
        console.log('All daily diff mutants were caught; no issue needed.');
        return;
    }

    const parts = [];
    if (missed.length > 0) {
        parts.push(`${missed.length} missed`);
    }
    if (timeout.length > 0) {
        parts.push(`${timeout.length} timed out`);
    }
    const rangeSuffix = baseSha && headSha ? ` (${shortSha(baseSha)}..${shortSha(headSha)})` : '';
    const title = `Daily mutation audit (${auditDate}): ${parts.join(', ')}${rangeSuffix}`;
    const body = [
        'Daily diff mutation testing detected surviving or timed-out mutants on `master`.',
        '',
        ...metadataLines,
        '- Report artifact: `mutants-daily-report`',
        '',
        formatCommitSection(commits),
        '',
        summaryMarkdown,
    ]
        .filter((part, idx, arr) => part !== '' || (idx > 0 && arr[idx - 1] !== ''))
        .join('\n');

    if (shouldOpenIssue) {
        await openIssue({ repo, token, title, body, dryRun, summaryFile });
    } else {
        console.log(`Issue filing disabled; skipping issue creation for: ${title}`);
    }
}

async function main() {
    const { values } = parseArgs({
        options: {
            plan: { type: 'boolean', default: false },
            report: { type: 'boolean', default: false },
            workflow: { type: 'string' },
            branch: { type: 'string' },
            'base-ref': { type: 'string' },
            'head-ref': { type: 'string' },
            'fallback-hours': { type: 'string' },
            'max-shards': { type: 'string' },
            'target-per-shard': { type: 'string' },
            'github-output': { type: 'string' },
            'base-sha': { type: 'string' },
            'head-sha': { type: 'string' },
            'base-source': { type: 'string' },
            'plan-result': { type: 'string' },
            'shard-result': { type: 'string' },
            'has-mutants': { type: 'string' },
            merge: { type: 'string' },
            output: { type: 'string' },
            'expected-shards': { type: 'string' },
            'open-issue': { type: 'string' },
            'dry-run': { type: 'boolean', default: false },
            repo: { type: 'string' },
            'current-run-id': { type: 'string' },
            'server-url': { type: 'string' },
            'summary-file': { type: 'string' },
            help: { type: 'boolean', short: 'h', default: false },
        },
    });

    if (values.help) {
        console.log(usage);
        return;
    }
    if (values.plan === values.report) {
        throw new Error('Specify exactly one mode: --plan or --report.');
    }
    if (values.plan) {
        await runPlan(values);
    } else {
        await runReport(values);
    }
}

main().catch((error) => {
    console.error(`Error: ${error.message}`);
    process.exitCode = 1;
});
