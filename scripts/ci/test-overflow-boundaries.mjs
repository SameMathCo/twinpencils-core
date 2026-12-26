#!/usr/bin/env node
/**
 * Targeted release-mode regression test for signed-i64 overflow & boundary input rejection
 * across both the packaged WASM JS surface (`@samemathco/twinpencils-core`) and the native
 * release CLI binary (`twinpencils-cli`).
 *
 * Node 20+ compatible, zero external dependencies.
 *
 * Usage:
 *   node scripts/ci/test-overflow-boundaries.mjs --npm-core <dir> [--cli-bin <path>]
 */
import assert from 'node:assert/strict';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { runBoundariesAndAudit } from './overflow/boundaries-and-audit.mjs';
import { runRegressionsV01ToV04 } from './overflow/regressions-v01-to-v04.mjs';
import { runRegressionsV05ToV10 } from './overflow/regressions-v05-to-v10.mjs';
import { runRegressionsV11ToV16 } from './overflow/regressions-v11-to-v16.mjs';
import { runCliBoundaries } from './overflow/cli-boundaries.mjs';

function parseArgs(argv) {
  const out = {};
  for (let i = 2; i < argv.length; i += 1) {
    if ((argv[i] === '--npm-core' || argv[i] === '--npm-core-dir') && argv[i + 1]) {
      out.npmCoreDir = path.resolve(argv[++i]);
    } else if (argv[i] === '--cli-bin' && argv[i + 1]) {
      out.cliBin = path.resolve(argv[++i]);
    }
  }
  return out;
}

const args = parseArgs(process.argv);
if (!args.npmCoreDir) {
  console.error('Usage: node scripts/ci/test-overflow-boundaries.mjs --npm-core <dir> [--cli-bin <path>]');
  process.exit(1);
}

const coreEntry = path.join(args.npmCoreDir, 'index.mjs');
const rawWasmEntry = path.join(args.npmCoreDir, 'wasm', 'twinpencils_wasm.js');
const core = await import(pathToFileURL(coreEntry).href);
const rawWasm = await import(pathToFileURL(rawWasmEntry).href);
await core.init();

const MAX_MONETARY_CENTS = 100_000_000_000_000; // $1 trillion in cents
const AUDIT_34T_CENTS = 3_400_000_000_000_000;  // $34T per-diem wrap threshold from independent audit
const MAX_SAFE = Number.MAX_SAFE_INTEGER;       // 9_007_199_254_740_991

let passed = 0;
const pass = () => {
  passed += 1;
};

function expectThrows(label, fn) {
  let threw = false;
  let value;
  try {
    value = fn();
  } catch (err) {
    threw = true;
    assert.ok(err instanceof Error, `${label}: expected Error instance, got ${typeof err}`);
    assert.ok(String(err.message || err).length > 0, `${label}: empty error`);
  }
  assert.ok(threw, `${label}: expected fail-closed throw, instead returned ${JSON.stringify(value)}`);
  pass();
}

function expectThrowsMatching(label, pattern, fn) {
  let threw = false;
  let value;
  let errText = '';
  try {
    value = fn();
  } catch (err) {
    threw = true;
    assert.ok(err instanceof Error, `${label}: expected Error instance, got ${typeof err}`);
    errText = String(err.message || err);
    assert.match(errText, pattern, `${label}: error "${errText}" did not match ${pattern}`);
  }
  assert.ok(threw, `${label}: expected fail-closed throw, instead returned ${JSON.stringify(value)}`);
  pass();
}

const ctx = {
  core,
  rawWasm,
  args,
  MAX_MONETARY_CENTS,
  AUDIT_34T_CENTS,
  MAX_SAFE,
  expectThrows,
  expectThrowsMatching,
  pass,
};

runBoundariesAndAudit(ctx);
runRegressionsV01ToV04(ctx);
runRegressionsV05ToV10(ctx);
runRegressionsV11ToV16(ctx);
runCliBoundaries(ctx);

console.log(`PASS: ${passed} release overflow & boundary fail-closed checks passed`);
