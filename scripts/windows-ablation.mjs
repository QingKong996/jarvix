import { spawn } from 'node:child_process';
import { mkdirSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { performance } from 'node:perf_hooks';

const [phase, variant] = process.argv.slice(2);
const temp = process.env.RUNNER_TEMP;
const home = process.env.CARGO_HOME || join(process.env.USERPROFILE, '.cargo');
const tar = join(process.env.SystemRoot, 'System32', 'tar.exe');
const snapshots = join(temp, 'snapshots');
const workspace = process.cwd();
const host = 'x86_64-pc-windows-msvc';
const members = readdirSync('crates').filter(name => name.startsWith('jarvix-'));
const elapsed = start => ((performance.now() - start) / 1000).toFixed(3);

async function run(label, command, args, env = {}) {
  const start = performance.now();
  const child = spawn(command, args, { env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'inherit'] });
  const output = [];
  child.stdout.on('data', data => output.push(data));
  await new Promise((resolve, reject) => {
    child.on('error', reject);
    child.on('close', code => code === 0 ? resolve() : reject(Error(label + ' exited with ' + code)));
  });
  console.log('MEASURE', label, elapsed(start));
  return Buffer.concat(output).toString('utf8');
}

async function pack(name, base, paths) {
  const file = join(snapshots, name + '.tar');
  await run('pack-' + name, tar, ['-cf', file, '-C', base, ...paths]);
  console.log('SIZE', name, Math.round(statSync(file).size / 1048576));
}

function unpack(name, base) {
  return run('unpack-' + name, tar, ['-xf', join(snapshots, name + '.tar'), '-C', base]);
}

async function metadata(platform = false) {
  const filter = platform ? ['--filter-platform', host] : [];
  const data = await run('metadata', 'cargo', ['metadata', '--locked', '--format-version', '1', ...filter]);
  console.log('PACKAGES', JSON.parse(data).packages.length);
}

async function seed() {
  mkdirSync(snapshots);
  await pack('target', workspace, ['target']);
  await pack('original', home, ['registry']);
  await metadata();
  await pack('indexed', home, ['registry/cache', 'registry/index']);
  await pack('expanded', home, ['registry']);
}

async function compile(label, args, env = {}) {
  const data = await run(label, 'cargo', ['test', '--locked', '--no-run', '--timings',
    '--message-format=json-render-diagnostics', ...args], env);
  const artifacts = data.trim().split(/\r?\n/).map(line => JSON.parse(line))
    .filter(entry => entry.reason === 'compiler-artifact');
  const rebuilt = artifacts.filter(a => !a.fresh && !a.target.name.startsWith('jarvix'));
  const binaries = artifacts.filter(a => a.profile.test && a.executable).map(a => a.target.name).sort();
  console.log('ARTIFACTS', label, 'external or integration rebuilt', rebuilt.length,
    rebuilt.slice(0, 14).map(a => a.target.name).join(','), 'tests', binaries.join(','));
  const html = readFileSync('target/cargo-timings/cargo-timing.html', 'utf8');
  const units = html.match(/(?:const|var|let) UNIT_DATA\s*=\s*(\[[\s\S]*?\]);/);
  if (units) {
    const local = JSON.parse(units[1]).filter(u => u.name.startsWith('jarvix'));
    console.log('UNITS', label, JSON.stringify(local.map(u => [u.name, u.target, u.start, u.duration])));
  }
  return artifacts.filter(a => !a.package_id.startsWith('path+'))
    .map(a => a.package_id + ':' + a.target.kind + ':' + a.features.join(',')).sort();
}

async function compare() {
  await metadata();
  const all = ['--workspace'];
  const subset = {
    remaining: ['--workspace', '--exclude', 'jarvix-runtime'],
    runtime: ['-p', 'jarvix-runtime'],
    linker: all,
  }[variant];
  const alternate = variant === 'linker' ? { CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER: 'rust-lld' } : {};
  const reference = await compile('A1', all);
  for (const label of ['B1', 'B2', 'A2']) {
    await run('clean', 'cargo', ['clean', ...members.flatMap(member => ['-p', member])]);
    const test = label.startsWith('B');
    const actual = await compile(label, test ? subset : all, test ? alternate : {});
    const missing = reference.filter(a => !actual.includes(a));
    const extra = actual.filter(a => !reference.includes(a));
    console.log('FEATURES', label, 'missing', missing.length, 'added', extra.length,
      extra.slice(0, 15).map(a => a.split('#').at(-1).split(':')[0]).join(','));
  }
}

async function restore() {
  const start = performance.now();
  const archive = ['original', 'expanded'].includes(variant) ? variant : 'indexed';
  await unpack(archive, home);
  if (variant === 'overlap') {
    await Promise.all([unpack('target', workspace), metadata()]);
  } else {
    await unpack('target', workspace);
    await metadata(variant === 'platform');
  }
  console.log('MEASURE ready', elapsed(start));
  await compile('workspace', ['--workspace']);
  console.log('MEASURE ready-built', elapsed(start));
  await run('nextest-list', 'cargo', ['nextest', 'list', '--workspace', '--locked', '--list-type', 'binaries-only']);
  console.log('MEASURE total', elapsed(start));
}

if (phase === 'build') await compare();
if (phase === 'seed') await seed();
if (phase === 'restore') await restore();
