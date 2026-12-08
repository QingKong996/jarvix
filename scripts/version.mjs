import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const manifestPath = new URL('../Cargo.toml', import.meta.url);
const initialCommit = 'bba23a686023427d908e8b33d46e374675a18f5e';
const initialVersion = '0.1.1';
const breakingTitle = /^[a-z][a-z0-9-]*(?:\([^)]+\))?!: /i;
const versionPattern = new RegExp(
    String.raw`^[ \t]*\[workspace\.package\][ \t]*(?:#[^\r\n]*)?\r?\n` +
    String.raw`(?:(?![ \t]*\[)[^\n]*\n)*?` +
    String.raw`^[ \t]*version[ \t]*=[ \t]*"(?<version>\d+\.\d+\.\d+)"`,
    'md',
);

function nextVersion(version, title) {
    const [major, minor, patch] = version.split('.').map(BigInt);
    return breakingTitle.test(title)
        ? `${major + 1n}.0.0`
        : `${major}.${minor}.${patch + 1n}`;
}

function versionAt(ref) {
    const history = execFileSync('git', [
        'log', '--first-parent', '--decorate=short', '--decorate-refs=refs/tags/v*',
        '--format=%H%x00%D%x00%s', '--end-of-options', ref, '--',
    ], { cwd: repoRoot, encoding: 'utf8' });

    const titles = [];
    for (const line of history.trimEnd().split('\n')) {
        const [commit, decorations, title] = line.split('\0');
        const tags = [...decorations.matchAll(/(?:^|, )tag: v(\d+\.\d+\.\d+)(?=, |$)/g)];
        if (tags.length) {
            const versions = tags.map((tag) => tag[1]);
            versions.sort((left, right) => left.localeCompare(right, 'en', { numeric: true }));
            return titles.reverse().reduce(nextVersion, versions.at(-1));
        }
        if (commit === initialCommit) {
            return titles.reverse().reduce(nextVersion, initialVersion);
        }
        titles.push(title);
    }

    throw new Error(`No release tag or ${initialVersion} baseline found for ${ref}. Fetch the full Git history and tags.`);
}

function applyVersion(version) {
    const manifest = readFileSync(manifestPath, 'utf8');
    const match = versionPattern.exec(manifest);
    if (!match) {
        throw new Error('Expected a major.minor.patch version in [workspace.package] in Cargo.toml.');
    }
    if (match.groups.version === version) {
        return;
    }

    const [start, end] = match.indices.groups.version;
    writeFileSync(manifestPath, manifest.slice(0, start) + version + manifest.slice(end));
    try {
        execFileSync('cargo', ['update', '--workspace'], {
            cwd: repoRoot,
            stdio: ['ignore', process.stderr, process.stderr],
        });
    } catch (error) {
        writeFileSync(manifestPath, manifest);
        throw error;
    }
}

try {
    const { values: { base, title, apply } } = parseArgs({
        options: {
            base: { type: 'string', default: 'HEAD' },
            title: { type: 'string' },
            apply: { type: 'boolean' },
        },
    });

    const current = versionAt(base);
    const version = title === undefined ? current : nextVersion(current, title);
    if (apply) {
        applyVersion(version);
    }
    console.log(version);
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
