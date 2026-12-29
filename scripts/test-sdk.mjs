import { execFileSync } from 'node:child_process';

const build = execFileSync('cargo', [
    'build', '--locked', '-p', 'jarvix-cli', '--bin', 'jarvix', '--message-format=json-render-diagnostics',
], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], maxBuffer: 16 * 1024 * 1024 });
const binary = build.trim().split('\n').map(line => JSON.parse(line))
    .find(item => item.target?.name === 'jarvix' && item.executable);
execFileSync(process.execPath, [
    '--experimental-strip-types', '--test',
    'sdk/tests/connection.test.ts', 'sdk/tests/resilience.test.ts', 'sdk/tests/server.test.mjs', 'sdk/tests/ask-user.test.mjs',
    'sdk/tests/projects.test.mjs',
    'sdk/tests/goal.test.mjs',
    'sdk/tests/prediction.test.mjs',
], {
    stdio: 'inherit',
    env: { ...process.env, JARVIX_TEST_BIN: binary.executable },
});
