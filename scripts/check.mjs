import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const checks = [
    ['fmt', '--all', '--', '--check'],
    ['clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings'],
    ['test', '--workspace', '--locked'],
];

for (const args of checks) {
    const { error, status } = spawnSync('cargo', args, { cwd: repoRoot, stdio: 'inherit' });
    if (error) {
        throw error;
    }
    if (status !== 0) {
        process.exitCode = status ?? 1;
        break;
    }
}
