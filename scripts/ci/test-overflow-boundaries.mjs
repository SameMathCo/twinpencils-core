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
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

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
  passed += 1;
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
  passed += 1;
}

// 1. Positive boundary checks at MAX_MONETARY_CENTS ($1T)
{
  const sched = core.calculateLoanSchedule('2025-01-01', MAX_MONETARY_CENTS, 10000, 360);
  assert.ok(sched.regularPaymentCents > 0);
  assert.ok(sched.totalInterestCents > 0);
  assert.ok(sched.totalPaymentCents > MAX_MONETARY_CENTS);
  passed += 1;

  const payoff = core.calculatePayoffQuote(
    MAX_MONETARY_CENTS,
    100000,
    '2025-01-01',
    '2025-02-01',
    'THIRTY_360',
    'ROUND_HALF_EVEN',
    MAX_MONETARY_CENTS,
  );
  assert.ok(payoff.perDiemMicroCents > 0);
  assert.ok(payoff.accruedInterestCents > 0);
  assert.ok(payoff.totalPayoffCents > MAX_MONETARY_CENTS);
  passed += 1;

  const rounding = core.simulateRoundingLifecycle({
    principalCents: MAX_MONETARY_CENTS,
    annualRateBps: 10000,
    termMonths: 360,
    mode: 'ROUND_HALF_EVEN',
    residuePolicy: 'FLUSH_AT_THRESHOLD',
  });
  assert.ok(rounding.totalInterestCents > 0);
  assert.ok(rounding.periods.every((p) => p.exactInterestMicroCents >= 0));
  passed += 1;
}

// 2. Previously-wrapping JS safe integer and non-finite/fractional/negative scalar WASM inputs must fail closed
for (const [name, bad] of [
  ['MAX_MONETARY_CENTS+1', MAX_MONETARY_CENTS + 1],
  ['AUDIT_34T_CENTS', AUDIT_34T_CENTS],
  ['MAX_SAFE_INTEGER', MAX_SAFE],
  ['1e19', 1e19],
  ['1e20', 1e20],
  ['Infinity', Infinity],
  ['-Infinity', -Infinity],
  ['NaN', NaN],
  ['fractional 10000.5', 10000.5],
  ['negative -100000', -100000],
]) {
  expectThrows(`calculateLoanSchedule(${name})`, () =>
    core.calculateLoanSchedule('2025-01-01', bad, 1200, 12),
  );
  expectThrows(`calculatePayoffQuote(${name}, 10000bps, 1m)`, () =>
    core.calculatePayoffQuote(bad, 10000, '2024-01-01', '2024-02-01', 'THIRTY_360', 'ROUND_HALF_EVEN', 0),
  );
  expectThrows(`calculatePayoffQuote(${name}, 100000bps, 105yr)`, () =>
    core.calculatePayoffQuote(bad, 100000, '2024-01-01', '2129-01-01', 'THIRTY_360', 'ROUND_HALF_EVEN', 0),
  );
  expectThrows(`compareCalendars(${name}, 105yr)`, () =>
    core.compareCalendars('2024-01-01', '2129-01-01', bad, 100000, 'ROUND_HALF_EVEN'),
  );
  expectThrows(`inferRoundingPolicy(${name})`, () =>
    core.inferRoundingPolicy(bad, 1200, 12, [100]),
  );
}

// Specific audit vectors: zero term, negative rate, NaN/Infinity rates, extreme 10,000-year additivity
expectThrows('calculateLoanSchedule(term=0)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, 0, 0),
);
expectThrows('calculateLoanSchedule(term=361)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, 1200, 361),
);
expectThrows('calculateLoanSchedule(bps=-1)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, -1, 12),
);
expectThrows('calculateLoanSchedule(bps=NaN)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, NaN, 12),
);
expectThrows('calculateLoanSchedule(bps=Infinity)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, Infinity, 12),
);
expectThrows('calculatePayoffQuote(SAFE_MAX, 4000bps, 1m)', () =>
  core.calculatePayoffQuote(MAX_SAFE, 4000, '2024-01-01', '2024-02-01', 'THIRTY_360', 'ROUND_HALF_EVEN', 0),
);
{
  const add10k = core.checkCalendarAdditivity('0001-01-01', '5000-01-01', '9999-12-31');
  assert.equal(add10k.rows.length, 7);
  passed += 1;
}

// Non-finite / fractional rates and unpaid fees
expectThrows('calculateLoanSchedule(fractional bps)', () =>
  core.calculateLoanSchedule('2025-01-01', 100000, 1200.5, 12),
);
expectThrows('calculatePayoffQuote(unpaidFees=MAX_SAFE)', () =>
  core.calculatePayoffQuote(100000, 1200, '2025-01-01', '2025-02-01', 'THIRTY_360', 'ROUND_HALF_EVEN', MAX_SAFE),
);
expectThrows('inferPaymentTiming(observed=1e19)', () =>
  core.inferPaymentTiming(
    {
      originationDate: '2025-01-01',
      periodEndDate: '2025-02-01',
      principalCents: 1000000,
      annualRateBps: 1200,
      paymentAmountCents: 100000,
      paymentCapturedAt: '2025-01-15T12:00:00Z',
      ledgerTzOffsetMinutes: 0,
      cutoffHour: 17,
      cutoffMinute: 0,
      accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
    },
    1e19,
  ),
);

// 3. Previously-wrapping JSON-object WASM inputs (MAX_SAFE_INTEGER / MAX_MONETARY_CENTS+1)
for (const bad of [MAX_MONETARY_CENTS + 1, MAX_SAFE]) {
  expectThrows(`simulateRoundingLifecycle(${bad})`, () =>
    core.simulateRoundingLifecycle({
      principalCents: bad,
      annualRateBps: 10000,
      termMonths: 360,
      mode: 'ROUND_HALF_EVEN',
      residuePolicy: 'SWALLOWED',
    }),
  );
  expectThrows(`replayDsiLoan(${bad})`, () =>
    core.replayDsiLoan({
      startDate: '2025-01-01',
      principalCents: bad,
      annualRateBps: 1200,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      rateChanges: [],
      payments: [],
      asOf: '2025-02-01',
    }),
  );
  expectThrows(`evaluateDsiThreeView(${bad})`, () =>
    core.evaluateDsiThreeView({
      startDate: '2025-01-01',
      asOfDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 1200,
      termMonths: 12,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      rateChanges: [],
      payments: [],
    }),
  );
  expectThrows(`evaluatePaymentTiming(${bad})`, () =>
    core.evaluatePaymentTiming({
      originationDate: '2025-01-01',
      periodEndDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 1200,
      paymentAmountCents: 10000,
      paymentCapturedAt: '2025-01-15T12:00:00Z',
      ledgerTzOffsetMinutes: 0,
      cutoffHour: 17,
      cutoffMinute: 0,
      accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
    }),
  );
  expectThrows(`evaluateServicingLoan(${bad})`, () =>
    core.evaluateServicingLoan({
      id: 'OVF-JS',
      name: 'Overflow JS Test',
      description: 'Boundary check',
      startDate: '2025-01-01',
      snapshotDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 10000,
      termMonths: 360,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      customWaterfall: [],
      rateOverrides: [],
      paymentOverrides: [],
      balanceModifications: [],
      perTermFees: [],
      deposits: [],
      paymentFrequency: 'MONTHLY',
      interestOnlyPeriods: 0,
      balloonPaymentCents: null,
      rateFloorBps: null,
      rateCapBps: null,
      skippedPeriods: [],
      dueDateOverrides: [],
      convertExcessToPrincipal: false,
      preBillDays: 0,
    }),
  );
  expectThrows(`certifyServicingLoan(${bad}) must NEVER certify`, () =>
    core.certifyServicingLoan({
      id: 'OVF-CERT',
      name: 'Overflow Cert Test',
      description: 'Must reject instead of CERTIFIED',
      startDate: '2025-01-01',
      snapshotDate: '2025-02-01',
      principalCents: bad,
      annualRateBps: 10000,
      termMonths: 360,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      customWaterfall: [],
      rateOverrides: [],
      paymentOverrides: [],
      balanceModifications: [],
      perTermFees: [],
      deposits: [],
      paymentFrequency: 'MONTHLY',
      interestOnlyPeriods: 0,
      balloonPaymentCents: null,
      rateFloorBps: null,
      rateCapBps: null,
      skippedPeriods: [],
      dueDateOverrides: [],
      convertExcessToPrincipal: false,
      preBillDays: 0,
    }),
  );
}

// 3b. Raw ./wasm JSON entrypoints with literal i64::MAX (9223372036854775807) must fail closed
const RAW_I64_MAX = '9223372036854775807';
expectThrows('raw evaluate_servicing_loan_json(i64::MAX)', () =>
  rawWasm.evaluate_servicing_loan_json(
    `{"id":"RAW-1","name":"Raw","description":"Raw","startDate":"2025-01-01","snapshotDate":"2025-02-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":12,"termExtensionMonths":0,"originationFeeCents":0,"billingModel":"AMORTIZED","allocationStrategy":"FIFO","convention":"THIRTY_360","roundingMode":"ROUND_HALF_EVEN"}`,
  ),
);
expectThrows('raw certify_servicing_loan_json(i64::MAX)', () =>
  rawWasm.certify_servicing_loan_json(
    `{"id":"RAW-2","name":"Raw","description":"Raw","startDate":"2025-01-01","snapshotDate":"2025-02-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":12,"termExtensionMonths":0,"originationFeeCents":0,"billingModel":"AMORTIZED","allocationStrategy":"FIFO","convention":"THIRTY_360","roundingMode":"ROUND_HALF_EVEN"}`,
  ),
);
expectThrows('raw replay_dsi_loan_json(i64::MAX)', () =>
  rawWasm.replay_dsi_loan_json(
    `{"startDate":"2025-01-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_EVEN","payments":[],"asOf":"2025-03-01"}`,
  ),
);
expectThrows('raw simulate_rounding_lifecycle_json(i64::MAX)', () =>
  rawWasm.simulate_rounding_lifecycle_json(
    `{"principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":12,"mode":"ROUND_HALF_EVEN","residuePolicy":"SWALLOWED"}`,
  ),
);
{
  // Strict v1 contract preserves exact INVALID_INTEGER error envelope on raw i64::MAX
  const fmRaw = JSON.parse(
    rawWasm.calculate_fixed_monthly_json(
      `{"version":"fixed-monthly.v1","currency":"USD","dayCount":"30E/360","rounding":"HALF_EVEN","startDate":"2024-01-01","principalCents":${RAW_I64_MAX},"annualRateBps":1200,"termMonths":3}`,
    ),
  );
  assert.equal(fmRaw.ok, false);
  assert.equal(fmRaw.error.code, 'INVALID_INTEGER');
  passed += 1;
}

// 3c. verifyLoan rejects non-finite, negative, zero-term, and >$1T USD inputs
for (const [label, amt, rate, term] of [
  ['loanAmount=1e14 USD (>$1T)', 1e14, 0.12, 12],
  ['loanAmount=Infinity', Infinity, 0.12, 12],
  ['loanAmount=NaN', NaN, 0.12, 12],
  ['loanAmount=-1000', -1000, 0.12, 12],
  ['term=0', 1000, 0.12, 0],
]) {
  expectThrows(`verifyLoan(${label})`, () =>
    core.verifyLoan(
      {
        loan: {
          id: 'V-OVF',
          loanAmount: amt,
          annualInterestRate: rate,
          term,
          startDate: '2025-01-01',
          payments: [{ id: 'P1', date: '2025-02-01', amount: 100 }],
        },
        reported: { P1: { interest: 10, fees: 0, principal: 90, balance: 910 } },
      },
      '2025-03-01',
    ),
  );
}

// 3d. v4 independent-audit residual defects (P1-1..P1-4, P2-6, P2-7)
{
  // P1-1: compareRoundingModes 35-digit tiny fraction (no WASM trap, exact delta) & near-i128::MAX fails closed
  const tiny = core.compareRoundingModes('0.00000000000000000000000000000000001', 0);
  assert.equal(tiny.rows.length, 12);
  assert.ok(tiny.rows.every((r) => !r.delta.includes('+-')));
  const upRow = tiny.rows.find((r) => r.mode === 'ROUND_UP');
  assert.equal(upRow.rounded, '1');
  assert.equal(upRow.delta, '+1.0000');
  passed += 1;

  expectThrows('compareRoundingModes(1.70e37, 0) fails closed without WASM trap', () =>
    core.compareRoundingModes('17014118346046923173168730371588410572.7', 0),
  );
  expectThrows('compareRoundingModes(39 frac digits, 0) fails closed', () =>
    core.compareRoundingModes('0.000000000000000000000000000000000000001', 0),
  );

  // P1-2: compareFeeLedger with i64::MIN statement returns POLICY_BLOCKED (no WASM trap, no wrap)
  const fl = core.replayFeeLedger({
    version: 'fee-ledger.v1',
    loanId: 'FL-MIN',
    asOf: '2025-02-01',
    contract: {
      startDate: '2025-01-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: [],
    },
    events: [],
  });
  const cmpRaw = JSON.parse(
    rawWasm.compare_fee_ledger_json(
      JSON.stringify(fl),
      '{"source":"S","reportedEndingPrincipalCents":-9223372036854775808,"reportedTotalInterestCents":-9223372036854775808,"reportedNetFeesCents":0,"reportedInterestAdjustCents":0}',
    ),
  );
  assert.equal(cmpRaw.status, 'POLICY_BLOCKED');
  assert.match(cmpRaw.headline, /ARITHMETIC_OVERFLOW/);
  assert.equal(cmpRaw.endingPrincipalDeltaCents, null);
  assert.equal(cmpRaw.interestDeltaCents, null);
  passed += 1;

  // P1-3: WebIDL ToUint32 wrap/truncation on WASM u32 params must fail closed
  for (const [label, badU32] of [
    ['2^32+1', 4294967297],
    ['12.9', 12.9],
    ['NaN', NaN],
    ['Infinity', Infinity],
    ['-1', -1],
  ]) {
    expectThrows(`calculateLoanSchedule(term=${label})`, () =>
      core.calculateLoanSchedule('2025-01-01', 100000, 1200, badU32),
    );
    expectThrows(`raw calculate_loan_schedule_json(term=${label})`, () =>
      rawWasm.calculate_loan_schedule_json('2025-01-01', 100000, 1200, badU32),
    );
  }
  for (const [label, badDec] of [
    ['2^32+2', 4294967298],
    ['2.9', 2.9],
    ['NaN', NaN],
    ['Infinity', Infinity],
    ['-1', -1],
  ]) {
    expectThrows(`compareRoundingModes(decimals=${label})`, () =>
      core.compareRoundingModes('1.235', badDec),
    );
    expectThrows(`raw compare_rounding_modes_json(decimals=${label})`, () =>
      rawWasm.compare_rounding_modes_json('1.235', badDec),
    );
  }
  for (const [label, badTerm] of [
    ['2^32+6', 4294967302],
    ['6.5', 6.5],
    ['NaN', NaN],
    ['Infinity', Infinity],
    ['-1', -1],
  ]) {
    expectThrows(`inferRoundingPolicy(term=${label})`, () =>
      core.inferRoundingPolicy(100000, 1200, badTerm, [1000]),
    );
  }

  // P1-4: Multi-deposit overpayment accumulator overflow (95,000 $1T deposits) fails closed (no WASM trap)
  const manyDeposits = Array.from({ length: 95_000 }, (_, i) => ({
    id: `D${i}`,
    effectiveDate: '2025-02-01',
    amountCents: MAX_MONETARY_CENTS,
    channel: 'ACH',
    active: true,
    isAdhocRefund: false,
    refunds: [],
    note: '',
  }));
  expectThrows('evaluateServicingLoan(95,000 $1T deposits) fails closed cleanly', () =>
    core.evaluateServicingLoan({
      id: 'OVP-WASM',
      name: 'OVP',
      description: 'OVP',
      startDate: '2025-01-01',
      snapshotDate: '2025-03-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      deposits: manyDeposits,
    }),
  );

  // P2-6: verifyLoan & verifyPortfolio boundary consistency ($600B loan with -$600B reported)
  const v600b = {
    loan: {
      id: 'V600B',
      loanAmount: 600_000_000_000,
      annualInterestRate: 0.12,
      term: 12,
      startDate: '2025-01-01',
      payments: [{ id: 'P1', date: '2025-02-01', amount: 53_309_273_171.73 }],
    },
    reported: {
      P1: { interest: 6_000_000_000, fees: 0, principal: 47_309_273_171.73, balance: -600_000_000_000 },
    },
  };
  const vl600 = core.verifyLoan(v600b, '2025-03-01');
  const vp600 = core.verifyPortfolio([v600b], '2025-03-01');
  assert.ok(Math.abs(Math.abs(vl600.endingBalanceDelta) - vp600.affected) < 0.01);
  passed += 1;

  // P2-7: custom flatCents > MAX_MONETARY_CENTS & negative refund amountCents fail closed
  const badFlat = JSON.parse(
    rawWasm.replay_fee_ledger_json(
      `{"version":"fee-ledger.v1","loanId":"BF","asOf":"2025-02-01","contract":{"startDate":"2025-01-01","principalCents":100000,"annualRateBps":1200,"termMonths":12,"waterfall":"INTEREST_FEES_PRINCIPAL","feeRules":[{"code":"CUSTOM:HUGE","label":"Huge","category":"OTHER","policy":"PERMIT","calculation":{"mode":"FLAT_CENTS","flatCents":${RAW_I64_MAX}},"capitalizesToPrincipal":false,"accruesInterest":false}]},"events":[]}`,
    ),
  );
  assert.equal(badFlat.status, 'INVALID_INPUT');
  assert.equal(badFlat.code, 'CUSTOM_RULE');
  passed += 1;

  expectThrows('evaluateServicingLoan(negative refund -5000)', () =>
    core.evaluateServicingLoan({
      id: 'NEG-REF-WASM',
      name: 'NegRef',
      description: 'NegRef',
      startDate: '2025-01-01',
      snapshotDate: '2025-03-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
      deposits: [
        {
          id: 'D1',
          effectiveDate: '2025-02-01',
          amountCents: 10000,
          channel: 'ACH',
          active: true,
          isAdhocRefund: false,
          refunds: [{ id: 'R1', effectiveDate: '2025-02-02', amountCents: -5000, reason: 'bad' }],
          note: '',
        },
      ],
    }),
  );
}

// 3e. v4-boundary-inventory.md cases (C3, C4b, C6a/b, C7, C9, C10a/b, C11a/b)
{
  // C3 (D-03): fee_ledger period out of 1..=termMonths returns INVALID_INPUT without WASM trap
  for (const badPeriod of [0, 13, 2147483647]) {
    const flBadPeriod = core.replayFeeLedger({
      version: 'fee-ledger.v1',
      loanId: `FL-P-${badPeriod}`,
      asOf: '2025-02-01',
      contract: {
        startDate: '2025-01-01',
        principalCents: 100000,
        annualRateBps: 1200,
        termMonths: 12,
        waterfall: 'INTEREST_FEES_PRINCIPAL',
        feeRules: [],
      },
      events: [
        {
          type: 'payment',
          id: 'P1',
          sequence: 1,
          effectiveDate: '2025-02-01',
          period: badPeriod,
          amountCents: 10000,
        },
      ],
    });
    assert.equal(flBadPeriod.status, 'INVALID_INPUT');
    assert.equal(flBadPeriod.code, 'CONTRACT');
    passed += 1;
  }

  // C4b (D-10): retroactiveAudit clean-pass error propagates (no silent triggered=false / fullyRemediated=true)
  const flCleanFail = core.replayFeeLedger({
    version: 'fee-ledger.v1',
    loanId: 'FL-CLEAN-FAIL',
    asOf: '2025-03-01',
    contract: {
      startDate: '2025-01-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: [
        {
          code: 'CUSTOM:CAP',
          label: 'Cap Fee',
          category: 'OTHER',
          policy: 'PERMIT',
          calculation: { mode: 'FLAT_CENTS', flatCents: 50000 },
          capitalizesToPrincipal: true,
          accruesInterest: false,
        },
      ],
    },
    events: [
      {
        type: 'fee_assess',
        id: 'F1',
        sequence: 1,
        effectiveDate: '2025-01-15',
        period: 1,
        feeCode: 'CUSTOM:CAP',
        amountCents: 50000,
      },
      {
        type: 'interest_adjust',
        id: 'IA1',
        sequence: 2,
        effectiveDate: '2025-02-01',
        period: 1,
        amountCents: -110000,
        reason: 'Credit',
      },
      {
        type: 'fee_refund',
        id: 'R1',
        sequence: 3,
        effectiveDate: '2025-02-15',
        period: 2,
        feeId: 'F1',
        amountCents: 50000,
        mode: 'CASH_REFUND',
        reason: 'Refund',
      },
    ],
  });
  assert.equal(flCleanFail.status, 'RULE_VIOLATION');
  assert.equal(flCleanFail.code, 'NEGATIVE_BALANCE');
  passed += 1;

  // C6a & C6b (D-05, D-15b): non-ASCII timestamp and +-500 offset fail closed cleanly in parse_timestamp
  // (assert specific parser error so serde deserialization cannot pass vacuously!)
  for (const [badTs, pattern] of [
    ['2025-07-03T12:00:00+€€', /Timestamp must be ASCII ISO-8601/i],
    ['2025-07-03T€0:00:00Z', /Timestamp must be ASCII ISO-8601/i],
    ['2025-07-03T12:00:00+-500', /Invalid timezone offset/i],
  ]) {
    expectThrowsMatching(`evaluatePaymentTiming(${badTs})`, pattern, () =>
      core.evaluatePaymentTiming({
        originationDate: '2025-07-01',
        periodEndDate: '2025-08-01',
        principalCents: 100000,
        annualRateBps: 1200,
        paymentAmountCents: 10000,
        paymentCapturedAt: badTs,
        ledgerTzOffsetMinutes: 0,
        cutoffHour: 17,
        cutoffMinute: 0,
        accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
      }),
    );
  }

  // C7 (D-06): year 9999 -> 10000 fails closed cleanly across servicing, fixed_monthly, and dsi
  expectThrows('evaluateServicingLoan(9999-12-01, 12m)', () =>
    core.evaluateServicingLoan({
      id: 'Y9999',
      name: 'Y9999',
      description: 'Y9999',
      startDate: '9999-12-01',
      snapshotDate: '9999-12-15',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
    }),
  );
  expectThrows('calculateLoanSchedule(9999-12-01, 12m)', () =>
    core.calculateLoanSchedule('9999-12-01', 100000, 1200, 12),
  );
  expectThrows('evaluateDsiThreeView(9999-12-01, 12m)', () =>
    core.evaluateDsiThreeView({
      startDate: '9999-12-01',
      asOfDate: '9999-12-15',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      rateChanges: [],
      payments: [],
    }),
  );

  // C9 (D-15a): payoff accrued interest honors rateCapBps collar
  const col = core.evaluateServicingLoan({
    id: 'COLLAR-WASM',
    name: 'Collar',
    description: 'Collar',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-01',
    principalCents: 1000000,
    annualRateBps: 2000,
    termMonths: 12,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    rateCapBps: 1000,
  });
  assert.equal(col.bills[0].scheduledInterestCents, 8333);
  assert.equal(col.summary.accruedInterestToSnapshotCents, 8333);
  passed += 1;

  // C10a (D-08 + Issue #1): THIRTY_360_US NEVER falsely reports INV_CALENDAR_ADDITIVITY passed;
  // valid THIRTY_360_US loans verify ISDA 30U/360 semantics under INV_CALENDAR_ISDA_30U360 and certify cleanly.
  const us30Cert = core.certifyServicingLoan({
    id: 'US30-WASM',
    name: 'US30',
    description: 'US30',
    startDate: '2025-02-27',
    snapshotDate: '2025-03-15',
    principalCents: 100000,
    annualRateBps: 1200,
    termMonths: 12,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360_US',
    roundingMode: 'ROUND_HALF_EVEN',
  });
  assert.equal(us30Cert.status, 'CERTIFIED');
  assert.equal(us30Cert.allInvariantsProved, true);
  assert.equal(us30Cert.invariants.find((i) => i.id === 'INV_CALENDAR_ADDITIVITY'), undefined);
  assert.equal(us30Cert.invariants.find((i) => i.id === 'INV_CALENDAR_ISDA_30U360').passed, true);
  passed += 1;

  // C10b (D-09): valid overpayment ($1,500 on $1,000 loan) passes INV_CASH_CONSERVATION & certifies
  const ovpCert = core.certifyServicingLoan({
    id: 'OVP-CERT-WASM',
    name: 'OVP Cert',
    description: 'Valid overpayment',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-05',
    principalCents: 100000,
    annualRateBps: 1200,
    termMonths: 12,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    deposits: [
      {
        id: 'D1',
        effectiveDate: '2025-02-01',
        amountCents: 150000,
        channel: 'ACH',
        active: true,
        isAdhocRefund: false,
        refunds: [],
        note: 'Overpayment',
      },
    ],
  });
  assert.equal(ovpCert.status, 'CERTIFIED');
  assert.equal(ovpCert.invariants.find((i) => i.id === 'INV_CASH_CONSERVATION').passed, true);
  passed += 1;

  // C11a (D-12a): unbracketed extreme TILA APR fails closed instead of silently clamping at 76,800%
  expectThrows('evaluateServicingLoan(extreme unbracketed TILA APR)', () =>
    core.evaluateServicingLoan({
      id: 'EXTREME-APR',
      name: 'Extreme APR',
      description: 'Origination fee leaves $0.01 amount financed',
      startDate: '2025-01-01',
      snapshotDate: '2025-01-15',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 1,
      termExtensionMonths: 0,
      originationFeeCents: 99999,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_EVEN',
    }),
  );

  // C11b (D-12b): weekly 12% 52-week loan reports ~12% APR (not 2.7618%)
  const wk = core.evaluateServicingLoan({
    id: 'WEEKLY-WASM',
    name: 'Weekly',
    description: 'Weekly',
    startDate: '2025-01-01',
    snapshotDate: '2025-01-15',
    principalCents: 1000000,
    annualRateBps: 1200,
    termMonths: 52,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    paymentFrequency: 'WEEKLY',
  });
  assert.ok(
    Math.abs(wk.tila.annualPercentageRatePct - 12.0) < 0.25,
    `weekly 12% APR expected ~12%, got ${wk.tila.annualPercentageRatePct}`,
  );
  passed += 1;
}

// 3f. v6 audit regressions (V6-R2, V6-R8) & D-17b true micro-cent vectors
{
  // V6-R2 + Issue #1: THIRTY_360_US must NEVER falsely claim INV_CALENDAR_ADDITIVITY passed;
  // valid THIRTY_360_US loans verify under INV_CALENDAR_ISDA_30U360 and certify cleanly.
  for (const startDate of ['2025-01-01', '2025-01-30', '2025-02-27']) {
    const cert = core.certifyServicingLoan({
      id: `US30-${startDate}`,
      name: 'US30',
      description: 'Verifies under ISDA 30U/360 without claiming additivity',
      startDate,
      snapshotDate: startDate,
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360_US',
      roundingMode: 'ROUND_HALF_EVEN',
    });
    assert.equal(cert.status, 'CERTIFIED');
    assert.equal(cert.allInvariantsProved, true);
    assert.equal(cert.invariants.find((i) => i.id === 'INV_CALENDAR_ADDITIVITY'), undefined);
    assert.equal(cert.invariants.find((i) => i.id === 'INV_CALENDAR_ISDA_30U360').passed, true);
    passed += 1;
  }

  // Issue #1 WASM regressions: DSI payoff parity, Amortized unpaid interest retention,
  // Proof Certificate INV_PAYOFF_CONSERVATION, silent typo rejection, and Reg Z Appendix J dated APR.
  {
    const baseLoan = {
      id: 'ISS1-WASM',
      name: 'Issue 1 WASM Repro',
      startDate: '2025-01-01',
      snapshotDate: '2025-07-01',
      principalCents: 1000000,
      annualRateBps: 1200,
      termMonths: 36,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      allocationStrategy: 'FIFO',
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
    };
    const dsi0 = core.evaluateServicingLoan({ ...baseLoan, deposits: [] });
    const dsi1 = core.evaluateServicingLoan({
      ...baseLoan,
      deposits: [{ id: 'D1', effectiveDate: '2025-06-30', amountCents: 100 }],
    });
    const dsiOracle = core.replayDsiLoan({
      startDate: '2025-01-01',
      asOf: '2025-07-01',
      principalCents: 1000000,
      annualRateBps: 1200,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      payments: [{ id: 'D1', date: '2025-06-30', amountCents: 100 }],
    });
    assert.equal(dsi0.summary.payoffQuoteCents, 1059507);
    assert.equal(dsi1.summary.payoffQuoteCents, 1059407);
    assert.equal(dsi1.summary.payoffQuoteCents, dsiOracle.payoffAsOfCents);
    const certDsi1 = core.certifyServicingLoan({
      ...baseLoan,
      deposits: [{ id: 'D1', effectiveDate: '2025-06-30', amountCents: 100 }],
    });
    assert.equal(certDsi1.status, 'CERTIFIED');
    assert.equal(certDsi1.invariants.find((i) => i.id === 'INV_PAYOFF_CONSERVATION').passed, true);
    passed += 1;

    // Early payment $332.14 on 2025-01-10 -> 2025-01-11 payoff $9,700.64 (NOT $9,772.99)
    const dsiEarly = core.evaluateServicingLoan({
      ...baseLoan,
      snapshotDate: '2025-01-11',
      deposits: [{ id: 'D1', effectiveDate: '2025-01-10', amountCents: 33214 }],
    });
    assert.equal(dsiEarly.summary.payoffQuoteCents, 970064);
    passed += 1;

    // Amortized $1 deposit drops payoff by exactly $1 (100 cents), never drops unpaid billed interest
    const am0 = core.evaluateServicingLoan({ ...baseLoan, billingModel: 'AMORTIZED', deposits: [] });
    const am1 = core.evaluateServicingLoan({
      ...baseLoan,
      billingModel: 'AMORTIZED',
      deposits: [{ id: 'D1', effectiveDate: '2025-06-30', amountCents: 100 }],
    });
    assert.equal(am0.summary.payoffQuoteCents - am1.summary.payoffQuoteCents, 100);
    passed += 1;

    // Silent typo rejection: unknown field `rateOverides` & typo `INTERST` in customWaterfall
    expectThrows('evaluateServicingLoan rejects unknown field rateOverides', () =>
      core.evaluateServicingLoan({ ...baseLoan, rateOverides: [{ effectiveDate: '2025-02-01', annualRateBps: 600 }] }),
    );
    expectThrows('evaluateServicingLoan rejects unknown customWaterfall bucket INTERST', () =>
      core.evaluateServicingLoan({
        ...baseLoan,
        allocationStrategy: 'CUSTOM_ORDER',
        customWaterfall: ['INTERST', 'PRINCIPAL', 'FEES'],
      }),
    );

    // Reg Z Appendix J dated APR: $10k @ 12%, 36m, $500 fee, THIRTY_360, +15d odd first period -> 15.5994% (#82 real-date solver)
    const aprReg = core.evaluateServicingLoan({
      ...baseLoan,
      snapshotDate: '2025-01-01',
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      originationFeeCents: 50000,
    });
    const aprLong = core.evaluateServicingLoan({
      ...baseLoan,
      snapshotDate: '2025-01-01',
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      originationFeeCents: 50000,
      dueDateOverrides: [{ period: 1, dueDate: '2025-02-16', reason: 'Odd first period' }],
    });
    assert.equal(aprReg.tila.annualPercentageRatePct, 15.6052);
    assert.equal(aprLong.tila.annualPercentageRatePct, 15.5994);
    passed += 1;
  }

  // Additive conventions (including ActualActual and ThirtyActual across leap boundary) certify cleanly
  for (const convention of ['ACTUAL_ACTUAL', 'ACTUAL_360', 'ACTUAL_365', 'THIRTY_360', 'THIRTY_ACTUAL']) {
    const cert = core.certifyServicingLoan({
      id: `ADD-${convention}`,
      name: convention,
      description: 'Additive convention',
      startDate: '2024-12-20',
      snapshotDate: '2025-01-15',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      termExtensionMonths: 0,
      originationFeeCents: 0,
      billingModel: 'AMORTIZED',
      allocationStrategy: 'FIFO',
      convention,
      roundingMode: 'ROUND_HALF_EVEN',
    });
    assert.equal(cert.status, 'CERTIFIED');
    assert.equal(cert.allInvariantsProved, true);
    passed += 1;
  }

  // D-17b: True micro-cents (10^6), half-even rounding, leap-year 366 basis, and active effective rate
  const dsiLeap = core.evaluateDsiThreeView({
    startDate: '2024-01-01',
    asOfDate: '2024-01-10',
    principalCents: 10_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    convention: 'ACTUAL_ACTUAL',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [],
  });
  const payoffLeap = core.calculatePayoffQuote(
    10_000_000,
    1200,
    '2024-01-01',
    '2024-02-01',
    'ACTUAL_ACTUAL',
    'ROUND_HALF_EVEN',
    0,
  );
  assert.equal(dsiLeap.rows[0].reAmortizedPerDiemMicroCents, 3_278_688_525);
  assert.equal(dsiLeap.rows[0].reAmortizedPerDiemMicroCents, payoffLeap.perDiemMicroCents);
  passed += 1;

  const dsiRc = core.evaluateDsiThreeView({
    startDate: '2024-01-01',
    asOfDate: '2024-01-10',
    principalCents: 10_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    convention: 'ACTUAL_ACTUAL',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [{ effectiveDate: '2024-01-15', annualRateBps: 2400 }],
    payments: [],
  });
  assert.equal(dsiRc.rows[0].reAmortizedPerDiemMicroCents, 6_557_377_049);
  const row2 = dsiRc.rows[2];
  const payoffRow2 = core.calculatePayoffQuote(
    row2.reAmortizedStartBalanceCents,
    2400,
    row2.periodStart,
    row2.dueDate,
    'ACTUAL_ACTUAL',
    'ROUND_HALF_EVEN',
    0,
  );
  assert.equal(row2.reAmortizedPerDiemMicroCents, payoffRow2.perDiemMicroCents);
  passed += 1;

  // Exact half-even ties (2.5 -> 2, 7.5 -> 8)
  const tie2 = core.evaluateDsiThreeView({
    startDate: '2025-01-01',
    asOfDate: '2025-01-10',
    principalCents: 9,
    annualRateBps: 1,
    termMonths: 1,
    convention: 'ACTUAL_360',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [],
  });
  const tie8 = core.evaluateDsiThreeView({
    startDate: '2025-01-01',
    asOfDate: '2025-01-10',
    principalCents: 27,
    annualRateBps: 1,
    termMonths: 1,
    convention: 'ACTUAL_360',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [],
  });
  assert.equal(tie2.rows[0].reAmortizedPerDiemMicroCents, 2);
  assert.equal(tie8.rows[0].reAmortizedPerDiemMicroCents, 8);
  passed += 1;

  // V6-R8: fee_ledger enforces 0000..=9999 maturity bound
  const fl9999 = core.replayFeeLedger({
    version: 'fee-ledger.v1',
    loanId: 'FL-9999',
    asOf: '9999-12-31',
    contract: {
      startDate: '9999-11-01',
      principalCents: 100000,
      annualRateBps: 1200,
      termMonths: 12,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: [],
    },
    events: [],
  });
  assert.equal(fl9999.status, 'INVALID_INPUT');
  assert.equal(fl9999.code, 'CONTRACT');
  passed += 1;

  // Issues #2–#7 WASM regressions
  const pkgJson = JSON.parse(fs.readFileSync(path.join(args.npmCoreDir, 'package.json'), 'utf8'));
  assert.ok(
    core.coreVersion().includes(pkgJson.version),
    `coreVersion() "${core.coreVersion()}" must include package version ${pkgJson.version}`,
  );
  passed += 1;

  // Issue #2: mid-period balance mod & rate override split bill scheduled interest; future cut excluded at earlier snapshot
  const iss2 = core.evaluateServicingLoan({
    id: 'ISS2-A',
    name: 'Mid-period balance mod',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    paymentFrequency: 'MONTHLY',
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    balanceModifications: [{ id: 'BM1', effectiveDate: '2025-01-15', amountCents: -500_000, reason: 'Write-down' }],
  });
  assert.equal(iss2.bills[0].scheduledInterestCents, 7398);
  const iss2Early = core.evaluateServicingLoan({
    id: 'ISS2-B',
    name: 'Future cut excluded',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    paymentFrequency: 'MONTHLY',
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    balanceModifications: [{ id: 'BM2', effectiveDate: '2025-06-01', amountCents: -500_000, reason: 'Future cut' }],
  });
  assert.equal(iss2Early.summary.remainingPrincipalCents, 1_000_000);
  passed += 1;

  // Issue #3: TILA origination-only invariance + quarterly APR
  const iss3Base = core.evaluateServicingLoan({
    id: 'ISS3-BASE',
    name: 'TILA Base',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    paymentFrequency: 'MONTHLY',
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
  });
  const iss3Late = core.evaluateServicingLoan({
    id: 'ISS3-LATE',
    name: 'TILA With Late Fee + Mod',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    paymentFrequency: 'MONTHLY',
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    perTermFees: [{ period: 1, feeCents: 100_000, label: 'Late fee' }],
    rateOverrides: [{ effectiveDate: '2025-03-01', annualRateBps: 0, label: 'Mod' }],
  });
  assert.equal(iss3Base.tila.annualPercentageRateBps, iss3Late.tila.annualPercentageRateBps);
  assert.equal(iss3Base.tila.financeChargeCents, iss3Late.tila.financeChargeCents);
  assert.ok(!iss3Base.tila.formattedDocument.includes('initial APR'));
  const iss3Semi = core.evaluateServicingLoan({
    id: 'ISS3-SEMI',
    name: 'TILA Semi-Monthly',
    startDate: '2025-01-01',
    snapshotDate: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    paymentFrequency: 'SEMI_MONTHLY',
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
  });
  assert.ok(
    Math.abs(iss3Semi.tila.annualPercentageRateBps - 1200) <= 10,
    `Semi-monthly APR ${iss3Semi.tila.annualPercentageRateBps} expected ~1200`,
  );
  passed += 1;

  // Issue #4: fee-ledger missed periods, short/overpaid, partial refund proportionality, grace day boundary
  const iss4 = core.replayFeeLedger({
    version: 'fee-ledger.v1',
    loanId: 'ISS4-WASM',
    asOf: '2025-03-02',
    contract: {
      startDate: '2025-01-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: [
        {
          code: 'MODIFICATION_FEE',
          label: 'Mod Fee',
          category: 'SERVICING',
          policy: 'PERMIT',
          calculation: { mode: 'FLAT_CENTS', flatCents: 10000, maxCents: 10000 },
          capitalizesToPrincipal: true,
          accruesInterest: true,
        },
      ],
    },
    events: [
      { type: 'fee_assess', id: 'E1', sequence: 1, effectiveDate: '2025-01-15', period: 1, feeCode: 'MODIFICATION_FEE', amountCents: 10000 },
      { type: 'payment', id: 'E2', sequence: 2, effectiveDate: '2025-02-01', period: 1, amountCents: 33214 },
      { type: 'payment', id: 'E3', sequence: 3, effectiveDate: '2025-03-01', period: 2, amountCents: 33214 },
      { type: 'fee_refund', id: 'E4', sequence: 4, effectiveDate: '2025-03-02', period: 2, feeId: 'E1', amountCents: 100, mode: 'CREDIT_TO_PRINCIPAL' },
    ],
  });
  assert.equal(iss4.status, 'CALCULATED');
  assert.equal(iss4.retroactiveAudit.phantomInterestCents, 2);
  passed += 1;

  // Issue #5: DSI three-view $1 payment not PAID, unpaid interest preserved, due-date boundary
  const iss5 = core.evaluateDsiThreeView({
    startDate: '2025-01-01',
    asOfDate: '2025-03-15',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [{ id: 'P1', date: '2025-02-01', amountCents: 100 }],
  });
  assert.equal(iss5.rows[0].termStatus, 'DELINQUENT');
  assert.ok(iss5.endingUnpaidInterestCents > 0);
  passed += 1;

  // Issue #6: Fed holiday 2026-07-03 open + timing matches DSI replay + neutral wording
  const iss6 = core.inferPaymentTiming(
    {
      originationDate: '2025-01-01',
      periodEndDate: '2025-02-01',
      paymentCapturedAt: '2025-01-15T18:30:00-05:00',
      principalCents: 1_000_000,
      paymentAmountCents: 100_000,
      annualRateBps: 1200,
      cutoffHour: 17,
      cutoffMinute: 0,
      accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
      ledgerTzOffsetMinutes: -300,
    },
    1_000_000,
  );
  assert.ok(!iss6.diagnosis.toLowerCase().includes('unlawful'));
  const iss6Dsi = core.replayDsiLoan({
    startDate: '2025-01-01',
    asOf: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [{ id: 'P1', date: '2025-01-15', amountCents: 100_000 }],
  });
  assert.equal(
    iss6.candidates.find((c) => c.rule === 'SAME_DAY_ZEROTH_HOUR').expectedInterestCents,
    iss6Dsi.totalAccruedInterestCents,
  );
  assert.equal(iss6Dsi.totalAccruedInterestCents, 9659);
  const iss6Hol = core.evaluatePaymentTiming({
    originationDate: '2026-06-01',
    periodEndDate: '2026-07-15',
    paymentCapturedAt: '2026-07-02T18:30:00-04:00',
    principalCents: 1_000_000,
    paymentAmountCents: 100_000,
    annualRateBps: 1200,
    cutoffHour: 17,
    cutoffMinute: 0,
    accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
    ledgerTzOffsetMinutes: -240,
  });
  assert.equal(
    iss6Hol.outcomes.find((o) => o.rule === 'NEXT_BUSINESS_DAY').effectiveDate,
    '2026-07-03',
  );
  passed += 1;

  // Issue #7: sub-basis-point verifyLoan + inferRoundingPolicy extra-values rejection
  const iss7Verify = core.verifyLoan(
    {
      loan: {
        id: 'ISS7-7125',
        loanAmount: 10000,
        annualInterestRate: 0.07125,
        term: 12,
        startDate: '2025-01-01',
        payments: [{ id: 'P1', date: '2025-02-01', amount: 865.84 }],
      },
      reported: {
        P1: { interest: 59.38, fees: 0, principal: 806.46, balance: 9193.54 },
      },
    },
    '2025-02-01',
  );
  assert.equal(iss7Verify.firstDifference, undefined);
  assert.equal(iss7Verify.endingBalanceDelta, 0);
  expectThrows('inferRoundingPolicy extra observed values', () =>
    core.inferRoundingPolicy(100_000, 1200, 1, [100, 99]),
  );

  // Issue #14: unknown fee rule field fails closed + missed-month retroactiveAudit reaches fullyRemediated === true
  expectThrows('Issue #14: misspelled FeeRuleDefinition field fails closed', () =>
    core.replayFeeLedger({
      version: 'fee-ledger.v1',
      loanId: 'ISS14-TYPO',
      asOf: '2025-03-01',
      contract: {
        startDate: '2025-01-01',
        principalCents: 1_000_000,
        annualRateBps: 1200,
        termMonths: 12,
        waterfall: 'FEES_INTEREST_PRINCIPAL',
        feeRules: [
          {
            code: 'LATE_FEE',
            label: 'Late',
            category: 'DELINQUENCY',
            policy: 'PERMIT',
            calculation: { mode: 'FLAT_CENTS', flatCents: 2500 },
            capitalizesToPrincipal: false,
            accruesInterest: false,
            graceDayz: 10,
          },
        ],
      },
      events: [],
    }),
  );
  const iss14Base = {
    version: 'fee-ledger.v1',
    loanId: 'R13B',
    asOf: '2025-06-20',
    contract: {
      startDate: '2025-01-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 36,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: [
        {
          code: 'MODIFICATION_FEE',
          label: 'Loan Modification Fee',
          category: 'MODIFICATION',
          policy: 'PERMIT',
          calculation: { mode: 'FLAT_CENTS', flatCents: 10000, maxCents: 10000 },
          capitalizesToPrincipal: true,
          accruesInterest: true,
        },
      ],
    },
    events: [
      { id: 'E1', sequence: 1, effectiveDate: '2025-01-15', period: 1, type: 'fee_assess', feeCode: 'MODIFICATION_FEE', amountCents: 10000 },
      { id: 'E2', sequence: 2, effectiveDate: '2025-02-01', period: 1, type: 'payment', amountCents: 33214 },
      { id: 'E3', sequence: 3, effectiveDate: '2025-03-01', period: 2, type: 'payment', amountCents: 33214 },
      { id: 'E4', sequence: 4, effectiveDate: '2025-03-02', period: 3, type: 'fee_refund', feeId: 'E1', amountCents: 10000, mode: 'CREDIT_TO_PRINCIPAL' },
    ],
  };
  const iss14Pre = core.replayFeeLedger(iss14Base);
  assert.equal(iss14Pre.status, 'CALCULATED');
  const iss14Req = iss14Pre.retroactiveAudit.requiredInterestAdjustmentCents;
  assert.equal(iss14Req, -207);
  const iss14Audit = core.replayFeeLedger({
    ...iss14Base,
    events: [
      ...iss14Base.events,
      { id: 'E5', sequence: 5, effectiveDate: '2025-06-15', period: 6, type: 'interest_adjust', amountCents: iss14Req, referenceFeeId: 'E1', reason: 'FEE_REVERSAL_RETRO_INTEREST' },
    ],
  });
  assert.equal(iss14Audit.status, 'CALCULATED');
  assert.equal(iss14Audit.retroactiveAudit.endingBalanceDriftCents, 0);
  assert.equal(iss14Audit.retroactiveAudit.fullyRemediated, true);
  passed += 1;

  // Issue #15: Cases 1-4 (maturity shortfall, zero-bal cursor, amortized prepaid future interest, early payoff closed bills)
  const iss15Base = {
    id: 'ISS15',
    name: 'Issue 15',
    description: 'Servicing parity',
    startDate: '2025-01-01',
    snapshotDate: '2026-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    termExtensionMonths: 0,
    originationFeeCents: 0,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    customWaterfall: [],
    rateOverrides: [],
    paymentOverrides: [],
    balanceModifications: [],
    perTermFees: [],
    deposits: [],
    paymentFrequency: 'MONTHLY',
    interestOnlyPeriods: 0,
    balloonPaymentCents: null,
    rateFloorBps: null,
    rateCapBps: null,
    skippedPeriods: [],
    dueDateOverrides: [],
    convertExcessToPrincipal: false,
    preBillDays: 0,
  };
  // Case 2: $0 principal -> +$500 balance mod -> 30 days = $504.93
  const iss15c2 = core.evaluateServicingLoan({
    ...iss15Base,
    id: 'ISS15-C2',
    snapshotDate: '2025-07-01',
    principalCents: 100_000,
    deposits: [{ id: 'D1', effectiveDate: '2025-01-01', amountCents: 100_000 }],
    balanceModifications: [{ id: 'M1', effectiveDate: '2025-06-01', amountCents: 50_000 }],
  });
  assert.equal(iss15c2.summary.payoffQuoteCents, 50_493);
  assert.equal(core.certifyServicingLoan({
    ...iss15Base,
    id: 'ISS15-C2',
    snapshotDate: '2025-07-01',
    principalCents: 100_000,
    deposits: [{ id: 'D1', effectiveDate: '2025-01-01', amountCents: 100_000 }],
    balanceModifications: [{ id: 'M1', effectiveDate: '2025-06-01', amountCents: 50_000 }],
  }).status, 'CERTIFIED');
  // Case 3: Amortized $5,000 prepay on day 10 must credit unearned future interest
  const iss15c3Input = {
    ...iss15Base,
    id: 'ISS15-C3',
    snapshotDate: '2025-01-11',
    billingModel: 'AMORTIZED',
    convention: 'THIRTY_360',
    deposits: [{ id: 'D1', effectiveDate: '2025-01-11', amountCents: 500_000 }],
  };
  const iss15c3 = core.evaluateServicingLoan(iss15c3Input);
  assert.ok(iss15c3.summary.payoffQuoteCents <= 510_000, `Expected <= $5,100, got ${iss15c3.summary.payoffQuoteCents}`);
  assert.equal(core.certifyServicingLoan(iss15c3Input).status, 'CERTIFIED');
  // Case 4: Early payoff closes all remaining bills
  const iss15c4Input = {
    ...iss15Base,
    id: 'ISS15-C4',
    snapshotDate: '2025-02-01',
    deposits: [{ id: 'D1', effectiveDate: '2025-01-15', amountCents: 1_050_000 }],
  };
  const iss15c4 = core.evaluateServicingLoan(iss15c4Input);
  assert.equal(iss15c4.highlights.isPaidInFull, true);
  assert.ok(iss15c4.bills.every((b) => b.status === 'PAID' && b.remainingDueCents === 0));
  assert.equal(core.certifyServicingLoan(iss15c4Input).status, 'CERTIFIED');
  passed += 1;

  // Issue #16: FIFO catch-up clears delinquency & two partial receipts match replayDsiLoan
  const iss16Catchup = core.evaluateDsiThreeView({
    startDate: '2025-01-01',
    asOfDate: '2025-05-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [{ id: 'P1', date: '2025-04-01', amountCents: 270_000 }],
  });
  assert.equal(iss16Catchup.delinquentTermCount, 0);
  const iss16TwoPartial = core.evaluateDsiThreeView({
    startDate: '2025-01-01',
    asOfDate: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [
      { id: 'P1', date: '2025-01-05', amountCents: 70_000 },
      { id: 'P2', date: '2025-01-28', amountCents: 100 },
    ],
  });
  const iss16Replay = core.replayDsiLoan({
    startDate: '2025-01-01',
    asOf: '2025-02-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    rateChanges: [],
    payments: [
      { id: 'P1', date: '2025-01-05', amountCents: 70_000 },
      { id: 'P2', date: '2025-01-28', amountCents: 100 },
    ],
  });
  assert.equal(iss16TwoPartial.rows[0].reAmortizedInterestCents, iss16Replay.totalAccruedInterestCents);
  assert.equal(iss16TwoPartial.rows[0].reAmortizedInterestCents, 9582);
  passed += 1;

  // Issue #20: AMORTIZED early-payoff overpayment, DSI three-view missed+resumed delinquency, SEMI_MONTHLY month-end anchor
  const iss20EarlyInput = {
    ...iss15Base,
    id: 'ISS20-EARLY',
    startDate: '2026-01-01',
    snapshotDate: '2026-03-15',
    billingModel: 'AMORTIZED',
    convention: 'THIRTY_360',
    deposits: [{ id: 'D1', effectiveDate: '2026-02-01', amountCents: 1_040_000 }],
  };
  const iss20Early = core.evaluateServicingLoan(iss20EarlyInput);
  assert.equal(iss20Early.summary.payoffQuoteCents, 0);
  assert.equal(iss20Early.highlights.paidOffDate, '2026-02-01');
  assert.equal(iss20Early.summary.unallocatedOverpaymentCents, 30_000);
  assert.equal(iss20Early.highlights.overpaymentCents, 30_000);
  assert.equal(iss20Early.highlights.hasOverpayment, true);
  assert.equal(core.certifyServicingLoan(iss20EarlyInput).status, 'CERTIFIED');

  const iss20Plan = core.calculateLoanSchedule('2025-01-01', 1_000_000, 2400, 36);
  for (const [missed, expLate] of [
    [[3, 4], 2],
    [[3, 4, 5], 3],
    [[2, 3, 4, 5, 6, 7], 6],
  ]) {
    const paid = iss20Plan.schedule
      .slice(0, 12)
      .filter((_, idx) => !missed.includes(idx + 1))
      .map((r) => ({ id: r.dueDate, date: r.dueDate, amountCents: iss20Plan.regularPaymentCents }));
    const tv = core.evaluateDsiThreeView({
      startDate: '2025-01-01',
      asOfDate: '2026-01-15',
      principalCents: 1_000_000,
      annualRateBps: 2400,
      termMonths: 36,
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_EVEN',
      rateChanges: [],
      payments: paid,
    });
    assert.equal(tv.delinquentTermCount, expLate);
  }

  const iss20Semi = core.evaluateServicingLoan({
    ...iss15Base,
    id: 'ISS20-SEMI',
    startDate: '2026-01-31',
    snapshotDate: '2026-01-31',
    billingModel: 'AMORTIZED',
    convention: 'THIRTY_360',
    paymentFrequency: 'SEMI_MONTHLY',
    deposits: [],
  });
  assert.deepEqual(
    iss20Semi.bills.slice(0, 8).map((b) => b.dueDate),
    ['2026-02-16', '2026-02-28', '2026-03-16', '2026-03-31', '2026-04-16', '2026-04-30', '2026-05-16', '2026-05-31'],
  );
  passed += 1;

  // Issues #23-#40 (v0.2.0) WASM smoke regressions: ICMA, daily-interest verify, forensics, payoff schedule, batch servicing
  const icmaLoan = {
    ...iss15Base,
    id: 'ISS37-ICMA',
    startDate: '2026-02-01',
    snapshotDate: '2026-03-15',
    billingModel: 'DAILY_SIMPLE_INTEREST',
    convention: 'ACTUAL_ACTUAL_ICMA',
    roundingMode: 'ROUND_HALF_UP',
    deposits: [],
  };
  const icmaRep = core.evaluateServicingLoan(icmaLoan);
  assert.equal(icmaRep.summary.accruedInterestToSnapshotCents, 14_516);
  assert.equal(core.certifyServicingLoan(icmaLoan).status, 'CERTIFIED');
  assert.equal(core.certifyServicingLoan(icmaLoan).consistencyScope, 'SELF_CONSISTENT_RUNTIME_INVARIANTS');

  const dsiVerify = core.verifyPortfolio(
    [
      {
        loan: {
          id: 'V-DSI',
          loanAmount: 20000,
          annualInterestRate: 0.24,
          term: 60,
          startDate: '2026-01-10',
          billingModel: 'DAILY_SIMPLE_INTEREST',
          convention: 'ACTUAL_365',
          payments: [{ id: 'P1', date: '2026-02-10', amount: 575.36 }],
        },
        reported: { P1: { interest: 407.67, fees: 0, principal: 167.69, balance: 19832.31 } },
      },
      {
        loan: { id: 'V-EMPTY', loanAmount: 20000, annualInterestRate: 0.24, term: 60, startDate: '2026-06-10', payments: [] },
        reported: {},
      },
    ],
    '2026-06-20',
  );
  assert.equal(dsiVerify.checked, 2);
  assert.equal(dsiVerify.matched, 2);
  assert.equal(dsiVerify.flagged, 0);
  assert.equal(dsiVerify.errors.length, 0);

  const foren = core.explainLoanDifferences(
    {
      loan: {
        id: 'EX-1',
        loanAmount: 9265.71,
        annualInterestRate: 0.12,
        term: 24,
        startDate: '2026-03-15',
        billingModel: 'DAILY_SIMPLE_INTEREST',
        convention: 'ACTUAL_365',
        roundingMode: 'ROUND_HALF_UP',
        payments: [{ id: 'P1', date: '2026-04-15', amount: 470.73 }],
      },
      reported: { P1: { fees: 0, interest: 100.53, principal: 370.2, balance: 8895.51 } },
    },
    '2026-04-20',
  );
  assert.equal(foren.primaryCause, 'PAYMENT_DATE');

  const pSched = core.generatePayoffSchedule(icmaLoan, '2026-03-14', '2026-03-16');
  assert.equal(pSched.days.length, 3);
  const sPort = core.evaluateServicingPortfolio([icmaLoan, { ...icmaLoan, id: 'BAD', principalCents: -1 }]);
  assert.equal(sPort.succeeded, 1);
  assert.equal(sPort.failed, 1);

  // Issue #41 (dated interestAdjustments), #42 (30/360 Feb-EOM due-day 30), #44 (MONTHLY_ON_BALANCE)
  const feb30 = core.evaluateServicingLoan({
    id: 'WASM-42',
    name: 'WASM-42',
    startDate: '2025-12-30',
    snapshotDate: '2025-12-30',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    billingModel: 'AMORTIZED',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
  });
  assert.deepEqual(
    feb30.bills.slice(0, 4).map((b) => b.scheduledInterestCents),
    [10000, 9212, 8415, 7611],
  );

  const mobOverrides = Array.from({ length: 24 }, (_, i) => ({ period: i + 1, paymentCents: 47073 }));
  const mobBase = {
    id: 'WASM-44',
    name: 'WASM-44',
    startDate: '2026-01-15',
    snapshotDate: '2026-05-15',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 24,
    billingModel: 'MONTHLY_ON_BALANCE',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    paymentOverrides: mobOverrides,
  };
  const mobMissed = core.evaluateServicingLoan({
    ...mobBase,
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-15', amountCents: 47073 },
      { id: 'P2', effectiveDate: '2026-04-20', amountCents: 94146 },
      { id: 'P3', effectiveDate: '2026-05-15', amountCents: 47073 },
    ],
  });
  assert.deepEqual(
    mobMissed.depositTraces.map((t) => t.allocatedInterestCents),
    [10000, 19258, 8880],
  );
  assert.equal(core.certifyServicingLoan({
    ...mobBase,
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-15', amountCents: 47073 },
      { id: 'P2', effectiveDate: '2026-03-28', amountCents: 47073 },
      { id: 'P3', effectiveDate: '2026-04-15', amountCents: 47073 },
      { id: 'P4', effectiveDate: '2026-05-12', amountCents: 47073 },
    ],
  }).status, 'CERTIFIED');

  const adjLoan = core.evaluateServicingLoan({
    ...icmaLoan,
    id: 'WASM-41',
    snapshotDate: '2026-03-15',
    interestAdjustments: [{ id: 'A1', effectiveDate: '2026-03-01', amountCents: -2500, reason: 'Credit' }],
  });
  assert.equal(adjLoan.summary.totalInterestAdjustmentsCents, -2500);

  // Issues #47-#60 WASM smoke regressions (v0.2.2)
  // #58 compareInterestMethods exact diff ($556.54 vs $551.75 = $4.79) with omitted id/name defaults
  const cmp = core.compareInterestMethods({
    loan: {
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      contractPaymentCents: 88849,
      allocationStrategy: 'FIFO',
      roundingMode: 'ROUND_HALF_UP',
    },
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88849 },
      { id: 'P2', effectiveDate: '2026-03-11', amountCents: 88849 },
      { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88849 },
      { id: 'P4', effectiveDate: '2026-05-21', amountCents: 88849 },
      { id: 'P5', effectiveDate: '2026-06-01', amountCents: 88849 },
      { id: 'P6', effectiveDate: '2026-07-01', amountCents: 88849 },
      { id: 'P7', effectiveDate: '2026-08-01', amountCents: 88849 },
    ],
    a: { label: 'Daily ACTUAL/365', billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365' },
    b: { label: 'Monthly on balance', billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', earlyPaymentWindowDays: 3 },
    closeOn: '2026-08-15',
  });
  assert.equal(cmp.aTotalInterestCents, 55654);
  assert.equal(cmp.bTotalInterestCents, 55175);
  assert.equal(cmp.totalInterestDiffCents, 479);
  assert.equal(cmp.payments.length, 8);

  // #56 partialMonths: WHOLE ($100.00) vs BY_DAYS ($116.67) on long first period (2026-01-10 -> 2026-02-15)
  const mobLongBase = {
    ...mobBase,
    id: 'WASM-56',
    startDate: '2026-01-10',
    snapshotDate: '2026-02-15',
    convention: 'THIRTY_360',
    dueDateOverrides: [{ period: 1, dueDate: '2026-02-15', reason: 'long first period' }],
    deposits: [],
  };
  const mobWhole = core.evaluateServicingLoan({ ...mobLongBase, partialMonths: 'WHOLE' });
  const mobByDays = core.evaluateServicingLoan({ ...mobLongBase, partialMonths: 'BY_DAYS' });
  assert.equal(mobWhole.summary.accruedInterestToSnapshotCents, 10000);
  assert.equal(mobByDays.summary.accruedInterestToSnapshotCents, 11667);
  assert.equal(core.certifyServicingLoan({ ...mobLongBase, partialMonths: 'BY_DAYS' }).status, 'CERTIFIED');

  // #60 heldUntilDueDate & projectedPayoffDate
  const held = core.evaluateServicingLoan({
    id: 'WASM-60',
    name: 'WASM-60',
    startDate: '2026-01-15',
    snapshotDate: '2026-02-05',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    contractPaymentCents: 88849,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    earlyInstallments: 'ON_DUE_DATE',
    deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88849 }],
  });
  assert.equal(held.depositTraces[0].heldUntilDueDate, '2026-02-15');
  assert.equal(held.depositTraces[0].allocatedPrincipalCents, 0);
  assert.equal(held.summary.projectedPayoffDate, '2027-01-15');

  // #55 verifyLoan MONTHLY_ON_BALANCE early-window parity
  const mobVerify = core.verifyLoan(
    {
      loan: {
        id: 'WASM-55',
        loanAmount: 10000,
        annualRatePct: 12,
        term: 24,
        startDate: '2026-01-15',
        billingModel: 'MONTHLY_ON_BALANCE',
        convention: 'ACTUAL_365',
        roundingMode: 'ROUND_HALF_UP',
        payments: [{ id: 'P1', date: '2026-02-10', amount: 470.73 }],
      },
      reported: { P1: { fees: 0, interest: 100, principal: 370.73, balance: 9629.27 } },
    },
    '2026-02-15',
  );
  assert.equal(mobVerify.firstDifference, undefined);
  assert.equal(mobVerify.endingBalanceDelta, 0);

  // #62 WITHIN_BILLING_PERIOD real due dates across replayDsiLoan, evaluateServicingLoan, and verifyLoan
  const dsi62 = core.replayDsiLoan({
    startDate: '2026-01-15',
    principalCents: 1_000_000,
    annualRatePct: 17.99,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    interestRoundingRule: 'WITHIN_BILLING_PERIOD',
    dueDay: 28,
    firstDueDate: '2026-02-28',
    asOf: '2026-08-10',
    payments: ['2026-03-03', '2026-04-03', '2026-05-03', '2026-05-24', '2026-06-26', '2026-07-29'].map((date, i) => ({
      id: `P${i + 1}`,
      date,
      amountCents: 36138,
    })),
  });
  assert.deepEqual(
    dsi62.steps.map((s) => s.appliedInterestCents),
    [23166, 15081, 14284, 9772, 14927, 14583],
  );
  assert.equal(dsi62.payoffAsOfCents, 880160);

  // #63 verifyLoan closing payoff +1c passes, +2c flags P3, and principalOnly passes
  const base63Loan = {
    id: 'WASM-63',
    loanAmount: 5000,
    annualInterestRate: 0.12,
    term: 12,
    startDate: '2026-01-15',
    billingModel: 'DAILY_SIMPLE_INTEREST',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    toleranceCents: 1,
  };
  const base63Pmts = [
    { id: 'P1', date: '2026-02-15', amount: 444.24 },
    { id: 'P2', date: '2026-03-15', amount: 444.24 },
  ];
  const base63Rep = {
    P1: { interest: 50.96, fees: 0, principal: 393.28, balance: 4606.72 },
    P2: { interest: 42.41, fees: 0, principal: 401.83, balance: 4204.89 },
  };
  const v63Plus1 = core.verifyLoan(
    {
      loan: { ...base63Loan, payments: [...base63Pmts, { id: 'P3', date: '2026-04-02', amount: 4229.78 }] },
      reported: { ...base63Rep, P3: { interest: 24.89, fees: 0, principal: 4204.89, balance: 0 } },
    },
    '2026-04-10',
  );
  assert.equal(v63Plus1.firstDifference, undefined);
  const v63Plus2 = core.verifyLoan(
    {
      loan: { ...base63Loan, payments: [...base63Pmts, { id: 'P3', date: '2026-04-02', amount: 4229.79 }] },
      reported: { ...base63Rep, P3: { interest: 24.9, fees: 0, principal: 4204.89, balance: 0 } },
    },
    '2026-04-10',
  );
  assert.equal(v63Plus2.firstDifference?.id, 'P3');
  const v63PrinOnly = core.verifyLoan(
    {
      loan: {
        ...base63Loan,
        payments: [base63Pmts[0], { id: 'X', date: '2026-02-20', amount: 500, principalOnly: true }, base63Pmts[1]],
      },
      reported: {
        P1: base63Rep.P1,
        X: { interest: 0, fees: 0, principal: 500, balance: 4106.72 },
        P2: { interest: 38.62, fees: 0, principal: 405.62, balance: 3701.1 },
      },
    },
    '2026-04-10',
  );
  assert.equal(v63PrinOnly.firstDifference, undefined);
  passed += 1;

  // Issues #65-#78 WASM smoke regressions (v0.2.3)
  // #65 Order-independent overlapping rate + accrual suspension
  const i65ChangesA = [
    { type: 'RATE', id: 'R1', effectiveDate: '2026-02-01', annualRatePct: 6, until: '2026-04-01' },
    { type: 'ACCRUAL_SUSPEND', id: 'S1', effectiveDate: '2026-02-15' },
    { type: 'ACCRUAL_RESUME', id: 'S2', effectiveDate: '2026-03-15' },
  ];
  const i65A = core.evaluateServicingLoan({
    id: 'WASM-65',
    name: 'WASM-65',
    startDate: '2026-01-01',
    snapshotDate: '2026-05-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    changes: i65ChangesA,
  });
  const i65B = core.evaluateServicingLoan({
    id: 'WASM-65',
    name: 'WASM-65',
    startDate: '2026-01-01',
    snapshotDate: '2026-05-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    changes: [...i65ChangesA].reverse(),
  });
  assert.equal(i65A.summary.accruedInterestToSnapshotCents, i65B.summary.accruedInterestToSnapshotCents);
  assert.equal(i65A.summary.accruedInterestToSnapshotCents, 25151);

  // #67 totalPastDueCents <= payoffQuoteCents after curtailment
  const i67In = {
    id: 'WASM-67',
    name: 'WASM-67',
    startDate: '2026-01-01',
    snapshotDate: '2026-05-05',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    contractPaymentCents: 88849,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88849 },
      { id: 'CURT', effectiveDate: '2026-03-10', amountCents: 800000, applyTo: ['PRINCIPAL'] },
    ],
  };
  const i67 = core.evaluateServicingLoan(i67In);
  assert.ok(i67.summary.totalPastDueCents <= i67.summary.payoffQuoteCents);
  assert.equal(core.certifyServicingLoan(i67In).status, 'CERTIFIED');

  // #68 live TERM RECALCULATE & #69/#76.4 exact mid-month DSI handoff (0c drift)
  const i69Base = {
    id: 'WASM-69',
    name: 'WASM-69',
    startDate: '2026-01-01',
    snapshotDate: '2026-02-15',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    contractPaymentCents: 88849,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88849 }],
  };
  const i69Snap = core.evaluateServicingLoan(i69Base).closingSnapshot;
  assert.ok(i69Snap.accrualCarryExactNum && i69Snap.accrualCarryExactDen);
  const i69Whole = core.evaluateServicingLoan({
    ...i69Base,
    snapshotDate: '2026-03-01',
    deposits: [...i69Base.deposits, { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88849 }],
  });
  const i69Resumed = core.evaluateServicingLoan({
    ...i69Base,
    snapshotDate: '2026-03-01',
    opening: i69Snap,
    deposits: [{ id: 'P2', effectiveDate: '2026-03-01', amountCents: 88849 }],
  });
  assert.equal(i69Resumed.summary.remainingPrincipalCents, i69Whole.summary.remainingPrincipalCents);

  // #70 verifyLoan AMORTIZED early payoff passes cleanly
  const v70 = core.verifyLoan(
    {
      loan: {
        id: 'WASM-70',
        loanAmount: 10000,
        annualInterestRate: 0.12,
        term: 12,
        startDate: '2026-01-01',
        billingModel: 'AMORTIZED',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        payments: [
          { id: 'P1', date: '2026-02-01', amount: 888.49 },
          { id: 'P2', date: '2026-02-16', amount: 9257.57 },
        ],
      },
      reported: {
        P1: { interest: 100.0, fees: 0, principal: 788.49, balance: 9211.51 },
        P2: { interest: 46.06, fees: 0, principal: 9211.51, balance: 0 },
      },
    },
    '2026-02-20',
  );
  assert.equal(v70.firstDifference, undefined);
  assert.equal(v70.endingBalanceDelta, 0);

  // #74 creditUnusedDaysOnPayoff reduces quote & reports unusedInterestCreditCents
  const i74In = {
    id: 'WASM-74',
    name: 'WASM-74',
    startDate: '2026-01-01',
    snapshotDate: '2026-02-25',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    contractPaymentCents: 88849,
    billingModel: 'MONTHLY_ON_BALANCE',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    creditUnusedDaysOnPayoff: true,
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88849 },
      { id: 'P2', effectiveDate: '2026-02-20', amountCents: 88849 },
    ],
  };
  const i74 = core.evaluateServicingLoan(i74In);
  assert.equal(i74.summary.payoffQuoteCents, 839831);
  assert.equal(i74.summary.unusedInterestCreditCents, 1683);
  assert.equal(core.certifyServicingLoan(i74In).status, 'CERTIFIED');

  // #75 held early payments in MONTHLY_ON_BALANCE & AMORTIZED + #77 separate partialMonths + #78 DUE_DATE.dueDay
  const i75Mob = core.evaluateServicingLoan({
    id: 'WASM-75',
    name: 'WASM-75',
    startDate: '2026-01-15',
    snapshotDate: '2026-02-05',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    contractPaymentCents: 88849,
    billingModel: 'MONTHLY_ON_BALANCE',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    earlyInstallments: 'ON_DUE_DATE',
    deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88849 }],
  });
  assert.equal(i75Mob.depositTraces[0].heldUntilDueDate, '2026-02-15');
  assert.equal(i75Mob.summary.heldEarlyPaymentsCents, 88849);

  const i77 = core.evaluateServicingLoan({
    id: 'WASM-77',
    name: 'WASM-77',
    startDate: '2026-01-10',
    snapshotDate: '2026-02-15',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    billingModel: 'MONTHLY_ON_BALANCE',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    dueDateOverrides: [{ period: 1, dueDate: '2026-02-15' }],
    partialMonths: { periodLength: 'BY_DAYS', extraPrincipal: 'WHOLE' },
    deposits: [{ id: 'X', effectiveDate: '2026-01-25', amountCents: 200_000, applyTo: ['PRINCIPAL'], extraPrincipalRule: 'WHOLE' }],
  });
  assert.equal(i77.summary.accruedInterestToSnapshotCents, 9333);

  const i78 = core.evaluateServicingLoan({
    id: 'WASM-78',
    name: 'WASM-78',
    startDate: '2026-01-15',
    snapshotDate: '2026-05-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 6,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
    changes: [{ type: 'DUE_DATE', id: 'DD', effectiveDate: '2026-02-01', dueDate: '2026-02-15', newDueDate: '2026-02-28', dueDay: 31 }],
  });
  assert.deepEqual(i78.bills.slice(0, 4).map((b) => b.dueDate), ['2026-02-28', '2026-03-31', '2026-04-30', '2026-05-31']);

  // #76.1 excessive deposit refunds fail closed
  expectThrows('Issue #76.1: deposit refunds exceeding deposit amount fail closed', () =>
    core.evaluateServicingLoan({
      ...i69Base,
      deposits: [
        {
          id: 'P1',
          effectiveDate: '2026-02-01',
          amountCents: 10_000,
          refunds: [
            { id: 'R1', effectiveDate: '2026-02-02', amountCents: 6_000 },
            { id: 'R2', effectiveDate: '2026-02-03', amountCents: 6_000 },
          ],
        },
      ],
    }),
  );
  passed += 1;

  // 3h. Issues #79-#100 & #102-#104 (v0.3.0) WASM surface checks
  // #89 monthEndTotals & monthEndPortfolioTotals
  const meLoan = {
    id: 'ME-WASM',
    name: 'ME',
    startDate: '2026-01-15',
    snapshotDate: '2026-03-31',
    principalCents: 1_200_000,
    annualRatePct: 18,
    termMonths: 36,
    contractPaymentCents: 43_383,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-15', amountCents: 43_383 },
      { id: 'P2', effectiveDate: '2026-03-15', amountCents: 43_383 },
    ],
  };
  const me = core.monthEndTotals({ loan: meLoan, from: '2026-01-31', through: '2026-03-31' });
  assert.equal(me.principal.openingCents, 1_200_000);
  assert.equal(me.principal.closingCents, 1_148_853);
  const mePort = core.monthEndPortfolioTotals({
    loans: [meLoan],
    from: '2026-01-31',
    through: '2026-03-31',
  });
  assert.equal(mePort.succeeded, 1);
  assert.equal(mePort.failed, 0);
  assert.equal(mePort.principal.closingCents, 1_148_853);

  // #90 include projection & portfolio totals + #103 per-loan JSON error isolation
  const port90 = core.evaluateServicingPortfolio(
    [
      {
        id: 'OK-1',
        name: 'OK',
        startDate: '2026-01-15',
        snapshotDate: '2026-02-15',
        principalCents: 1_000_000,
        annualRatePct: 12,
        termMonths: 12,
        billingModel: 'DAILY_SIMPLE_INTEREST',
        allocationStrategy: 'FIFO',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
      },
      {
        id: 'BAD-1',
        name: 'BAD',
        startDate: '2026-01-15',
        snapshotDate: '2026-02-15',
        principalCents: 100_000,
        annualRateBps: 1200,
        termMonths: 12,
        billingModel: 'DAILY_SIMPLE_INTEREST',
        allocationStrategy: 'FIFO',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        unknownBadField: 42,
      },
    ],
    { include: ['SUMMARY'] },
  );
  assert.equal(port90.succeeded, 1);
  assert.equal(port90.failed, 1);
  assert.equal(port90.items[0].status, 'OK');
  assert.equal(Object.prototype.hasOwnProperty.call(port90.items[0].report, 'bills'), false);
  assert.equal(port90.items[1].status, 'ERROR');
  assert.equal(port90.items[1].loanId, 'BAD-1');
  assert.match(port90.items[1].error, /unknownBadField/);
  assert.equal(port90.totals.loanCount, 1);
  assert.equal(port90.totals.remainingPrincipalCents, 1_000_000);

  // #92 lateFeeRule + #96 ADD_TO_PRINCIPAL / SET_ASIDE + #99 MODIFY & findModificationTerms
  const lf = core.evaluateServicingLoan({
    id: 'LF-WASM',
    name: 'LF',
    startDate: '2026-01-15',
    snapshotDate: '2026-03-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 2500 }, applyToLoan: true },
  });
  assert.equal(lf.lateFees.length, 1);
  assert.equal(lf.lateFees[0].expectedFeeCents, 2500);
  assert.equal(lf.summary.unpaidFeesCents, 2500);

  const modTerms = core.findModificationTerms({
    loan: meLoan,
    effectiveDate: '2026-07-20',
    firstDueDate: '2026-09-15',
    targetPaymentCents: 30_000,
    minAnnualRatePct: 6,
    maxAddedPayments: 24,
    maxSetAsideCents: 400_000,
    unpaidInterest: 'ADD_TO_PRINCIPAL',
    pastDueBills: 'CLEAR',
  });
  assert.equal(modTerms.reachedTarget, true);
  assert.ok(modTerms.achievedPaymentCents <= 30_000);

  // #94 splitBetweenOwners
  const split94 = core.splitBetweenOwners({
    payments: [
      { depositId: 'P1', effectiveDate: '2026-02-15', feesCents: 0, interestCents: 1000, principalCents: 2000 },
      { depositId: 'P2', effectiveDate: '2026-03-15', feesCents: 0, interestCents: 1000, principalCents: 2000 },
    ],
    owners: [
      { id: 'A', shareBps: 5000 },
      { id: 'B', shareBps: 5000 },
    ],
  });
  assert.equal(split94.ownerTotals.length, 2);
  assert.equal(split94.ownerTotals[0].totalCents, 3000);

  // #93 verifyLoan accepting full ServicingLoanInput
  const v93 = core.verifyLoan(
    {
      servicingLoan: {
        id: 'V93-WASM',
        name: 'V93',
        startDate: '2026-01-15',
        snapshotDate: '2026-03-20',
        principalCents: 1_000_000,
        annualRatePct: 12,
        termMonths: 12,
        billingModel: 'DAILY_SIMPLE_INTEREST',
        allocationStrategy: 'FIFO',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        deposits: [{ id: 'P1', effectiveDate: '2026-02-15', amountCents: 88_849 }],
      },
      posted: [{ depositId: 'P1', feesCents: 0, interestCents: 10_000, principalCents: 78_849, balanceCents: 921_151 }],
    },
    '2026-03-20',
  );
  assert.equal(v93.firstDifference, undefined);
  assert.equal(v93.endingBalanceDelta, 0);

  // #102 duplicate ID fails closed & #104 sub-bp annualRatePct on positional exports + OPM holiday calendar
  expectThrows('Issue #102: duplicate deposit IDs fail closed', () =>
    core.evaluateServicingLoan({
      ...i69Base,
      deposits: [
        { id: 'DUP', effectiveDate: '2026-02-01', amountCents: 10_000 },
        { id: 'DUP', effectiveDate: '2026-02-02', amountCents: 10_000 },
      ],
    }),
  );
  const subBpSched = core.calculateLoanSchedule('2026-01-15', 1_000_000, 0, 12, 6.125);
  assert.equal(subBpSched.schedule.length, 12);
  const subBpPayoff = core.calculatePayoffQuote(1_000_000, 0, '2026-01-15', '2026-02-15', 'THIRTY_360', 'ROUND_HALF_UP', 0, 6.125);
  assert.equal(subBpPayoff.accruedInterestCents, 5104);
  const subBpCal = core.compareCalendars('2026-01-15', '2026-02-15', 1_000_000, 0, 'ROUND_HALF_UP', 6.125);
  assert.equal(subBpCal.rows.length, 7);
  const opmTiming = core.evaluatePaymentTiming({
    originationDate: '2026-07-01',
    periodEndDate: '2026-08-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    paymentAmountCents: 100_000,
    paymentCapturedAt: '2026-07-02T18:00:00Z',
    ledgerTzOffsetMinutes: 0,
    cutoffHour: 17,
    cutoffMinute: 0,
    accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
    convention: 'ACTUAL_365',
    holidayCalendar: 'FEDERAL_OFFICE_OPM',
  });
  assert.equal(opmTiming.outcomes.find((r) => r.rule === 'CUTOFF_TIME_ROLLOVER').effectiveDate, '2026-07-06');
  passed += 1;

  // Issues #105–#108 (v0.4.0): live WASM regressions across all 3 billing models + ProofCertificate
  const v04Day = (n) => `${2026 + Math.floor(n / 12)}-${String((n % 12) + 1).padStart(2, '0')}-01`;
  const v04Pay = (id, effectiveDate, amountCents = 88_849, applyTo = undefined) => ({
    id,
    effectiveDate,
    amountCents,
    ...(applyTo ? { applyTo } : {}),
  });
  const v04Base = (billingModel) => ({
    id: 'V04',
    name: 'V04',
    startDate: '2026-01-01',
    snapshotDate: '2026-05-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    contractPaymentCents: 88_849,
    billingModel,
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_UP',
    changes: [],
    deposits: [],
  });
  const v04AssertClosesAtZero = (label, loan) => {
    const rep = core.evaluateServicingLoan(loan);
    const open = rep.bills.filter((b) => b.remainingDueCents > 0);
    if (open.length === 0) {
      assert.equal(rep.summary.payoffQuoteCents, 0, `${label}: no open bills but payoff > 0`);
      return rep;
    }
    const lastDue = open.reduce((mx, b) => (b.dueDate > mx ? b.dueDate : mx), loan.snapshotDate);
    const closeDeps = open.map((b, i) =>
      v04Pay(`CLOSE-${i}-${b.billNo}`, b.dueDate < loan.snapshotDate ? loan.snapshotDate : b.dueDate, b.remainingDueCents),
    );
    const end = core.evaluateServicingLoan({
      ...loan,
      snapshotDate: lastDue,
      deposits: [...loan.deposits, ...closeDeps],
    });
    assert.equal(end.summary.payoffQuoteCents, 0, `${label}: payoff after paying open bills`);
    assert.equal(
      end.summary.unallocatedOverpaymentCents,
      rep.summary.unallocatedOverpaymentCents,
      `${label}: extra overpayment after paying open bills`,
    );
    assert.equal(core.certifyServicingLoan(loan).status, 'CERTIFIED', `${label}: cert`);
    return rep;
  };

  // #105: all 4 exact table cases
  const i105Cases = [
    ['1', { type: 'RATE', id: 'C', effectiveDate: '2026-04-16', annualRatePct: 6, payment: 'RECALCULATE' }, null, [86_908, 86_908, 86_908, 86_908, 86_908, 86_908, 86_908, 86_908, 86_910]],
    ['2', { type: 'RATE', id: 'C', effectiveDate: '2026-04-16', annualRatePct: 6, payment: 'RECALCULATE' }, '2026-04-05', [0, 86_588, 86_588, 86_588, 86_588, 86_588, 86_588, 86_588, 86_591]],
    ['3', { type: 'TERM', id: 'C', effectiveDate: '2026-04-10', addPayments: 12, payment: 'RECALCULATE' }, '2026-04-05', [0, 0, 32_234, ...Array(17).fill(40_267), 40_268]],
    ['4', { type: 'TERM', id: 'C', effectiveDate: '2026-04-01', addPayments: 12, payment: 'RECALCULATE' }, null, [...Array(20).fill(40_361), 40_352]],
  ];
  for (const [cid, change, early, expected] of i105Cases) {
    const deps = [1, 2, 3].map((m) => v04Pay(`p${m}`, v04Day(m)));
    if (early) deps.push(v04Pay('pe', early));
    const asked = [];
    for (let n = 4; ; n += 1) {
      const l = { ...v04Base('DAILY_SIMPLE_INTEREST'), snapshotDate: v04Day(n), changes: [change], deposits: deps };
      const r = core.evaluateServicingLoan(l);
      assert.equal(core.certifyServicingLoan(l).status, 'CERTIFIED', `#105 case ${cid} m${n}`);
      const due = r.bills[n - 1].remainingDueCents;
      asked.push(due);
      if (due > 0) deps.push(v04Pay(`p${n}`, v04Day(n), due));
      if (n === r.bills.length) break;
    }
    assert.deepEqual(asked, expected, `#105 case ${cid}`);
  }
  // #105: temporary rate future `until` viewed on 04-01 ($882.01)
  const i105Temp = {
    ...v04Base('DAILY_SIMPLE_INTEREST'),
    snapshotDate: '2026-04-01',
    deposits: [v04Pay('1', '2026-02-01'), v04Pay('2', '2026-03-01'), v04Pay('3', '2026-04-01')],
    changes: [{ type: 'RATE', id: 'T', effectiveDate: '2026-04-01', until: '2026-07-01', annualRatePct: 6, payment: 'RECALCULATE' }],
  };
  assert.equal(v04AssertClosesAtZero('#105 temp until', i105Temp).bills.at(-1).totalDueCents, 88_201);
  // #105: balanceModifications after change (AMORTIZED certifies & bill4 open > $8,300; fixed=null ends at $962.92)
  const i105BmAm = {
    ...v04Base('AMORTIZED'),
    snapshotDate: '2026-05-01',
    changes: [{ type: 'RATE', id: 'C', effectiveDate: '2026-02-01', annualRatePct: 6, payment: 'RECALCULATE' }],
    balanceModifications: [{ id: 'M', effectiveDate: '2026-03-16', amountCents: 100_000, reason: 'Draw' }],
    deposits: [v04Pay('1', '2026-02-01'), v04Pay('2', '2026-03-01', 86_274), v04Pay('3', '2026-04-01', 86_274)],
  };
  assert.ok(v04AssertClosesAtZero('#105 balMod AMORTIZED', i105BmAm).bills[3].openingBalanceCents > 830_000);
  const i105BmAuto = {
    ...v04Base('DAILY_SIMPLE_INTEREST'),
    contractPaymentCents: undefined,
    snapshotDate: '2026-05-01',
    changes: [{ type: 'RATE', id: 'C', effectiveDate: '2026-02-01', annualRatePct: 6, payment: 'RECALCULATE' }],
    balanceModifications: [{ id: 'M', effectiveDate: '2026-03-16', amountCents: 100_000, reason: 'Draw' }],
    deposits: [v04Pay('1', '2026-02-01'), v04Pay('2', '2026-03-01', 86_274), v04Pay('3', '2026-04-01', 96_551)],
  };
  assert.equal(v04AssertClosesAtZero('#105 balMod auto', i105BmAuto).bills.at(-1).totalDueCents, 96_292);
  // #105: mid-period handoff (05-05) + TERM +12 on 05-10 -> June interest 6798
  const hoSnap = core.evaluateServicingLoan({
    ...v04Base('DAILY_SIMPLE_INTEREST'),
    snapshotDate: '2026-05-05',
    deposits: [1, 2, 3, 4].map((m) => v04Pay(`p${m}`, v04Day(m))),
  }).closingSnapshot;
  const hoRep = v04AssertClosesAtZero('#105 handoff', {
    ...v04Base('DAILY_SIMPLE_INTEREST'),
    startDate: '2026-05-05',
    snapshotDate: '2026-05-15',
    opening: hoSnap,
    changes: [{ type: 'TERM', id: 'T', effectiveDate: '2026-05-10', addPayments: 12, payment: 'RECALCULATE' }],
  });
  assert.equal(hoRep.bills.find((b) => b.dueDate === '2026-06-01').scheduledInterestCents, 6_798);

  // #106: temporary rate overrides permanent rate until `until` (both orders + same-day tie)
  const i106T = { type: 'RATE', id: 'T', effectiveDate: '2026-04-01', until: '2026-07-01', annualRatePct: 6, payment: 'KEEP' };
  const i106P = { type: 'RATE', id: 'P', effectiveDate: '2026-05-01', annualRatePct: 9, payment: 'KEEP' };
  for (const changes of [[i106T, i106P], [i106P, i106T]]) {
    const intAt = (d) =>
      core.evaluateServicingLoan({ ...v04Base('DAILY_SIMPLE_INTEREST'), snapshotDate: d, changes }).summary.accruedInterestToSnapshotCents;
    assert.equal(intAt('2026-05-01') - intAt('2026-04-01'), 5_000);
    assert.equal(intAt('2026-06-01') - intAt('2026-05-01'), 5_000);
    assert.equal(intAt('2026-07-01') - intAt('2026-06-01'), 5_000);
    assert.equal(intAt('2026-08-01') - intAt('2026-07-01'), 7_500);
  }
  const i106TieAt = (d) =>
    core.evaluateServicingLoan({
      ...v04Base('DAILY_SIMPLE_INTEREST'),
      snapshotDate: d,
      changes: [i106T, { ...i106P, effectiveDate: '2026-04-01' }],
    }).summary.accruedInterestToSnapshotCents;
  assert.equal(i106TieAt('2026-07-01') - i106TieAt('2026-04-01'), 15_000);
  assert.equal(i106TieAt('2026-08-01') - i106TieAt('2026-07-01'), 7_500);

  // #107: MONTHLY_ON_BALANCE mid-period rate drop (WHOLE=8415, BY_DAYS=6312) + 3 suspend/resume cases
  for (const [partialMonths, expInt, expRem] of [['WHOLE', 8_415, 761_080], ['BY_DAYS', 6_312, 758_977]]) {
    const mobBase = {
      ...v04Base('MONTHLY_ON_BALANCE'),
      partialMonths,
      snapshotDate: '2026-04-01',
      changes: [{ type: 'RATE', id: 'R', effectiveDate: '2026-03-16', annualRatePct: 6, payment: 'KEEP' }],
      deposits: [v04Pay('1', '2026-02-01'), v04Pay('2', '2026-03-01')],
    };
    const b4 = core.evaluateServicingLoan(mobBase);
    assert.equal(b4.bills[2].scheduledInterestCents, expInt, `#107 ${partialMonths} bill`);
    assert.equal(b4.summary.accruedInterestToSnapshotCents, expInt, `#107 ${partialMonths} quote`);
    const aft = v04AssertClosesAtZero(`#107 ${partialMonths}`, { ...mobBase, deposits: [...mobBase.deposits, v04Pay('3', '2026-04-01')] });
    assert.equal(aft.depositTraces.at(-1).allocatedInterestCents, expInt);
    assert.equal(aft.summary.remainingPrincipalCents, expRem);
    assert.equal(aft.bills[3].openingBalanceCents, expRem);
  }
  for (const [changes, expInt] of [
    [[{ type: 'ACCRUAL_SUSPEND', id: 'S', effectiveDate: '2026-03-06' }], 1_403],
    [[{ type: 'ACCRUAL_SUSPEND', id: 'S', effectiveDate: '2026-03-06' }, { type: 'ACCRUAL_RESUME', id: 'G', effectiveDate: '2026-03-16' }], 5_611],
    [[{ type: 'ACCRUAL_SUSPEND', id: 'S', effectiveDate: '2026-03-01' }, { type: 'ACCRUAL_RESUME', id: 'G', effectiveDate: '2026-03-06' }], 7_013],
  ]) {
    const sr = {
      ...v04Base('MONTHLY_ON_BALANCE'),
      partialMonths: 'WHOLE',
      snapshotDate: '2026-04-01',
      changes,
      deposits: [v04Pay('1', '2026-02-01'), v04Pay('2', '2026-03-01'), v04Pay('3', '2026-04-01')],
    };
    const r = v04AssertClosesAtZero(`#107 suspend ${expInt}`, sr);
    assert.equal(r.bills[2].scheduledInterestCents, expInt);
    assert.equal(r.depositTraces.at(-1).allocatedInterestCents, expInt);
  }

  // #108: all 4 exact histories across models closing at exact $0.00
  const i108Paid = (ms, dd) => ms.map((m) => v04Pay(`p${m}`, `2026-${String(m).padStart(2, '0')}-${dd}`));
  const i108H1 = [...i108Paid([2, 3, 4, 5, 6, 7], '01'), v04Pay('ex', '2026-03-01', 50_000, ['PRINCIPAL'])];
  const i108H2 = [...i108Paid([2, 3, 4, 5, 7], '01'), v04Pay('ex', '2026-03-01', 300_000, ['PRINCIPAL'])];
  const i108H3 = i108Paid([2, 3, 4, 5, 6, 7], '06');
  const i108H4 = i108Paid([1, 2, 3, 4, 5, 6], '26');
  for (const [label, deps, model, expDue, expCents] of [
    ['c1 DSI', i108H1, 'DAILY_SIMPLE_INTEREST', '2027-01-01', 33_616],
    ['c1 MOB', i108H1, 'MONTHLY_ON_BALANCE', '2027-01-01', 33_616],
    ['c1 AM', i108H1, 'AMORTIZED', '2027-01-01', 38_847],
    ['c2 DSI', i108H2, 'DAILY_SIMPLE_INTEREST', '2026-10-01', 29_817],
    ['c2 MOB', i108H2, 'MONTHLY_ON_BALANCE', '2026-10-01', 29_387],
    ['c2 AM', i108H2, 'AMORTIZED', '2026-10-01', 50_150],
    ['c3 DSI', i108H3, 'DAILY_SIMPLE_INTEREST', '2027-01-01', 89_801],
    ['c4 DSI', i108H4, 'DAILY_SIMPLE_INTEREST', '2027-01-01', 87_886],
  ]) {
    const r = v04AssertClosesAtZero(`#108 ${label}`, { ...v04Base(model), snapshotDate: '2026-07-15', deposits: deps });
    const lastOpen = r.bills.filter((b) => b.remainingDueCents > 0).at(-1);
    assert.equal(lastOpen.dueDate, expDue, `#108 ${label} dueDate`);
    assert.equal(lastOpen.remainingDueCents, expCents, `#108 ${label} cents`);
  }
  passed += 1;

  // === v0.5.0 Issues #110, #111, #112, #113, #114, #115, #117, #118 live WASM regressions ===
  {
    const allModels = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
    const base11x = (bm, snap) => ({
      id: 'V05',
      name: 'V05',
      startDate: '2026-01-01',
      snapshotDate: snap,
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12,
      termMonths: 12,
      billingModel: bm,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    });
    const pay11x = (id, effectiveDate, amountCents, applyTo) => ({
      id,
      effectiveDate,
      amountCents,
      active: true,
      ...(applyTo ? { applyTo } : {}),
    });

    // #110: raised payment does not falsely trigger SKIP_ALREADY_PAID
    for (const bm of allModels) {
      const r110 = core.evaluateServicingLoan({
        ...base11x(bm, '2026-06-15'),
        changes: [
          { type: 'PAYMENT', id: 'P', effectiveDate: '2026-02-01', firstDueDate: '2026-03-01', paymentCents: 150_000 },
          { type: 'SKIP', id: 'S', effectiveDate: '2026-06-01', dueDate: '2026-06-01', interest: 'NEXT_PAYMENTS' },
        ],
        deposits: [
          pay11x('p0', '2026-02-01', 88_849),
          pay11x('p1', '2026-03-01', 150_000),
          pay11x('p2', '2026-04-01', 150_000),
          pay11x('p3', '2026-05-01', 150_000),
        ],
      });
      const june = r110.bills.find((b) => b.dueDate === '2026-06-01');
      assert.equal(june.totalDueCents, 0, `#110 ${bm}`);
      assert.equal(r110.warnings.some((w) => w.code === 'SKIP_ALREADY_PAID'), false, `#110 warn ${bm}`);
    }
    passed += 1;

    // #112 & #117: MODIFY with missed bills clears cleanly & declares skippedChecks honestly
    const modifyInput = {
      ...base11x('AMORTIZED', '2026-07-01'),
      contractPaymentCents: 88_849,
      deposits: [1, 2, 3, 4].map((m) => pay11x(`p${m}`, `2026-0${m + 1}-01`, 88_849)),
      changes: [{
        type: 'MODIFY',
        id: 'M',
        effectiveDate: '2026-07-01',
        firstDueDate: '2026-08-01',
        payments: 12,
        annualRatePct: 6,
        unpaidInterest: 'ADD_TO_PRINCIPAL',
        pastDueBills: 'CLEAR',
      }],
    };
    const r112 = core.evaluateServicingLoan(modifyInput);
    assert.equal(r112.modifications[0].newPrincipalCents, 692_618);
    assert.equal(r112.modifications[0].paymentCents, 59_611);
    const cert112 = core.certifyServicingLoan(modifyInput);
    assert.equal(cert112.status, 'CERTIFIED');
    assert.ok(Array.isArray(cert112.skippedChecks) && cert112.skippedChecks.length > 0, '#117 skippedChecks MODIFY');
    passed += 1;

    // #115: MOB BY_DAYS on-date extra principal & AMORTIZED continuous payoff stub
    const r115Mob = core.evaluateServicingLoan({
      ...base11x('MONTHLY_ON_BALANCE', '2026-04-16'),
      partialMonths: { periodLength: 'WHOLE', extraPrincipal: 'BY_DAYS' },
      deposits: [
        pay11x('p1', '2026-02-01', 88_849),
        pay11x('p2', '2026-03-01', 88_849),
        pay11x('p3', '2026-04-01', 88_849),
        pay11x('x', '2026-04-16', 200_000, ['PRINCIPAL']),
      ],
    });
    assert.equal(r115Mob.summary.payoffQuoteCents, 564_885, '#115 MOB 04-16');
    const r115Am = core.evaluateServicingLoan({
      ...base11x('AMORTIZED', '2026-04-30'),
      deposits: [
        pay11x('p1', '2026-02-01', 88_849),
        pay11x('p2', '2026-03-01', 88_849),
        pay11x('p3', '2026-04-01', 88_849),
        pay11x('x', '2026-04-16', 200_000, ['PRINCIPAL']),
      ],
    });
    assert.equal(r115Am.summary.payoffQuoteCents, 568_437, '#115 AMORTIZED 04-30');
    passed += 1;

    // #117: AT_END & NEXT_BILL skip waiting interest handoff + empty skippedChecks on AT_END
    for (const [rule, field] of [
      ['AT_END', 'atEndDeferredInterestCents'],
      ['NEXT_BILL', 'nextBillDeferredInterestCents'],
    ]) {
      for (const bm of allModels) {
        const inp = {
          ...base11x(bm, '2026-04-01'),
          changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2026-04-01', dueDate: '2026-04-01', interest: rule }],
          deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
        };
        const r = core.evaluateServicingLoan(inp);
        assert.equal(r.summary.payoffQuoteCents, 849_929, `#117 ${rule} ${bm}`);
        assert.equal(r.closingSnapshot[field], 8_415, `#117 ${rule} ${bm} closingSnapshot.${field}`);
        const cert = core.certifyServicingLoan(inp);
        assert.equal(cert.status, 'CERTIFIED', `#117 cert ${rule} ${bm}`);
        assert.deepEqual(cert.skippedChecks, [], `#117 empty skippedChecks ${rule} ${bm}`);
      }
    }
    passed += 1;

    // #118: MOB RECALCULATE freezes contract rate at agreed_cutoff
    const r118 = core.evaluateServicingLoan({
      ...base11x('MONTHLY_ON_BALANCE', '2026-03-01'),
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [
        { type: 'RATE', id: 'R1', effectiveDate: '2026-03-01', annualRatePct: 9, payment: 'RECALCULATE' },
        { type: 'RATE', id: 'R2', effectiveDate: '2026-05-01', annualRatePct: 6, payment: 'KEEP' },
      ],
    });
    assert.equal(r118.bills[3].totalDueCents, 87_662, '#118 MOB RECALCULATE');
    passed += 1;

    // #113: generatePayoffSchedule, lateFeeRule single pass, monthEndTotals smoke in WASM
    const psFast = core.generatePayoffSchedule(
      { ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-15'), deposits: [pay11x('p1', '2026-02-01', 88_849)] },
      '2026-03-15',
      '2026-04-15',
    );
    assert.equal(psFast.days.length, 32, '#113 payoffSchedule days');
    const lfFast = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-08-15'),
      deposits: [pay11x('p1', '2026-02-01', 88_849)],
      lateFeeRule: {
        graceDays: 10,
        extendGraceToBusinessDay: false,
        calculation: { mode: 'FLAT_CENTS', flatCents: 2500 },
        maxOccurrencesPerPeriod: 1,
        antiPyramiding: true,
        applyToLoan: false,
      },
    });
    assert.ok(lfFast.lateFees.length >= 5, '#113 lateFeeRule checks');
    const meFast = core.monthEndTotals({
      loan: { ...base11x('DAILY_SIMPLE_INTEREST', '2026-04-30'), deposits: [pay11x('p1', '2026-02-01', 88_849)] },
      from: '2026-04-01',
      through: '2026-04-30',
      enteredThrough: '2026-05-05',
    });
    assert.equal(meFast.principal.corrections.netChangeCents, 0, '#113 monthEndTotals short-circuit');
    passed += 1;

    // #119: IO paid-ahead carry-forward, late fee pushed interest retention, extra principal bill refresh
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r119Fee = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-01'),
        interestOnlyPeriods: 6,
        fees: [{ id: 'F', effectiveDate: '2026-02-01', amountCents: 2500, kind: 'LATE' }],
        deposits: [pay11x('p1', '2026-02-01', 10_000)],
      });
      assert.equal(r119Fee.summary.payoffQuoteCents, 1_002_500, `#119.2 ${bm} payoff`);
      const r119Extra = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-01'),
        interestOnlyPeriods: 6,
        deposits: [
          pay11x('p1', '2026-02-01', 10_000),
          { id: 'p2', effectiveDate: '2026-02-01', amountCents: 200_000, applyTo: ['PRINCIPAL'] },
        ],
      });
      assert.equal(r119Extra.bills[1].totalDueCents, 8_000, `#119.3 ${bm} bill 2`);
      const r119Ahead = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-01'),
        interestOnlyPeriods: 6,
        deposits: [pay11x('p1', '2026-02-01', 50_000)],
      });
      for (const b of r119Ahead.bills) {
        assert.ok(b.totalPaidCents <= b.totalDueCents, `#119.1 ${bm} bill ${b.billNo} paid<=due`);
      }
      assert.equal(
        core.certifyServicingLoan({
          ...base11x(bm, '2026-02-01'),
          interestOnlyPeriods: 6,
          deposits: [pay11x('p1', '2026-02-01', 50_000)],
        }).status,
        'CERTIFIED',
        `#119.1 ${bm} certified`,
      );
    }
    passed += 1;

    // #120: MODIFY setAsideCents & findModificationTerms exact-engine search
    const r120 = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-06-01'),
      deposits: [1, 2, 3, 4, 5].map((m) => pay11x(`p${m}`, `2026-0${m + 1}-01`, 88_849)),
      changes: [{ type: 'MODIFY', id: 'M', effectiveDate: '2026-06-01', firstDueDate: '2026-07-01', payments: 7, setAsideCents: 100_000 }],
    });
    assert.equal(r120.modifications[0].paymentCents, 73_986, '#120.1 paymentCents');
    assert.equal(r120.modifications[0].lastPaymentCents, 173_986, '#120.1 lastPaymentCents');
    const fm120 = core.findModificationTerms({
      loan: {
        ...base11x('MONTHLY_ON_BALANCE', '2026-06-10'),
        deposits: [1, 2, 3].map((m) => pay11x(`p${m}`, `2026-0${m + 1}-01`, 88_849)),
      },
      effectiveDate: '2026-06-10',
      firstDueDate: '2026-07-01',
      targetPaymentCents: 74_000,
      maxAddedPayments: 12,
      pastDueBills: 'CLEAR',
    });
    assert.equal(fm120.reachedTarget, fm120.achievedPaymentCents <= 74_000, '#120.3 reachedTarget');
    assert.equal(fm120.payments, 12, '#120.3 payments');
    assert.equal(fm120.achievedPaymentCents, 68_960, '#120.3 achievedPaymentCents');
    assert.ok(
      Math.abs(fm120.lastPaymentCents - fm120.achievedPaymentCents) <= 5,
      `#120.3 spread ${fm120.lastPaymentCents} vs ${fm120.achievedPaymentCents}`,
    );
    passed += 1;

    // #121: splitBetweenOwners balance-day carryover, servicingFeeConvention, lateFeesTo
    const r121 = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-01'),
      principalCents: 10_000_000,
      termMonths: 36,
      convention: 'ACTUAL_365',
      deposits: [
        pay11x('p1', '2026-02-01', 332_143),
        { id: 'x', effectiveDate: '2026-02-16', amountCents: 500_000, applyTo: ['PRINCIPAL'] },
        pay11x('p2', '2026-03-01', 332_143),
      ],
    });
    const sp121 = core.splitBetweenOwners({
      report: r121,
      owners: [{ id: 'bank', shareBps: 9000 }, { id: 'lender', shareBps: 1000 }],
      servicingFeeAnnualPct: 1,
    });
    assert.equal(sp121.totalServicingFeeCents, 15_810, '#121.1 fee carryover');
    const r121Fee = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-02-16'),
      principalCents: 10_000_000,
      termMonths: 36,
      convention: 'ACTUAL_365',
      fees: [{ id: 'F', effectiveDate: '2026-02-12', amountCents: 2500, kind: 'LATE' }],
      deposits: [
        pay11x('p1', '2026-02-01', 332_143),
        { id: 'f1', effectiveDate: '2026-02-16', amountCents: 2500, applyTo: ['FEES'] },
      ],
    });
    const sp121Serv = core.splitBetweenOwners({
      report: r121Fee,
      owners: [{ id: 'bank', shareBps: 9000 }, { id: 'lender', shareBps: 1000 }],
      servicingFeeAnnualPct: 1,
      servicingFeeConvention: 'THIRTY_360',
      lateFeesTo: 'SERVICER',
    });
    assert.equal(sp121Serv.totalServicerFeesCents, 2500, '#121 lateFeesTo SERVICER');
    assert.equal(sp121Serv.totalServicingFeeCents, 8333, '#121 servicingFeeConvention THIRTY_360');
    passed += 1;

    // #122: applyTo: ['FEES'] never fills bill gaps
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r122 = core.evaluateServicingLoan({
        ...base11x(bm, '2026-02-20'),
        contractPaymentCents: 88_849,
        fees: [{ id: 'L1', effectiveDate: '2026-02-03', amountCents: 2500, kind: 'LATE' }],
        deposits: [
          { id: 'F1', effectiveDate: '2026-02-10', amountCents: 2500, applyTo: ['FEES'] },
          pay11x('B1', '2026-02-20', 86_349),
        ],
      });
      assert.equal(r122.summary.totalPastDueCents, 2500, `#122 ${bm} past due`);
      assert.equal(r122.highlights.daysPastDue, 19, `#122 ${bm} dpd`);
    }
    passed += 1;

    // #123: certificate passes on SKIP AT_END + late fee in MOB IO
    const c123 = core.certifyServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-20'),
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2026-03-10', dueDate: '2026-04-01', interest: 'AT_END' }],
    });
    assert.equal(c123.status, 'CERTIFIED', '#123.3 cert');
    passed += 1;

    // #124: lateFeeRule handoff past grace, returned payment, billDueDate, maxOccurrencesPerPeriod > 1 error
    const lfRule124 = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 2500 }, applyToLoan: true };
    const r124Ret = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-02-20'),
      contractPaymentCents: 88_849,
      lateFeeRule: lfRule124,
      deposits: [{ id: 'p1', effectiveDate: '2026-02-01', amountCents: 88_849, returnedDate: '2026-02-16' }],
    });
    assert.equal(r124Ret.summary.unpaidFeesCents, 2500, '#124.2 returned fee');
    assert.equal(r124Ret.lateFees[0].feeDate, '2026-02-16', '#124.2 feeDate');
    const r124Bdd = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-20'),
      contractPaymentCents: 88_849,
      lateFeeRule: lfRule124,
      deposits: [pay11x('p1', '2026-02-12', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      fees: [{ id: 'F', kind: 'LATE', effectiveDate: '2026-03-02', amountCents: 2500, billDueDate: '2026-02-01' }],
    });
    assert.equal(r124Bdd.lateFees[0].status, 'MATCHES', '#124.3 billDueDate');
    assert.throws(
      () => core.evaluateServicingLoan({
        ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-20'),
        lateFeeRule: { ...lfRule124, maxOccurrencesPerPeriod: 2 },
      }),
      /maxOccurrencesPerPeriod/,
      '#124 maxOccurrencesPerPeriod > 1 rejects',
    );
    passed += 1;

    // #125: later firstDueDate on RATE/TERM + SCRA FIRST_DUE_DATE_IGNORED warning
    const r125Rate = core.evaluateServicingLoan({
      ...base11x('AMORTIZED', '2026-03-10'),
      contractPaymentCents: 88_849,
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [{ type: 'RATE', id: 'C', effectiveDate: '2026-03-10', firstDueDate: '2026-07-01', annualRatePct: 18, payment: 'RECALCULATE' }],
    });
    assert.equal(r125Rate.bills[4].totalDueCents, 88_849, '#125.2 June old payment');
    assert.equal(r125Rate.bills[5].totalDueCents, 92_159, '#125.2 July new payment');
    const r125Scra = core.evaluateServicingLoan({
      ...base11x('DAILY_SIMPLE_INTEREST', '2026-03-10'),
      contractPaymentCents: 88_849,
      deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 88_849)],
      changes: [{ type: 'RATE', id: 'S', effectiveDate: '2026-03-10', firstDueDate: '2026-07-01', annualRatePct: 6, payment: 'REDUCE_BY_INTEREST_SAVED' }],
    });
    assert.ok(r125Scra.warnings.some((w) => w.code === 'FIRST_DUE_DATE_IGNORED'), '#125 SCRA warning');
    passed += 1;

    // #127: principal paid off early via applyTo: ['PRINCIPAL']
    const base127 = (billingModel, snapshotDate, deposits) => ({
      id: 'A',
      name: 'A',
      startDate: '2026-01-01',
      snapshotDate,
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      billingModel,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      deposits,
    });
    const askedDue127 = (rep, snap) =>
      rep.bills.filter((b) => b.dueDate <= snap).reduce((s, b) => s + b.remainingDueCents, 0);
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const c1 = core.evaluateServicingLoan(
        base127(bm, '2027-01-01', [
          pay11x('p0', '2026-02-01', 88_849),
          pay11x('p1', '2026-03-01', 88_849),
          { id: 'p2', effectiveDate: '2026-03-01', amountCents: 841_514, applyTo: ['PRINCIPAL'] },
        ]),
      );
      assert.equal(c1.summary.payoffQuoteCents, 0, `#127 case1 ${bm} payoff`);
      assert.equal(askedDue127(c1, '2027-01-01'), 0, `#127 case1 ${bm} asked`);
    }
    for (const [bm, want] of [
      ['DAILY_SIMPLE_INTEREST', 13_817],
      ['MONTHLY_ON_BALANCE', 9_212],
      ['AMORTIZED', 13_420],
    ]) {
      const c2 = core.evaluateServicingLoan(
        base127(bm, '2027-01-01', [
          pay11x('p0', '2026-02-01', 88_849),
          { id: 'p1', effectiveDate: '2026-03-16', amountCents: 921_151, applyTo: ['PRINCIPAL'] },
        ]),
      );
      assert.equal(c2.summary.payoffQuoteCents, want, `#127 case2 ${bm} payoff`);
      assert.equal(askedDue127(c2, '2027-01-01'), want, `#127 case2 ${bm} asked`);
    }
    passed += 1;

    // #128: SKIP with AT_END when the loan ends early
    const day128 = (n) => `${2026 + Math.floor(n / 12)}-${String((n % 12) + 1).padStart(2, '0')}-01`;
    const run128 = (bm, changes, more) => {
      const deposits = [];
      let lastAsked = 0;
      for (let n = 1; n <= 25; n++) {
        const snap = day128(n);
        const rep = core.evaluateServicingLoan({
          id: 'A',
          name: 'A',
          startDate: '2026-01-01',
          snapshotDate: snap,
          principalCents: 1_000_000,
          annualRatePct: 12,
          termMonths: 24,
          billingModel: bm,
          changes,
          allocationStrategy: 'FIFO',
          convention: 'THIRTY_360',
          roundingMode: 'ROUND_HALF_UP',
          deposits: [...deposits, ...more].filter((d) => d.effectiveDate <= snap),
        });
        const asked = askedDue127(rep, snap);
        if (asked > 0) {
          lastAsked = asked;
          deposits.push({ id: `p${n}`, effectiveDate: snap, amountCents: asked });
        }
      }
      const fin = core.evaluateServicingLoan({
        id: 'A',
        name: 'A',
        startDate: '2026-01-01',
        snapshotDate: day128(26),
        principalCents: 1_000_000,
        annualRatePct: 12,
        termMonths: 24,
        billingModel: bm,
        changes,
        allocationStrategy: 'FIFO',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        deposits: [...deposits, ...more],
      });
      const total = [...deposits, ...more].reduce((s, d) => s + d.amountCents, 0);
      return { lastAsked, total, overpay: fin.summary.unallocatedOverpaymentCents, payoff: fin.summary.payoffQuoteCents };
    };
    const skip128 = { type: 'SKIP', id: 'S', effectiveDate: '2026-02-01', dueDate: '2026-03-01', interest: 'AT_END' };
    const r128MobExtra = run128('MONTHLY_ON_BALANCE', [skip128], [{ id: 'x', effectiveDate: '2026-05-01', amountCents: 200_000, applyTo: ['PRINCIPAL'] }]);
    assert.equal(r128MobExtra.lastAsked, 3_592, '#128 extra MOB last bill');
    assert.equal(r128MobExtra.total, 1_097_979, '#128 extra MOB total');
    assert.equal(r128MobExtra.overpay, 0, '#128 extra MOB overpay');
    assert.equal(r128MobExtra.payoff, 0, '#128 extra MOB payoff');
    const raise128 = { type: 'PAYMENT', id: 'P', effectiveDate: '2026-02-01', firstDueDate: '2026-02-01', paymentCents: 65_000 };
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r128P = run128(bm, [skip128, raise128], []);
      assert.equal(r128P.lastAsked, 60_776, `#128 raise ${bm} last bill`);
      assert.equal(r128P.total, 1_100_776, `#128 raise ${bm} total`);
      assert.equal(r128P.overpay, 0, `#128 raise ${bm} overpay`);
      assert.equal(r128P.payoff, 0, `#128 raise ${bm} payoff`);
    }
    passed += 1;

    // #130: SKIP on a loan taken over with past-due bills
    const base130 = {
      id: 'A',
      name: 'A',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      contractPaymentCents: 88_849,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const day130 = (n) => (n < 12 ? `2026-${String(n + 1).padStart(2, '0')}-01` : `2027-${String(n - 11).padStart(2, '0')}-01`);
    const run130 = (bm, interest) => {
      const paid = [pay11x('p1', day130(1), 88_849)];
      const opening = core.evaluateServicingLoan({ ...base130, billingModel: bm, snapshotDate: day130(3), deposits: paid }).closingSnapshot;
      const out = [];
      for (const takenOver of [false, true]) {
        const deps = takenOver ? [] : [...paid];
        let june = 0;
        let july = 0;
        let last = 0;
        for (let n = 4; n <= 13; n++) {
          const snap = day130(n);
          const rep = core.evaluateServicingLoan({
            ...base130,
            billingModel: bm,
            ...(takenOver && { opening }),
            snapshotDate: snap,
            deposits: deps,
            changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2026-04-10', dueDate: '2026-06-01', interest }],
          });
          const asked = askedDue127(rep, snap);
          if (n === 5) june = rep.summary.payoffQuoteCents;
          if (n === 6) july = asked;
          if (n === 13) last = asked;
          if (asked > 0) deps.push({ id: `q${n}`, effectiveDate: snap, amountCents: asked });
        }
        out.push({ june, july, last });
      }
      assert.deepEqual(out[1], out[0], `#130 ${bm} ${interest} taken_over vs one_piece`);
      return out[0];
    };
    const r130W = run130('MONTHLY_ON_BALANCE', 'WAIVED');
    assert.equal(r130W.june, 682_240);
    assert.equal(r130W.last, 91_443);
    const r130AE = run130('MONTHLY_ON_BALANCE', 'AT_END');
    assert.equal(r130AE.last, 98_265);
    for (const bm of ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST']) {
      const r130NB = run130(bm, 'NEXT_BILL');
      assert.equal(r130NB.july, 95_647, `#130 NEXT_BILL ${bm} july`);
      assert.equal(r130NB.last, 91_468, `#130 NEXT_BILL ${bm} last`);
    }
    passed += 1;

    // #131, #132, #134: IO bill tracking, AMORTIZED hardship changes, same-day ordering
    const base131 = {
      id: 'A',
      name: 'A',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const paid131 = [pay11x('p1', '2026-02-01', 10_000)];
    const extra131 = [...paid131, { id: 'x', effectiveDate: '2026-02-01', amountCents: 100_000, applyTo: ['PRINCIPAL'] }];
    const cases131 = [
      ['1. skip NEXT_BILL', paid131, { type: 'SKIP', effectiveDate: '2026-02-10', dueDate: '2026-03-01', interest: 'NEXT_BILL' }, 20_000],
      ['2. skip extra', extra131, { type: 'SKIP', effectiveDate: '2026-02-10', dueDate: '2026-03-01', interest: 'NEXT_BILL' }, 18_000],
      ['3. ADD_TO_PRINCIPAL', paid131, { type: 'ADD_TO_PRINCIPAL', effectiveDate: '2026-03-01', interestCents: 'ALL' }, 10_100],
      ['4. FORGIVE', paid131, { type: 'FORGIVE', effectiveDate: '2026-03-01', interestCents: 10_000 }, 10_000],
      ['5. SET_ASIDE', paid131, { type: 'SET_ASIDE', effectiveDate: '2026-03-01', interestCents: 10_000 }, 10_000],
      ['6. RE_AGE false', paid131, { type: 'RE_AGE', effectiveDate: '2026-03-16', moveMissedToEnd: false }, 10_000],
    ];
    for (const [label, deps, ch, want] of cases131) {
      for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
        const rep = core.evaluateServicingLoan({
          ...base131,
          interestOnlyPeriods: 5,
          billingModel: bm,
          snapshotDate: '2026-04-01',
          deposits: deps,
          changes: [{ id: 'C', ...ch }],
        });
        assert.equal(askedDue127(rep, '2026-04-01'), want, `#131 ${label} ${bm}`);
      }
    }
    {
      const deps = [pay11x('p1', '2026-02-01', 10_000)];
      let aug = 0;
      let last = 0;
      for (let n = 3; n <= 13; n++) {
        const snap = day130(n);
        const rep = core.evaluateServicingLoan({
          ...base131,
          interestOnlyPeriods: 5,
          billingModel: 'DAILY_SIMPLE_INTEREST',
          snapshotDate: snap,
          deposits: deps,
          changes: [{ id: 'C', type: 'SKIP', effectiveDate: '2026-02-10', dueDate: '2026-03-01', interest: 'NEXT_BILL' }],
        });
        const a = askedDue127(rep, snap);
        if (snap === '2026-08-01') aug = a;
        if (a > 0) {
          last = a;
          deps.push(pay11x(`q${n}`, snap, a));
        }
      }
      assert.equal(aug, 148_628, '#131 DSI 2026-08-01');
      assert.equal(last, 3, '#131 DSI last bill');
    }
    passed += 1;

    // #132: AMORTIZED RE_AGE, SET_ASIDE $50 all 3 models, IO FORGIVE $100
    {
      const deps = [pay11x('p1', '2026-02-01', 88_849)];
      const ch = { id: 'C', type: 'RE_AGE', effectiveDate: '2026-04-01' };
      const r0 = core.evaluateServicingLoan({ ...base131, billingModel: 'AMORTIZED', snapshotDate: '2026-04-01', deposits: deps, changes: [ch] });
      assert.equal(r0.summary.payoffQuoteCents, 938_778, '#132 AMORTIZED RE_AGE payoff');
      let last = 0;
      for (let n = 3; n <= 15; n++) {
        const snap = n === 3 ? '2026-04-02' : day130(n);
        const r = core.evaluateServicingLoan({ ...base131, billingModel: 'AMORTIZED', snapshotDate: snap, deposits: deps, changes: [ch] });
        const a = askedDue127(r, snap);
        if (a > 0) {
          last = a;
          deps.push(pay11x(`q${n}`, snap, a));
        }
      }
      assert.equal(last, 106_474, '#132 AMORTIZED RE_AGE last');
    }
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const deps = [pay11x('p1', '2026-02-01', 88_849)];
      const ch = { id: 'C', type: 'SET_ASIDE', effectiveDate: '2026-03-01', interestCents: 5_000 };
      const r0 = core.evaluateServicingLoan({ ...base131, billingModel: bm, snapshotDate: '2026-03-01', deposits: deps, changes: [ch] });
      assert.equal(r0.summary.setAsideCents, 5_000, `#132 SET_ASIDE ${bm}`);
      assert.equal(r0.bills[1].remainingDueCents, 83_849, `#132 SET_ASIDE ${bm} March`);
      let last = 0;
      for (let n = 2; n <= 13; n++) {
        const snap = n === 2 ? '2026-03-02' : day130(n);
        const r = core.evaluateServicingLoan({ ...base131, billingModel: bm, snapshotDate: snap, deposits: deps, changes: [ch] });
        const a = askedDue127(r, snap);
        if (a > 0) {
          last = a;
          deps.push(pay11x(`q${n}`, snap, a));
        }
      }
      assert.equal(last, bm === 'DAILY_SIMPLE_INTEREST' ? 93_880 : 93_847, `#132 SET_ASIDE ${bm} last`);

      const rForg = core.evaluateServicingLoan({
        ...base131,
        interestOnlyPeriods: 5,
        billingModel: bm,
        snapshotDate: '2026-03-01',
        deposits: [pay11x('p1', '2026-02-01', 10_000)],
        changes: [{ id: 'C', type: 'FORGIVE', effectiveDate: '2026-03-01', interestCents: 10_000 }],
      });
      assert.equal(rForg.summary.payoffQuoteCents, 1_000_000, `#132 IO FORGIVE ${bm} payoff`);
      assert.equal(rForg.bills[1].remainingDueCents, 0, `#132 IO FORGIVE ${bm} March`);
    }
    passed += 1;

    // #134: same-day ADD_TO_PRINCIPAL / SET_ASIDE + same-day payment, and TERM recalc after deposit
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const ch of [
        { id: 'C', type: 'ADD_TO_PRINCIPAL', effectiveDate: '2026-03-01', interestCents: 5_000 },
        { id: 'C', type: 'SET_ASIDE', effectiveDate: '2026-03-01', interestCents: 5_000 },
      ]) {
        const input = {
          ...base131,
          billingModel: bm,
          snapshotDate: '2026-03-01',
          deposits: [pay11x('p1', '2026-02-01', 88_849), pay11x('p2', '2026-03-01', 83_849)],
          changes: [ch],
        };
        const r = core.evaluateServicingLoan(input);
        assert.equal(r.bills[1].remainingDueCents, 0, `#134 ${ch.type} ${bm} March`);
        assert.equal(core.certifyServicingLoan(input).status, 'CERTIFIED', `#134 ${ch.type} ${bm} cert`);
      }
    }
    const run134Recalc = (extraDate) =>
      core.evaluateServicingLoan({
        ...base131,
        billingModel: 'MONTHLY_ON_BALANCE',
        snapshotDate: '2026-04-01',
        deposits: [pay11x('p1', '2026-02-01', 88_849), { id: 'x', effectiveDate: extraDate, amountCents: 200_000, applyTo: ['PRINCIPAL'] }],
        changes: [{ id: 'T', type: 'TERM', effectiveDate: '2026-03-16', addPayments: 6, payment: 'RECALCULATE' }],
      }).bills[3].totalDueCents;
    assert.equal(run134Recalc('2026-03-16'), 43_587, '#134 same-day extra + TERM recalc');
    assert.equal(run134Recalc('2026-03-17'), 57_176, '#134 next-day extra + TERM recalc');
    passed += 1;

    // #135: post-payoff per-term fees stay $0, preBillDays payoff exact, post-payoff dated fee/int adj/advance reopen & certify, negative int adj warns
    const everyFee = (feeCents) => Array.from({ length: 12 }, (_, i) => ({ period: i + 1, feeCents, label: 'Service' }));
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      // 1. Per-term $5 fee after 03-01 payoff
      const mk135 = (snap, deps, extra = {}) => ({
        ...base131,
        billingModel: bm,
        snapshotDate: snap,
        deposits: deps,
        ...extra,
      });
      const feb135 = [pay11x('p1', '2026-02-01', 88_849)];
      const qFee = core.evaluateServicingLoan(mk135('2026-03-01', feb135, { perTermFees: everyFee(500) })).summary.payoffQuoteCents;
      const depsFee = [...feb135, pay11x('p2', '2026-03-01', qFee)];
      for (const d of ['2026-04-16', '2026-05-01', '2026-11-01']) {
        const l = mk135(d, depsFee, { perTermFees: everyFee(500) });
        const r = core.evaluateServicingLoan(l);
        assert.equal(r.summary.payoffQuoteCents, 0, `#135 fee ${bm} ${d}`);
        assert.equal(r.highlights.isPaidInFull, true, `#135 fee ${bm} ${d} paid`);
        assert.equal(core.certifyServicingLoan(l).status, 'CERTIFIED', `#135 fee ${bm} ${d} cert`);
      }

      // 2. preBillDays: 15 + $25 per-term fee paid off on 2026-02-20
      const qPb = core.evaluateServicingLoan(mk135('2026-02-20', feb135, { preBillDays: 15, perTermFees: everyFee(2500) })).summary.payoffQuoteCents;
      const lPb = mk135('2026-02-20', [...feb135, pay11x('p2', '2026-02-20', qPb)], { preBillDays: 15, perTermFees: everyFee(2500) });
      const rPb = core.evaluateServicingLoan(lPb);
      assert.equal(rPb.summary.payoffQuoteCents, 0, `#135 preBillDays ${bm}`);
      assert.equal(rPb.highlights.isPaidInFull, true, `#135 preBillDays ${bm} paid`);
      assert.equal(core.certifyServicingLoan(lPb).status, 'CERTIFIED', `#135 preBillDays ${bm} cert`);

      // 3. Post-payoff dated fee ($25), +$20 int adj, -$20 int adj warning, and +$500 advance ($502.50/$505/$535)
      const qBase = core.evaluateServicingLoan(mk135('2026-03-01', feb135)).summary.payoffQuoteCents;
      const depsBase = [...feb135, pay11x('p2', '2026-03-01', qBase)];
      const lDf = mk135('2026-04-30', depsBase, { fees: [{ id: 'F', effectiveDate: '2026-04-10', amountCents: 2500, kind: 'OTHER' }] });
      assert.equal(core.evaluateServicingLoan(lDf).summary.payoffQuoteCents, 2500, `#135 dated fee ${bm}`);
      assert.equal(core.certifyServicingLoan(lDf).status, 'CERTIFIED', `#135 dated fee ${bm} cert`);

      const lIaPos = mk135('2026-04-30', depsBase, { interestAdjustments: [{ id: 'IA', effectiveDate: '2026-04-01', amountCents: 2000 }] });
      assert.equal(core.evaluateServicingLoan(lIaPos).summary.payoffQuoteCents, 2000, `#135 +intAdj ${bm}`);
      assert.equal(core.certifyServicingLoan(lIaPos).status, 'CERTIFIED', `#135 +intAdj ${bm} cert`);

      const lIaNeg = mk135('2026-04-30', depsBase, { interestAdjustments: [{ id: 'IAN', effectiveDate: '2026-04-01', amountCents: -2000 }] });
      const rIaNeg = core.evaluateServicingLoan(lIaNeg);
      assert.equal(rIaNeg.summary.payoffQuoteCents, 0, `#135 -intAdj ${bm}`);
      assert.ok(rIaNeg.warnings.some((w) => w.code === 'POST_PAYOFF_INTEREST_CREDIT'), `#135 -intAdj warning ${bm}`);

      for (const [d, exp] of [['2026-04-16', 50_250], ['2026-05-01', 50_500], ['2026-11-01', 53_500]]) {
        const lAdv = mk135(d, depsBase, { balanceModifications: [{ id: 'B', effectiveDate: '2026-04-01', amountCents: 50_000 }] });
        assert.equal(core.evaluateServicingLoan(lAdv).summary.payoffQuoteCents, exp, `#135 advance ${bm} ${d}`);
        assert.equal(core.certifyServicingLoan(lAdv).status, 'CERTIFIED', `#135 advance ${bm} ${d} cert`);
      }
    }
    passed += 1;

    // #136: AMORTIZED mid-month balance mods/rebuild & MOB BY_DAYS initial schedule
    const paid3x = ['2026-02-01', '2026-03-01', '2026-04-01'].map((d, i) => pay11x(`p${i}`, d, 88_849));
    const l136Adv = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-30',
      partialMonths: 'BY_DAYS',
      deposits: paid3x,
      balanceModifications: [{ id: 'B', effectiveDate: '2026-04-11', amountCents: 500_000 }],
    };
    const r136Adv = core.evaluateServicingLoan(l136Adv);
    assert.equal(r136Adv.summary.payoffQuoteCents, 1_271_604, '#136 AMORTIZED advance payoff 04-30');
    assert.equal(r136Adv.bills[3].scheduledInterestCents, 10_944, '#136 AMORTIZED advance May int');
    assert.equal(core.certifyServicingLoan(l136Adv).status, 'CERTIFIED', '#136 AMORTIZED advance cert');

    const l136Reb = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-05-01',
      partialMonths: 'BY_DAYS',
      deposits: paid3x,
      balanceModifications: [{ id: 'B', effectiveDate: '2026-04-16', amountCents: 500_000 }],
      rateOverrides: [{ effectiveDate: '2026-04-16', annualRatePct: 6 }],
    };
    const r136Reb = core.evaluateServicingLoan(l136Reb);
    assert.equal(r136Reb.bills[3].scheduledInterestCents, 6_958, '#136 AMORTIZED rebuild May int');
    assert.equal(r136Reb.summary.payoffQuoteCents, 1_268_038, '#136 AMORTIZED rebuild payoff 05-01');
    assert.equal(core.certifyServicingLoan(l136Reb).status, 'CERTIFIED', '#136 AMORTIZED rebuild cert');

    const l136Mob = { ...l136Adv, billingModel: 'MONTHLY_ON_BALANCE' };
    const r136Mob = core.evaluateServicingLoan(l136Mob);
    assert.equal(r136Mob.bills[3].scheduledInterestCents, 10_944, '#136 MOB BY_DAYS May int');
    assert.equal(r136Mob.summary.payoffQuoteCents, 1_271_604, '#136 MOB BY_DAYS payoff 04-30');
    assert.equal(core.certifyServicingLoan(l136Mob).status, 'CERTIFIED', '#136 MOB BY_DAYS cert');
    passed += 1;

    // #138: Row B ($25/bill inside, NO hidden_future_fee skip, exact interest) & Row C (customWaterfall CERTIFIED all 3 models)
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const l138B = { ...base131, billingModel: bm, snapshotDate: '2026-01-01', perTermFees: everyFee(2500) };
      const r138B = core.evaluateServicingLoan(l138B);
      const expLast = bm === 'AMORTIZED' ? 118_847 : 120_553;
      assert.equal(r138B.bills.at(-1).totalDueCents, expLast, `#138 B ${bm} last bill`);
      if (bm === 'AMORTIZED') {
        assert.equal(r138B.summary.totalScheduledInterestCents, 66_186, '#138 B AMORTIZED scheduled int');
      }
      const c138B = core.certifyServicingLoan(l138B);
      assert.equal(c138B.status, 'CERTIFIED', `#138 B ${bm} cert`);
      assert.ok(!(c138B.skippedChecks ?? []).some((s) => s.includes('hidden_future_fee')), `#138 B ${bm} no hidden_future_fee skip`);

      const l138C = {
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-04-01',
        deposits: paid3x,
        allocationStrategy: 'CUSTOM_ORDER',
        customWaterfall: ['PRINCIPAL', 'INTEREST', 'FEES'],
      };
      const r138C = core.evaluateServicingLoan(l138C);
      if (bm !== 'AMORTIZED') {
        assert.equal(r138C.bills.at(-1).totalDueCents, 84_023, `#138 C ${bm} last bill`);
        assert.equal(r138C.bills[0].paidInterestCents, 0, `#138 C ${bm} bill 1 int`);
        assert.equal(r138C.bills[0].paidPrincipalCents, 88_849, `#138 C ${bm} bill 1 prin`);
      }
      assert.equal(core.certifyServicingLoan(l138C).status, 'CERTIFIED', `#138 C ${bm} cert`);
    }
    passed += 1;

    // #139: TILA includes perTermFees & explicit financeCharge/kind classification
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const onTop of [true, false]) {
        const l139 = {
          ...base131,
          billingModel: bm,
          snapshotDate: '2026-01-01',
          perTermFees: everyFee(2500),
          feesCountTowardDelinquency: onTop,
        };
        const r139 = core.evaluateServicingLoan(l139);
        const expFc = onTop ? 96_186 : bm === 'AMORTIZED' ? 96_186 : 97_892;
        const expApr = onTop ? 17.3035 : bm === 'AMORTIZED' ? 16.9078 : 17.1783;
        assert.equal(r139.tila.financeChargeCents, expFc, `#139 ${bm} onTop=${onTop} FC`);
        assert.ok(
          Math.abs(r139.tila.annualPercentageRatePct - expApr) <= 0.001,
          `#139 ${bm} onTop=${onTop} APR ${r139.tila.annualPercentageRatePct} vs ${expApr}`,
        );
        assert.ok(
          r139.warnings.some((w) => w.code === 'PER_TERM_FEE_FINANCE_CHARGE_ASSUMED'),
          `#139 ${bm} onTop=${onTop} warning`,
        );
      }
    }
    const r139Explicit = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-01-01',
      perTermFees: Array.from({ length: 12 }, (_, i) => ({
        period: i + 1,
        feeCents: 2500,
        label: 'Non-FC fee',
        financeCharge: false,
        kind: 'OTHER',
      })),
    });
    assert.equal(r139Explicit.tila.financeChargeCents, 66_186, '#139 explicit financeCharge=false');
    assert.ok(
      !r139Explicit.warnings.some((w) => w.code === 'PER_TERM_FEE_FINANCE_CHARGE_ASSUMED'),
      '#139 explicit financeCharge=false suppresses warning',
    );
    passed += 1;

    // #140: Bill paidInterestCents / paidPrincipalCents match deposit traces across payoff, late, and double payments
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const l140Base = {
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-05-16',
        deposits: [
          ...paid3x,
          { id: 'p4', effectiveDate: '2026-05-01', amountCents: 88_849 },
        ],
      };
      const po140 = core.evaluateServicingLoan(l140Base).summary.payoffQuoteCents;
      const l140 = { ...l140Base, deposits: [...l140Base.deposits, { id: 'po', effectiveDate: '2026-05-16', amountCents: po140 }] };
      const r140 = core.evaluateServicingLoan(l140);
      assert.equal(
        r140.bills.reduce((a, b) => a + b.paidInterestCents, 0),
        r140.summary.totalPaidInterestCents,
        `#140 A ${bm} bill interest sum`,
      );
      assert.equal(
        r140.bills.reduce((a, b) => a + b.totalPaidCents, 0),
        r140.summary.totalPaidCents,
        `#140 A ${bm} bill total paid sum`,
      );
      assert.equal(core.certifyServicingLoan(l140).status, 'CERTIFIED', `#140 A ${bm} cert`);
    }
    passed += 1;

    // #141: Post-maturity part & applyTo payments across all 3 models
    const paid11 = Array.from({ length: 11 }, (_, i) => ({
      id: `p${i + 1}`,
      effectiveDate: `2026-${String(i + 2).padStart(2, '0')}-01`,
      amountCents: 88_849,
    }));
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const [applyTo, exp0701, exp0901] of [
        [undefined, 44_125, 45_008],
        [['PRINCIPAL'], 44_125, 44_884],
        [['INTEREST'], 87_967, 89_726],
      ]) {
        const l141 = {
          ...base131,
          billingModel: bm,
          snapshotDate: '2027-07-01',
          deposits: [...paid11, { id: 'x', effectiveDate: '2027-07-01', amountCents: 50_000, ...(applyTo ? { applyTo } : {}) }],
        };
        assert.equal(core.evaluateServicingLoan(l141).summary.payoffQuoteCents, exp0701, `#141 ${bm} ${applyTo ?? 'reg'} 07-01`);
        assert.equal(core.evaluateServicingLoan({ ...l141, snapshotDate: '2027-09-01' }).summary.payoffQuoteCents, exp0901, `#141 ${bm} ${applyTo ?? 'reg'} 09-01`);
        assert.equal(core.certifyServicingLoan(l141).status, 'CERTIFIED', `#141 ${bm} ${applyTo ?? 'reg'} cert`);
      }
    }
    passed += 1;

    // #142: applyTo ignored on payoff/near-payoff & MOB late payment near-payoff threshold
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const r7 = core.evaluateServicingLoan({
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-08-01',
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 700_000, applyTo: ['INTEREST'] }],
      });
      const l8 = {
        ...base131,
        billingModel: bm,
        snapshotDate: '2026-08-01',
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 800_000, applyTo: ['INTEREST'] }],
      };
      const r8 = core.evaluateServicingLoan(l8);
      assert.equal(r7.summary.payoffQuoteCents, r8.summary.payoffQuoteCents, `#142 T1 ${bm} 7k vs 8k`);
      assert.equal(core.certifyServicingLoan(l8).status, 'CERTIFIED', `#142 T1 ${bm} cert`);
    }
    // #149: $8,884.90 settles overdue bills; the rest pays the December bill ($21.15 on $2,115.10 left).
    for (const [amts, exp] of [[[999_999], 102_116], [[1_000_000], 102_115], [[500_000, 500_000], 102_115]]) {
      const l142b = {
        ...base131,
        billingModel: 'MONTHLY_ON_BALANCE',
        snapshotDate: '2026-12-01',
        deposits: amts.map((amountCents, i) => ({ id: `x${i}`, effectiveDate: '2026-11-16', amountCents })),
      };
      assert.equal(core.evaluateServicingLoan(l142b).summary.payoffQuoteCents, exp, `#142 T2 ${amts.join('+')}`);
      assert.equal(core.certifyServicingLoan(l142b).status, 'CERTIFIED', `#142 T2 ${amts.join('+')} cert`);
    }
    passed += 1;

    // #143: MOB BY_DAYS firstDueDate & semi-monthly certificate
    for (const [startDate, firstDueDate, expInt, expFc] of [
      ['2026-01-10', '2026-02-15', 11_667, 68_046],
      ['2026-01-01', '2026-02-15', 14_667, 71_391],
      ['2026-01-15', '2026-02-01', 5_333, 60_978],
    ]) {
      const l143 = {
        ...base131,
        startDate,
        firstDueDate,
        snapshotDate: firstDueDate,
        billingModel: 'MONTHLY_ON_BALANCE',
        partialMonths: 'BY_DAYS',
      };
      const r143 = core.evaluateServicingLoan(l143);
      assert.equal(r143.bills[0].scheduledInterestCents, expInt, `#143 ${startDate}->${firstDueDate} int`);
      assert.equal(r143.tila.financeChargeCents, expFc, `#143 ${startDate}->${firstDueDate} FC`);
      assert.equal(core.certifyServicingLoan(l143).status, 'CERTIFIED', `#143 ${startDate}->${firstDueDate} cert`);
    }
    const l143Sm = {
      ...base131,
      startDate: '2026-01-10',
      snapshotDate: '2026-03-15',
      billingModel: 'MONTHLY_ON_BALANCE',
      paymentFrequency: 'SEMI_MONTHLY',
      dueDays: [1, 15],
      partialMonths: 'BY_DAYS',
    };
    assert.equal(core.certifyServicingLoan(l143Sm).status, 'CERTIFIED', '#143 semi-monthly BY_DAYS cert');
    passed += 1;

    // #145 v0.10.0 Small #1/#4/#9/#10/#14/#15/#17 & payment-deferral recipe
    const s1Base = {
      ...base131,
      billingModel: 'MONTHLY_ON_BALANCE',
      snapshotDate: '2026-04-16',
      deposits: paid3x,
      fees: [{ id: 'f', effectiveDate: '2026-04-03', amountCents: 2_500, kind: 'OTHER' }],
    };
    assert.equal(core.evaluateServicingLoan(s1Base).summary.payoffQuoteCents, 767_385, '#145 #1 before');
    assert.equal(
      core.evaluateServicingLoan({
        ...s1Base,
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 2_500, applyTo: ['FEES'] }],
      }).summary.payoffQuoteCents,
      764_885,
      '#145 #1 after',
    );
    assert.equal(
      core.certifyServicingLoan({
        ...base131,
        billingModel: 'AMORTIZED',
        snapshotDate: '2026-04-20',
        deposits: [...paid3x, { id: 'x', effectiveDate: '2026-04-16', amountCents: 764_785 }],
      }).status,
      'CERTIFIED',
      '#145 #4 cert',
    );
    const s9 = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-01',
      rateFloorBps: 800,
      deposits: paid3x,
      changes: [{ id: 'c', type: 'RATE', effectiveDate: '2026-04-01', annualRatePct: 6, payment: 'KEEP' }],
    });
    assert.ok(s9.warnings.some((w) => w.code === 'RATE_CLAMPED_TO_FLOOR'), '#145 #9 floor warning');
    const s10Snap = core.evaluateServicingLoan({ ...base131, billingModel: 'AMORTIZED', snapshotDate: '2026-04-01', deposits: paid3x }).closingSnapshot;
    const s10 = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'AMORTIZED',
      startDate: '2026-04-01',
      snapshotDate: '2026-04-01',
      annualRatePct: 9,
      termMonths: 9,
      opening: s10Snap,
    });
    assert.ok(s10.warnings.some((w) => w.code === 'OPENING_RATE_OVERRIDES_CONTRACT_RATE'), '#145 #10 warning');
    const s14 = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-03-15',
      fees: [{ id: 'f', effectiveDate: '2026-02-18', amountCents: 1_500, kind: 'LATE' }],
      changes: [{ id: 't', type: 'TERM', effectiveDate: '2026-03-15', addPayments: 6, payment: 'RECALCULATE' }],
    };
    assert.equal(core.certifyServicingLoan(s14).status, 'CERTIFIED', '#145 #14 cert');
    const s15 = {
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-12-15',
      balanceModifications: [{ id: 'a', effectiveDate: '2026-12-10', amountCents: -300_000 }],
    };
    assert.equal(
      core.evaluateServicingLoan(s15).bills.reduce((a, b) => a + b.scheduledPrincipalCents, 0),
      700_000,
      '#145 #15 scheduled principal sum',
    );
    assert.equal(core.certifyServicingLoan(s15).status, 'CERTIFIED', '#145 #15 cert');
    const poMar17 = core.evaluateServicingLoan({
      ...base131,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-03-01',
      deposits: [paid3x[0]],
    }).summary.payoffQuoteCents;
    assert.equal(
      core.certifyServicingLoan({
        ...base131,
        billingModel: 'AMORTIZED',
        snapshotDate: '2026-05-16',
        balanceModifications: [{ id: 'a', effectiveDate: '2026-04-01', amountCents: 50_000 }],
        deposits: [
          paid3x[0],
          { id: 'po', effectiveDate: '2026-03-01', amountCents: poMar17 },
          { id: 'y', effectiveDate: '2026-05-01', amountCents: 20_000 },
        ],
      }).status,
      'CERTIFIED',
      '#145 #17 cert',
    );
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const defBase = { ...base131, billingModel: bm, snapshotDate: '2026-03-01', deposits: [paid3x[0]] };
      const pre = core.evaluateServicingLoan(defBase);
      const missed = pre.bills[1];
      const defLoan = {
        ...defBase,
        changes: [
          {
            id: 'sa',
            type: 'SET_ASIDE',
            effectiveDate: '2026-03-01',
            principalCents: missed.scheduledPrincipalCents,
            interestCents: missed.scheduledInterestCents,
          },
          { id: 'ra', type: 'RE_AGE', effectiveDate: '2026-03-01', moveMissedToEnd: false },
        ],
      };
      const post = core.evaluateServicingLoan(defLoan);
      assert.equal(post.summary.payoffQuoteCents, pre.summary.payoffQuoteCents, `#145 deferral ${bm} payoff`);
      assert.equal(post.bills[11].totalDueCents, 177_696, `#145 deferral ${bm} last bill`);
      assert.equal(core.certifyServicingLoan(defLoan).status, 'CERTIFIED', `#145 deferral ${bm} cert`);
    }
    passed += 1;
  }

  // 3h. v0.11.0 regressions: #148, #149 (incl. verifyLoan parity), #147, Small #2/#11/#21/#22/#23, Missing #2-#8
  {
    const base148 = {
      id: 'V11-148',
      name: 'V11-148',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const expected148 = {
      DAILY_SIMPLE_INTEREST: 33_937,
      MONTHLY_ON_BALANCE: 33_936,
      AMORTIZED: 39_093,
    };
    for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const bills = core.evaluateServicingLoan({ ...base148, billingModel, snapshotDate: '2026-01-01', deposits: [] }).bills;
      const deps = bills.slice(0, 8).map((b, i) => ({ id: `p${i + 1}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents }));
      deps.push({ id: 'io', effectiveDate: '2027-01-20', amountCents: 50_000, applyTo: ['INTEREST'] });
      const r = core.evaluateServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps });
      assert.equal(r.summary.unallocatedOverpaymentCents, expected148[billingModel], `#148 ${billingModel} overpay`);
      assert.equal(core.certifyServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps }).status, 'CERTIFIED', `#148 ${billingModel} cert1`);
      deps.push({ id: 'rest', effectiveDate: '2027-01-20', amountCents: r.summary.payoffQuoteCents });
      const r2 = core.evaluateServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps });
      assert.equal(r2.summary.payoffQuoteCents, 0, `#148 ${billingModel} rest payoff`);
      assert.equal(r2.summary.unallocatedOverpaymentCents, expected148[billingModel], `#148 ${billingModel} rest overpay`);
      assert.equal(core.certifyServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps }).status, 'CERTIFIED', `#148 ${billingModel} cert2`);
    }
    passed += 1;

    // #149: MOB overdue + next bill same day (1-pmt and 2-pmt), late >= on-time, verifyLoan parity
    const bill149 = 88_849;
    const pay149 = (effectiveDate, amountCents = bill149, id = effectiveDate) => ({ id, effectiveDate, amountCents });
    const mobCases149 = [
      ['on-time', [pay149('2026-04-01'), pay149('2026-05-01')]],
      ['two-04-29', [pay149('2026-04-29', bill149, 'april'), pay149('2026-04-29', bill149, 'may')]],
      ['one-04-29', [pay149('2026-04-29', 2 * bill149, 'both')]],
      ['split-days', [pay149('2026-04-28'), pay149('2026-04-29')]],
    ];
    for (const [label, mid] of mobCases149) {
      const loan149 = {
        ...base148,
        id: `V11-149-${label}`,
        billingModel: 'MONTHLY_ON_BALANCE',
        snapshotDate: '2026-06-01',
        deposits: [pay149('2026-02-01'), pay149('2026-03-01'), ...mid, pay149('2026-06-01')],
      };
      const r = core.evaluateServicingLoan(loan149);
      assert.equal(r.summary.totalPaidInterestCents, 42_036, `#149 ${label} interest`);
      assert.equal(core.certifyServicingLoan(loan149).status, 'CERTIFIED', `#149 ${label} cert`);
      const posted = r.depositTraces.map((t) => ({
        depositId: t.depositId,
        feesCents: t.allocatedFeesCents,
        interestCents: t.allocatedInterestCents,
        principalCents: t.allocatedPrincipalCents,
        balanceCents: t.loanPrincipalAfterCents,
      }));
      const vl = core.verifyLoan({ servicingLoan: loan149, posted }, '2026-06-01');
      assert.equal(vl.endingBalanceDelta, 0, `#149 ${label} verifyLoan endingBalanceDelta`);
      assert.equal(vl.firstDifference, undefined, `#149 ${label} verifyLoan firstDifference`);
    }
    passed += 1;

    // #147: Forward CASH_REFUND (default), isAdhocRefund, BACKDATED_REVERSAL
    const paid3 = ['2026-02-01', '2026-03-01', '2026-04-01'].map((d, i) => ({ id: `p${i}`, effectiveDate: d, amountCents: 88_849 }));
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const rA = core.evaluateServicingLoan({
        ...base148,
        id: `V11-147-${bm}`,
        billingModel: bm,
        snapshotDate: '2026-07-01',
        deposits: [
          ...paid3,
          { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691, refunds: [{ id: 'rf1', effectiveDate: '2026-07-01', amountCents: 700_000 }] },
        ],
      });
      assert.equal(rA.summary.payoffQuoteCents, 700_000, `#147 A ${bm} payoff`);
      assert.equal(rA.highlights.daysPastDue, 0, `#147 A ${bm} not late`);
      assert.equal(core.certifyServicingLoan({
        ...base148,
        id: `V11-147-${bm}`,
        billingModel: bm,
        snapshotDate: '2026-07-01',
        deposits: [
          ...paid3,
          { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691, refunds: [{ id: 'rf1', effectiveDate: '2026-07-01', amountCents: 700_000 }] },
        ],
      }).status, 'CERTIFIED', `#147 A ${bm} cert`);
    }
    const rAdhoc = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-07-01',
      deposits: [
        ...paid3,
        { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691 },
        { id: 'adhoc', effectiveDate: '2026-07-01', amountCents: 700_000, isAdhocRefund: true },
      ],
    });
    assert.equal(rAdhoc.summary.payoffQuoteCents, 700_000, '#147 isAdhocRefund payoff');
    assert.equal(rAdhoc.summary.totalRefundedCents, 700_000, '#147 isAdhocRefund refunded');
    const rBack = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-07-01',
      deposits: [
        ...paid3,
        { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691, refunds: [{ id: 'rf1', effectiveDate: '2026-07-01', amountCents: 700_000, mode: 'BACKDATED_REVERSAL' }] },
      ],
    });
    assert.equal(rBack.summary.payoffQuoteCents, 714_000, '#147 BACKDATED_REVERSAL payoff');
    passed += 1;

    // #145 Small #2, #11, #21, #22, #23 + Missing #2-#8
    const rSmall2 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-02',
      deposits: paid3,
      balanceModifications: [{ id: 'a', effectiveDate: '2026-04-01', amountCents: 500_000 }],
    });
    assert.equal(rSmall2.bills[2].totalDueCents, 88_849, '#145 Small #2 due-date advance rolls to next bill');
    assert.equal(rSmall2.summary.totalPastDueCents, 0, '#145 Small #2 no false past due');
    const port11 = core.evaluateServicingPortfolio([{ ...base148, billingModel: 'AMORTIZED', snapshotDate: '2026-04-16', deposits: paid3 }], { include: ['SUMMARY'] });
    const item11 = port11.items[0].report;
    assert.equal(Object.prototype.hasOwnProperty.call(item11, 'bills'), false, '#145 Small #11 omits bills key');
    assert.equal(Object.prototype.hasOwnProperty.call(item11, 'tila'), false, '#145 Small #11 omits tila key');
    assert.equal(Object.prototype.hasOwnProperty.call(item11, 'closingSnapshot'), false, '#145 Small #11 omits closingSnapshot key');
    expectThrows('#145 Small #21 duplicate due date rejected', () =>
      core.evaluateServicingLoan({
        ...base148,
        billingModel: 'MONTHLY_ON_BALANCE',
        startDate: '2025-10-31',
        principalCents: 600_000,
        snapshotDate: '2026-01-03',
        dueDateOverrides: [{ period: 3, dueDate: '2026-02-28' }],
      }),
    );
    const eight22 = Array.from({ length: 8 }, (_, i) => ({ id: `e${i}`, effectiveDate: `2026-${String(i + 2).padStart(2, '0')}-01`, amountCents: 88_849 }));
    const r22a = core.evaluateServicingLoan({ ...base148, billingModel: 'MONTHLY_ON_BALANCE', snapshotDate: '2027-01-30', deposits: eight22 });
    const r22b = core.evaluateServicingLoan({ ...base148, billingModel: 'MONTHLY_ON_BALANCE', snapshotDate: '2027-01-30', deposits: [...eight22, { id: 'f', effectiveDate: '2027-01-20', amountCents: 50_000, applyTo: ['FEES'] }] });
    assert.equal(r22b.summary.accruedInterestToSnapshotCents, r22a.summary.accruedInterestToSnapshotCents, '#145 Small #22');
    const r23 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-20',
      feesCountTowardDelinquency: true,
      perTermFees: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, feeCents: 1500, label: 'Service charge' })),
      deposits: [...paid3.map((p) => ({ ...p, amountCents: 90_349 })), { id: 'f', effectiveDate: '2026-04-15', amountCents: 5000, applyTo: ['FEES'] }],
    });
    assert.equal(r23.depositTraces.at(-1).allocatedFeesCents, 0, '#145 Small #23');
    assert.equal(r23.summary.unallocatedOverpaymentCents, 5000, '#145 Small #23 excess');
    // Missing #4 originationFeeRebateMethod & #5 FREQUENCY & #8 KEEP_FRACTION & inferRoundingPolicy 6th arg
    const rReb = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-04-01',
      originationFeeCents: 36_000,
      originationFeeRebateMethod: 'PRO_RATA_TIME',
      deposits: [...paid3.slice(0, 2), { id: 'po', effectiveDate: '2026-04-01', amountCents: 1_100_000 }],
    });
    assert.ok(rReb.summary.originationFeeRebateCents > 0, '#145 Missing #4 rebate > 0');
    const rFreq = core.certifyServicingLoan({
      ...base148,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-16',
      deposits: paid3.slice(0, 2),
      changes: [{ id: 'fq', type: 'FREQUENCY', effectiveDate: '2026-03-15', paymentFrequency: 'BI_WEEKLY', firstDueDate: '2026-04-01', payment: 'RECALCULATE' }],
    });
    assert.equal(rFreq.status, 'CERTIFIED', '#145 Missing #5 FREQUENCY cert');
    const keepDeps = Array.from({ length: 24 }, (_, i) => ({
      id: `m${i}`,
      effectiveDate: new Date(Date.UTC(2024, i + 1, 1)).toISOString().slice(0, 10),
      amountCents: 5000,
    }));
    const rKeep0 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'ACTUAL_365',
      startDate: '2024-01-01',
      snapshotDate: '2026-01-01',
      principalCents: 3_342_786,
      annualRatePct: 12.7,
      termMonths: 60,
      interestRoundingRule: 'KEEP_FRACTION',
      deposits: [],
    });
    const rKeep24 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'ACTUAL_365',
      startDate: '2024-01-01',
      snapshotDate: '2026-01-01',
      principalCents: 3_342_786,
      annualRatePct: 12.7,
      termMonths: 60,
      interestRoundingRule: 'KEEP_FRACTION',
      deposits: keepDeps,
    });
    assert.equal(rKeep24.summary.payoffQuoteCents + 24 * 5000, rKeep0.summary.payoffQuoteCents, '#145 Missing #8 KEEP_FRACTION 0-cent drift');
    const rInf = core.inferRoundingPolicy(1_000_000, 1200, 12, [10_000], undefined, 88_849);
    assert.ok(rInf.exactMatches.length > 0, '#145 Missing #7 inferRoundingPolicy 6th arg');
    passed += 1;

    // #150: Unused interest credit must count at payoff across all 3 models (interestAdjustments & FORGIVE),
    // and AMORTIZED same-day interestAdjustments must apply before deposits per CALCULATION_SPEC steps 5 & 6.
    const base150 = {
      id: 'i150',
      name: 'simple',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const [kind, extra] of [
        ['interestAdjustments', { interestAdjustments: [{ id: 'cr', effectiveDate: '2026-01-20', amountCents: -15_000 }] }],
        ['FORGIVE', { changes: [{ type: 'FORGIVE', id: 'fg', effectiveDate: '2026-01-20', interestCents: 15_000 }] }],
      ]) {
        const q150 = core.evaluateServicingLoan({ ...base150, billingModel, snapshotDate: '2026-01-25', ...extra });
        assert.equal(q150.summary.payoffQuoteCents, 993_000, `#150 ${billingModel} ${kind} quote`);
        assert.equal(q150.summary.unusedInterestCreditCents, 7_000, `#150 ${billingModel} ${kind} unused credit`);
        assert.equal(core.certifyServicingLoan({ ...base150, billingModel, snapshotDate: '2026-01-25', ...extra }).status, 'CERTIFIED', `#150 ${billingModel} ${kind} quote cert`);
        for (const [amt, over] of [[993_000, 0], [1_000_000, 7_000], [1_010_000, 17_000], [1_050_000, 57_000]]) {
          const pLoan = { ...base150, billingModel, snapshotDate: '2026-01-26', deposits: [{ id: 'p', effectiveDate: '2026-01-25', amountCents: amt }], ...extra };
          const pRep = core.evaluateServicingLoan(pLoan);
          assert.equal(pRep.summary.payoffQuoteCents, 0, `#150 ${billingModel} ${kind} pay ${amt}`);
          assert.equal(pRep.summary.unallocatedOverpaymentCents, over, `#150 ${billingModel} ${kind} over ${amt}`);
          assert.equal(core.certifyServicingLoan(pLoan).status, 'CERTIFIED', `#150 ${billingModel} ${kind} pay ${amt} cert`);
        }
      }
      for (const [day, dayBefore, amt] of [['2026-02-01', '2026-01-31', 88_849], ['2026-01-25', '2026-01-24', 1_000_000]]) {
        const same = core.evaluateServicingLoan({
          ...base150, billingModel, snapshotDate: day,
          deposits: [{ id: 'p', effectiveDate: day, amountCents: amt }],
          interestAdjustments: [{ id: 'cr', effectiveDate: day, amountCents: -15_000 }],
        });
        const before = core.evaluateServicingLoan({
          ...base150, billingModel, snapshotDate: day,
          deposits: [{ id: 'p', effectiveDate: day, amountCents: amt }],
          interestAdjustments: [{ id: 'cr', effectiveDate: dayBefore, amountCents: -15_000 }],
        });
        assert.equal(same.summary.payoffQuoteCents, before.summary.payoffQuoteCents, `#150 same-day ${billingModel} ${day}`);
      }
      const post150 = core.evaluateServicingLoan({
        ...base150, billingModel, snapshotDate: '2026-01-27',
        deposits: [{ id: 'p', effectiveDate: '2026-01-25', amountCents: 1_008_000 }],
        interestAdjustments: [{ id: 'cr', effectiveDate: '2026-01-26', amountCents: -15_000 }],
      });
      assert.deepEqual(post150.warnings.map((w) => w.code), ['POST_PAYOFF_INTEREST_CREDIT'], `#150 post-payoff warn ${billingModel}`);
    }
    const everyday150 = {
      id: 'everyday',
      name: 'everyday',
      startDate: '2025-09-15',
      snapshotDate: '2026-02-27',
      principalCents: 1_420_000,
      annualRatePct: 13.49,
      termMonths: 48,
      contractPaymentCents: 38_441,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      allocationStrategy: 'FIFO',
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_UP',
      deposits: ['2025-10-15', '2025-11-15', '2025-12-15', '2026-01-15', '2026-02-15'].map((effectiveDate, i) => ({
        id: `p${i}`, effectiveDate, amountCents: 38_441,
      })),
      interestAdjustments: [{ id: 'cr', effectiveDate: '2026-02-20', amountCents: -15_744 }],
    };
    assert.equal(core.evaluateServicingLoan(everyday150).summary.payoffQuoteCents, 1_305_501 + 5_790 - 15_744, '#150 everyday refinance');
    assert.equal(core.certifyServicingLoan(everyday150).status, 'CERTIFIED', '#150 everyday refinance cert');
    passed += 1;
  }

  // Issue #153 WASM regressions: post-payoff refunds across all 3 models (Parts A, B, C, D)
  {
    const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
    const base153 = {
      id: 'iss153',
      name: 'iss153',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const bill153 = 88_849;
    const four153 = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01'].map((d) => ({
      id: d, effectiveDate: d, amountCents: bill153,
    }));
    for (const model of MODELS) {
      const q = core.evaluateServicingLoan({ ...base153, billingModel: model, snapshotDate: '2026-05-15', deposits: four153 }).summary.payoffQuoteCents;
      // Part A: extra AutoPay held, refund recorded on payoff -> loan stays paid off
      const partA = core.evaluateServicingLoan({
        ...base153,
        billingModel: model,
        snapshotDate: '2026-07-15',
        deposits: [
          ...four153,
          { id: 'payoff', effectiveDate: '2026-05-15', amountCents: q, refunds: [{ id: 'back', effectiveDate: '2026-06-20', amountCents: bill153 }] },
          { id: 'autopay', effectiveDate: '2026-06-01', amountCents: bill153 },
        ],
      });
      assert.equal(partA.summary.payoffQuoteCents, 0, `#153 Part A ${model} payoff`);
      assert.equal(partA.summary.unallocatedOverpaymentCents, 0, `#153 Part A ${model} held`);
      assert.equal(partA.highlights.isPaidInFull, true, `#153 Part A ${model} paid in full`);
      // Part C: $700 refunded on June 20 -> $702.57 on July 1 in every model
      const partC = core.evaluateServicingLoan({
        ...base153,
        billingModel: model,
        snapshotDate: '2026-07-01',
        deposits: [
          ...four153,
          { id: 'payoff', effectiveDate: '2026-05-15', amountCents: q, refunds: [{ id: 'back', effectiveDate: '2026-06-20', amountCents: 70_000 }] },
        ],
      });
      assert.equal(partC.summary.payoffQuoteCents, 70_257, `#153 Part C ${model}`);
      // Part D: every bill obeys totalDueCents - totalPaidCents === remainingDueCents
      const dTerms = { ...base153, billingModel: model, startDate: '2025-01-01', principalCents: 350_000, annualRatePct: 11, termMonths: 4, convention: 'ACTUAL_365', contractPaymentCents: 141_389 };
      const dTwo = [{ id: 'feb', effectiveDate: '2025-02-04', amountCents: 97_558 }, { id: 'mar', effectiveDate: '2025-03-11', amountCents: 206_428 }];
      const dQ = core.evaluateServicingLoan({ ...dTerms, snapshotDate: '2025-04-16', deposits: dTwo }).summary.payoffQuoteCents;
      const dIn = { ...dTerms, snapshotDate: '2025-06-10', deposits: [...dTwo, { id: 'payoff', effectiveDate: '2025-04-16', amountCents: dQ, refunds: [{ id: 'back', effectiveDate: '2025-04-18', amountCents: 338 }] }] };
      assert.equal(core.certifyServicingLoan(dIn).status, 'CERTIFIED', `#153 Part D ${model}`);
    }
    // Part B: small refund after payoff keeps borrower current under paid-ahead rule
    const bTerms = { ...base153, billingModel: 'MONTHLY_ON_BALANCE', principalCents: 2_220_000, annualRatePct: 8, termMonths: 24 };
    const bEach = core.evaluateServicingLoan({ ...bTerms, snapshotDate: '2026-01-01', deposits: [] }).bills[0].totalDueCents;
    const bTwo = [{ id: 'feb', effectiveDate: '2026-02-01', amountCents: bEach }, { id: 'mar', effectiveDate: '2026-03-01', amountCents: bEach }];
    const bQ = core.evaluateServicingLoan({ ...bTerms, snapshotDate: '2026-03-21', deposits: bTwo }).summary.payoffQuoteCents;
    const bRep = core.evaluateServicingLoan({ ...bTerms, snapshotDate: '2026-05-11', deposits: [...bTwo, { id: 'payoff', effectiveDate: '2026-03-21', amountCents: bQ, refunds: [{ id: 'back', effectiveDate: '2026-03-25', amountCents: 49_078 }] }] });
    assert.equal(bRep.highlights.daysPastDue, 0, '#153 Part B MOB daysPastDue');
    passed += 1;
  }

  // Issue #154 WASM regressions: lateFeeCreditCents, LATE_FEE_COUNTED_ON_BILL warning, amountsAsked + dueDate + fail-closed validation
  {
    const days154 = ['2026-02-19', '2026-03-19', '2026-04-19', '2026-05-19', '2026-06-14'];
    const base154 = {
      id: 'iss154',
      name: 'iss154',
      startDate: '2026-01-05',
      snapshotDate: '2026-06-17',
      principalCents: 2_000_000,
      annualRatePct: 11.5,
      termMonths: 36,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      fees: ['2026-02-16', '2026-03-16', '2026-04-16', '2026-05-16'].map((d, i) => ({
        id: `F${i + 1}`, effectiveDate: d, amountCents: 1_500, kind: 'LATE',
      })),
    };
    const bill154 = core.evaluateServicingLoan({ ...base154, fees: [], snapshotDate: '2026-01-05', deposits: [] }).bills[0].totalDueCents;
    const asked154 = [];
    days154.forEach((_, i) => asked154.push((i + 1) * bill154 - asked154.reduce((a, b) => a + b, 0) + (i < 4 ? 1_500 : 0)));
    const rep154 = core.evaluateServicingLoan({
      ...base154,
      deposits: days154.map((d, i) => ({ id: `P${i + 1}`, effectiveDate: d, amountCents: asked154[i] })),
      amountsAsked: [
        ...days154.map((date, i) => ({ date, amountCents: asked154[i] })),
        { date: '2026-02-25', dueDate: '2026-03-05', amountCents: bill154 - 1_500 },
      ],
    });
    assert.equal(rep154.summary.lateFeeCreditCents, 4_500, '#154 summary.lateFeeCreditCents');
    assert.deepEqual(rep154.bills.slice(0, 5).map((b) => b.lateFeeCreditCents), [0, 1_500, 1_500, 1_500, 0], '#154 bills[].lateFeeCreditCents');
    assert.deepEqual(rep154.warnings.filter((w) => w.code === 'LATE_FEE_COUNTED_ON_BILL').map((w) => w.id), ['P2', 'P3', 'P4'], '#154 warning');
    assert.equal(rep154.amountsAsked[0].status, 'MATCHES', '#154 amountsAsked[0]');
    assert.equal(rep154.amountsAsked[1].cause, 'LATE_FEE_COUNTED_ON_BILL', '#154 amountsAsked[1]');
    assert.equal(rep154.amountsAsked[5].cause, 'LATE_FEE_COUNTED_ON_BILL', '#154 statement dueDate');
    assert.throws(
      () => core.evaluateServicingLoan({
        ...base154,
        deposits: [],
        amountsAsked: [{ date: '2026-01-01', amountCents: 100 }],
      }),
      /precedes loan start date/,
    );
    passed += 1;
  }

  // Issue #156 WASM regression: AMORTIZED interestAdjustmentCreditToPrincipal: true honors full credit & certifies
  {
    const base156 = (paid) => ({
      id: 'iss156',
      name: 'iss156',
      startDate: '2026-01-01',
      snapshotDate: '2026-02-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: paid ? [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 }] : [],
      interestAdjustmentCreditToPrincipal: true,
      interestAdjustments: [{ id: 'goodwill', effectiveDate: '2026-02-01', amountCents: -50_000 }],
    });
    const r0 = core.evaluateServicingLoan(base156(false));
    const r1 = core.evaluateServicingLoan(base156(true));
    assert.equal(r0.summary.payoffQuoteCents, 960_000, '#156 0-paid payoff');
    assert.equal(r1.summary.payoffQuoteCents, 871_151, '#156 1-paid payoff');
    assert.equal(core.certifyServicingLoan(base156(false)).status, 'CERTIFIED', '#156 0-paid cert');
    assert.equal(core.certifyServicingLoan(base156(true)).status, 'CERTIFIED', '#156 1-paid cert');
    passed += 1;
  }

  // Issue #157 WASM regression: credit covering remaining balance closes loan cleanly (0 owed, 0 DPD, CERTIFIED)
  {
    for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const loan157 = {
        id: 'iss157',
        name: 'iss157',
        startDate: '2026-01-01',
        snapshotDate: '2026-05-10',
        principalCents: 100_000,
        annualRateBps: 1200,
        annualRatePct: 12.0,
        termMonths: 12,
        billingModel: model,
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        allocationStrategy: 'FIFO',
        deposits: [
          { id: 'P1', effectiveDate: '2026-02-01', amountCents: 98_500 },
        ],
        interestAdjustmentCreditToPrincipal: true,
        interestAdjustments: [{ id: 'CR', effectiveDate: '2026-02-01', amountCents: -4_000 }],
      };
      const rep157 = core.evaluateServicingLoan(loan157);
      assert.equal(rep157.summary.payoffQuoteCents, 0, `#157 ${model} payoff`);
      assert.equal(rep157.highlights.daysPastDue, 0, `#157 ${model} DPD`);
      assert.equal(rep157.highlights.isPaidInFull, true, `#157 ${model} isPaidInFull`);
      assert.equal(core.certifyServicingLoan(loan157).status, 'CERTIFIED', `#157 ${model} cert`);
    }
    passed += 1;
  }

  // Issue #158 WASM regression: mid-month handoff after refund & set-aside keeps exact DPD & payoff & certifies
  {
    const base158 = (model, day, more) => ({
      id: 'iss158',
      name: 'iss158',
      startDate: '2026-01-01',
      snapshotDate: day,
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: model,
      convention: 'ACTUAL_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      ...more,
    });
    const more158 = {
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849, refunds: [{ id: 'R1', effectiveDate: '2026-02-12', amountCents: 40_000 }] },
      ],
      changes: [{ id: 'SA', type: 'SET_ASIDE', effectiveDate: '2026-02-15', principalCents: 20_000 }],
    };
    for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const snap = core.evaluateServicingLoan(base158(model, '2026-02-20', more158));
      const stays = core.evaluateServicingLoan(base158(model, '2026-03-15', more158));
      const movedIn = base158(model, '2026-03-15', { startDate: '2026-02-20', opening: snap.closingSnapshot, deposits: [] });
      const moved = core.evaluateServicingLoan(movedIn);
      assert.equal(moved.highlights.daysPastDue, stays.highlights.daysPastDue, `#158 ${model} DPD`);
      assert.equal(moved.summary.payoffQuoteCents, stays.summary.payoffQuoteCents, `#158 ${model} payoff`);
      assert.equal(core.certifyServicingLoan(movedIn).status, 'CERTIFIED', `#158 ${model} cert`);
    }
    passed += 1;
  }

  // Issue #159 WASM regression: documented aliases RULE_OF_78 and REVERSAL accepted & CERTIFIED
  {
    const loan159 = {
      id: 'iss159',
      name: 'iss159',
      startDate: '2026-01-01',
      snapshotDate: '2026-03-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      originationFeeCents: 12_000,
      originationFeeRebateMethod: 'RULE_OF_78',
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [{
        id: 'P1',
        effectiveDate: '2026-02-01',
        amountCents: 88_849,
        refunds: [{ id: 'R1', effectiveDate: '2026-02-10', amountCents: 10_000, mode: 'REVERSAL' }],
      }],
    };
    const cert159 = core.certifyServicingLoan(loan159);
    assert.equal(cert159.status, 'CERTIFIED', '#159 RULE_OF_78 + REVERSAL cert');
    passed += 1;
  }

  // Issue #160 WASM regression: two same-day post-payoff refunds across multiple deposits conserve every penny
  {
    const loan160 = {
      id: 'iss160',
      name: 'iss160',
      startDate: '2026-01-01',
      snapshotDate: '2026-07-15',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [
        {
          id: 'PO',
          effectiveDate: '2026-05-15',
          amountCents: 1_045_000,
          refunds: [{ id: 'R1', effectiveDate: '2026-06-20', amountCents: 88_849 }],
        },
        {
          id: 'AP',
          effectiveDate: '2026-06-01',
          amountCents: 88_849,
          refunds: [{ id: 'R2', effectiveDate: '2026-06-20', amountCents: 88_849 }],
        },
      ],
    };
    const rep160 = core.evaluateServicingLoan(loan160);
    assert.equal(rep160.summary.totalRefundedCents, 177_698, '#160 totalRefundedCents');
    const cert160 = core.certifyServicingLoan(loan160);
    assert.equal(cert160.status, 'CERTIFIED', '#160 cert');
    passed += 1;

    // Issue #161: Q1 mid-period credit timing, Q2 perTermFees scheduledPrincipal conservation, delinquencyThresholdCents
    const q1Base = {
      id: 'ISS161-Q1',
      name: 'ISS161-Q1',
      startDate: '2026-01-01',
      snapshotDate: '2026-02-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      interestAdjustmentCreditToPrincipal: true,
      interestAdjustments: [{ id: 'G1', effectiveDate: '2026-01-20', amountCents: -50_000 }],
    };
    assert.equal(
      core.evaluateServicingLoan({ ...q1Base, billingModel: 'DAILY_SIMPLE_INTEREST' }).summary.payoffQuoteCents,
      959_840,
      '#161 Q1 DSI',
    );
    assert.equal(
      core.evaluateServicingLoan({ ...q1Base, billingModel: 'MONTHLY_ON_BALANCE' }).summary.payoffQuoteCents,
      959_500,
      '#161 Q1 MOB WHOLE',
    );
    assert.equal(
      core.evaluateServicingLoan({
        ...q1Base,
        billingModel: 'MONTHLY_ON_BALANCE',
        partialMonths: { periodLength: 'WHOLE', extraPrincipal: 'BY_DAYS' },
      }).summary.payoffQuoteCents,
      959_816,
      '#161 Q1 MOB BY_DAYS',
    );
    passed += 1;

    const q2Loan = {
      id: 'ISS161-Q2',
      name: 'ISS161-Q2',
      startDate: '2026-01-01',
      snapshotDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      perTermFees: Array.from({ length: 12 }, (_, i) => ({
        period: i + 1,
        feeCents: 2_500,
        label: 'Service charge',
        financeCharge: true,
      })),
    };
    const r161Q2 = core.evaluateServicingLoan(q2Loan);
    assert.equal(
      r161Q2.bills.reduce((a, b) => a + b.scheduledPrincipalCents, 0),
      1_000_000,
      '#161 Q2 sum(scheduledPrincipalCents)',
    );
    assert.equal(core.certifyServicingLoan(q2Loan).status, 'CERTIFIED', '#161 Q2 cert');
    passed += 1;

    const dtLoan = {
      id: 'ISS161-DT',
      name: 'ISS161-DT',
      startDate: '2026-01-01',
      snapshotDate: '2026-03-02',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      delinquencyThresholdCents: 100,
      deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_848 }],
    };
    const rDtOn = core.evaluateServicingLoan(dtLoan);
    const rDtOff = core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: 0 });
    assert.equal(rDtOff.highlights.daysPastDue, 29, '#161 DT=0 dpd');
    assert.equal(rDtOn.highlights.daysPastDue, 1, '#161 DT=100 dpd');
    assert.equal(rDtOn.summary.totalPastDueCents, 88_849, '#161 DT=100 totalPastDue');
    assert.equal(rDtOn.summary.payoffQuoteCents, rDtOff.summary.payoffQuoteCents, '#161 DT never forgives cents');
    assert.equal(core.certifyServicingLoan(dtLoan).status, 'CERTIFIED', '#161 DT cert');
    expectThrows('delinquencyThresholdCents rejects -1', () =>
      core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: -1 }),
    );
    expectThrows('delinquencyThresholdCents rejects NaN', () =>
      core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: Number.NaN }),
    );
    expectThrows('delinquencyThresholdCents rejects MAX+1', () =>
      core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: MAX_MONETARY_CENTS + 1 }),
    );
    passed += 1;
  }

  // Issues #163, #164, #166, #167 (v0.15.0) WASM smoke regressions
  {
    const BILL = 88_849;
    // #163: duplicate Feb payment + refund on AMORTIZED & DAILY_SIMPLE_INTEREST
    for (const billingModel of ['AMORTIZED', 'DAILY_SIMPLE_INTEREST']) {
      const inp163 = {
        id: `ISS163-${billingModel}`,
        name: 'ISS163',
        startDate: '2026-01-01',
        snapshotDate: '2026-02-25',
        principalCents: 1_000_000,
        annualRateBps: 1200,
        annualRatePct: 12.0,
        termMonths: 12,
        contractPaymentCents: BILL,
        billingModel,
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        allocationStrategy: 'FIFO',
        deposits: [
          { id: 'first', effectiveDate: '2026-02-01', amountCents: BILL },
          {
            id: 'second',
            effectiveDate: '2026-02-03',
            amountCents: BILL,
            refunds: [{ id: 'back', effectiveDate: '2026-02-10', amountCents: BILL }],
          },
        ],
      };
      const rep163 = core.evaluateServicingLoan(inp163);
      assert.equal(rep163.summary.totalPastDueCents, 0, `#163 ${billingModel} totalPastDueCents`);
      assert.equal(rep163.highlights.daysPastDue, 0, `#163 ${billingModel} daysPastDue`);
      if (billingModel === 'AMORTIZED') {
        assert.equal(rep163.summary.payoffQuoteCents, 928_520, '#163 AMORTIZED payoff');
      }
      assert.equal(core.certifyServicingLoan(inp163).status, 'CERTIFIED', `#163 ${billingModel} cert`);
    }
    passed += 1;

    // #164: 3-month IO loan with $500 paid ahead + $100 refunded across all 3 models
    const base164 = (billingModel) => ({
      id: `ISS164-${billingModel}`,
      name: 'ISS164',
      startDate: '2026-01-01',
      snapshotDate: '2026-02-20',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      interestOnlyPeriods: 3,
      billingModel,
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [
        {
          id: 'p',
          effectiveDate: '2026-02-01',
          amountCents: 50_000,
          refunds: [{ id: 'p back', effectiveDate: '2026-02-05', amountCents: 10_000 }],
        },
      ],
    });
    const am164 = base164('AMORTIZED');
    const r164Am = core.evaluateServicingLoan(am164);
    assert.deepEqual(
      [r164Am.bills[1].totalDueCents, r164Am.bills[2].totalDueCents],
      [9_987, 10_000],
      '#164 AMORTIZED IO bills',
    );
    assert.equal(core.certifyServicingLoan(am164).status, 'CERTIFIED', '#164 AMORTIZED cert');
    for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
      const inp164 = base164(billingModel);
      const rep164 = core.evaluateServicingLoan(inp164);
      assert.deepEqual(
        rep164.bills.slice(0, 3).map((b) => [b.totalDueCents, b.totalPaidCents]),
        [[10_000, 10_000], [9_687, 9_687], [9_700, 9_700]],
        `#164 ${billingModel} IO bills`,
      );
      for (const b of rep164.bills) {
        assert.ok(b.totalPaidCents <= b.totalDueCents, `#164 ${billingModel} bill #${b.billNo} overpaid`);
      }
      assert.equal(core.certifyServicingLoan(inp164).status, 'CERTIFIED', `#164 ${billingModel} cert`);
    }
    passed += 1;

    // #166: THIRTY_360_US May 15 -> Jun 10 with $1 paid on May 31
    const inp166 = {
      id: 'ISS166',
      name: 'ISS166',
      startDate: '2026-05-15',
      snapshotDate: '2026-06-10',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360_US',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [{ id: 'p1', effectiveDate: '2026-05-31', amountCents: 100 }],
    };
    const r166 = core.evaluateServicingLoan(inp166);
    assert.ok(
      Math.abs(r166.summary.payoffQuoteCents - 1_008_233) <= 1,
      `#166 payoff=${r166.summary.payoffQuoteCents}`,
    );
    assert.deepEqual(
      r166.accrualLines.map((l) => l.days),
      [16, 9],
      '#166 accrualLines days',
    );
    assert.equal(core.certifyServicingLoan(inp166).status, 'CERTIFIED', '#166 cert');
    passed += 1;

    // #167: AMORTIZED with $150 positive interestAdjustments + Feb/Mar/Apr payments
    const inp167 = {
      id: 'ISS167',
      name: 'ISS167',
      startDate: '2026-01-01',
      snapshotDate: '2026-04-15',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      interestAdjustments: [
        { id: 'correction', effectiveDate: '2026-03-20', amountCents: 15_000, reason: 'correction' },
      ],
      deposits: [2, 3, 4].map((m) => ({
        id: `p${m}`,
        effectiveDate: `2026-0${m}-01`,
        amountCents: BILL,
      })),
    };
    const r167 = core.evaluateServicingLoan(inp167);
    assert.equal(r167.summary.totalPastDueCents, 0, '#167 totalPastDueCents');
    assert.equal(r167.summary.lateFeeCreditCents, 0, '#167 lateFeeCreditCents');
    assert.equal(
      r167.warnings.some((w) => w.code === 'LATE_FEE_COUNTED_ON_BILL'),
      false,
      '#167 no LATE_FEE_COUNTED_ON_BILL warning',
    );
    assert.equal(core.certifyServicingLoan(inp167).status, 'CERTIFIED', '#167 cert');
    passed += 1;
  }

  // Issues #168, #169, #178: new opening-state fields & regularPaymentsCountFrom fail-closed guards
  {
    const base178 = {
      id: 'L178-BND',
      name: 'L178-BND',
      startDate: '2026-01-01',
      snapshotDate: '2026-04-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      contractPaymentCents: 88_849,
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [],
    };
    for (const badModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) {
      assert.throws(
        () => core.evaluateServicingLoan({ ...base178, billingModel: badModel, regularPaymentsCountFrom: 'DUE_DATE' }),
        /DUE_DATE|MONTHLY_ON_BALANCE/i,
        `evaluateServicingLoan ${badModel} must reject DUE_DATE`,
      );
      assert.throws(
        () =>
          core.verifyLoan(
            {
              loan: {
                id: 'V178-BND',
                loanAmount: 10000,
                annualRatePct: 12,
                term: 12,
                startDate: '2026-01-01',
                billingModel: badModel,
                regularPaymentsCountFrom: 'DUE_DATE',
                convention: 'THIRTY_360',
                roundingMode: 'ROUND_HALF_UP',
                payments: [],
              },
              reported: {},
            },
            '2026-04-01',
          ),
        /DUE_DATE|MONTHLY_ON_BALANCE/i,
        `verifyLoan ${badModel} must reject DUE_DATE`,
      );
    }
    const okMob178 = core.evaluateServicingLoan({
      ...base178,
      billingModel: 'MONTHLY_ON_BALANCE',
      regularPaymentsCountFrom: 'DUE_DATE',
      snapshotDate: '2026-04-20',
      deposits: [{ id: 'p1', effectiveDate: '2026-02-01', amountCents: 88_849 }],
    });
    assert.ok(okMob178.closingSnapshot.openBilledPrincipalCents > 0, '#178 openBilledPrincipalCents emitted');
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'MONTHLY_ON_BALANCE',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            currentPeriodAnnualRatePct: -1,
          },
        }),
      /rate|negative/i,
      '#168 bad currentPeriodAnnualRatePct rejected',
    );
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'DAILY_SIMPLE_INTEREST',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            currentPeriodUnpaidInterestCents: -5,
          },
        }),
      /currentPeriodUnpaidInterest|negative/i,
      '#168 negative currentPeriodUnpaidInterestCents rejected',
    );
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'AMORTIZED',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            prepaidFuturePeriods: [
              { periodStart: '2026-05-01', dueDate: '2026-04-01', openingBalanceCents: 1000, paidInterestCents: 10 },
            ],
          },
        }),
      /prepaidFuturePeriods|periodStart/i,
      '#168 invalid prepaidFuturePeriods rejected',
    );
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'AMORTIZED',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            pendingChanges: Array.from({ length: 501 }, (_, i) => ({
              type: 'SKIP',
              id: `s${i}`,
              effectiveDate: '2026-03-14',
              dueDate: '2026-04-01',
            })),
          },
        }),
      /pendingChanges|500/i,
      '#169 pendingChanges > 500 rejected',
    );
    passed += 1;

    // v0.16.0 (#209, #210, #211) live WASM assertions
    const v16SingleInput = {
      id: 'V16-209',
      name: 'V16-209',
      startDate: '2026-01-01',
      firstDueDate: '2026-07-01',
      snapshotDate: '2026-01-01',
      principalCents: 100_000,
      originationFeeCents: 5_000,
      annualRatePct: 0,
      termMonths: 1,
      contractPaymentCents: 100_000,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
    };
    const v16Single = core.evaluateServicingLoan(v16SingleInput);
    assert.equal(v16Single.tila.annualPercentageRatePct.toFixed(2), '10.53', '#209 single-payment APR');
    assert.equal(core.certifyServicingLoan(v16SingleInput).status, 'CERTIFIED', '#209 cert');
    passed += 1;

    const v16Eom = core.evaluateServicingLoan({
      id: 'V16-210',
      name: 'V16-210',
      startDate: '2026-01-31',
      snapshotDate: '2027-01-31',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 13,
      interestOnlyPeriods: 12,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360_US',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
    });
    assert.equal(v16Eom.summary.payoffQuoteCents, 1_120_000, '#210 30U/360 month-end 360-day year');
    passed += 1;

    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
      assert.throws(
        () => core.evaluateServicingLoan({
          id: 'V16-211-1',
          name: 'V16-211-1',
          startDate: '2026-01-01',
          snapshotDate: '2026-04-01',
          principalCents: 1_000_000,
          annualRatePct: 12,
          termMonths: 12,
          billingModel: bm,
          waterfallScope: 'PER_BILL',
          convention: 'THIRTY_360',
          roundingMode: 'ROUND_HALF_UP',
          allocationStrategy: 'FIFO',
        }),
        /PER_BILL|waterfallScope/i,
        `#211 #1 ${bm} rejects explicit PER_BILL`,
      );
      passed += 1;
    }

    const v16MultiEarly = core.evaluateServicingLoan({
      id: 'V16-211-2',
      name: 'V16-211-2',
      startDate: '2026-01-01',
      snapshotDate: '2026-01-02',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 26,
      contractPaymentCents: 39_671,
      paymentFrequency: 'WEEKLY',
      earlyPaymentWindowDays: 14,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [{ id: 'P1', effectiveDate: '2026-01-02', amountCents: 79_342 }],
    });
    assert.equal(v16MultiEarly.summary.totalPaidInterestCents, 4_529, '#211 #2 multi-bill early window');
    passed += 1;

    const v16WpsBase = {
      id: 'V16-211-3',
      name: 'V16-211-3',
      startDate: '2026-01-01',
      snapshotDate: '2026-04-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      contractPaymentCents: 88_849,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
    };
    const v16WpsA = core.evaluateServicingLoan({
      ...v16WpsBase,
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      ],
    });
    const v16WpsB = core.evaluateServicingLoan({
      ...v16WpsBase,
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
        { id: 'E1', effectiveDate: '2026-03-10', amountCents: 100, extraPrincipalRule: 'BY_DAYS' },
      ],
    });
    const v16Saved = v16WpsA.summary.payoffQuoteCents - v16WpsB.summary.payoffQuoteCents;
    assert.ok(v16Saved >= 100 && v16Saved <= 103, `#211 #3 whole-period day share saved=${v16Saved}`);
    passed += 1;

    const v16Planned = core.evaluateServicingLoan({
      id: 'V16-211-4',
      name: 'V16-211-4',
      startDate: '2026-01-10',
      firstDueDate: '2026-02-10',
      snapshotDate: '2026-01-10',
      principalCents: 554_000,
      originationFeeCents: 54_000,
      annualRatePct: 0,
      termMonths: 24,
      contractPaymentCents: 23_000,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      paymentOverrides: [{ period: 1, paymentCents: 25_000, plannedAtOrigination: true }],
    });
    assert.equal(v16Planned.tila.annualPercentageRatePct.toFixed(2), '10.08', '#211 #4 plannedAtOrigination paymentOverride');
    passed += 1;

    // #213: Twice-a-month Appendix J (c)(1) APR independent of month-end length + $250 fee
    for (const [startDate, firstDueDate] of [
      ['2027-02-02', '2027-02-16'],
      ['2028-02-02', '2028-02-16'],
      ['2027-04-02', '2027-04-16'],
      ['2027-03-05', '2027-03-16'],
    ]) {
      const semi213 = {
        id: 'V16-213',
        name: 'V16-213',
        startDate,
        firstDueDate,
        snapshotDate: startDate,
        principalCents: 500_000,
        annualRateBps: 3000,
        termMonths: 12,
        paymentFrequency: 'SEMI_MONTHLY',
        dueDays: [1, 16],
        billingModel: 'DAILY_SIMPLE_INTEREST',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        allocationStrategy: 'FIFO',
        deposits: [],
      };
      const rep213 = core.evaluateServicingLoan(semi213);
      assert.equal(rep213.tila.annualPercentageRatePct.toFixed(2), '30.00', `#213 ${startDate} APR`);
      assert.equal(core.certifyServicingLoan(semi213).status, 'CERTIFIED', `#213 ${startDate} cert`);
      passed += 1;
    }
    const semi213Fee = {
      id: 'V16-213-FEE',
      name: 'V16-213-FEE',
      startDate: '2027-03-05',
      firstDueDate: '2027-03-16',
      snapshotDate: '2027-03-05',
      principalCents: 500_000,
      originationFeeCents: 25_000,
      annualRateBps: 3000,
      termMonths: 12,
      paymentFrequency: 'SEMI_MONTHLY',
      dueDays: [1, 16],
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [],
    };
    assert.equal(core.evaluateServicingLoan(semi213Fee).tila.annualPercentageRatePct.toFixed(2), '50.73', '#213 fee APR');
    assert.equal(core.certifyServicingLoan(semi213Fee).status, 'CERTIFIED', '#213 fee cert');
    passed += 1;

    // #215: ACTUAL_ACTUAL_ICMA due date moved to Feb 28 counts from the previous due day ($175.00, not $167.74)
    const icma215 = {
      id: 'ICMA-215', name: 'ICMA-215', startDate: '2026-12-07', firstDueDate: '2027-01-07', snapshotDate: '2027-06-28',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 24, interestOnlyPeriods: 23,
      billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_ACTUAL_ICMA', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
      changes: [{ type: 'DUE_DATE', id: 'c', effectiveDate: '2027-01-07', dueDate: '2027-02-07', newDueDate: '2027-02-28' }],
    };
    assert.equal(core.evaluateServicingLoan(icma215).bills.find((b) => b.dueDate === '2027-02-28').scheduledInterestCents, 17_500, '#215 Feb 28 ICMA');
    assert.equal(core.certifyServicingLoan(icma215).status, 'CERTIFIED', '#215 cert');
    passed += 1;

    // #216: MONTHLY_ON_BALANCE incomplete mid-month payoff uses contract day count (ACTUAL_360 $33.33 vs ACTUAL_365 $32.88)
    const mob216 = (convention) => ({
      id: `MOB-216-${convention}`, name: 'MOB-216', startDate: '2026-01-10', firstDueDate: '2026-02-10', snapshotDate: '2026-01-20',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE', convention,
      roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
    });
    assert.equal(core.evaluateServicingLoan(mob216('ACTUAL_360')).summary.accruedInterestToSnapshotCents, 3_333, '#216 ACTUAL_360 Jan 20');
    assert.equal(core.evaluateServicingLoan(mob216('ACTUAL_365')).summary.accruedInterestToSnapshotCents, 3_288, '#216 ACTUAL_365 Jan 20');
    expectThrows('#216 negative currentPeriodPreSplitWholeShareInterestCents rejected', () =>
      core.evaluateServicingLoan({
        ...mob216('ACTUAL_365'),
        startDate: '2026-02-20',
        snapshotDate: '2026-03-01',
        opening: {
          asOf: '2026-02-20', principalCents: 1_000_000, nextDueDate: '2026-03-01', paymentsLeft: 12,
          currentPeriodSplitDate: '2026-02-20', currentPeriodPreSplitInterestCents: 1_000,
          currentPeriodPreSplitWholeShareInterestCents: -1,
        },
      }),
    );
    passed += 1;
  }
}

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
  passed += 1;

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
    passed += 1;
  }
}

console.log(`PASS: ${passed} release overflow & boundary fail-closed checks passed`);
