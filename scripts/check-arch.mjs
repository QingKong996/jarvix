import { execFileSync } from 'node:child_process';
import { readdirSync, readFileSync } from 'node:fs';
import { extname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../', import.meta.url));
const ignoredDirs = new Set(['.git', 'node_modules', 'target', 'mutants.out', 'mutants.out.old']);
const sourceExts = new Set(['.rs', '.mjs', '.js', '.ts']);
const maxProdLines = 800;
const maxTestLines = 900;

const cratePolicy = {
    'jarvix-core': {
        allowedInternal: new Set(),
        forbiddenExternal: new Set([
            'clap', 'genai', 'portable-pty', 'ratatui', 'reqwest', 'termina', 'tui-markdown',
        ]),
    },
    'jarvix-adapter': {
        allowedInternal: new Set(['jarvix-core']),
        forbiddenExternal: new Set([
            'clap', 'portable-pty', 'ratatui', 'termina', 'tui-markdown',
        ]),
    },
    'jarvix-session': {
        allowedInternal: new Set(['jarvix-core']),
        forbiddenExternal: new Set([
            'clap', 'futures-util', 'genai', 'portable-pty', 'ratatui', 'reqwest', 'serde_json', 'termina', 'tokio', 'tokio-util', 'tui-markdown',
        ]),
    },
    'jarvix-runtime': {
        allowedInternal: new Set(['jarvix-core', 'jarvix-adapter', 'jarvix-session']),
        forbiddenExternal: new Set(['clap', 'ratatui', 'termina', 'tui-markdown']),
    },
    'jarvix-transport': {
        allowedInternal: new Set(['jarvix-runtime']),
        forbiddenExternal: new Set(['clap', 'genai', 'portable-pty', 'ratatui', 'termina', 'tui-markdown']),
    },
    'jarvix-cli': {
        allowedInternal: new Set(['jarvix-transport']),
        forbiddenExternal: new Set(['genai', 'portable-pty', 'reqwest']),
    },
    'jarvix-gui': {
        allowedInternal: new Set(['jarvix-transport']),
        forbiddenExternal: new Set(['genai', 'portable-pty', 'reqwest']),
    },
};

const guiDomainPolicy = {
    main: new Set(['hub', 'state', 'view']),
    view: new Set(['hub', 'state']),
    hub: new Set(['state']),
    state: new Set(),
};

const cliDomainPolicy = {
    main: new Set(['tui']),
    tui: new Set(),
};

const executionModules = ['project', 'workspace', 'execution', 'operations', 'open', 'shell', 'apply_patch', 'view_image', 'agents', 'skills', 'config', 'models', 'checkpoint', 'session_store', 'subagent'];
const runtimeDomainPolicy = {
    project: new Set(),
    main: new Set(executionModules),
    open: new Set(executionModules.filter((name) => name !== 'open')),
    operations: new Set(['workspace', 'config', 'models', 'skills', 'session_store', 'project']),
    execution: new Set(['subagent']),
    workspace: new Set(['execution', 'shell', 'apply_patch', 'view_image', 'agents', 'skills', 'config', 'models', 'checkpoint', 'session_store', 'subagent', 'project']),
    shell: new Set(['project']),
    apply_patch: new Set(['project']),
    view_image: new Set(['project']),
    agents: new Set(['apply_patch', 'shell', 'project']),
    skills: new Set(['apply_patch', 'shell', 'project']),
    config: new Set(['project']),
    models: new Set(['config']),
    checkpoint: new Set(['project']),
    session_store: new Set(['project']),
    subagent: new Set(['apply_patch', 'shell', 'view_image', 'session_store', 'project']),
};

const pureCrates = new Set(['jarvix-core', 'jarvix-session']);
const forbiddenStdIoModules = new Set(['fs', 'net', 'process', 'env']);
const forbiddenTokioIoModules = new Set(['fs', 'net', 'process']);

const tuiModulePolicy = {
    tui: new Set(['controller', 'state', 'view']),
    controller: new Set(['state']),
    view: new Set(['composer', 'state', 'theme']),
    state: new Set(['composer', 'motion', 'transcript']),
    transcript: new Set(['state', 'theme']),
    composer: new Set(['theme']),
    motion: new Set(['theme']),
    theme: new Set(),
};

function collectFiles(dir, out = []) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
        if (entry.isDirectory()) {
            if (!ignoredDirs.has(entry.name)) {
                collectFiles(join(dir, entry.name), out);
            }
        } else if (sourceExts.has(extname(entry.name))) {
            out.push(join(dir, entry.name));
        }
    }
    return out;
}

function toPosixRel(filePath) {
    return relative(repoRoot, filePath).replaceAll('\\', '/');
}

function isTestFile(relPath) {
    return (
        /(?:^|\/)(?:.*_)?tests\.rs$/.test(relPath) ||
        /(?:^|\/)tests\/.*\.rs$/.test(relPath)
    );
}

function stripRustCommentsAndLiterals(src) {
    const n = src.length;
    const out = [];
    let i = 0;

    while (i < n) {
        const ch = src[i];
        if (ch === '/' && src[i + 1] === '/') {
            i += 2;
            while (i < n && src[i] !== '\n') {
                i++;
            }
            continue;
        }
        if (ch === '/' && src[i + 1] === '*') {
            let depth = 1;
            i += 2;
            while (i < n && depth > 0) {
                if (src[i] === '/' && src[i + 1] === '*') {
                    depth++;
                    i += 2;
                } else if (src[i] === '*' && src[i + 1] === '/') {
                    depth--;
                    i += 2;
                } else {
                    if (src[i] === '\n') {
                        out.push('\n');
                    }
                    i++;
                }
            }
            out.push(' ');
            continue;
        }
        if (ch === 'r' || ch === 'b' || ch === 'c') {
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
                    i = k + 1;
                    while (i < n) {
                        if (src.startsWith(close, i)) {
                            i += close.length;
                            break;
                        }
                        if (src[i] === '\n') {
                            out.push('\n');
                        }
                        i++;
                    }
                    out.push('""');
                    continue;
                }
            }
        }
        if (ch === '"') {
            i++;
            while (i < n) {
                if (src[i] === '\\') {
                    if (src[i + 1] === '\n') {
                        out.push('\n');
                    }
                    i += 2;
                    continue;
                }
                if (src[i] === '"') {
                    i++;
                    break;
                }
                if (src[i] === '\n') {
                    out.push('\n');
                }
                i++;
            }
            out.push('""');
            continue;
        }
        if (ch === "'") {
            if (src[i + 1] === '\\') {
                let k = i + 2;
                while (k < n && src[k] !== "'" && src[k] !== '\n') {
                    k++;
                }
                if (src[k] === "'") {
                    i = k + 1;
                    out.push("''");
                    continue;
                }
            } else if (i + 2 < n && src[i + 2] === "'" && src[i + 1] !== '\n') {
                i += 3;
                out.push("''");
                continue;
            }
        }
        out.push(ch);
        i++;
    }
    return out.join('');
}

function splitTopLevelCommas(text) {
    const parts = [];
    let depth = 0;
    let start = 0;
    for (let i = 0; i < text.length; i++) {
        if (text[i] === '{') {
            depth++;
        } else if (text[i] === '}') {
            depth--;
        } else if (text[i] === ',' && depth === 0) {
            parts.push(text.slice(start, i));
            start = i + 1;
        }
    }
    parts.push(text.slice(start));
    return parts.map((part) => part.trim()).filter(Boolean);
}

function expandUseTree(tree, prefix = []) {
    const cleaned = tree.trim().replace(/\s+as\s+[A-Za-z_][A-Za-z0-9_]*$/, '').trim();
    if (!cleaned || cleaned === '*') {
        return prefix.length ? [prefix] : [];
    }
    const braceStart = cleaned.indexOf('{');
    if (braceStart === -1) {
        const segs = cleaned.split('::').map((s) => s.trim()).filter(Boolean);
        return [[...prefix, ...segs]];
    }
    const braceEnd = cleaned.lastIndexOf('}');
    if (braceEnd === -1) {
        return [];
    }
    const head = cleaned.slice(0, braceStart).replace(/::\s*$/, '').trim();
    const headSegs = head ? head.split('::').map((s) => s.trim()).filter(Boolean) : [];
    const inner = cleaned.slice(braceStart + 1, braceEnd);
    const out = [];
    for (const item of splitTopLevelCommas(inner)) {
        if (item === 'self') {
            out.push([...prefix, ...headSegs]);
        } else {
            out.push(...expandUseTree(item, [...prefix, ...headSegs]));
        }
    }
    return out;
}

function extractInternalPaths(stripped) {
    const paths = [];
    const useRegex = /\buse\s+([^;]+);/g;
    let match;
    while ((match = useRegex.exec(stripped)) !== null) {
        for (const expanded of expandUseTree(match[1])) {
            if (expanded[0] === 'crate' || expanded[0] === 'super' || expanded[0] === 'self') {
                paths.push(expanded);
            }
        }
    }
    const withoutUses = stripped.replace(useRegex, ' ');
    const inlineRegex = /\b(?:crate|super|self)(?:::[A-Za-z_][A-Za-z0-9_]*)+\b/g;
    while ((match = inlineRegex.exec(withoutUses)) !== null) {
        paths.push(match[0].split('::'));
    }
    return paths;
}

function resolveModulePath(fileModPath, refSegments) {
    if (refSegments[0] === 'crate') {
        return refSegments.slice(1);
    }
    if (refSegments[0] === 'self') {
        return [...fileModPath, ...refSegments.slice(1)];
    }
    let supers = 0;
    while (refSegments[supers] === 'super') {
        supers++;
    }
    const baseLen = Math.max(0, fileModPath.length - supers);
    return [...fileModPath.slice(0, baseLen), ...refSegments.slice(supers)];
}

function findCycle(graph) {
    const state = new Map();
    const stack = [];

    function dfs(node) {
        state.set(node, 1);
        stack.push(node);
        for (const next of graph.get(node) ?? []) {
            const nextState = state.get(next) ?? 0;
            if (nextState === 1) {
                const start = stack.indexOf(next);
                return [...stack.slice(start), next];
            }
            if (nextState === 0) {
                const cycle = dfs(next);
                if (cycle) {
                    return cycle;
                }
            }
        }
        stack.pop();
        state.set(node, 2);
        return null;
    }

    for (const node of graph.keys()) {
        if ((state.get(node) ?? 0) === 0) {
            const cycle = dfs(node);
            if (cycle) {
                return cycle;
            }
        }
    }
    return null;
}

function checkFileSizes(files, violations) {
    let maxProd = 0;
    let maxTest = 0;
    for (const filePath of files) {
        const rel = toPosixRel(filePath);
        const lineCount = readFileSync(filePath, 'utf8').split(/\r?\n/).length;
        const testFile = isTestFile(rel);
        const limit = testFile ? maxTestLines : maxProdLines;
        if (testFile) {
            maxTest = Math.max(maxTest, lineCount);
        } else {
            maxProd = Math.max(maxProd, lineCount);
        }
        if (lineCount > limit) {
            violations.push(
                `[file-size] ${rel} has ${lineCount} lines (limit ${limit} for ${testFile ? 'test' : 'production'} files)`,
            );
        }
    }
    return { maxProd, maxTest };
}

function checkTestDecoupling(files, violations) {
    for (const filePath of files) {
        const rel = toPosixRel(filePath);
        if (!rel.endsWith('.rs') || isTestFile(rel)) {
            continue;
        }
        const stripped = stripRustCommentsAndLiterals(readFileSync(filePath, 'utf8'));

        const cfgTestRegex = /#\[\s*cfg\s*\(\s*test\s*\)\s*\]/g;
        let match;
        while ((match = cfgTestRegex.exec(stripped)) !== null) {
            const after = stripped.slice(match.index + match[0].length);
            if (!/^\s*mod\s+[A-Za-z_][A-Za-z0-9_]*\s*;/.test(after)) {
                violations.push(
                    `[test-coupling] ${rel}: #[cfg(test)] in production file may only declare an external test module (mod tests;)`,
                );
                break;
            }
        }

        if (/#\[\s*(?:[A-Za-z0-9_]+::)*test\b/.test(stripped) || /\bproptest!\s*[({[]/.test(stripped)) {
            violations.push(
                `[test-coupling] ${rel}: test definitions must live in dedicated *tests.rs or tests/ files`,
            );
        }
    }
}

function checkCrateLayers(violations) {
    const raw = execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], {
        cwd: repoRoot,
        encoding: 'utf8',
    });
    const metadata = JSON.parse(raw);
    const workspaceNames = new Set(metadata.packages.map((pkg) => pkg.name));
    const graph = new Map();

    for (const pkg of metadata.packages) {
        const policy = cratePolicy[pkg.name];
        if (!policy) {
            violations.push(`[crate-layer] Undeclared workspace crate "${pkg.name}" in scripts/check-arch.mjs`);
            continue;
        }
        const edges = new Set();
        graph.set(pkg.name, edges);

        for (const dep of pkg.dependencies) {
            if (dep.kind !== null) {
                continue;
            }
            if (workspaceNames.has(dep.name)) {
                edges.add(dep.name);
                if (!policy.allowedInternal.has(dep.name)) {
                    violations.push(`[crate-layer] ${pkg.name} must not depend on workspace crate ${dep.name}`);
                }
            } else if (policy.forbiddenExternal.has(dep.name)) {
                violations.push(`[crate-layer] ${pkg.name} must not depend on external crate ${dep.name}`);
            }
        }
    }

    const cycle = findCycle(graph);
    if (cycle) {
        violations.push(`[crate-layer] Circular crate dependency detected: ${cycle.join(' -> ')}`);
    }
}

function checkModuleLayers(files, violations, crate, policy) {
    const cratePrefix = 'crates/' + crate + '/src/';
    const domainGraph = new Map(Object.keys(policy).map((name) => [name, new Set()]));
    const domainSet = new Set(Object.keys(policy));
    const tuiSet = new Set(Object.keys(tuiModulePolicy));

    for (const filePath of files) {
        const rel = toPosixRel(filePath);
        if (!rel.startsWith(cratePrefix) || !rel.endsWith('.rs') || isTestFile(rel)) {
            continue;
        }
        const subPath = rel.slice(cratePrefix.length, -3);
        const modPath = subPath === 'main' || subPath === 'lib' ? [] : subPath.split('/');
        const fromDomain = modPath.length === 0 ? 'main' : modPath[0];
        if (!domainSet.has(fromDomain)) {
            violations.push(`[module-layer] Undeclared ${crate} domain "${fromDomain}" (${rel})`);
            continue;
        }
        const fromTui =
            fromDomain === 'tui' ? (modPath.length === 1 ? 'tui' : modPath[1]) : null;
        if (fromTui && !tuiSet.has(fromTui)) {
            violations.push(`[module-layer] Undeclared tui module "${fromTui}" (${rel})`);
            continue;
        }

        const stripped = stripRustCommentsAndLiterals(readFileSync(filePath, 'utf8'));
        if (crate === 'jarvix-gui' && ['hub', 'state'].includes(fromDomain) && /\bnsh_\w+\b/.test(stripped)) {
            violations.push(`[module-layer] ${rel} must be independent of NSH`);
        }
        if (crate === 'jarvix-cli' || crate === 'jarvix-gui') {
            const forbidden = /\b(?:jarvix_core|jarvix_adapter|jarvix_session|jarvix_runtime|Core|Runtime|Workspace|TurnRequest|SubagentManager|ModelManager)\b/;
            const reference = forbidden.exec(stripped);
            if (reference) {
                violations.push(`[client-boundary] ${rel} must access execution through jarvix-transport, found ${reference[0]}`);
            }
        }
        for (const refSegs of extractInternalPaths(stripped)) {
            const resolved = resolveModulePath(modPath, refSegs);
            if (resolved.length === 0) {
                continue;
            }
            const toDomain = domainSet.has(resolved[0]) ? resolved[0] : 'main';
            if (toDomain !== fromDomain) {
                domainGraph.get(fromDomain).add(toDomain);
                if (!policy[fromDomain].has(toDomain)) {
                    violations.push(
                        `[module-layer] ${rel} (${fromDomain}) must not depend on domain "${toDomain}" via ${refSegs.join('::')}`,
                    );
                }
            }

            if (fromTui && resolved[0] === 'tui') {
                const toTui = resolved.length >= 2 && tuiSet.has(resolved[1]) ? resolved[1] : 'tui';
                if (toTui !== fromTui && !tuiModulePolicy[fromTui].has(toTui)) {
                    violations.push(
                        `[module-layer] ${rel} (tui::${fromTui}) must not depend on tui::${toTui} via ${refSegs.join('::')}`,
                    );
                }
            }
        }
    }

    const cycle = findCycle(domainGraph);
    if (cycle) {
        violations.push(`[module-layer] Circular ${crate} domain dependency: ${cycle.join(' -> ')}`);
    }
}

function checkPureCrates(files, violations) {
    const useRegex = /\buse\s+([^;]+);/g;
    const inlineIoRegex = /\b(?:std::(?:fs|net|process|env)|tokio::(?:fs|net|process))\b/;
    for (const filePath of files) {
        const rel = toPosixRel(filePath);
        if (!rel.endsWith('.rs') || isTestFile(rel)) {
            continue;
        }
        const crateMatch = /^crates\/([^/]+)\/src\//.exec(rel);
        if (!crateMatch || !pureCrates.has(crateMatch[1])) {
            continue;
        }
        const stripped = stripRustCommentsAndLiterals(readFileSync(filePath, 'utf8'));
        let match;
        useRegex.lastIndex = 0;
        while ((match = useRegex.exec(stripped)) !== null) {
            for (const expanded of expandUseTree(match[1])) {
                if (
                    (expanded[0] === 'std' && forbiddenStdIoModules.has(expanded[1])) ||
                    (expanded[0] === 'tokio' && forbiddenTokioIoModules.has(expanded[1]))
                ) {
                    violations.push(
                        `[pure-crate] ${rel} (${crateMatch[1]}) must not import ${expanded[0]}::${expanded[1]}`,
                    );
                }
            }
        }
        const inlineMatch = inlineIoRegex.exec(stripped.replace(useRegex, ' '));
        if (inlineMatch) {
            violations.push(
                `[pure-crate] ${rel} (${crateMatch[1]}) must not perform direct external I/O (${inlineMatch[0]})`,
            );
        }
    }
}

try {
    const files = collectFiles(repoRoot);
    const violations = [];
    const { maxProd, maxTest } = checkFileSizes(files, violations);
    checkTestDecoupling(files, violations);
    checkPureCrates(files, violations);
    checkCrateLayers(violations);
    checkModuleLayers(files, violations, 'jarvix-cli', cliDomainPolicy);
    checkModuleLayers(files, violations, 'jarvix-gui', guiDomainPolicy);
    checkModuleLayers(files, violations, 'jarvix-runtime', runtimeDomainPolicy);

    if (violations.length > 0) {
        for (const message of violations) {
            console.error(message);
        }
        process.exitCode = 1;
    } else {
        console.log(
            `Architecture checks passed (${files.length} files, max prod ${maxProd}/${maxProdLines} lines, max test ${maxTest}/${maxTestLines} lines).`,
        );
    }
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
