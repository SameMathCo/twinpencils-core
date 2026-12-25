#!/usr/bin/env node
// Runs the tests that reporters attached to issues (`tests/reports/*.test.mjs`), unchanged, against a package.
//   node scripts/ci/run-reports.mjs --package dist/unpacked/npm-core     a build of yours (a folder with package.json, unpacked)
//   node scripts/ci/run-reports.mjs --published 0.14.0                   the package users get from npm
//   node scripts/ci/run-reports.mjs --published 0.14.0 --must-fail NAME  a new report has to fail on the last release first
//   --only NAME[,NAME]  just these files
// The tests import '@samemathco/twinpencils-core' by name, so they run here exactly as they did for the reporter.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const NAME = '@samemathco/twinpencils-core';
const stop = text => { console.error(text); process.exit(2); };
const args = {};
const allowed = new Set(['package', 'published', 'reports', 'must-fail', 'only']);
for (let i = 2; i < process.argv.length; i += 2) {
  const flag = process.argv[i];
  if (!flag.startsWith('--')) stop(`Unexpected argument: ${flag}`);
  const key = flag.slice(2);
  if (!allowed.has(key)) stop(`Unknown flag: ${flag}`);
  const val = process.argv[i + 1];
  if (val === undefined || val.startsWith('--')) stop(`Missing value for ${flag}`);
  args[key] = val;
}
if (!args.package === !args.published) stop('Give either --package DIR or --published VERSION.');
if (args.published && !/^\d+\.\d+\.\d+[\w.-]*$|^(latest|next)$/.test(args.published)) stop(`Not a version: ${args.published}`);

const reports = path.resolve(args.reports ?? path.join(path.dirname(fileURLToPath(import.meta.url)), '../../tests/reports'));
if (!fs.existsSync(reports)) stop(`Reports directory not found: ${reports}`);
const wanted = (args['must-fail'] ?? args.only)?.split(',').map(s => s.trim()).filter(Boolean);
const files = fs.readdirSync(reports).filter(f => f.endsWith('.test.mjs') && (!wanted || wanted.includes(f.replace(/\.test\.mjs$/, '')))).sort();
if (!files.length || (wanted && files.length !== wanted.length)) {
  stop(`Not found in ${reports}: ${wanted?.filter(w => !files.includes(`${w}.test.mjs`)).join(', ') ?? '*.test.mjs'}`);
}

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'reports-'));
try {
  fs.writeFileSync(path.join(dir, 'package.json'), '{"private":true,"type":"module"}');
  if (args.published) {
    const npm = spawnSync('npm', ['install', '--ignore-scripts', '--no-audit', '--no-fund', '--silent', `${NAME}@${args.published}`], { cwd: dir, stdio: 'inherit', shell: process.platform === 'win32' });
    if (npm.status !== 0) stop(`npm install ${NAME}@${args.published} failed`);
  } else {
    const pkgDir = path.resolve(args.package);
    if (!fs.existsSync(path.join(pkgDir, 'package.json'))) stop(`Not a package directory (missing package.json): ${pkgDir}`);
    fs.mkdirSync(path.join(dir, 'node_modules', path.dirname(NAME)), { recursive: true });
    fs.symlinkSync(pkgDir, path.join(dir, 'node_modules', NAME), process.platform === 'win32' ? 'junction' : 'dir');
  }
  const { version } = JSON.parse(fs.readFileSync(path.join(dir, 'node_modules', NAME, 'package.json'), 'utf8'));
  const wrong = [];
  for (const file of files) {
    fs.copyFileSync(path.join(reports, file), path.join(dir, file));
    const run = spawnSync(process.execPath, ['--test', '--test-reporter=tap', file], { cwd: dir, encoding: 'utf8', maxBuffer: 1 << 28 });
    const lines = run.stdout.split('\n');
    const failed = lines.filter(l => /^not ok \d+/.test(l) && !/# TODO/i.test(l));
    const passed = lines.filter(l => /^ok \d+/.test(l)).length;
    // Node counts an empty file as passed, and a file that can't start as failed. Neither says anything about the library.
    const testPlanMatch = lines.map(l => l.match(/^# tests (\d+)/)).find(Boolean);
    const testCount = testPlanMatch ? Number(testPlanMatch[1]) : 0;
    const ran = testCount > 0 && (passed + failed.length) > 0 && lines.some(l => /^(not )?ok \d+ - /.test(l) && !l.includes(file));
    const red = run.status !== 0 || failed.length > 0;
    if (!ran || red !== Boolean(args['must-fail'])) wrong.push(file);
    console.log(ran ? `${red ? 'FAIL' : 'pass'}  ${file}  ${passed} passed, ${failed.length} failed` : `NONE  ${file}  no test ran`);
    if (red && (!ran || !args['must-fail'])) console.log(failed.map(l => `      ${l}`).join('\n') || run.stdout.slice(-2000) + run.stderr.slice(-2000));
  }
  console.log(`${NAME} ${version}: ${files.length} file(s), ${args['must-fail'] ? 'each has to fail' : 'each has to pass'}, ${wrong.length} wrong`);
  process.exitCode = wrong.length ? 1 : 0;
} finally {
  fs.rmSync(dir, { recursive: true, force: true });
}
