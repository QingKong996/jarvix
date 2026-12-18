import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const checks = [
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
