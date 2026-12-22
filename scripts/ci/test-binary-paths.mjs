#!/usr/bin/env node
// CI/offline gate: Scan built WASM, JS glue, CLI binary, all 5 unpacked tarballs, and repo
// for embedded host/CI-runner paths, private refs, candidate banners, placeholders, and secrets.
// Node 20+ compatible. Read-only (writes nothing).
import assert from 'node:assert/strict';
import fs from 'node:fs';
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
const repoDir = path.resolve(args.repo || '.');
const unpackedDir = args.unpacked ? path.resolve(args.unpacked) : null;
const cliBinPath = args['cli-bin'] ? path.resolve(args['cli-bin']) : null;
assert(unpackedDir, 'Usage: node scripts/ci/test-binary-paths.mjs --repo <dir> --unpacked <dir> [--cli-bin <path>]');

const wasmPath = path.join(unpackedDir, 'npm-core/wasm/twinpencils_wasm_bg.wasm');
const wasmJsPath = path.join(unpackedDir, 'npm-core/wasm/twinpencils_wasm.js');

// Construct patterns cleanly so scanning this script does not self-trigger literal checks
const DEV_PATH_PATTERNS = [
  new RegExp('/Users/' + '[A-Za-z0-9._-]+'),
  new RegExp('/home/' + '[A-Za-z0-9._-]+'),
  new RegExp('[A-Za-z]:\\\\Users\\\\' + '[A-Za-z0-9._-]+'),
  new RegExp('D:\\\\a\\\\' + '[A-Za-z0-9._-]+'),
  new RegExp('joelyn' + 'jurkov', 'i'),
  new RegExp('\\.gem' + 'ini/'),
  new RegExp('core-' + 'dist-'),
  new RegExp('Documents/' + 'Codex'),
  new RegExp('(?:^|/)apache2-' + '(candidate|remediated|successor)'),
];

const PRIVATE_REF_PATTERNS = [
  new RegExp('SameMath-' + 'staging', 'i'),
  new RegExp('de86' + 'c5b[0-9a-f]*', 'i'),
  new RegExp('8e6c' + '401[0-9a-f]*', 'i'),
  new RegExp('preview/' + 'cloud-run-readiness', 'i'),
  new RegExp('apps/' + 'web\\b', 'i'),
  new RegExp('packages/' + 'legacy', 'i'),
];

const BANNER_AND_PLACEHOLDER_PATTERNS = [
  new RegExp('Local ' + 'Candidate', 'i'),
  new RegExp('Publication ' + 'Disabled', 'i'),
  new RegExp('Local-' + 'only', 'i'),
  new RegExp('Candidate ' + 'status', 'i'),
  new RegExp('Candidate ' + 'notice', 'i'),
  new RegExp('pending ' + 'authenticated', 'i'),
  new RegExp('provisional' + '\\s+@', 'i'),
  new RegExp('@<' + 'scope>', 'i'),
  new RegExp('<final-' + 'domain>', 'i'),
  new RegExp('<PIN_' + '40_CHAR'),
  new RegExp('SCHEMA_ID_' + 'DECISION\\.md'),
  new RegExp('RIGHTS_AND_' + 'PROVENANCE\\.md'),
];

const SECRET_PATTERNS = [
  new RegExp('-----BEGIN (RSA |EC |OPENSSH |DSA )?' + 'PRIVATE KEY-----'),
  new RegExp('ghp_' + '[A-Za-z0-9]{36}'),
  new RegExp('github_pat_' + '[A-Za-z0-9_]{20,}'),
  new RegExp('npm_' + '[A-Za-z0-9]{36}'),
  new RegExp('AKIA' + '[0-9A-Z]{16}'),
  new RegExp('AIza' + '[0-9A-Za-z\\-_]{35}'),
  new RegExp('sk-' + '[A-Za-z0-9]{32,}'),
];

function walkFiles(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === 'target' || entry.name === 'node_modules' || entry.name === '.git' || entry.name === 'dist') {
        continue;
      }
      walkFiles(full, out);
    } else if (entry.isFile()) {
      out.push(full);
    }
  }
  return out;
}

const findings = [];

function scanBuffer(label, filePath, buf, isBinary) {
  const baseName = path.basename(filePath);
  const text = buf.toString('latin1');

  for (const re of DEV_PATH_PATTERNS) {
    const m = text.match(re);
    if (m) findings.push({ category: 'DEV_OR_RUNNER_PATH', file: label, match: m[0] });
  }
  for (const re of SECRET_PATTERNS) {
    const m = text.match(re);
    if (m) findings.push({ category: 'SECRET', file: label, match: m[0] });
  }
  if (!isBinary) {
    for (const re of PRIVATE_REF_PATTERNS) {
      const m = text.match(re);
      if (m) findings.push({ category: 'PRIVATE_REF', file: label, match: m[0] });
    }
    if (baseName !== 'LICENSE') {
      for (const re of BANNER_AND_PLACEHOLDER_PATTERNS) {
        const m = text.match(re);
        if (m) findings.push({ category: 'BANNER_OR_PLACEHOLDER', file: label, match: m[0] });
      }
    }
  }
}

assert.ok(fs.existsSync(wasmPath), `Missing unpacked WASM binary: ${wasmPath}`);
const wasmBuf = fs.readFileSync(wasmPath);
scanBuffer('unpacked:npm-core/wasm/twinpencils_wasm_bg.wasm', wasmPath, wasmBuf, true);
assert.ok(
  wasmBuf.toString('latin1').includes('/cargo-registry/'),
  'Expected remapped /cargo-registry/ prefix in WASM binary to confirm --remap-path-prefix took effect',
);

assert.ok(fs.existsSync(wasmJsPath), `Missing unpacked WASM JS glue: ${wasmJsPath}`);
scanBuffer('unpacked:npm-core/wasm/twinpencils_wasm.js', wasmJsPath, fs.readFileSync(wasmJsPath), false);

let cliScanned = false;
if (cliBinPath) {
  assert.ok(fs.existsSync(cliBinPath), `Missing CLI binary: ${cliBinPath}`);
  scanBuffer(`cli-bin:${path.basename(cliBinPath)}`, cliBinPath, fs.readFileSync(cliBinPath), true);
  cliScanned = true;
}

const scanRoots = [
  ['rust-core', path.join(unpackedDir, 'rust-core')],
  ['rust-wasm', path.join(unpackedDir, 'rust-wasm')],
  ['rust-cli', path.join(unpackedDir, 'rust-cli')],
  ['npm-core', path.join(unpackedDir, 'npm-core')],
  ['npm-specs', path.join(unpackedDir, 'npm-specs')],
  ['repo', repoDir],
];

let filesScanned = 0;
for (const [prefix, root] of scanRoots) {
  assert.ok(fs.existsSync(root), `Missing scan root: ${root}`);
  for (const file of walkFiles(root)) {
    const ext = path.extname(file).toLowerCase();
    const isBinary = ext === '.wasm' || ext === '.png' || ext === '.gz' || ext === '.tgz';
    scanBuffer(`${prefix}:${path.relative(root, file)}`, file, fs.readFileSync(file), isBinary);
    filesScanned++;
  }
}

assert.deepEqual(
  findings,
  [],
  `Binary/artifact scan found ${findings.length} violation(s):\n${JSON.stringify(findings, null, 2)}`,
);

console.log(
  JSON.stringify(
    {
      test: 'test-binary-paths',
      status: 'PASS',
      wasmBytes: wasmBuf.length,
      wasmRemappedPrefixConfirmed: true,
      cliBinaryScanned: cliScanned,
      filesScanned,
      violations: 0,
    },
    null,
    2,
  ),
);
