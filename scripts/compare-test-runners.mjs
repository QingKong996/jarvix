import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';

function measure(...args) {
    console.log(`::group::cargo ${args.join(' ')}`);
    const start = performance.now();
    const { error, status, stdout, stderr } = spawnSync('cargo', args, {
        encoding: 'utf8',
        maxBuffer: 16 * 1024 * 1024,
    });
    const seconds = (performance.now() - start) / 1000;
    if (error) throw error;
    const output = `${stderr}\n${stdout}`;
    console.log(output);
    console.log('::endgroup::');
    assert.equal(status, 0, `cargo ${args.join(' ')} failed`);
    return { seconds, output };
}

function cargoTest(...args) {
    const { seconds, output } = measure('test', '--workspace', '--locked', ...args);
    const results = output.split(/\r?\n/).filter(line => line.startsWith('test result:'));
    assert.ok(results.length, 'Missing cargo test results');
    let passed = 0;
    let skipped = 0;
    for (const result of results) {
        const counts = result.match(/ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out/);
        assert.ok(counts, `Unexpected cargo test result: ${result}`);
        passed += Number(counts[1]);
        skipped += Number(counts[2]);
    }
    return { seconds, passed, skipped };
}

function nextest() {
    const { seconds, output } = measure('nextest', 'run', '--workspace', '--locked');
    const summary = output.match(/Summary\s+\[.+?\]\s+(\d+) tests? run: (\d+) passed.*?, (\d+) skipped/);
    assert.ok(summary, 'Missing nextest results');
    assert.equal(summary[1], summary[2], 'Not all nextest cases passed');
    const docs = cargoTest('--doc');
    return {
        seconds: seconds + docs.seconds,
        docSeconds: docs.seconds,
        passed: Number(summary[2]) + docs.passed,
        skipped: Number(summary[3]) + docs.skipped,
    };
}

const rows = [
    `## ${process.env.RUNNER_OS} (${availableParallelism()} logical CPUs)`,
    '',
    '| Run | Wall time (s) | Separate doctests (s, included) | Passed | Skipped |',
    '| --- | ---: | ---: | ---: | ---: |',
];

function sample(label, run) {
    const result = run();
    const { seconds, docSeconds, passed, skipped } = result;
    const row = `| ${label} | ${seconds.toFixed(3)} | ${docSeconds?.toFixed(3) ?? 'built in'} | ${passed} | ${skipped} |`;
    console.log(row);
    rows.push(row);
    return result;
}

// Reverse the order in the second pair to balance warm-up and time drift.
const a1 = sample('cargo test 1', cargoTest);
const b1 = sample('nextest 1', nextest);
const b2 = sample('nextest 2', nextest);
const a2 = sample('cargo test 2', cargoTest);
assert.ok(a1.passed > 0, 'No workspace tests passed');
for (const result of [b1, b2, a2]) {
    assert.equal(result.passed, a1.passed, 'Passed test count changed');
    assert.equal(result.skipped, a1.skipped, 'Skipped test count changed');
}

const baseline = (a1.seconds + a2.seconds) / 2;
const candidate = (b1.seconds + b2.seconds) / 2;
const summary = [
    'Mean time after compilation, excluding installation',
    `cargo test ${baseline.toFixed(3)} s`,
    `nextest with doctests ${candidate.toFixed(3)} s`,
    `speedup ${(baseline / candidate).toFixed(3)}×`,
].join(' | ');
console.log(summary);
rows.push('', summary);
appendFileSync(process.env.GITHUB_STEP_SUMMARY, rows.join('\n') + '\n');
