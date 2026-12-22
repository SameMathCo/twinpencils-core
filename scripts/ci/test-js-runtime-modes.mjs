#!/usr/bin/env node
// CI/offline gate: Exercise JS/WASM initialization paths across Node 20, 22, and 24:
// 1. Main-thread import (auto-sync when process.getBuiltinModule exists on Node 20.16+/22+;
//    async `await init()` fallback on earlier Node 20)
// 2. Explicit `init(Uint8Array)` in worker_threads
// 3. Explicit `initSync(WebAssembly.Module)` in worker_threads
// 4. Async `await init()` file-fallback in worker_threads (with process.getBuiltinModule removed)
//
// Node 20+ compatible. Read-only (writes nothing).
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { Worker } from 'node:worker_threads';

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
const npmCoreDir = args['npm-core'] ? path.resolve(args['npm-core']) : null;
assert(npmCoreDir, 'Usage: node scripts/ci/test-js-runtime-modes.mjs --npm-core <dir>');

const indexUrl = pathToFileURL(path.join(npmCoreDir, 'index.mjs')).href;
const wasmPath = path.join(npmCoreDir, 'wasm/twinpencils_wasm_bg.wasm');

const hasGetBuiltinModule = typeof process.getBuiltinModule === 'function';
const core = await import(indexUrl);
assert.equal(
  core.isCoreReady(),
  hasGetBuiltinModule,
  `Expected isCoreReady()===${hasGetBuiltinModule} on Node ${process.version}`,
);
if (!core.isCoreReady()) {
  await core.init();
}
assert.equal(core.isCoreReady(), true);
const mainSchedule = core.calculateLoanSchedule('2025-01-01', 1_200_000, 1200, 12);
assert.equal(mainSchedule.regularPaymentCents, 106_619);

// Verify CommonJS require() compatibility on Node 22.12+ / 24+ via package.json "default" export
const nodeMajor = Number(process.versions.node.split('.')[0]);
const nodeMinor = Number(process.versions.node.split('.')[1]);
const supportsRequireEsm = nodeMajor > 22 || (nodeMajor === 22 && nodeMinor >= 12);
let cjsRequireVerified = false;
if (supportsRequireEsm) {
  const req = createRequire(import.meta.url);
  const cjsCore = req(npmCoreDir);
  assert.equal(cjsCore.isCoreReady(), true, 'Expected require() ESM module to be ready on Node 22.12+/24+');
  const cjsSched = cjsCore.calculateLoanSchedule('2025-01-01', 1_200_000, 1200, 12);
  assert.deepEqual(cjsSched, mainSchedule, 'CJS require() schedule must match ESM import');
  cjsRequireVerified = true;
}

function runWorkerMode(mode) {
  return new Promise((resolve, reject) => {
    const code = `
      import fs from 'node:fs';
      import { parentPort, workerData } from 'node:worker_threads';
      if (typeof process.getBuiltinModule === 'function') {
        delete process.getBuiltinModule;
      }
      const mod = await import(workerData.indexUrl);
      const beforeReady = mod.isCoreReady();
      const bytes = fs.readFileSync(workerData.wasmPath);
      if (workerData.mode === 'explicit-init-bytes') {
        await mod.init(bytes);
      } else if (workerData.mode === 'explicit-initSync-module') {
        const compiled = new WebAssembly.Module(bytes);
        mod.initSync(compiled);
      } else if (workerData.mode === 'auto-fallback-await-init') {
        await mod.init();
      }
      const afterReady = mod.isCoreReady();
      const schedule = mod.calculateLoanSchedule('2025-01-01', 1_200_000, 1200, 12);
      const payoff = mod.calculatePayoffQuote(3_660_000, 1000, '2024-01-01', '2024-02-01', 'ACTUAL_ACTUAL', 'ROUND_HALF_EVEN', 2500);
      parentPort.postMessage({ mode: workerData.mode, beforeReady, afterReady, schedule, payoff });
    `;
    const w = new Worker(code, { eval: true, workerData: { indexUrl, wasmPath, mode } });
    w.on('message', resolve);
    w.on('error', reject);
    w.on('exit', (c) => {
      if (c !== 0) reject(new Error(`Worker (${mode}) exited with code ${c}`));
    });
  });
}

const [wBytes, wModule, wAutoAsync] = await Promise.all([
  runWorkerMode('explicit-init-bytes'),
  runWorkerMode('explicit-initSync-module'),
  runWorkerMode('auto-fallback-await-init'),
]);

for (const res of [wBytes, wModule, wAutoAsync]) {
  assert.equal(res.beforeReady, false, `${res.mode}: expected ready=false before explicit init`);
  assert.equal(res.afterReady, true, `${res.mode}: expected ready=true after explicit init`);
  assert.deepEqual(res.schedule, mainSchedule, `${res.mode}: schedule must be bit-identical to main thread`);
  assert.equal(res.payoff.totalPayoffCents, 3_693_500);
}

console.log(
  JSON.stringify(
    {
      test: 'test-js-runtime-modes',
      status: 'PASS',
      runtimeTested: `Node.js ${process.version} (main + 3 parallel worker_threads)`,
      hasGetBuiltinModule,
      initModesVerified: [
        hasGetBuiltinModule ? 'node-auto-sync-bootstrap' : 'node-async-init-bootstrap',
        ...(cjsRequireVerified ? ['cjs-require-esm'] : []),
        'explicit-init(Uint8Array)',
        'explicit-initSync(WebAssembly.Module)',
        'async-init()-file-fallback',
      ],
    },
    null,
    2,
  ),
);
