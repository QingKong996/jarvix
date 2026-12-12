import { spawnSync } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const usage = `Usage: node scripts/mutate.mjs [options]

Run cargo-mutants against changed Rust code in the git diff (or explicit files).

Options:
  --base <ref>          Base git ref for diff (default: origin/master or master)
  --head <ref>          Head git ref for diff (default: working tree against merge-base)
  --file <glob>         Mutate matching file(s) instead of git diff (repeatable)
  --jobs <n>            Parallel cargo-mutants worker count
  --output <dir>        Output directory (default: target/mutants)
  --list                List matching mutants without running tests
  --summary-file <path> Append markdown summary (default: $GITHUB_STEP_SUMMARY)
  -h, --help            Show this help message`;

function runCapture(command, args, { allowFailure = false } = {}) {
    const result = spawnSync(command, args, {
        cwd: repoRoot,
        encoding: 'utf8',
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

function hasCargoSubcommand(subcommand) {
    return (
        runCapture('cargo', [subcommand, '--version'], { allowFailure: true }).status === 0
    );
}

function defaultBaseRef() {
    const hasOriginMaster =
        runCapture('git', ['rev-parse', '--verify', '--quiet', 'origin/master'], {
            allowFailure: true,
        }).status === 0;
    return hasOriginMaster ? 'origin/master' : 'master';
}

function buildDiff(base, head) {
    const common = ['diff', '--no-ext-diff', '--src-prefix=a/', '--dst-prefix=b/'];
    if (head) {
        return runCapture('git', [...common, `${base}...${head}`, '--', '*.rs']).stdout;
    }
    const mergeBase = runCapture('git', ['merge-base', base, 'HEAD']).stdout.trim();
    return runCapture('git', [...common, mergeBase, '--', '*.rs']).stdout;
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
    appendFileSync(summaryFile, `${markdown.trimEnd()}\n`, 'utf8');
}

function formatMutantSection(title, items) {
    if (items.length === 0) {
        return '';
    }
    const limit = 50;
    const shown = items.slice(0, limit).map((item) => `- \`${item}\``);
    if (items.length > limit) {
        shown.push(`- ... and ${items.length - limit} more (see uploaded report)`);
    }
    return `\n#### ${title}\n\n${shown.join('\n')}\n`;
}

function writeRunSummary(summaryFile, outputDir, status) {
    const resultsDir = existsSync(join(outputDir, 'mutants.out'))
        ? join(outputDir, 'mutants.out')
        : outputDir;
    const caught = readNonEmptyLines(join(resultsDir, 'caught.txt'));
    const missed = readNonEmptyLines(join(resultsDir, 'missed.txt'));
    const timeout = readNonEmptyLines(join(resultsDir, 'timeout.txt'));
    const unviable = readNonEmptyLines(join(resultsDir, 'unviable.txt'));
    const tested = caught.length + missed.length + timeout.length;
    const score = tested > 0 ? `${((caught.length / tested) * 100).toFixed(1)}%` : 'n/a';
    const verdict = status === 0 ? 'passed' : `failed (exit ${status})`;

    const body = [
        '### Mutation Testing',
        '',
        `Status: **${verdict}** | Score: **${score}**`,
        '',
        '| Caught | Missed | Timeout | Unviable |',
        '| ---: | ---: | ---: | ---: |',
        `| ${caught.length} | ${missed.length} | ${timeout.length} | ${unviable.length} |`,
        formatMutantSection('Missed mutants', missed),
        formatMutantSection('Timed-out mutants', timeout),
    ].join('\n');

    appendSummary(summaryFile, body);
}

function main() {
    const { values } = parseArgs({
        options: {
            base: { type: 'string' },
            head: { type: 'string' },
            file: { type: 'string', multiple: true },
            jobs: { type: 'string' },
            output: { type: 'string', default: 'target/mutants' },
            list: { type: 'boolean', default: false },
            'summary-file': { type: 'string' },
            help: { type: 'boolean', short: 'h', default: false },
        },
    });

    if (values.help) {
        console.log(usage);
        return;
    }

    if (!hasCargoSubcommand('mutants')) {
        throw new Error(
            'cargo-mutants is not installed. Install with: cargo binstall cargo-mutants (or cargo install cargo-mutants)',
        );
    }

    let jobs;
    if (values.jobs !== undefined) {
        jobs = Number.parseInt(values.jobs, 10);
        if (!Number.isInteger(jobs) || jobs < 1) {
            throw new Error(`--jobs must be a positive integer, got: ${JSON.stringify(values.jobs)}`);
        }
    }

    const summaryFile = values['summary-file'] ?? process.env.GITHUB_STEP_SUMMARY;
    const files = values.file ?? [];
    const outputDir = resolve(repoRoot, values.output);
    const scopeArgs = [];

    if (files.length > 0) {
        for (const file of files) {
            scopeArgs.push('-f', file);
        }
    } else {
        const base = values.base ?? defaultBaseRef();
        const diff = buildDiff(base, values.head);
        const diffPath = join(repoRoot, 'target', 'mutants-diff.patch');
        mkdirSync(join(repoRoot, 'target'), { recursive: true });
        writeFileSync(diffPath, diff, 'utf8');
        scopeArgs.push('--in-diff', diffPath);
    }

    if (values.list) {
        const result = spawnSync('cargo', ['mutants', '--workspace', '--list', ...scopeArgs], {
            cwd: repoRoot,
            stdio: 'inherit',
        });
        if (result.error) {
            throw result.error;
        }
        process.exitCode = result.status ?? 1;
        return;
    }

    const listResult = runCapture('cargo', [
        'mutants',
        '--workspace',
        '--list',
        '--json',
        ...scopeArgs,
    ]);
    const mutants = JSON.parse(listResult.stdout || '[]');
    if (!Array.isArray(mutants)) {
        throw new Error('Unexpected output from cargo mutants --list --json.');
    }
    if (mutants.length === 0) {
        console.log('No mutants matched the target diff; skipping mutation run.');
        appendSummary(
            summaryFile,
            '### Mutation Testing\n\nNo Rust mutants matched the PR diff — skipped.',
        );
        return;
    }

    console.log(`Found ${mutants.length} mutant(s) to test.`);
    mkdirSync(outputDir, { recursive: true });
    const runArgs = ['mutants', '--workspace', '--no-shuffle', '-vV', '--output', outputDir];
    if (hasCargoSubcommand('nextest')) {
        runArgs.push('--test-tool=nextest');
    }
    if (jobs !== undefined) {
        runArgs.push('-j', String(jobs));
    }
    runArgs.push(...scopeArgs);

    const runResult = spawnSync('cargo', runArgs, {
        cwd: repoRoot,
        stdio: 'inherit',
    });
    if (runResult.error) {
        throw runResult.error;
    }
    const status = runResult.status ?? 1;
    writeRunSummary(summaryFile, outputDir, status);
    process.exitCode = status;
}

try {
    main();
} catch (error) {
    console.error(`Error: ${error.message}`);
    process.exitCode = 1;
}
