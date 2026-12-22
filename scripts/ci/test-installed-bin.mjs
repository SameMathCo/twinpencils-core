#!/usr/bin/env node
// CI/offline gate: Verify @samemathco/specs tarball bin has Node shebang, executable mode in tar,
// and executes directly via a simulated node_modules/.bin/twinpencils-conformance symlink.
// Node 20+ compatible. Uses isolated OS temp directory and always cleans up.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    if (argv[i].startsWith('--') && i + 1 < argv.length) {
      out[argv[i].slice(2)] = argv[++i];
    }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const tarballsDir = args.tarballs ? path.resolve(args.tarballs) : null;
assert(tarballsDir, 'Usage: node scripts/ci/test-installed-bin.mjs --tarballs <dir>');

const specsFiles = fs
  .readdirSync(tarballsDir)
  .filter((f) => /^samemathco-specs-.*\.tgz$/.test(f))
  .sort();
assert.equal(specsFiles.length, 1, `Expected 1 samemathco-specs-*.tgz tarball in ${tarballsDir}, found: ${specsFiles.join(', ')}`);
const tgzPath = path.join(tarballsDir, specsFiles[0]);

const tarList = execFileSync('tar', ['-tvzf', tgzPath], { encoding: 'utf8' });
const compareLine = tarList.split('\n').find((l) => l.endsWith('package/conformance/compare.mjs'));
assert.ok(compareLine, 'package/conformance/compare.mjs missing from tarball');
assert.match(compareLine, /^-rwx/, `Expected executable mode on package/conformance/compare.mjs, got: ${compareLine}`);

const sandboxDir = fs.mkdtempSync(path.join(os.tmpdir(), 'twinpencils-bin-test-'));
try {
  const pkgTarget = path.join(sandboxDir, 'node_modules/@samemathco/specs');
  const binDir = path.join(sandboxDir, 'node_modules/.bin');
  fs.mkdirSync(pkgTarget, { recursive: true });
  fs.mkdirSync(binDir, { recursive: true });

  execFileSync('tar', ['-xzf', tgzPath, '--strip-components=1', '-C', pkgTarget]);

  const pkgJson = JSON.parse(fs.readFileSync(path.join(pkgTarget, 'package.json'), 'utf8'));
  assert.equal(pkgJson.bin?.['twinpencils-conformance'], './conformance/compare.mjs');

  const binScript = path.join(pkgTarget, pkgJson.bin['twinpencils-conformance']);
  const firstLine = fs.readFileSync(binScript, 'utf8').split('\n')[0];
  assert.equal(firstLine, '#!/usr/bin/env node', `Expected #!/usr/bin/env node shebang, got: ${firstLine}`);
  const mode = fs.statSync(binScript).mode;
  assert.equal(mode & 0o111, 0o111, `Expected 0o111 executable bits on disk, got octal ${(mode & 0o777).toString(8)}`);

  const binLink = path.join(binDir, 'twinpencils-conformance');
  fs.symlinkSync('../@samemathco/specs/conformance/compare.mjs', binLink);

  // Case A: MATCH (exit 0)
  const matchOut = execFileSync(
    binLink,
    ['permitted', path.join(pkgTarget, 'reference-data/installments/v1/expected/permitted.json')],
    { encoding: 'utf8' },
  );
  const matchParsed = JSON.parse(matchOut);
  assert.equal(matchParsed.length, 1);
  assert.equal(matchParsed[0].id, 'permitted');
  assert.equal(matchParsed[0].verdict, 'MATCH');

  // Case B: MISMATCH (exit 1)
  let mismatchStatus = null;
  let mismatchParsed = null;
  try {
    execFileSync(
      binLink,
      ['permitted', path.join(pkgTarget, 'reference-data/installments/v1/reports/stale-interest.json')],
      { encoding: 'utf8' },
    );
    assert.fail('Expected non-zero exit code for MISMATCH');
  } catch (err) {
    mismatchStatus = err.status;
    mismatchParsed = JSON.parse(err.stdout);
  }
  assert.equal(mismatchStatus, 1, 'Expected exit code 1 for MISMATCH');
  assert.equal(mismatchParsed[0].verdict, 'MISMATCH');
  assert.ok(mismatchParsed[0].differences.length > 0);

  // Case C: --all (30/30 MATCH, exit 0)
  const allOut = execFileSync(
    binLink,
    ['--all', path.join(pkgTarget, 'reference-data/installments/v1/expected')],
    { encoding: 'utf8' },
  );
  const allParsed = JSON.parse(allOut);
  assert.equal(allParsed.length, 30);
  assert.ok(allParsed.every((r) => r.verdict === 'MATCH'), 'Expected all 30 golden cases to MATCH');

  // Case D: usage error (exit 2)
  let usageStatus = null;
  try {
    execFileSync(binLink, [], { encoding: 'utf8', stdio: 'pipe' });
    assert.fail('Expected exit code 2 for missing arguments');
  } catch (err) {
    usageStatus = err.status;
  }
  assert.equal(usageStatus, 2, 'Expected exit code 2 for usage error');

  console.log(
    JSON.stringify(
      {
        test: 'test-installed-bin',
        status: 'PASS',
        nodeVersion: process.version,
        tarModeEntry: compareLine.trim(),
        shebang: firstLine,
        directInvocationMatchExit0: true,
        directInvocationMismatchExit1: true,
        directInvocationAllCases: allParsed.length,
        directInvocationUsageExit2: true,
      },
      null,
      2,
    ),
  );
} finally {
  fs.rmSync(sandboxDir, { recursive: true, force: true });
}
