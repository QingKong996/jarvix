import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const { status, error } = spawnSync('cargo', [
    'run', '--quiet', '--locked', '-p', 'jarvix-cli', '--bin', 'jarvix', '--',
    'migrate', ...process.argv.slice(2),
], { cwd: root, stdio: 'inherit' });
if (error) throw error;
process.exitCode = status ?? 1;
