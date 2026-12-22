#!/usr/bin/env node
// CI/offline gate: Compile and test unpacked standalone `.crate` tarballs in an isolated temp
// workspace using a dedicated `--target-dir` (never overwriting release-dist CLI binaries)
// and a local `[patch.crates-io]` pointing to the unpacked `twinpencils-core-0.1.0.crate`.
//
// HONEST LIMITATION: Validates packaged sources and Cargo.toml compatibility locally,
// NOT live crates.io index resolution (which requires `twinpencils-core 0.1.0` published first).
// Node 20+ compatible. Cleans up temp workspace in `finally`.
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
const repoDir = path.resolve(args.repo || '.');
const tarballsDir = args.tarballs ? path.resolve(args.tarballs) : null;
const targetDir = args['target-dir'] ? path.resolve(args['target-dir']) : null;
assert(
  tarballsDir && targetDir,
  'Usage: node scripts/ci/test-standalone-crates.mjs --repo <dir> --tarballs <dir> --target-dir <isolated-dir>',
);
assert.ok(
  !targetDir.endsWith('release-dist'),
  'Refusing to run standalone crate check inside release-dist target dir (would overwrite remapped CLI binary)',
);

const coreCargoToml = fs.readFileSync(path.join(repoDir, 'crates/twinpencils-core/Cargo.toml'), 'utf8');
const verMatch = coreCargoToml.match(/^version\s*=\s*"([^"]+)"/m);
assert.ok(verMatch, 'Could not parse version from crates/twinpencils-core/Cargo.toml');
const crateVersion = verMatch[1];

const harnessDir = fs.mkdtempSync(path.join(os.tmpdir(), 'twinpencils-standalone-'));
try {
  for (const [sub, arch] of [
    ['rust-core', `twinpencils-core-${crateVersion}.crate`],
    ['rust-wasm', `twinpencils-wasm-${crateVersion}.crate`],
    ['rust-cli', `twinpencils-cli-${crateVersion}.crate`],
  ]) {
    const dst = path.join(harnessDir, sub);
    fs.mkdirSync(dst, { recursive: true });
    execFileSync('tar', ['-xzf', path.join(tarballsDir, arch), '--strip-components=1', '-C', dst]);
  }

  // Keep the 3-crate workspace strictly aligned with Cargo.lock so `--locked` succeeds
  // in both online CI and offline checks (never inject extra members into the locked workspace).
  fs.writeFileSync(
    path.join(harnessDir, 'Cargo.toml'),
    `[workspace]
resolver = "2"
members = ["rust-core", "rust-wasm", "rust-cli"]

[patch.crates-io]
twinpencils-core = { path = "rust-core" }
`,
  );
  fs.copyFileSync(path.join(repoDir, 'Cargo.lock'), path.join(harnessDir, 'Cargo.lock'));

  // Place doc-snippet-check in an independent standalone consumer package (own [workspace])
  // referencing unpacked `rust-core` via `[patch.crates-io]`, so it cannot dirty the locked workspace.
  const snippetDir = path.join(harnessDir, 'doc-snippet-check');
  fs.mkdirSync(path.join(snippetDir, 'src'), { recursive: true });
  fs.writeFileSync(
    path.join(snippetDir, 'Cargo.toml'),
    `[package]
name = "doc-snippet-check"
version = "0.1.0"
edition = "2021"

[dependencies]
twinpencils-core = "${crateVersion}"

[workspace]

[patch.crates-io]
twinpencils-core = { path = "../rust-core" }
`,
  );
  fs.copyFileSync(path.join(repoDir, 'Cargo.lock'), path.join(snippetDir, 'Cargo.lock'));
  fs.writeFileSync(
    path.join(snippetDir, 'src/main.rs'),
    `use twinpencils_core::calendar::{calculate_payoff_quote, DayCountConvention};
use twinpencils_core::date::Ymd;
use twinpencils_core::fixed_monthly::build_fixed_monthly_schedule;
use twinpencils_core::rounding::RoundingMode;

fn main() -> Result<(), String> {
    let sched = build_fixed_monthly_schedule(Ymd::parse("2025-01-01").unwrap(), 1_200_000, 1200, 12);
    assert_eq!(sched.regular_payment_cents, 106_619);
    assert_eq!(sched.schedule.last().unwrap().closing_cents, 0);

    let quote = calculate_payoff_quote(
        3_660_000,
        1000,
        "2024-01-01",
        "2024-02-01",
        DayCountConvention::ActualActual,
        RoundingMode::RoundHalfEven,
        2500,
    )?;
    assert_eq!(quote.accrued_interest_cents, 31_000);
    assert_eq!(quote.total_payoff_cents, 3_693_500);
    println!("DOC_SNIPPET_OK");
    Ok(())
}
`,
  );

  const env = {
    ...process.env,
    PATH: process.env.HOME ? `${process.env.HOME}/.cargo/bin:${process.env.PATH}` : process.env.PATH,
    CARGO_TARGET_DIR: targetDir,
  };
  const isOffline = process.env.CARGO_NET_OFFLINE === 'true';
  const workspaceFlags = isOffline ? ['--offline', '--locked'] : ['--locked'];
  const snippetFlags = isOffline ? ['--offline'] : [];

  execFileSync('cargo', ['test', ...workspaceFlags, '-p', 'twinpencils-core'], {
    cwd: harnessDir,
    env,
    stdio: 'pipe',
  });
  execFileSync('cargo', ['check', ...workspaceFlags, '-p', 'twinpencils-wasm', '--target', 'wasm32-unknown-unknown'], {
    cwd: harnessDir,
    env,
    stdio: 'pipe',
  });
  execFileSync('cargo', ['build', ...workspaceFlags, '--release', '-p', 'twinpencils-cli'], {
    cwd: harnessDir,
    env,
    stdio: 'pipe',
  });

  const cliBin = path.join(targetDir, 'release', process.platform === 'win32' ? 'twinpencils-cli.exe' : 'twinpencils-cli');
  const confOut = execFileSync(cliBin, ['conformance', repoDir], { encoding: 'utf8' }).trim();
  assert.match(confOut, /^PASS twinpencils-cli native conformance: 30 installment fixtures \+ 21 fixed-monthly cases/);

  const calcOut = JSON.parse(execFileSync(cliBin, ['calculate', '2025-01-01', '1200000', '1200', '12'], { encoding: 'utf8' }));
  assert.equal(calcOut.regularPaymentCents, 106_619);

  const snipOut = execFileSync('cargo', ['run', ...snippetFlags], {
    cwd: snippetDir,
    env,
    encoding: 'utf8',
  }).trim();
  assert.equal(snipOut, 'DOC_SNIPPET_OK');

  console.log(
    JSON.stringify(
      {
        test: 'test-standalone-crates',
        status: 'PASS',
        method: 'local-[patch.crates-io]-against-unpacked-tarballs (NOT live crates.io resolution)',
        isolatedTargetDir: targetDir,
        unpackedCoreTests: 'PASS',
        unpackedWasmCrateWasm32Check: 'PASS',
        unpackedCliCrateBuildAndConformance: confOut,
        unpackedCoreDocSnippets: snipOut,
      },
      null,
      2,
    ),
  );
} finally {
  fs.rmSync(harnessDir, { recursive: true, force: true });
}
