#!/usr/bin/env node
// Stages the two in-repo npm packages (packages/twinpencils-core and packages/specs)
// from single-source repository files so `npm pack` runs reproducibly from inside the repo.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const cleanOnly = args.includes('--clean');
const wasmFlagIdx = args.indexOf('--wasm-dir');
const wasmDir = wasmFlagIdx !== -1 ? path.resolve(args[wasmFlagIdx + 1]) : null;

const pkgCore = path.join(repoRoot, 'packages/twinpencils-core');
const pkgSpecs = path.join(repoRoot, 'packages/specs');

if (cleanOnly) {
  fs.rmSync(path.join(pkgCore, 'wasm'), { recursive: true, force: true });
  fs.rmSync(path.join(pkgCore, 'CALCULATION_SPEC.md'), { force: true });
  fs.rmSync(path.join(pkgCore, 'STANDARDS.md'), { force: true });
  fs.rmSync(path.join(pkgCore, 'CHANGELOG.md'), { force: true });
  fs.rmSync(path.join(pkgCore, 'integration'), { recursive: true, force: true });
  for (const rel of ['contracts', 'products', 'reference-data', 'conformance']) {
    fs.rmSync(path.join(pkgSpecs, rel), { recursive: true, force: true });
  }
  console.log(JSON.stringify({ cleaned: true }, null, 2));
  process.exit(0);
}

function copyRecursive(src, dst) {
  const st = fs.statSync(src);
  if (st.isDirectory()) {
    fs.mkdirSync(dst, { recursive: true });
    for (const entry of fs.readdirSync(src)) {
      copyRecursive(path.join(src, entry), path.join(dst, entry));
    }
  } else {
    fs.mkdirSync(path.dirname(dst), { recursive: true });
    fs.copyFileSync(src, dst);
    fs.chmodSync(dst, st.mode & 0o777);
  }
}

// 1. Sync shared legal & notice files into both in-repo npm packages
for (const file of ['LICENSE', 'NOTICE', 'CONTRIBUTING.md']) {
  fs.copyFileSync(path.join(repoRoot, file), path.join(pkgCore, file));
  fs.copyFileSync(path.join(repoRoot, file), path.join(pkgSpecs, file));
}
fs.copyFileSync(path.join(repoRoot, 'THIRD_PARTY_NOTICES.md'), path.join(pkgCore, 'THIRD_PARTY_NOTICES.md'));
// Issue #60: Bundle CALCULATION_SPEC.md and CHANGELOG.md in @samemathco/twinpencils-core
fs.copyFileSync(path.join(repoRoot, 'docs/CALCULATION_SPEC.md'), path.join(pkgCore, 'CALCULATION_SPEC.md'));
fs.copyFileSync(path.join(repoRoot, 'CHANGELOG.md'), path.join(pkgCore, 'CHANGELOG.md'));
// Issue #212: Bundle STANDARDS.md with flat-package-safe GitHub links for ./decisions/*.md
const standardsText = fs
  .readFileSync(path.join(repoRoot, 'docs/STANDARDS.md'), 'utf8')
  .replace(/\]\(\.\/decisions\/([^)#]+)\)/g, '](https://github.com/SameMathCo/twinpencils-core/blob/main/docs/decisions/$1)');
fs.writeFileSync(path.join(pkgCore, 'STANDARDS.md'), standardsText);
// The integration guide. Links to files that are not in the package go to GitHub.
const guideDir = path.join(pkgCore, 'integration');
fs.rmSync(guideDir, { recursive: true, force: true });
fs.mkdirSync(guideDir, { recursive: true });
for (const file of fs.readdirSync(path.join(repoRoot, 'docs/integration')).filter((f) => f.endsWith('.md'))) {
  const page = fs
    .readFileSync(path.join(repoRoot, 'docs/integration', file), 'utf8')
    .replace(/\]\(\.\.\/decisions/g, '](https://github.com/SameMathCo/twinpencils-core/blob/main/docs/decisions')
    .replace(/\]\(\.\.\/\.\.\/contracts\//g, '](https://github.com/SameMathCo/twinpencils-core/blob/main/contracts/');
  fs.writeFileSync(path.join(guideDir, file), page);
}

// 2. Stage WASM artifacts into packages/twinpencils-core/wasm/ if --wasm-dir is provided
if (wasmDir) {
  const dstWasm = path.join(pkgCore, 'wasm');
  fs.rmSync(dstWasm, { recursive: true, force: true });
  fs.mkdirSync(dstWasm, { recursive: true });
  for (const name of [
    'twinpencils_wasm.js',
    'twinpencils_wasm.d.ts',
    'twinpencils_wasm_bg.wasm',
    'twinpencils_wasm_bg.wasm.d.ts',
  ]) {
    fs.copyFileSync(path.join(wasmDir, name), path.join(dstWasm, name));
  }
}

// 3. Stage single-source contracts, products, reference-data, and conformance into packages/specs/
for (const rel of ['contracts', 'products', 'reference-data', 'conformance']) {
  fs.rmSync(path.join(pkgSpecs, rel), { recursive: true, force: true });
}
copyRecursive(path.join(repoRoot, 'contracts'), path.join(pkgSpecs, 'contracts'));
copyRecursive(path.join(repoRoot, 'products/fixed-installment/v1'), path.join(pkgSpecs, 'products/fixed-installment/v1'));
copyRecursive(path.join(repoRoot, 'reference-data/installments/v1'), path.join(pkgSpecs, 'reference-data/installments/v1'));

fs.mkdirSync(path.join(pkgSpecs, 'conformance'), { recursive: true });
for (const name of ['README.md', 'comparator.mjs', 'compare.mjs', 'io.mjs', 'parse.mjs', 'result-shape.mjs']) {
  const src = path.join(repoRoot, 'conformance', name);
  const dst = path.join(pkgSpecs, 'conformance', name);
  fs.copyFileSync(src, dst);
  fs.chmodSync(dst, fs.statSync(src).mode & 0o777);
}
fs.chmodSync(path.join(pkgSpecs, 'conformance/compare.mjs'), 0o755);

console.log(
  JSON.stringify(
    {
      staged: true,
      pkgCore: path.relative(repoRoot, pkgCore),
      pkgSpecs: path.relative(repoRoot, pkgSpecs),
      wasmStaged: Boolean(wasmDir),
    },
    null,
    2,
  ),
);
