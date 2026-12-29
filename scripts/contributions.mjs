import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { marked } from '../sdk/node_modules/marked/lib/marked.esm.js';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const conventionalTitle =
    /^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)\([a-z0-9._/-]+\)(!?): \S.*$/;
const requiredSections = ['Why', 'What', 'How', 'Tests', 'Performance', 'Breaking Changes'];
const issueReference = /(?:^|[\s(\[,{])(?:(?:[\w-]+\/[\w.-]+)?#|GH-)[1-9]\d*\b/i;
const issueUrl = /^https?:\/\/github\.com\/[\w-]+\/[\w.-]+\/issues\/[1-9]\d*\/?(?:[?#].*)?$/i;
const cjkPattern = /[\u3400-\u9fff]/;

export function validateTitle(title, label = 'PR title') {
    const match = title?.match(conventionalTitle);
    if (!match) {
        throw new Error(`${label} must follow Conventional Commits with a scope, e.g. "fix(cli): restore the cursor".`);
    }
    if (cjkPattern.test(title)) {
        throw new Error(`${label} must be written in English.`);
    }
    return { type: match[1], breaking: match[2] === '!' };
}

function hasIssueReference(tokens) {
    let found = false;
    marked.walkTokens(tokens, token => {
        if (token.type === 'link' && issueUrl.test(token.href)) {
            found = true;
        }
        if (token.type === 'text' && !token.tokens && issueReference.test(token.text)) {
            found = true;
        }
    });
    return found;
}

function readSections(tokens, type) {
    const sections = new Map();
    let section;
    for (const token of tokens) {
        if (token.type === 'heading') {
            section = token.text.trim().toLowerCase();
        } else if (section) {
            sections.set(section, (sections.get(section) ?? '') + token.raw);
        }
    }
    for (const name of requiredSections) {
        const content = sections.get(name.toLowerCase())?.trim();
        if (!content) {
            throw new Error(`PR body must include a non-empty "${name}" section.`);
        }
        const allowsNone = name === 'Tests' || name === 'Breaking Changes' ||
            (name === 'Performance' && type !== 'perf');
        if (!allowsNone && /^none$/i.test(content)) {
            throw new Error(`The "${name}" section must describe the change instead of "None".`);
        }
    }
    return sections;
}

export function validatePullRequest(title, body) {
    const { type, breaking } = validateTitle(title);
    const description = (body ?? '').replace(/<!--[\s\S]*?(?:-->|$)/g, '').trim();
    if (!description) {
        throw new Error('PR body is required (--body or --body-file).');
    }
    if (cjkPattern.test(description)) {
        throw new Error('PR body must be written in English.');
    }
    const tokens = marked.lexer(description);
    const sections = readSections(tokens, type);
    if (type === 'feat' && !hasIssueReference(tokens)) {
        throw new Error('A feat PR must reference the approved GitHub issue, e.g. "Closes #123".');
    }
    const none = /^none$/i.test(sections.get('breaking changes').trim());
    if (breaking && none) {
        throw new Error('Describe the impact and migration in "Breaking Changes" for a PR title with "!".');
    }
    if (!breaking && !none) {
        throw new Error('Add "!" after the scope for a breaking change or write "None" in "Breaking Changes".');
    }
}

export function validateCommits(base, head, cwd = repoRoot) {
    const log = execFileSync('git', [
        'log', '-z', '--format=%h%x00%P%x00%B', '--end-of-options', `${base}..${head}`, '--',
    ], { cwd, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
    const errors = [];
    const fields = log.split('\0');
    for (let i = 0; i + 2 < fields.length; i += 3) {
        const [hash, parents, message] = fields.slice(i, i + 3);
        const title = message.split(/\r?\n/, 1)[0];
        if (parents.includes(' ') && /^Merge (?:branch|branches|remote-tracking branch|pull request|commit|tag) /.test(title)) {
            continue;
        }
        try {
            validateTitle(title, `Commit ${hash} title`);
        } catch (error) {
            errors.push(error.message);
        }
    }
    if (errors.length) {
        throw new Error(errors.join('\n'));
    }
}
