#!/usr/bin/env node
// CI/offline gate: Verify Apache-2.0 license/notices, safety locks, runtime/WASM/TS/llms parity,
// 21 fixed-monthly vectors, 30 golden installment fixtures, and 5 live runtime invariants.
// Node 20+ compatible. Read-only (writes nothing).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

function parseArgs(argv) {
  const out = { flags: new Set() };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--allow-publish-enabled') {
      out.flags.add('allow-publish-enabled');
    } else if (argv[i].startsWith('--') && i + 1 < argv.length) {
      out[argv[i].slice(2)] = argv[++i];
    }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const repoDir = path.resolve(args.repo || '.');
const unpackedDir = args.unpacked ? path.resolve(args.unpacked) : null;
const allowPublishEnabled = args.flags.has('allow-publish-enabled');
assert(
  unpackedDir,
  'Usage: node scripts/ci/verify-apache2-candidate.mjs --repo <dir> --unpacked <dir> [--allow-publish-enabled]',
);

const rustCore = path.join(unpackedDir, 'rust-core');
const rustWasm = path.join(unpackedDir, 'rust-wasm');
const rustCli = path.join(unpackedDir, 'rust-cli');
const npmCore = path.join(unpackedDir, 'npm-core');
const npmSpecs = path.join(unpackedDir, 'npm-specs');
const aiDocsDir = path.join(repoDir, 'docs');

const canonicalLicense = fs.readFileSync(path.join(repoDir, 'LICENSE'), 'utf8');
assert.match(canonicalLicense, /Apache License\s+Version 2\.0, January 2004/);
assert.match(canonicalLicense, /APPENDIX: How to apply the Apache License to your work/);
assert.ok(canonicalLicense.length > 10_000, 'Canonical Apache-2.0 text must be full unabridged text');

for (const [label, dir] of [['twinpencils-core', rustCore], ['twinpencils-wasm', rustWasm], ['twinpencils-cli', rustCli]]) {
  const toml = fs.readFileSync(path.join(dir, 'Cargo.toml'), 'utf8');
  assert.match(toml, /^license\s*=\s*"Apache-2\.0"/m, `${label} must declare SPDX license = "Apache-2.0"`);
  if (!allowPublishEnabled) {
    assert.match(toml, /^publish\s*=\s*false/m, `${label} must keep publish = false`);
  }
  assert.equal(fs.existsSync(path.join(dir, 'LICENSE-PENDING.txt')), false);
  assert.equal(fs.readFileSync(path.join(dir, 'LICENSE'), 'utf8'), canonicalLicense);
  for (const reqFile of ['NOTICE', 'THIRD_PARTY_NOTICES.md', 'CONTRIBUTING.md', 'README.md', 'llms.txt']) {
    assert.ok(fs.existsSync(path.join(dir, reqFile)), `${label} missing ${reqFile}`);
  }
}

for (const [label, dir, needsThirdParty] of [
  ['@samemathco/twinpencils-core', npmCore, true],
  ['@samemathco/specs', npmSpecs, false],
]) {
  const pkg = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
  assert.equal(pkg.license, 'Apache-2.0', `${label} must declare SPDX license "Apache-2.0"`);
  if (!allowPublishEnabled) {
    assert.equal(pkg.private, true, `${label} must keep private: true`);
  }
  assert.equal(pkg.dependencies, undefined, `${label} must have zero runtime dependencies`);
  assert.equal(fs.existsSync(path.join(dir, 'LICENSE-PENDING.txt')), false);
  assert.equal(fs.readFileSync(path.join(dir, 'LICENSE'), 'utf8'), canonicalLicense);
  for (const reqFile of ['NOTICE', 'CONTRIBUTING.md', 'README.md', 'llms.txt']) {
    assert.ok(fs.existsSync(path.join(dir, reqFile)), `${label} missing ${reqFile}`);
  }
  if (needsThirdParty) {
    assert.ok(fs.existsSync(path.join(dir, 'CALCULATION_SPEC.md')), `${label} missing CALCULATION_SPEC.md`);
    assert.ok(fs.existsSync(path.join(dir, 'STANDARDS.md')), `${label} missing STANDARDS.md`);
    assert.ok(fs.existsSync(path.join(dir, 'CHANGELOG.md')), `${label} missing CHANGELOG.md`);
    const tp = fs.readFileSync(path.join(dir, 'THIRD_PARTY_NOTICES.md'), 'utf8');
    for (const needle of ['zmij-1.0.23', 'memchr-2.8.4', 'wasm-bindgen-0.2.130', 'unicode-ident-1.0.27', 'Unicode, Inc.', 'Andrew Gallant', 'Alex Crichton', 'Nick Fitzgerald', 'Rust Standard Library']) {
      assert.ok(tp.includes(needle), `${label} THIRD_PARTY_NOTICES.md missing ${needle}`);
    }
  }
}

const textDocs = [
  path.join(repoDir, 'README.md'),
  path.join(repoDir, 'NOTICE'),
  path.join(repoDir, 'CONTRIBUTING.md'),
  path.join(aiDocsDir, 'llms.txt'),
  path.join(aiDocsDir, 'llms-full.txt'),
  path.join(aiDocsDir, 'LLM_INSTRUCTIONS.md'),
  path.join(aiDocsDir, 'INTEGRATION_GUIDE.md'),
  path.join(aiDocsDir, 'STANDARDS.md'),
  path.join(npmCore, 'README.md'),
  path.join(npmCore, 'STANDARDS.md'),
  path.join(npmSpecs, 'README.md'),
];
for (const p of textDocs) {
  const txt = fs.readFileSync(p, 'utf8');
  assert.doesNotMatch(txt, /\b(unrestricted|risk-free|warranty-free guarantee|certified by)\b/i, `Overclaim found in ${p}`);
}

const core = await import(pathToFileURL(path.join(npmCore, 'index.mjs')).href);
const comparator = await import(pathToFileURL(path.join(npmSpecs, 'conformance/comparator.mjs')).href);
await core.init();

const runtimeExports = Object.keys(core).sort();
const dtsText = fs.readFileSync(path.join(npmCore, 'index.d.ts'), 'utf8');
const wasmDtsText = fs.readFileSync(path.join(npmCore, 'wasm/twinpencils_wasm.d.ts'), 'utf8');
const pkgLlms = fs.readFileSync(path.join(npmCore, 'llms.txt'), 'utf8');
const fullLlms = fs.readFileSync(path.join(aiDocsDir, 'llms-full.txt'), 'utf8');
const llmInst = fs.readFileSync(path.join(aiDocsDir, 'LLM_INSTRUCTIONS.md'), 'utf8');

for (const sym of runtimeExports) {
  assert.match(dtsText, new RegExp(`export declare (function|const) ${sym}\\b`), `Export ${sym} missing from index.d.ts`);
  if (typeof core[sym] === 'function') {
    assert.ok(pkgLlms.includes(sym), `Function ${sym} missing from packaged llms.txt`);
  }
}
const wasmFns = [...wasmDtsText.matchAll(/^export function (\w+)\(/gm)].map((m) => m[1]).filter((n) => n !== 'initSync');
assert.equal(wasmFns.length, 43);
for (const wfn of wasmFns) {
  assert.ok(fullLlms.includes(wfn), `WASM export ${wfn} missing from llms-full.txt`);
}
for (const fn of [
  'coreVersion', 'calculateFixedMonthly', 'calculateLoanSchedule', 'validateTransactionLog',
  'verifyLoan', 'verifyPortfolio', 'explainLoanDifferences', 'explainPortfolioDifferences',
  'replayFeeLedger', 'compareFeeLedger', 'compareCalendars',
  'checkCalendarAdditivity', 'calculatePayoffQuote', 'compareRoundingModes', 'simulateRoundingLifecycle',
  'inferRoundingPolicy', 'evaluatePaymentTiming', 'inferPaymentTiming', 'replayDsiLoan',
  'evaluateDsiThreeView', 'evaluateServicingLoan', 'evaluateServicingPortfolio',
  'generatePayoffSchedule', 'certifyServicingLoan', 'compareInterestMethods',
  'monthEndTotals', 'monthEndPortfolioTotals', 'splitBetweenOwners', 'findModificationTerms',
  'calculateDatedApr', 'calculatePeriodInterest', 'calculatePrecomputedRebate',
  'analyzeRespaEscrow', 'evaluatePmiSchedule', 'evaluateArmSchedule',
  'evaluateBuydownSchedule', 'certifyMortgageServicing',
  'evaluateRevolvingCycle', 'evaluateHelocSchedule', 'certifyRevolvingAccount',
  'evaluateCreditFacility', 'evaluateMcaFactorLoan', 'evaluateLeaseSchedule',
]) {
  assert.equal(typeof core[fn], 'function');
  assert.ok(fullLlms.includes(`${fn}(`));
  assert.ok(llmInst.includes(fn) || fn === 'coreVersion');
}

let fmCount = 0;
for (const rel of ['contracts/fixed-monthly/v1/examples.json', 'contracts/fixed-monthly/v1/errors.json']) {
  for (const v of JSON.parse(fs.readFileSync(path.join(npmSpecs, rel), 'utf8'))) {
    assert.deepEqual(core.calculateFixedMonthly(v.input), v.expected, `fixed-monthly mismatch ${v.name}`);
    fmCount += 1;
  }
}
assert.equal(fmCount, 21);

const rules = JSON.parse(fs.readFileSync(path.join(npmSpecs, 'products/fixed-installment/v1/rules.json'), 'utf8'));
const inputsDir = path.join(npmSpecs, 'reference-data/installments/v1/inputs');
const expectedDir = path.join(npmSpecs, 'reference-data/installments/v1/expected');
const cases = fs.readdirSync(inputsDir).filter((f) => f.endsWith('.json')).sort();
assert.equal(cases.length, 30);
for (const f of cases) {
  const actual = core.validateTransactionLog(
    JSON.parse(fs.readFileSync(path.join(inputsDir, f), 'utf8')),
    rules,
  );
  const expected = JSON.parse(fs.readFileSync(path.join(expectedDir, f), 'utf8'));
  const cmp = comparator.compare(expected, actual);
  assert.equal(cmp.verdict, 'MATCH', `golden mismatch on ${f}`);
}

const cert = core.certifyServicingLoan({
  id: 'A2-SMOKE',
  name: 'Apache-2.0 Smoke',
  startDate: '2025-01-01',
  snapshotDate: '2025-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 12,
  billingModel: 'AMORTIZED',
  allocationStrategy: 'FIFO',
  convention: 'THIRTY_360',
  roundingMode: 'ROUND_HALF_EVEN',
  deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849 }],
});
assert.equal(cert.status, 'CERTIFIED');
assert.equal(cert.allInvariantsProved, true);
assert.equal(cert.invariants.length, 7);
assert.equal(cert.invariants.find((i) => i.id === 'INV_PAYOFF_CONSERVATION').passed, true);
assert.equal(cert.invariants.find((i) => i.id === 'INV_SCHEDULE_CONSERVATION').passed, true);

console.log(
  JSON.stringify(
    {
      test: 'verify-apache2-candidate',
      status: 'PASS',
      nodeVersion: process.version,
      licenseSpdx: 'Apache-2.0',
      canonicalLicenseBytes: canonicalLicense.length,
      publicationDisabledVerified: allowPublishEnabled
        ? ['skipped (--allow-publish-enabled)']
        : ['rust:publish=false (3/3)', 'npm:private=true (2/2)'],
      thirdPartyNoticesVerified: true,
      runtimeExportsVerified: runtimeExports.length,
      wasmExportsVerified: wasmFns.length,
      fixedMonthlyVectorsPassed: fmCount,
      goldenInstallmentFixturesPassed: cases.length,
      formalInvariantsPassed: cert.invariants.length,
    },
    null,
    2,
  ),
);
