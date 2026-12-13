import { spawnSync } from 'node:child_process';
import {
    appendFileSync,
    existsSync,
    mkdirSync,
    readdirSync,
    readFileSync,
    writeFileSync,
} from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const outcomeFiles = ['caught.txt', 'missed.txt', 'timeout.txt', 'unviable.txt'];
const usage = `Usage: node scripts/mutate.mjs [options]

Run cargo-mutants against changed Rust code in the git diff, explicit files, or the full workspace.

Options:
  --base <ref>                  Base git ref for diff (default: origin/master or master)
  --head <ref>                  Head git ref for diff (default: working tree against merge-base)
  --file <glob>                 Restrict mutants to matching file(s); combines with --base/--head (repeatable)
  --files-json <json>           JSON array of file paths to restrict mutants to
  --all                         Mutate all workspace Rust production code
  --shard <k/N>                 Run only shard k of N (0-indexed, e.g. 0/16)
  --jobs <n>                    Parallel cargo-mutants worker count
  --output <dir>                Output directory (default: target/mutants)
  --list                        List matching mutants without running tests
  --allow-missed                Exit 0 on missed/timeout mutants (still fails on baseline/usage errors)
  --merge <dir>                 Merge shard reports under <dir> and write combined summary into --output
  --expected-shards <n>         With --merge, require exactly <n> shard result directories
  --allow-empty-shards          With --merge and --carry-forward, allow zero shard result dirs
  --carry-forward <dir>         With --merge, carry forward untouched files from a prior report dir
  --replace-files-json <json>   With --carry-forward, JSON array of file paths to drop before merging
  --fail-on-missed              With --merge, exit 2 when missed or timed-out mutants exist
  --summary-file <path>         Append markdown summary (default: $GITHUB_STEP_SUMMARY)
  -h, --help                    Show this help message`;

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

function normalizeRelPath(filePath) {
    return filePath.replaceAll('\\', '/');
}

function extractFilePath(mutantLine) {
    const match = mutantLine.match(/^([^:]+\.rs):/);
    return match ? normalizeRelPath(match[1]) : 'unknown';
}

function parseFileListJson(raw, flagName) {
    let parsed;
    try {
        parsed = JSON.parse(raw);
    } catch (error) {
        throw new Error(`${flagName} must be valid JSON: ${error.message}`);
    }
    if (!Array.isArray(parsed) || !parsed.every((item) => typeof item === 'string')) {
        throw new Error(`${flagName} must be a JSON array of strings.`);
    }
    return parsed.map(normalizeRelPath).filter(Boolean);
}

function extractCrateName(filePath) {
    const match = filePath.match(/^crates\/([^/]+)\//);
    return match ? match[1] : 'workspace';
}

function buildBreakdownTables(outcomes) {
    const byCrate = new Map();
    const byFile = new Map();

    const record = (map, key, field) => {
        const entry = map.get(key) ?? { caught: 0, missed: 0, timeout: 0, unviable: 0 };
        entry[field] += 1;
        map.set(key, entry);
    };

    for (const field of ['caught', 'missed', 'timeout', 'unviable']) {
        for (const line of outcomes[field]) {
            const file = extractFilePath(line);
            const crate = extractCrateName(file);
            record(byCrate, crate, field);
            record(byFile, file, field);
        }
    }

    const crateRows = [...byCrate.entries()]
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([crate, c]) => {
            const tested = c.caught + c.missed + c.timeout;
            const score = tested > 0 ? `${((c.caught / tested) * 100).toFixed(1)}%` : 'n/a';
            return `| \`${crate}\` | ${score} | ${c.caught} | ${c.missed} | ${c.timeout} | ${c.unviable} |`;
        });

    const fileRows = [...byFile.entries()]
        .filter(([, c]) => c.missed + c.timeout > 0)
        .sort(([, a], [, b]) => b.missed + b.timeout - (a.missed + a.timeout))
        .slice(0, 30)
        .map(([file, c]) => {
            const tested = c.caught + c.missed + c.timeout;
            const score = tested > 0 ? `${((c.caught / tested) * 100).toFixed(1)}%` : 'n/a';
            return `| \`${file}\` | ${score} | ${c.caught} | ${c.missed} | ${c.timeout} |`;
        });

    const sections = [];
    if (crateRows.length > 0) {
        sections.push(
            [
                '',
                '#### By Crate',
                '',
                '| Crate | Score | Caught | Missed | Timeout | Unviable |',
                '| --- | ---: | ---: | ---: | ---: | ---: |',
                ...crateRows,
            ].join('\n'),
        );
    }
    if (fileRows.length > 0) {
        sections.push(
            [
                '',
                '#### Top Files with Missed / Timed-out Mutants',
                '',
                '| File | Score | Caught | Missed | Timeout |',
                '| --- | ---: | ---: | ---: | ---: |',
                ...fileRows,
            ].join('\n'),
        );
    }
    return sections.join('\n');
}

function buildSummaryMarkdown(outcomes, verdict, includeBreakdowns) {
    const tested = outcomes.caught.length + outcomes.missed.length + outcomes.timeout.length;
    const score = tested > 0 ? `${((outcomes.caught.length / tested) * 100).toFixed(1)}%` : 'n/a';

    return [
        '### Mutation Testing',
        '',
        `Status: **${verdict}** | Score: **${score}** (${outcomes.caught.length}/${tested} caught)`,
        '',
        '| Caught | Missed | Timeout | Unviable |',
        '| ---: | ---: | ---: | ---: |',
        `| ${outcomes.caught.length} | ${outcomes.missed.length} | ${outcomes.timeout.length} | ${outcomes.unviable.length} |`,
        includeBreakdowns ? buildBreakdownTables(outcomes) : '',
        formatMutantSection('Missed mutants', outcomes.missed),
        formatMutantSection('Timed-out mutants', outcomes.timeout),
    ]
        .filter((part, idx) => part !== '' || idx < 6)
        .join('\n');
}

function readOutcomesFromDir(dir) {
    const resultsDir = existsSync(join(dir, 'mutants.out')) ? join(dir, 'mutants.out') : dir;
    return {
        caught: readNonEmptyLines(join(resultsDir, 'caught.txt')),
        missed: readNonEmptyLines(join(resultsDir, 'missed.txt')),
        timeout: readNonEmptyLines(join(resultsDir, 'timeout.txt')),
        unviable: readNonEmptyLines(join(resultsDir, 'unviable.txt')),
    };
}

function findResultDirs(rootDir, found = []) {
    if (!existsSync(rootDir)) {
        return found;
    }
    const entries = readdirSync(rootDir, { withFileTypes: true });
    if (entries.some((entry) => entry.isFile() && outcomeFiles.includes(entry.name))) {
        found.push(rootDir);
        return found;
    }
    for (const entry of entries) {
        if (entry.isDirectory() && entry.name !== 'mutants.out.old') {
            findResultDirs(join(rootDir, entry.name), found);
        }
    }
    return found;
}

function selectLatestShardDirs(dirs) {
    const passthrough = [];
    const byShard = new Map();
    for (const dir of dirs) {
        const match = normalizeRelPath(dir).match(/(?:^|\/)mutants-shard-(\d+)-a(\d+)(?:\/|$)/);
        if (!match) {
            passthrough.push(dir);
            continue;
        }
        const shardKey = match[1];
        const attempt = Number.parseInt(match[2], 10);
        const existing = byShard.get(shardKey);
        if (!existing || attempt > existing.attempt) {
            byShard.set(shardKey, { attempt, dir });
        }
    }
    const latestShards = [...byShard.entries()]
        .sort(([a], [b]) => Number.parseInt(a, 10) - Number.parseInt(b, 10))
        .map(([, entry]) => entry.dir);
    return [...passthrough, ...latestShards];
}

function mergeReports(
    mergeRoot,
    outputDir,
    summaryFile,
    failOnMissed,
    { carryForwardDir, replaceFiles = [], allowEmptyShards = false, expectedShards } = {},
) {
    const rawDirs = mergeRoot ? findResultDirs(resolve(repoRoot, mergeRoot)).sort() : [];
    const dirs = selectLatestShardDirs(rawDirs);
    if (expectedShards !== undefined && dirs.length !== expectedShards) {
        throw new Error(
            `Expected ${expectedShards} shard result director(ies), found ${dirs.length} under ${mergeRoot}`,
        );
    }
    if (dirs.length === 0 && (!allowEmptyShards || !carryForwardDir)) {
        throw new Error(`No cargo-mutants result directories found under ${mergeRoot}`);
    }
    const sets = {
        caught: new Set(),
        missed: new Set(),
        timeout: new Set(),
        unviable: new Set(),
    };
    const freshlyTestedFiles = new Set(replaceFiles.map(normalizeRelPath));
    const shardOutcomes = dirs.map((dir) => readOutcomesFromDir(dir));
    for (const current of shardOutcomes) {
        for (const key of Object.keys(sets)) {
            for (const line of current[key]) {
                const file = extractFilePath(line);
                if (file !== 'unknown') {
                    freshlyTestedFiles.add(file);
                }
                sets[key].add(line);
            }
        }
    }

    let carriedCount = 0;
    if (carryForwardDir) {
        const previous = readOutcomesFromDir(resolve(repoRoot, carryForwardDir));
        for (const key of Object.keys(sets)) {
            for (const line of previous[key]) {
                const file = extractFilePath(line);
                if (
                    file !== 'unknown' &&
                    (freshlyTestedFiles.has(file) || !existsSync(resolve(repoRoot, file)))
                ) {
                    continue;
                }
                if (!sets[key].has(line)) {
                    sets[key].add(line);
                    carriedCount += 1;
                }
            }
        }
    }

    const merged = {
        caught: [...sets.caught],
        missed: [...sets.missed],
        timeout: [...sets.timeout],
        unviable: [...sets.unviable],
    };

    mkdirSync(outputDir, { recursive: true });
    for (const [key, lines] of Object.entries(merged)) {
        writeFileSync(join(outputDir, `${key}.txt`), lines.length ? `${lines.join('\n')}\n` : '', 'utf8');
    }

    const failed = merged.missed.length > 0 || merged.timeout.length > 0;
    const carryNote = carriedCount > 0 ? ` + ${carriedCount} carried forward` : '';
    const verdict = failed
        ? `${dirs.length} shards merged${carryNote} (${merged.missed.length} missed, ${merged.timeout.length} timeout)`
        : `${dirs.length} shards merged${carryNote} (all caught)`;
    const markdown = buildSummaryMarkdown(merged, verdict, true);
    writeFileSync(join(outputDir, 'summary.md'), `${markdown.trimEnd()}\n`, 'utf8');
    console.log(markdown);
    appendSummary(summaryFile, markdown);

    if (failOnMissed && failed) {
        process.exitCode = 2;
    }
}

function parseShardSpec(raw) {
    const match = raw.match(/^(\d+)\/(\d+)$/);
    if (!match) {
        throw new Error(`--shard must be formatted as k/N (e.g. 0/16), got: ${JSON.stringify(raw)}`);
    }
    const index = Number.parseInt(match[1], 10);
    const total = Number.parseInt(match[2], 10);
    if (total < 1 || index >= total) {
        throw new Error(`--shard index must satisfy 0 <= k < N, got: ${raw}`);
    }
    return `${index}/${total}`;
}

function main() {
    const { values } = parseArgs({
        options: {
            base: { type: 'string' },
            head: { type: 'string' },
            file: { type: 'string', multiple: true },
            'files-json': { type: 'string' },
            all: { type: 'boolean', default: false },
            shard: { type: 'string' },
            jobs: { type: 'string' },
            output: { type: 'string', default: 'target/mutants' },
            list: { type: 'boolean', default: false },
            'allow-missed': { type: 'boolean', default: false },
            merge: { type: 'string' },
            'expected-shards': { type: 'string' },
            'allow-empty-shards': { type: 'boolean', default: false },
            'carry-forward': { type: 'string' },
            'replace-files-json': { type: 'string' },
            'fail-on-missed': { type: 'boolean', default: false },
            'summary-file': { type: 'string' },
            help: { type: 'boolean', short: 'h', default: false },
        },
    });

    if (values.help) {
        console.log(usage);
        return;
    }

    const summaryFile = values['summary-file'] ?? process.env.GITHUB_STEP_SUMMARY;
    const outputDir = resolve(repoRoot, values.output);

    if (values.merge !== undefined) {
        let expectedShards;
        if (values['expected-shards'] !== undefined) {
            expectedShards = Number.parseInt(values['expected-shards'], 10);
            if (!Number.isInteger(expectedShards) || expectedShards < 1) {
                throw new Error(
                    `--expected-shards must be a positive integer, got: ${JSON.stringify(values['expected-shards'])}`,
                );
            }
        }
        const replaceFiles =
            values['replace-files-json'] !== undefined
                ? parseFileListJson(values['replace-files-json'], '--replace-files-json')
                : [];
        mergeReports(values.merge, outputDir, summaryFile, values['fail-on-missed'], {
            carryForwardDir: values['carry-forward'],
            replaceFiles,
            allowEmptyShards: values['allow-empty-shards'],
            expectedShards,
        });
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

    const files = [
        ...(values.file ?? []).map(normalizeRelPath),
        ...(values['files-json'] !== undefined
            ? parseFileListJson(values['files-json'], '--files-json')
            : []),
    ];
    const explicitDiff = values.base !== undefined || values.head !== undefined;
    if (values.all && (files.length > 0 || explicitDiff)) {
        throw new Error('Specify --all without --file, --files-json, --base, or --head.');
    }

    const scopeArgs = [];
    if (!values.all && (explicitDiff || files.length === 0)) {
        const base = values.base ?? defaultBaseRef();
        const diff = buildDiff(base, values.head);
        if (!diff.trim()) {
            if (!values.list) {
                console.log('No Rust diff matched the target scope; skipping mutation run.');
                appendSummary(
                    summaryFile,
                    '### Mutation Testing\n\nNo Rust diff matched the target scope — skipped.',
                );
            }
            return;
        }
        const diffPath = join(repoRoot, 'target', 'mutants-diff.patch');
        mkdirSync(join(repoRoot, 'target'), { recursive: true });
        writeFileSync(diffPath, diff, 'utf8');
        scopeArgs.push('--in-diff', diffPath);
    }
    for (const file of files) {
        scopeArgs.push('-f', file);
    }

    if (values.shard !== undefined) {
        scopeArgs.push('--shard', parseShardSpec(values.shard));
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
        console.log('No mutants matched the target scope; skipping mutation run.');
        appendSummary(
            summaryFile,
            '### Mutation Testing\n\nNo Rust mutants matched the target scope — skipped.',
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
    const outcomes = readOutcomesFromDir(outputDir);
    const verdict = status === 0 ? 'passed' : `exit ${status}`;
    appendSummary(summaryFile, buildSummaryMarkdown(outcomes, verdict, false));
    if (values['allow-missed'] && (status === 2 || status === 3)) {
        process.exitCode = 0;
    } else {
        process.exitCode = status;
    }
}

try {
    main();
} catch (error) {
    console.error(`Error: ${error.message}`);
    process.exitCode = 1;
}
