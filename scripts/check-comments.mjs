import { readdirSync, readFileSync } from 'node:fs';
import { extname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const ignoredDirs = new Set(['.git', 'node_modules', 'target', 'mutants.out', 'mutants.out.old']);
const sourceExts = new Set(['.rs', '.mjs', '.js', '.ts']);
const declarationPattern =
    /\b(?:spdx-license-identifier|copyright|licensed under|apache license|mit license|derived from|adapted from|ported from|copied from|verbatim\b.*\bfrom|test cases adapted from)\b|^\s*\/\/\s*source:\s*https?:\/\//im;
const jsRegexKeywords = new Set([
    'return', 'throw', 'case', 'in', 'instanceof', 'typeof', 'void', 'delete', 'new', 'else', 'do', 'of', 'await', 'yield',
]);

function collectSourceFiles(dir, out = []) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
        if (entry.isDirectory()) {
            if (!ignoredDirs.has(entry.name)) {
                collectSourceFiles(join(dir, entry.name), out);
            }
        } else if (sourceExts.has(extname(entry.name))) {
            out.push(join(dir, entry.name));
        }
    }
    return out;
}

function scanSourceComments(src, isRust) {
    const n = src.length;
    const commentLines = new Map();
    const codeLines = new Set();
    let i = 0;
    let line = 1;
    let canStartRegex = true;

    const recordComment = (ln, text) => {
        const prev = commentLines.get(ln);
        commentLines.set(ln, prev ? `${prev}\n${text}` : text);
    };

    const skipQuoted = (quote) => {
        codeLines.add(line);
        i++;
        while (i < n) {
            const c = src[i];
            if (c === '\\') {
                if (src[i + 1] === '\n') {
                    line++;
                }
                i += 2;
                continue;
            }
            if (c === quote) {
                i++;
                break;
            }
            if (c === '\n') {
                line++;
            } else if (c !== '\r' && c !== ' ' && c !== '\t') {
                codeLines.add(line);
            }
            i++;
        }
    };

    while (i < n) {
        const ch = src[i];

        if (ch === '\n') {
            line++;
            i++;
            continue;
        }
        if (ch === ' ' || ch === '\t' || ch === '\r') {
            i++;
            continue;
        }

        if (!isRust && i === 0 && ch === '#' && src[1] === '!') {
            while (i < n && src[i] !== '\n') {
                i++;
            }
            continue;
        }

        if (isRust && (ch === 'r' || ch === 'b' || ch === 'c')) {
            let j = i;
            if ((ch === 'b' || ch === 'c') && src[j + 1] === 'r') {
                j++;
            }
            if (src[j] === 'r') {
                let k = j + 1;
                while (k < n && src[k] === '#') {
                    k++;
                }
                if (src[k] === '"') {
                    const close = '"' + '#'.repeat(k - (j + 1));
                    codeLines.add(line);
                    i = k + 1;
                    while (i < n) {
                        if (src.startsWith(close, i)) {
                            i += close.length;
                            break;
                        }
                        if (src[i] === '\n') {
                            line++;
                        } else if (src[i] !== '\r' && src[i] !== ' ' && src[i] !== '\t') {
                            codeLines.add(line);
                        }
                        i++;
                    }
                    continue;
                }
            }
        }

        if (ch === '"') {
            skipQuoted('"');
            canStartRegex = false;
            continue;
        }

        if (!isRust && (ch === "'" || ch === '`')) {
            skipQuoted(ch);
            canStartRegex = false;
            continue;
        }

        if (isRust && ch === "'") {
            codeLines.add(line);
            if (src[i + 1] === '\\') {
                let k = i + 2;
                while (k < n && src[k] !== "'" && src[k] !== '\n') {
                    k++;
                }
                if (src[k] === "'") {
                    i = k + 1;
                    continue;
                }
            } else if (i + 2 < n && src[i + 2] === "'" && src[i + 1] !== '\n') {
                i += 3;
                continue;
            }
            i++;
            continue;
        }

        if (ch === '/' && src[i + 1] === '/') {
            const start = i;
            i += 2;
            while (i < n && src[i] !== '\n') {
                i++;
            }
            recordComment(line, src.slice(start, i));
            continue;
        }

        if (ch === '/' && src[i + 1] === '*') {
            let depth = 1;
            let start = i;
            let startLine = line;
            i += 2;
            while (i < n && depth > 0) {
                if (isRust && src[i] === '/' && src[i + 1] === '*') {
                    depth++;
                    i += 2;
                    continue;
                }
                if (src[i] === '*' && src[i + 1] === '/') {
                    depth--;
                    i += 2;
                    continue;
                }
                if (src[i] === '\n') {
                    recordComment(startLine, src.slice(start, i));
                    line++;
                    startLine = line;
                    i++;
                    start = i;
                    continue;
                }
                i++;
            }
            recordComment(startLine, src.slice(start, i));
            continue;
        }

        if (!isRust && ch === '/' && canStartRegex) {
            codeLines.add(line);
            i++;
            let inClass = false;
            while (i < n && src[i] !== '\n') {
                if (src[i] === '\\') {
                    i += 2;
                    continue;
                }
                if (src[i] === '[') {
                    inClass = true;
                } else if (src[i] === ']') {
                    inClass = false;
                } else if (src[i] === '/' && !inClass) {
                    i++;
                    while (i < n && /[a-z]/i.test(src[i])) {
                        i++;
                    }
                    break;
                }
                i++;
            }
            canStartRegex = false;
            continue;
        }

        codeLines.add(line);
        if (!isRust) {
            if (/[a-zA-Z_$]/.test(ch)) {
                const start = i;
                while (i < n && /[a-zA-Z0-9_$]/.test(src[i])) {
                    i++;
                }
                canStartRegex = jsRegexKeywords.has(src.slice(start, i));
                continue;
            }
            if (/[0-9]/.test(ch)) {
                while (i < n && /[0-9a-zA-Z_.]/.test(src[i])) {
                    i++;
                }
                canStartRegex = false;
                continue;
            }
            canStartRegex = '([{:;,=!?&|+-*%^~<>'.includes(ch);
        }
        i++;
    }

    return { commentLines, codeLines };
}

function analyzeFile(filePath) {
    const src = readFileSync(filePath, 'utf8');
    const isRust = extname(filePath) === '.rs';
    const lines = src.split(/\r?\n/);
    const { commentLines, codeLines } = scanSourceComments(src, isRust);

    const headerLines = new Set();
    let seenHeaderComment = false;
    for (let idx = 0; idx < lines.length; idx++) {
        const ln = idx + 1;
        const trimmed = lines[idx].trim();
        if (trimmed === '' || (idx === 0 && trimmed.startsWith('#!'))) {
            if (seenHeaderComment) {
                break;
            }
            continue;
        }
        if (commentLines.has(ln) && !codeLines.has(ln)) {
            headerLines.add(ln);
            seenHeaderComment = true;
        } else {
            break;
        }
    }

    const headerText = [...headerLines].map((ln) => commentLines.get(ln)).join('\n');
    const exemptHeader = headerLines.size > 0 && declarationPattern.test(headerText);

    let nonEmptyLines = 0;
    let exemptCommentOnlyLines = 0;
    let exemptComments = 0;
    let countedComments = 0;

    for (let idx = 0; idx < lines.length; idx++) {
        const ln = idx + 1;
        if (lines[idx].trim().length > 0) {
            nonEmptyLines++;
        }
        const comment = commentLines.get(ln);
        if (comment === undefined) {
            continue;
        }
        const isExempt = (exemptHeader && headerLines.has(ln)) || declarationPattern.test(comment);
        if (isExempt) {
            exemptComments++;
            if (!codeLines.has(ln)) {
                exemptCommentOnlyLines++;
            }
        } else {
            countedComments++;
        }
    }

    return {
        file: relative(repoRoot, filePath).replaceAll('\\', '/'),
        effectiveLines: nonEmptyLines - exemptCommentOnlyLines,
        countedComments,
        exemptComments,
    };
}

try {
    const {
        values: { max },
    } = parseArgs({
        options: {
            max: { type: 'string', default: '0.5' },
        },
    });
    const maxPercent = Number(max);
    if (!Number.isFinite(maxPercent) || maxPercent < 0) {
        throw new Error(`Invalid --max value: ${max}`);
    }

    const results = collectSourceFiles(repoRoot).map(analyzeFile);
    const totalEffectiveLines = results.reduce((sum, item) => sum + item.effectiveLines, 0);
    const totalCountedComments = results.reduce((sum, item) => sum + item.countedComments, 0);
    const totalExemptComments = results.reduce((sum, item) => sum + item.exemptComments, 0);
    const ratio = totalEffectiveLines === 0 ? 0 : (totalCountedComments / totalEffectiveLines) * 100;

    const summary = `Comment ratio: ${ratio.toFixed(2)}% (${totalCountedComments}/${totalEffectiveLines} lines, ${totalExemptComments} declaration lines exempt, limit ${maxPercent.toFixed(2)}%)`;
    if (ratio > maxPercent) {
        console.error(summary);
        const offenders = results
            .filter((item) => item.countedComments > 0)
            .sort((a, b) => b.countedComments - a.countedComments);
        for (const item of offenders) {
            console.error(`  ${item.countedComments}\t${item.file}`);
        }
        process.exitCode = 1;
    } else {
        console.log(summary);
    }
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
