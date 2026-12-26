import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';

export function runCliBoundaries(ctx) {
  const { core, rawWasm, args, MAX_MONETARY_CENTS, AUDIT_34T_CENTS, MAX_SAFE, expectThrows, expectThrowsMatching, pass } = ctx;
// 4. Native release CLI boundary checks (if --cli-bin provided)
if (args.cliBin) {
  assert.ok(fs.existsSync(args.cliBin), `CLI binary not found: ${args.cliBin}`);

  // Valid MAX_MONETARY_CENTS succeeds
  const okRun = spawnSync(args.cliBin, ['calculate', '2025-01-01', String(MAX_MONETARY_CENTS), '1200', '12'], {
    encoding: 'utf8',
  });
  assert.equal(okRun.status, 0, `CLI valid boundary failed: ${okRun.stderr}`);
  const okJson = JSON.parse(okRun.stdout);
  assert.equal(okJson.ok, true);
  assert.ok(okJson.totalPaymentCents > MAX_MONETARY_CENTS);
  pass();

  // Overflowing, negative, zero-term, and malformed CLI inputs must exit 1 (NEVER 0 and NEVER panic 101!)
  for (const cliArgs of [
    ['calculate', '2025-01-01', '9223372036854775807', '1200', '12'],
    ['calculate', '2025-01-01', '9223372036854775807', '10000', '360'],
    ['calculate', '2025-01-01', String(MAX_MONETARY_CENTS + 1), '1200', '12'],
    ['calculate', '2025-01-01', String(MAX_SAFE), '1200', '12'],
    ['calculate', '2025-01-01', '-100000', '1200', '12'],
    ['calculate', '2025-01-01', '100000', '0', '0'],
    ['calculate', '2025-01-01', '100000', '-1', '12'],
    ['calculate', '2025-01-01', '100000', '10001', '12'],
    ['calculate', '2025-01-01', '100000', '1200', '361'],
    ['calculate', '2025-01-01', 'abc', '1200', '12'],
    ['calculate', '2025-01-01', '100000', '1200', '12', 'extra'],
    ['calculate', '9999-12-01', '100000', '1200', '12'],
    ['benchmark', 'abc'],
    ['benchmark', '0'],
    ['benchmark', '1000001'],
    ['benchmark', '10', 'extra'],
  ]) {
    const badRun = spawnSync(args.cliBin, cliArgs, { encoding: 'utf8' });
    assert.equal(
      badRun.status,
      1,
      `CLI ${cliArgs.join(' ')} expected exit 1 (fail-closed, no panic 101), got ${badRun.status} stdout=${badRun.stdout} stderr=${badRun.stderr}`,
    );
    assert.equal(badRun.stdout.trim(), '', `CLI ${cliArgs.join(' ')} unexpectedly wrote stdout`);
    assert.match(badRun.stderr, /ERROR:/);
    pass();
  }
}
}
