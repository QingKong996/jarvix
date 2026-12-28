import { execFileSync } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';

const documents = new Set([
    'LICENSE', 'THIRD_PARTY_LICENSES', '.github/PULL_REQUEST_TEMPLATE.md',
    '.github/SECURITY.md', '.github/SECURITY.zh-CN.md',
]);

export function docsOnly(paths) {
    return paths.length > 0 && paths.every(path =>
        documents.has(path) ||
        (!path.includes('/') && path.endsWith('.md')) ||
        (path.startsWith('docs/') && (path.endsWith('.md') || path.endsWith('.mdx')))
    );
}

export function diffRange(eventName, event) {
    if (eventName === 'pull_request') {
        const { base, head } = event.pull_request ?? {};
        if (base?.sha && head?.sha) return `${base.sha}...${head.sha}`;
    }
    if (eventName === 'push' && !event.created && !event.deleted && event.before && event.after) {
        return `${event.before}..${event.after}`;
    }
    return null;
}

function detectChanges() {
    const event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
    const range = diffRange(process.env.GITHUB_EVENT_NAME, event);
    if (!range) return false;

    // Show renames as a deletion and an addition so both paths must be documents.
    const files = execFileSync('git', [
        'diff', '--no-renames', '--name-only', '-z', '--end-of-options', range, '--',
    ], { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
    return docsOnly(files.split('\0').filter(Boolean));
}

if (process.argv[1] === import.meta.filename) {
    let docs = false;
    try {
        docs = detectChanges();
    } catch (error) {
        console.warn(`Cannot determine changed files. Running all checks. ${error.message}`);
    }
    appendFileSync(process.env.GITHUB_OUTPUT, `docs_only=${docs}\n`);
}
